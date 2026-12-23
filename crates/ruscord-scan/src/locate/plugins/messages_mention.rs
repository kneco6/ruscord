//! Mentioning someone in a chat's text box (`messages.type_text`), and what
//! Discord checks before its own mention of a message's author: whether it
//! knows the person (`messages.knows_user`) and whether one may write in the
//! channel (`messages.may_write`).

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::super::code::{copies, last_write, lea_target, Code};
use super::super::signature::{passes, takes, Base, Flow};
use super::super::{only, Ctx, Picks};
use super::messages::{is_box, PANE, TEXT_BOX};
use super::messages_keys::{gives_focus, TextBox};
use super::{Area, Find};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;

/// The end of the source file with Discord's own mention.
const AUTHOR_MENTION: &[u8] = b"src\\chat\\author_mention.rs";

const ROLES: [&str; 3] = ["messages.type_text", "messages.knows_user", "messages.may_write"];

pub(super) const AREA: Area = Area {
    roles: &ROLES,
    strings: &[TEXT_BOX, PANE],
    icons: &[],
    find: Find::Now(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("messages.type_text", 0x6524010),
        ("messages.knows_user", 0xA147EE5),
        ("messages.may_write", 0x5E4343F),
    ],
    leaves: &[],
    constants: &[],
    hooked: &[],
};

/// What Discord formats a mention with, and the space after it: a length and
/// the text, C0 for an argument, 0 at the end.
const MENTION: &[u8] = b"\x02<@\xC0\x01>\x00";
const THEN_SPACE: &[u8] = b"\xC0\x01 \x00";
/// A boxed closure of three references, and `call_mut` in its vtable.
const CLOSURE: (u64, u64) = (0x18, 8);
const CALL_MUT: u32 = 0x20;
/// Pane or its handle, text, length, whether to take the focus, window, app.
const TYPE_PARAMS: usize = 6;

fn find(cx: &Ctx, out: &mut Picks) {
    let mention = only(cx.functions_using(TEXT_BOX).iter().filter(|c| is_mention(cx, c)).filter_map(|c| Mention::of(cx, c)));
    let found = mention.and_then(|m| {
        let types = only(cx.functions_using(PANE).into_iter().filter(|c| types_text(cx, c, &m)))?;
        Ok([types.begin, m.knows_user, m.may_write])
    });
    super::fill(out, &ROLES, found);
}

fn is_mention(cx: &Ctx, code: &Code) -> bool {
    code.ins.iter().filter_map(lea_target).any(|at| cx.str_at(at).is_some_and(|text| text.ends_with(AUTHOR_MENTION)))
}

/// What `code` may run on something: its closures.
fn closures<'a>(cx: &'a Ctx, code: &'a Code) -> impl Iterator<Item = Code> + 'a {
    let vtables = code.ins.iter().filter_map(lea_target).filter(|&at| is_box(cx, at, CLOSURE));
    vtables.filter_map(|at| cx.code(cx.ptr_at(at.checked_add(CALL_MUT)?)?))
}

/// Discord's own mention of an author.
struct Mention {
    knows_user: u32,
    may_write: u32,
    /// Puts text where the cursor is.
    insert: u32,
    text_box: u32,
}

impl Mention {
    fn of(cx: &Ctx, code: &Code) -> Option<Mention> {
        // The first two calls that stop it, both on the client.
        let mut checks = code.calls().into_iter().filter(|c| stops(&code.ins[c.index + 1..]));
        let (knows, may) = (checks.next()?, checks.next()?);
        let kept = last_write(code.args(may.index), Register::RCX)?.op1_register();
        let args = code.args(knows.index);
        let same_client = kept != Register::None && copies(args, kept, Register::RAX) && copies(args, Register::RCX, Register::RAX);
        let knows_user = cx.code(knows.target).filter(|c| takes(cx, c, 2))?;
        let may_write = cx.code(may.target).filter(|c| takes(cx, c, 2) || takes(cx, c, 3)).filter(|c| reads_channel(cx, c))?;

        let insert = only(closures(cx, code).filter_map(|c| inserts(cx, &c, true))).ok()?;
        let text_box = TextBox::of(cx, code)?.at;
        same_client.then_some(Mention { knows_user: knows_user.begin, may_write: may_write.begin, insert, text_box })
    }
}

/// `test al,al; je`: goes on only if the call before said yes.
fn stops(after: &[Instruction]) -> bool {
    let after: Vec<_> = after.iter().filter(|i| i.mnemonic() != Mnemonic::Nop).take(2).collect();
    let [test, jump] = after[..] else { return false };
    (test.mnemonic(), test.op0_register(), test.op1_register(), jump.mnemonic()) == (Mnemonic::Test, Register::AL, Register::AL, Mnemonic::Je)
}

