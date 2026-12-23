//! Gateway events: the function that sees each one after Discord has applied
//! it (`history.dispatch`), and the one that gives the event's JSON text
//! (`history.payload`).

use iced_x86::{FlowControl, Mnemonic, OpKind, Register};

use super::super::code::Code;
use super::super::signature::{takes, Base, Flow};
use super::super::{only, Ctx, Picks};
use super::{Area, Find};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

/// With its quotes: the function searches the JSON text for it.
const KEY: &str = "\"session_metadata\"";

const STRINGS: &[&str] = &[KEY];

pub(super) const AREA: Area = Area {
    roles: &["history.dispatch", "history.payload"],
    strings: STRINGS,
    icons: &[],
    find: Find::Now(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[("history.dispatch", 0xC68B730), ("history.payload", 0xF1BDA60)],
    leaves: &["history.payload"],
    constants: &[],
    hooked: &["history.dispatch"],
};

/// Parameters: client, event, the decoded parts and how many, and four flags.
const PARAMS: usize = 8;
const EVENT: Base = Base::Param(1);
/// In the event: pointer and length of its type name, and what holds its JSON.
const NAME: i64 = 0x18;
const NAME_LEN: i64 = 0x20;
const HOLDER: i64 = 0x30;

fn find(cx: &Ctx, out: &mut Picks) {
    let found = only(cx.functions_using(KEY)).and_then(|code| Ok((code.begin, payload(cx, &code).ok_or(Status::Missing)?)));
    out.functions.insert("history.dispatch", found.map(|(dispatch, _)| dispatch));
    out.functions.insert("history.payload", found.map(|(_, payload)| payload));
}

/// The function that `dispatch` first calls, if the hook can read the event
/// just like `dispatch` does.
fn payload(cx: &Ctx, dispatch: &Code) -> Option<u32> {
    let flow = Flow::of(dispatch)?;
    let first = *dispatch.calls().first()?;
    let (before, after) = (&dispatch.ins[..first.index], &dispatch.ins[first.index + 1..]);
    let straight = before.iter().all(|i| i.flow_control() == FlowControl::Next);
    let loads = |offset: i64| before.iter().any(|i| i.mnemonic() == Mnemonic::Mov && flow.places.get(&i.ip()) == Some(&(EVENT, offset, 8)));
    let holder = flow.hands_out(cx, EVENT).contains(&(Some(first.target), 0, HOLDER));

    // It returns the text in two registers, and both are kept.
    let after = &after[..after.iter().position(|i| i.flow_control() != FlowControl::Next)?];
    let keeps = |reg: Register| after.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Register && i.op1_register() == reg);
    let text = keeps(Register::RAX) && keeps(Register::RDX);

    let payload = cx.code(first.target)?;
    let only_reads = takes(cx, &payload, 1) && Flow::of(&payload)?.writes.is_empty();
    let hookable = dispatch.has_movable_prologue() && takes(cx, dispatch, PARAMS);
    (straight && loads(NAME) && loads(NAME_LEN) && holder && text && only_reads && hookable).then_some(first.target)
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, Image, Op, Reg, Run};
    use super::KEY;
    use crate::report::Status::{Ambiguous, Missing};
    use Op::{Call, Lea};

    const DISPATCH: &str = "history.dispatch";
    const PAYLOAD: &str = "history.payload";
    const RET: &[u8] = &[0xC3];

    /// mov r14,[rdx+18h]; mov r15,[rdx+20h]
    const NAMES: &[u8] = &[0x4C, 0x8B, 0x72, 0x18, 0x4C, 0x8B, 0x7A, 0x20];
    const HOLDER: &[u8] = &[0x48, 0x8D, 0x4A, 0x30]; // lea rcx,[rdx+30h]
    const TEXT: &[u8] = &[0x48, 0x89, 0xC6, 0x49, 0x89, 0xD5]; // mov rsi,rax; mov r13,rdx
    const LAST_FLAG: &[u8] = &[0x8A, 0x85, 0x90, 0, 0, 0]; // mov al,[rbp+90h]

    /// rbp is entry-50h, so the stack parameters are at [rbp+78h] to [rbp+90h].
    fn dispatch(key: u32) -> Vec<Op> {
        vec![
            // push rbp; push r15; sub rsp,0C0h; lea rbp,[rsp+80h]
            b(&[0x55, 0x41, 0x57, 0x48, 0x81, 0xEC, 0xC0, 0, 0, 0, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0, 0, 0]),
            b(&[0x4C, 0x89, 0x4D, 0x20, 0x4C, 0x89, 0x45, 0x18, 0x49, 0x89, 0xCC]), // save r9 and r8; mov r12,rcx
            b(NAMES),
            b(HOLDER),
            Call("payload"),
            b(TEXT),
            Lea(Reg::Rcx, key),
            Call("other"),
            b(&[0x8B, 0x45, 0x78, 0x8B, 0x85, 0x80, 0, 0, 0, 0x8A, 0x85, 0x88, 0, 0, 0]), // the flags
            b(LAST_FLAG),
            b(&[0x48, 0x81, 0xC4, 0xC0, 0, 0, 0, 0x41, 0x5F, 0x5D, 0xC3]),
        ]
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = Image::default();
        let key = i.string(KEY);
        i.func("other", vec![b(RET)]);
        // movzx eax,[rcx]; mov rax,[rcx+8]; mov rdx,[rcx+10h]
        i.leaf("payload", vec![b(&[0x0F, 0xB6, 0x01, 0x48, 0x8B, 0x41, 8, 0x48, 0x8B, 0x51, 0x10, 0xC3])]);
        i.func("dispatch", dispatch(key));
        change(&mut i);
        i.locate()
    }

    fn assert_missing(what: &str, change: impl Fn(&mut Image)) {
        let r = run(change);
        assert_eq!((r.status(DISPATCH), r.status(PAYLOAD)), (Missing, Missing), "{what}");
    }

    #[test]
    fn finds_both() {
        let r = run(|_| {});
        r.assert_at(DISPATCH, "dispatch");
        r.assert_at(PAYLOAD, "payload");
    }

    #[test]
    fn needs_the_one_function_with_the_key() {
        let r = run(|i| {
            let code = i.ops("dispatch").clone();
            i.func("dispatch2", code);
        });
        assert_eq!((r.status(DISPATCH), r.status(PAYLOAD)), (Ambiguous, Ambiguous));
        assert_missing("no key", |i| i.ops("dispatch").retain(|o| !matches!(o, Lea(..))));
    }

    #[test]
    fn the_event_must_be_laid_out_as_expected() {
        assert_missing("another name", |i| i.replace("dispatch", b(NAMES), b(&[0x4C, 0x8B, 0x72, 0x10, 0x4C, 0x8B, 0x7A, 0x20])));
        assert_missing("another length", |i| i.replace("dispatch", b(NAMES), b(&[0x4C, 0x8B, 0x72, 0x18, 0x4C, 0x8B, 0x7A, 0x28])));
        assert_missing("another holder", |i| i.replace("dispatch", b(HOLDER), b(&[0x48, 0x8D, 0x4A, 0x38])));
        assert_missing("another call first", |i| i.ops("dispatch").insert(3, Call("other")));
        assert_missing("a branch first", |i| i.ops("dispatch").insert(2, b(&[0x84, 0xC0, 0x74, 0]))); // test al,al; je +0
    }

    #[test]
    fn the_text_must_be_a_pointer_and_a_length() {
        assert_missing("length unused", |i| i.replace("dispatch", b(TEXT), b(&[0x48, 0x89, 0xC6])));
        assert_missing("pointer unused", |i| i.replace("dispatch", b(TEXT), b(&[0x49, 0x89, 0xD5])));
        // mov rax,[rdx]: it wants a second parameter
        assert_missing("two parameters", |i| i.leaf("payload", vec![b(&[0x0F, 0xB6, 0x01, 0x48, 0x8B, 0x02, 0xC3])]));
        assert_missing("it writes", |i| i.leaf("payload", vec![b(&[0x48, 0x89, 0x01, 0xC3])])); // mov [rcx],rax
    }

    #[test]
    fn needs_its_eight_parameters_and_movable_bytes() {
        assert_missing("seven", |i| i.ops("dispatch").retain(|o| *o != b(LAST_FLAG)));
        assert_missing("nine", |i| i.ops("dispatch").insert(9, b(&[0x48, 0x8B, 0x85, 0x98, 0, 0, 0])));
        assert_missing("a relative load", |i| {
            let at = i.string("text");
            i.ops("dispatch").insert(1, Lea(Reg::Rax, at));
        });
    }
}
