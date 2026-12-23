//! Windows notifications: the function that posts each one
//! (`presence.notify`), and where the notification has its title and text.

use std::collections::BTreeSet;

use iced_x86::{Mnemonic, OpKind, Register};

use super::super::code::{last_write, lea_target, sets, Code};
use super::super::signature::takes;
use super::super::{only, Ctx, Pick, Picks};
use super::{Area, Find};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

/// Names of two kinds of notifications. The code for each makes one, and has
/// it posted by a function of its own, which calls `presence.notify`.
const KINDS: [&str; 2] = ["message alert", "reaction alert"];
/// In the function that writes a notification down for Windows, which gives
/// this attribute to calls only.
const CALL: &str = " scenario=\"incomingCall\" useButtonStyle=\"true\"";

const STRINGS: &[&str] = &[KINDS[0], KINDS[1], CALL];

pub(super) const AREA: Area = Area {
    roles: &["presence.notify"],
    strings: STRINGS,
    icons: &[],
    find: Find::Now(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[("presence.notify", 0x9B4E18F)],
    leaves: &[],
    constants: &[("presence.notice_text", 0xC0), ("presence.notice_title", 0xA8)],
    hooked: &["presence.notify"],
};

const PARAMS: usize = 8;
/// Size of a string.
const TEXT: u32 = 0x18;

fn find(cx: &Ctx, out: &mut Picks) {
    let found = notify(cx);
    if let Ok((_, title)) = found {
        out.constants.insert("presence.notice_title".into(), title);
        out.constants.insert("presence.notice_text".into(), title + TEXT);
    }
    out.functions.insert("presence.notify", found.map(|(notify, _)| notify));
}

fn notify(cx: &Ctx) -> Pick<(u32, u32)> {
    let (title, size) = written(cx)?;
    let called: Vec<BTreeSet<u32>> = KINDS.iter().map(|kind| posted_by(cx, kind, size)).collect::<Result<_, _>>()?;
    let both = called[0].intersection(&called[1]).filter_map(|&f| cx.code(f));
    let notify = only(both.filter(|c| copies(c, size) && c.has_movable_prologue() && takes(cx, c, PARAMS)))?;
    Ok((notify.begin, title))
}

/// Where a notification has its title, and how large it is, from the function
/// that writes it down: title and text go into it one after the other, and
/// "it is a call" is the last thing in it.
fn written(cx: &Ctx) -> Pick<(u32, u32)> {
    let writer = only(cx.functions_using(CALL))?;
    let calls = writer.calls();
    let read = |n: usize| {
        let i = last_write(writer.args(calls[n].index), Register::RCX)?;
        let field = i.mnemonic() == Mnemonic::Lea && i.memory_index() == Register::None && !matches!(i.memory_base(), Register::RSP | Register::RBP);
        (field && lea_target(i).is_none()).then(|| (calls[n].target, i.memory_displacement32()))
    };
    let texts = (1..calls.len()).filter_map(|n| {
        let ((f, title), (g, text)) = (read(n - 1)?, read(n)?);
        (f == g && text == title.checked_add(TEXT)?).then_some(title)
    });
    let title = only(texts)?;

    let is_call = writer.ins.iter().position(|i| lea_target(i).is_some_and(|at| cx.bytes(at, CALL.len()) == Some(CALL.as_bytes())));
    let near = &writer.ins[is_call.ok_or(Status::Missing)?..];
    let flag = near.iter().take(3).find(|i| {
        i.mnemonic() == Mnemonic::Cmp && i.op0_kind() == OpKind::Memory && i.memory_size().size() == 1 && i.try_immediate(1).ok() == Some(0)
    });
    let size = (flag.ok_or(Status::Missing)?.memory_displacement32() + 1).next_multiple_of(8);
    if title + 2 * TEXT > size { Err(Status::Missing) } else { Ok((title, size)) }
}

/// What the functions call that the code for `kind` calls, if they take a
/// whole notification along.
fn posted_by(cx: &Ctx, kind: &str, size: u32) -> Pick<BTreeSet<u32>> {
    let maker = only(cx.functions_using(kind))?;
    let called: BTreeSet<u32> = maker.calls().iter().map(|c| c.target).collect();
    let posters = called.iter().filter_map(|&f| cx.code(f)).filter(|c| copies(c, size));
    Ok(posters.flat_map(|c| c.calls().into_iter().map(|c| c.target).collect::<Vec<_>>()).collect())
}

/// Whether `code` copies `size` bytes in one call.
fn copies(code: &Code, size: u32) -> bool {
    code.calls().iter().any(|c| sets(code.args(c.index), Register::R8, size as u64))
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::{CALL, KINDS};
    use crate::report::Status::{self, Ambiguous, Missing};
    use Op::{Call, Lea};

    const RET: &[u8] = &[0xC3];
    const ROLE: &str = "presence.notify";
    /// Unlike the real ones.
    const TITLE: u32 = 0x98;
    const SIZE: u32 = 0x188;

    /// lea rcx,[rax+offset]
    fn field(offset: u32) -> Op {
        with32(&[0x48, 0x8D, 0x88], offset, &[])
    }

    /// cmp byte [rdi+offset],0
    fn flag(offset: u32) -> Op {
        with32(&[0x80, 0xBF], offset, &[0])
    }

    /// mov r8d,size
    fn size(size: u32) -> Op {
        with32(&[0x41, 0xB8], size, &[])
    }

    /// push rbp; push r15; sub rsp,0C0h; lea rbp,[rsp+80h]; mov [rbp+18h],r8;
    /// mov [rbp+20h],r9; mov r15,rcx; mov [rbp+10h],rdx. The caller's stack starts at [rbp+50h].
    const ENTER: &[u8] = &[
        0x55, 0x41, 0x57, 0x48, 0x81, 0xEC, 0xC0, 0, 0, 0, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0, 0, 0, 0x4C, 0x89, 0x45, 0x18, 0x4C, 0x89,
        0x4D, 0x20, 0x49, 0x89, 0xCF, 0x48, 0x89, 0x55, 0x10,
    ];
    /// mov rax,[rbp+78h]; the same with 80h and 88h
    const STACK: &[u8] = &[0x48, 0x8B, 0x45, 0x78, 0x48, 0x8B, 0x85, 0x80, 0, 0, 0, 0x48, 0x8B, 0x85, 0x88, 0, 0, 0];
    const LAST: &[u8] = &[0x48, 0x8B, 0x85, 0x90, 0, 0, 0]; // mov rax,[rbp+90h]
    const TO_COPY: &[u8] = &[0x48, 0x8D, 0x4D, 0xA0]; // lea rcx,[rbp-60h]
    const LEAVE: &[u8] = &[0x48, 0x81, 0xC4, 0xC0, 0, 0, 0, 0x41, 0x5F, 0x5D, 0xC3];

    fn image() -> Image {
        let mut i = Image::default();
        let (message, reaction, call) = (i.string(KINDS[0]), i.string(KINDS[1]), i.string(CALL));
        i.func("other", vec![b(RET)]);
        i.func("copy", vec![b(RET)]);
        i.func("as_str", vec![b(RET)]);
        i.func("message", vec![Lea(Reg::Rdx, message), Call("other"), Call("post_message"), b(RET)]);
        i.func("reaction", vec![Lea(Reg::Rdx, reaction), Call("other"), Call("post"), b(RET)]);
        for name in ["post_message", "post"] {
            i.func(name, vec![Call("other"), size(SIZE), Call("copy"), Call("notify"), b(RET)]);
        }
        i.func("notify", vec![b(ENTER), b(STACK), b(LAST), b(TO_COPY), size(SIZE), Call("copy"), b(LEAVE)]);
        i.func(
            "writer",
            vec![
                Lea(Reg::Rax, call),
                b(&[0x31, 0xC9]), // xor ecx,ecx
                flag(SIZE - 7),
                Call("other"),
                field(0xC8),
                Call("as_str"),
                field(TITLE),
                Call("as_str"),
                field(TITLE + 0x18),
                Call("as_str"),
                field(0x10),
                Call("as_str"),
                b(RET),
            ],
        );
        i
    }

    fn texts(r: &Run) -> [Option<u32>; 2] {
        ["presence.notice_title", "presence.notice_text"].map(|name| r.located.constants.get(name).copied())
    }

    #[test]
    fn finds_the_function_and_the_texts() {
        let r = image().locate();
        r.assert_at(ROLE, "notify");
        assert_eq!(texts(&r), [Some(TITLE), Some(TITLE + 0x18)]);
    }

    fn assert_not_found(what: &str, i: &Image, status: Status) {
        let r = i.locate();
        assert_eq!(r.status(ROLE), status, "{what}");
        assert_eq!(texts(&r), [None; 2], "{what}");
    }

    #[test]
    fn a_changed_notification_is_not_found() {
        let changes = [
            ("another size", "writer", flag(SIZE - 7), flag(SIZE + 1)),
            ("the text is elsewhere", "writer", field(TITLE + 0x18), field(TITLE + 0x20)),
            ("seven parameters", "notify", b(LAST), b(&[0x90])),
            ("notify copies less", "notify", size(SIZE), size(SIZE - 8)),
            ("the poster copies less", "post", size(SIZE), size(SIZE - 8)),
        ];
        for (what, function, old, new) in changes {
            let mut i = image();
            i.replace(function, old, new);
            assert_not_found(what, &i, Missing);
        }
        let mut i = image();
        i.retarget("post", 2, "other");
        assert_not_found("only one kind goes there", &i, Missing);
        let mut i = image();
        i.retarget("writer", 2, "other");
        assert_not_found("title and text are not read alike", &i, Missing);
    }

    #[test]
    fn a_second_candidate_is_ambiguous() {
        let mut i = image();
        let ops = i.ops("notify").clone();
        i.func("notify2", ops);
        for name in ["post", "post_message"] {
            i.ops(name).insert(4, Call("notify2"));
        }
        assert_not_found("two that post", &i, Ambiguous);
        for name in ["writer", "message"] {
            let mut i = image();
            let ops = i.ops(name).clone();
            i.func("second", ops);
            assert_not_found(name, &i, Ambiguous);
        }
        let mut i = image();
        i.replace("writer", field(0x10), field(TITLE + 0x30));
        assert_not_found("three texts in a row", &i, Ambiguous);
    }
}