/// Of the pane it reads only the channel: whether there is one, and its id. It
/// hands both to a function that first asks whether there is one.
fn reads_channel(cx: &Ctx, code: &Code) -> bool {
    let Some(flow) = Flow::of(code) else { return false };
    let mut read: Vec<_> = flow.reads.iter().filter(|r| r.0 == Base::Param(1)).map(|r| (r.1, r.2)).collect();
    read.sort_unstable();
    let some = |i: &Instruction| i.mnemonic() == Mnemonic::Cmp && i.op0_register() == Register::RDX && i.try_immediate(1).ok() == Some(1);
    let asks = |c: Code| c.ins.iter().take_while(|i| !i.is_call_near()).any(some);
    read == [(0, 8), (8, 8)] && flow.writes.is_empty() && code.calls().iter().filter_map(|c| cx.code(c.target)).any(asks)
}

/// If `code` puts text in a text box and then gives it the focus: the function
/// that puts it there. For `mention`, the text must be `<@id> `.
fn inserts(cx: &Ctx, code: &Code, mention: bool) -> Option<u32> {
    let calls = code.calls();
    let focus = only(calls.iter().filter(|c| gives_focus(cx, c.target).is_some())).ok()?;
    let insert = only(calls.iter().filter(|c| passes(code.args(c.index), 4) && copies_somewhere(code, c.index))).ok()?;
    let formats = |c: &Code, format: &[u8]| c.ins.iter().filter_map(lea_target).any(|at| cx.bytes(at, format.len()) == Some(format));
    let before = &calls[..calls.iter().position(|c| c.index == insert.index)?];
    let is_mention = || formats(code, THEN_SPACE) && before.iter().filter_map(|c| cx.code(c.target)).any(|c| formats(&c, MENTION));
    (insert.index < focus.index && (!mention || is_mention())).then_some(insert.target)
}

/// Whether the call's first argument is something the function was given, and
/// not its own.
fn copies_somewhere(code: &Code, index: usize) -> bool {
    last_write(code.args(index), Register::RCX).is_some_and(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Register)
}

/// `fn(pane's handle, text, length, take the focus, window, app)`: runs the
/// same on the pane itself, which puts the text in its text box.
fn types_text(cx: &Ctx, code: &Code, mention: &Mention) -> bool {
    let on_pane = |c: &Code| takes(cx, c, TYPE_PARAMS) && keeps_flag(c);
    let in_text_box = |c: &Code| {
        let inserted = || only(closures(cx, c).filter(asks_for_focus).filter_map(|c| inserts(cx, &c, false)));
        on_pane(c) && TextBox::of(cx, c).is_some_and(|t| t.at == mention.text_box) && inserted() == Ok(mention.insert)
    };
    let runs = |c: Code| c.calls().iter().filter(|call| passes(c.args(call.index), TYPE_PARAMS)).filter_map(|call| cx.code(call.target)).any(|c| in_text_box(&c));
    on_pane(code) && only(closures(cx, code)).is_ok_and(runs)
}

/// The fourth parameter is one byte, kept for the closure.
fn keeps_flag(code: &Code) -> bool {
    code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Memory && i.op1_register() == Register::R9L)
}

/// `cmp byte [reg],1`: the flag, before the focus.
fn asks_for_focus(code: &Code) -> bool {
    let flag = |i: &Instruction| i.mnemonic() == Mnemonic::Cmp && i.op0_kind() == OpKind::Memory && i.memory_size().size() == 1 && i.memory_displacement64() == 0;
    code.ins.iter().any(|i| flag(i) && i.try_immediate(1).ok() == Some(1))
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg};
    use super::super::messages_keys::tests::image as keys;
    use super::*;
    use crate::report::Status::{self, Ambiguous, Found, Missing};
    use Op::{Call, Lea};

    const RET: &[u8] = &[0xC3];
    const YES: &[u8] = &[0x84, 0xC0, 0x74, 0x00]; // test al,al; je
    const KEEP_CLIENT: &[u8] = &[0x49, 0x89, 0xC6]; // mov r14,rax
    const CLIENT: &[u8] = &[0x48, 0x89, 0xC1, 0x4C, 0x89, 0xFA]; // mov rcx,rax; mov rdx,r15
    const CLIENT_AGAIN: &[u8] = &[0x4C, 0x89, 0xF1, 0x48, 0x89, 0xFA]; // mov rcx,r14; mov rdx,rdi
    /// lea r9,[rbp-30h]; mov rcx,rdi; mov rdx,rbx; mov r8,r14
    const TEXT: &[u8] = &[0x4C, 0x8D, 0x4D, 0xD0, 0x48, 0x89, 0xF9, 0x48, 0x89, 0xDA, 0x4D, 0x89, 0xF0];
    const FOCUS: &[u8] = &[0x48, 0x89, 0xF9]; // mov rcx,rdi
    const IF_ASKED: &[u8] = &[0x80, 0x3B, 0x01, 0x75, 0x00]; // cmp byte [rbx],1; jne
    /// mov r9b,[r12]; mov [rsp+28h],rax; mov [rsp+20h],r15; mov rcx,rdi; mov rdx,rbx; mov r8,r14
    const ALL_SIX: &[u8] = &[
        0x45, 0x8A, 0x0C, 0x24, 0x48, 0x89, 0x44, 0x24, 0x28, 0x4C, 0x89, 0x7C, 0x24, 0x20, 0x48, 0x89, 0xF9, 0x48, 0x89, 0xDA, 0x4D, 0x89, 0xF0,
    ];
    const KEEP_FLAG: &[u8] = &[0x45, 0x88, 0x0B]; // mov [r11],r9b
    const LAST_PARAM: &[u8] = &[0x4C, 0x8B, 0x94, 0x24, 0xA0, 0, 0, 0]; // mov r10,[rsp+0A0h]
    const CHANNEL: &[u8] = &[0x4C, 0x8B, 0x42, 8, 0x48, 0x8B, 0x12]; // mov r8,[rdx+8]; mov rdx,[rdx]
    const SOME: &[u8] = &[0x48, 0x83, 0xFA, 1]; // cmp rdx,1

    /// A function with the six parameters that runs a closure on something.
    fn with_six(vtable: u32, name: u32, more: Vec<Op>) -> Vec<Op> {
        let start = vec![
            b(&[0x48, 0x83, 0xEC, 0x70, 0x48, 0x89, 0xCF]),         // sub rsp,70h; mov rdi,rcx
            b(&[0x48, 0x8B, 0x8C, 0x24, 0x98, 0, 0, 0]),            // mov rcx,[rsp+98h]
            b(LAST_PARAM),
            b(&[0x4C, 0x8D, 0x5C, 0x24, 0x36]),                     // lea r11,[rsp+36h]
            b(KEEP_FLAG),
            b(&[0x48, 0x89, 0x54, 0x24, 0x50, 0x4C, 0x89, 0x44, 0x24, 0x58, 0x48, 0x89, 0x4C, 0x24, 0x60]),
            Lea(Reg::Rax, vtable),
            Lea(Reg::R8, name),
            Call("update"),
        ];
        [start, more, vec![b(&[0x48, 0x83, 0xC4, 0x70, 0xC3])]].concat()
    }

    /// The text box in a pane that is in rdi.
    fn text_box(at: u32) -> Vec<Op> {
        vec![with32(&[0x48, 0x8D, 0x97], at, &[]), with32(&[0x8B, 0x97], at, &[]), with32(&[0x44, 0x8B, 0x87], at + 4, &[])]
    }

    fn format(i: &mut Image, text: &[u8]) -> u32 {
        let mut bytes = [0; 8];
        bytes[..text.len()].copy_from_slice(text);
        i.words(&[u64::from_le_bytes(bytes)])
    }

    fn image() -> Image {
        let mut i = keys();
        let state = i.string(TEXT_BOX);
        let pane = i.string(PANE);
        let path = "discord-desktop-chat/src\\chat\\author_mention.rs";
        let path_at = i.string(path);
        let place = i.words(&[Image::pointer(path_at), path.len() as u64, 0x18_0000_000F]);
        let (mention, space) = (format(&mut i, MENTION), format(&mut i, THEN_SPACE));

        i.func("insert", vec![b(RET)]);
        i.func("write_mention", vec![Lea(Reg::Rdx, mention), b(RET)]);
        i.func("write", vec![b(RET)]);
        i.func("mention_it", vec![Call("write_mention"), Lea(Reg::Rdx, space), Call("write"), b(TEXT), Call("insert"), b(FOCUS), Call("focus_text"), b(RET)]);
        let mention_it = i.box_vtable(0x18, 8, &[(0x20, "mention_it")]);
        i.func("knows_user", vec![b(&[0x48, 0x8B, 0x01, 0x48, 0x03, 0x02, 0xC3])]); // mov rax,[rcx]; add rax,[rdx]
        i.func("may_send", vec![b(SOME), b(RET)]);
        i.func("may_write", vec![b(&[0x48, 0x8B, 0x01]), b(CHANNEL), Call("may_send"), b(RET)]);
        let start = vec![
            Call("nothing"),
            b(KEEP_CLIENT),
            b(CLIENT),
            Call("knows_user"),
            b(YES),
            Lea(Reg::R8, place),
            b(CLIENT_AGAIN),
            Call("may_write"),
            b(YES),
            Lea(Reg::Rax, mention_it),
            Lea(Reg::R8, state),
            Call("update"),
        ];
        i.func("author_mention", [start, text_box(0x1AA8), vec![b(RET)]].concat());

        i.func("type_it", vec![Call("nothing"), b(TEXT), Call("insert"), b(IF_ASKED), b(FOCUS), Call("focus_text"), b(RET)]);
        let type_it = i.box_vtable(0x18, 8, &[(0x20, "type_it")]);
        i.func("type_in_pane", with_six(type_it, state, text_box(0x1AA8)));
        i.func("run_in_pane", vec![Call("nothing"), b(ALL_SIX), Call("type_in_pane"), b(RET)]);
        let run_in_pane = i.box_vtable(0x18, 8, &[(0x20, "run_in_pane")]);
        i.func("type_text", with_six(run_in_pane, pane, vec![]));
        i
    }

    fn statuses(change: impl FnOnce(&mut Image)) -> [Status; 3] {
        let mut i = image();
        change(&mut i);
        let r = i.locate();
        ROLES.map(|role| r.status(role))
    }

    #[test]
    fn finds_all_three() {
        let r = image().locate();
        r.assert_at("messages.type_text", "type_text");
        r.assert_at("messages.knows_user", "knows_user");
        r.assert_at("messages.may_write", "may_write");
        assert_eq!(statuses(|_| ()), [Found; 3]);
    }

    #[test]
    fn anything_else_is_refused() {
        type Change = fn(&mut Image);
        let changes: &[(&str, Change)] = &[
            ("no mention of an author", |i| i.remove("author_mention")),
            ("the first check does not stop it", |i| i.ops("author_mention")[4] = b(&[0x90; 4])),
            ("another client", |i| i.replace("author_mention", b(KEEP_CLIENT), b(&[0x49, 0x89, 0xDE]))),
            ("a check with one parameter", |i| *i.ops("knows_user") = vec![b(&[0x48, 0x8B, 0x01, 0xC3])]),
            ("more of the pane is read", |i| i.replace("may_write", b(CHANNEL), b(&[0x4C, 0x8B, 0x42, 0x10, 0x48, 0x8B, 0x12]))),
            ("the channel is always there", |i| i.replace("may_send", b(SOME), b(&[0x48, 0x83, 0xFA, 2]))),
            ("the mention looks different", |i| {
                let other = format(i, b"\x03<@!\xC0\x01>");
                *i.ops("write_mention") = vec![Lea(Reg::Rdx, other), b(RET)];
            }),
            ("no space after it", |i| {
                let other = format(i, b"\xC0\x01\x00");
                i.ops("mention_it")[1] = Lea(Reg::Rdx, other);
            }),
            ("no focus after a mention", |i| i.replace("mention_it", Call("focus_text"), Call("other"))),
            ("text goes in another way", |i| i.replace("type_it", Call("insert"), Call("other"))),
            ("text for another box", |i| {
                let ops = i.ops("type_in_pane");
                let at = ops.iter().position(|op| *op == text_box(0x1AA8)[0]).unwrap();
                ops.splice(at..at + 3, text_box(0x1AB8));
            }),
            ("the focus is not asked for", |i| i.replace("type_it", b(IF_ASKED), b(&[0x90; 5]))),
            ("the flag is lost", |i| i.replace("type_text", b(KEEP_FLAG), b(&[0x45, 0x88, 0x13]))),
            ("a parameter less", |i| i.replace("type_text", b(LAST_PARAM), b(&[0x90; 8]))),
            ("the pane gets less", |i| i.replace("run_in_pane", b(ALL_SIX), b(TEXT))),
        ];
        let wrong: Vec<_> = changes.iter().filter(|(_, change)| statuses(change) != [Missing; 3]).map(|c| c.0).collect();
        assert_eq!(wrong, [""; 0]);
    }

    #[test]
    fn two_of_them_are_too_many() {
        let twice = |name: &'static str, copy: &'static str| {
            statuses(|i| {
                let ops = i.ops(name).clone();
                i.func(copy, ops);
            })
        };
        assert_eq!(twice("type_text", "type_text_2"), [Ambiguous; 3]);
        assert_eq!(twice("author_mention", "author_mention_2"), [Ambiguous; 3]);
    }
}
