//! What makes the message box give way to the user panel, for CollapsibleUI: its
//! drawing, where a chat says whether it is the one beside the lists, and what
//! sets the space at the left inside of a `Div`.

use std::collections::{BTreeMap, BTreeSet};

use iced_x86::{Code as Form, Instruction, Mnemonic, OpKind, Register};

use super::super::code::{store, Code};
use super::super::signature::takes;
use super::super::{only, Ctx, Pick, Picks};
use super::message_log::functions_with;
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use super::{Area, Find, Finish};
use crate::report::Status::Missing;

const KIND: &str = "panel.pane_kind";

pub(super) const AREA: Area = Area { roles: &["panel.box", "panel.div_left"], strings: &[], icons: &[], find: Find::Callers(find) };

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[("panel.box", 0x6182557), ("panel.div_left", 0xA5C6DA0)],
    leaves: &[],
    constants: &[(KIND, 0x2772)],
    hooked: &["panel.box"],
};

/// Out, the pane, two more, the window, the context.
const BOX_PARAMS: usize = 6;
/// A pane is large, and its kind is far behind what a frame or another struct has.
const FAR: u64 = 0x1000;
/// From the distance to the parent's left edge to the space inside at the left.
const PADDING_FROM_LEFT: i64 = -0x30;

struct Waits;

fn find(_: &Ctx) -> Box<dyn Finish> {
    Box::new(Waits)
}

/// Needs what other areas have found.
impl Finish for Waits {
    fn callers_of(&self) -> Vec<u32> {
        Vec::new()
    }

    fn finish(self: Box<Self>, cx: &Ctx, _: &[(u32, u32)], out: &mut Picks) {
        let role = |name: &str| out.functions.get(name).copied().unwrap_or(Err(Missing)).and_then(|f| cx.code(f).ok_or(Missing));
        let left = role("format-bar.left").and_then(|left| div_left(cx, &left));
        let drawn = role("format-bar.draw").and_then(|draw| message_box(cx, &draw));
        if let Some(kind) = drawn.as_ref().ok().and_then(kind) {
            out.constants.insert(KIND.into(), kind);
        }
        out.functions.insert("panel.box", drawn.map(|c| c.begin));
        out.functions.insert("panel.div_left", left);
    }
}

/// The real drawing, behind the one that is in the vtable. That one takes the
/// same, and passes on two on the stack.
fn message_box(cx: &Ctx, draw: &Code) -> Pick<Code> {
    let [call] = draw.calls()[..] else { return Err(Missing) };
    let code = cx.code(call.target).ok_or(Missing)?;
    let on_stack = |s: &super::super::code::Store| s.base == Register::RSP && s.offset >= 0x20;
    let passed: BTreeSet<i64> = draw.args(call.index).iter().filter_map(store).filter(on_stack).map(|s| s.offset).collect();
    let fits = takes(cx, draw, BOX_PARAMS) && passed == [0x20, 0x28].into() && stack_params(&code) == Some([0x28, 0x30].into());
    if fits && code.has_movable_start() { Ok(code) } else { Err(Missing) }
}

/// The parameters on the stack that a function with a large frame uses, by
/// their offset from `rsp` at entry: `push` some, `mov eax,size`, a call,
/// `sub rsp,rax`, `lea rbp,[rsp+n]`. `signature` cannot follow such a frame.
pub(super) fn stack_params(code: &Code) -> Option<BTreeSet<i64>> {
    let pushes = code.ins.iter().take_while(|i| i.mnemonic() == Mnemonic::Push).count();
    let [size, probe, sub, frame] = code.ins.get(pushes..pushes + 4)? else { return None };
    let fits = (size.mnemonic(), size.op0_register()) == (Mnemonic::Mov, Register::EAX)
        && probe.is_call_near()
        && (sub.mnemonic(), sub.op0_register(), sub.op1_register()) == (Mnemonic::Sub, Register::RSP, Register::RAX)
        && (frame.mnemonic(), frame.op0_register(), frame.memory_base()) == (Mnemonic::Lea, Register::RBP, Register::RSP);
    let entry = size.try_immediate(1).ok()? as i64 + 8 * pushes as i64 - frame.memory_displacement64() as i64;
    // Below are the return address and the home of the registers.
    let used = code.ins.iter().filter(|i| i.memory_base() == Register::RBP).map(|i| i.memory_displacement64() as i64 - entry);
    fits.then(|| used.filter(|&at| at >= 0x28).collect())
}

/// The only far byte that the box reads more than once.
fn kind(code: &Code) -> Option<u32> {
    let mut reads = BTreeMap::<u64, usize>::new();
    let far = |i: &&Instruction| {
        i.code() == Form::Movzx_r32_rm8 && i.op1_kind() == OpKind::Memory && i.memory_index() == Register::None
            && !matches!(i.memory_base(), Register::RBP | Register::RSP | Register::RIP) && (FAR..1 << 31).contains(&i.memory_displacement64())
    };
    for i in code.ins.iter().filter(far) {
        *reads.entry(i.memory_displacement64()).or_default() += 1;
    }
    let often: Vec<u64> = reads.into_iter().filter(|r| r.1 > 1).map(|r| r.0).collect();
    match often[..] {
        [at] => u32::try_from(at).ok(),
        _ => None,
    }
}

/// The same code as `left`, but for the field: `(out, element, pixels) -> out`.
/// Discord has it more than once, and any will do.
fn div_left(cx: &Ctx, left: &Code) -> Pick {
    let [field] = left.object_stores()[..] else { return Err(Missing) };
    let at = field.offset + PADDING_FROM_LEFT;
    let displacement = u32::try_from(at).map_err(|_| Missing)?;
    // mov [rax+at],rcx
    let users: BTreeSet<u32> = functions_with(cx, &[&[0x48, 0x89, 0x88][..], &displacement.to_le_bytes()].concat()).into_iter().collect();
    let shape = |code: &Code, field: i64| -> Vec<_> {
        let operands = |i: &Instruction| {
            let place = match i.memory_displacement64() as i64 {
                at if at == field && i.mnemonic() == Mnemonic::Mov => 0,
                at => at,
            };
            (i.code(), i.op0_register(), i.op1_register(), i.memory_base(), place, i.try_immediate(1).ok(), i.is_call_near().then(|| i.near_branch64()))
        };
        code.ins.iter().map(operands).collect()
    };
    let same = users.into_iter().filter(|&f| cx.code(f).is_some_and(|c| c.object_stores().len() == 1 && shape(&c, at) == shape(left, field.offset)));
    only(same.take(1))
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, with32, Image, Op};
    use super::*;
    use crate::report::Status::Missing;
    use Op::Call;

    const RET: &[u8] = &[0xC3];
    /// Saves registers, so that a call is right behind what a hook moves.
    const SAVES: &[u8] = &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0xB8, 0x68, 0x2D, 0, 0];
    const FRAME: &[u8] = &[0x48, 0x29, 0xC4, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0, 0, 0]; // sub rsp,rax; lea rbp,[rsp+80h]
    const SIXTH: &[u8] = &[0x4C, 0x8B, 0xBD, 0x58, 0x2D, 0, 0]; // mov r15,[rbp+2D58h]
    const FIFTH: &[u8] = &[0x48, 0x8B, 0xBD, 0x50, 0x2D, 0, 0]; // mov rdi,[rbp+2D50h]
    /// Keeps the four registers, and passes on the fifth and the sixth.
    const PASSES: &[u8] = &[
        0x48, 0x83, 0xEC, 0x78, // sub rsp,78h
        0x48, 0x89, 0xC8, 0x48, 0x89, 0xD0, 0x4C, 0x89, 0xC0, 0x4C, 0x89, 0xC8, // mov rax,rcx; rax,rdx; rax,r8; rax,r9
        0x48, 0x8B, 0x84, 0x24, 0xA0, 0, 0, 0, 0x48, 0x89, 0x44, 0x24, 0x20, // mov rax,[rsp+0A0h]; mov [rsp+20h],rax
        0x48, 0x8B, 0x84, 0x24, 0xA8, 0, 0, 0, 0x48, 0x89, 0x44, 0x24, 0x28, // mov rax,[rsp+0A8h]; mov [rsp+28h],rax
    ];
    const DONE: &[u8] = &[0x48, 0x83, 0xC4, 0x78, 0xC3]; // add rsp,78h; ret

    /// movzx esi,byte [rdx+at]
    fn byte_at(at: u32) -> Op {
        with32(&[0x0F, 0xB6, 0xB2], at, &[])
    }

    fn setter(at: u32) -> Vec<Op> {
        vec![b(&[0x48, 0x89, 0xD1]), Call("style"), b(&[0x48, 0xC1, 0xE1, 0x20]), with32(&[0x48, 0x89, 0x88], at, &[]), Call("move"), b(RET)]
    }

    fn image() -> Image {
        let mut i = Image::default();
        i.func("probe", vec![b(RET)]);
        i.func("style", vec![b(RET)]);
        i.func("other_style", vec![b(RET)]);
        i.func("move", vec![b(RET)]);
        i.func("box", vec![b(SAVES), Call("probe"), b(FRAME), b(SIXTH), b(FIFTH), byte_at(0x2772), byte_at(0x2288), byte_at(0x2772), byte_at(0x40), byte_at(0x40), b(RET)]);
        i.func("draw", vec![b(PASSES), Call("box"), b(DONE)]);
        i.func("left", setter(0x1E0));
        i.func("bottom_space", setter(0x1A8));
        i.func("other", setter(0x1B0));
        i.func("space", setter(0x1B0));
        i.func("space2", setter(0x1B0));
        i.retarget("other", 0, "other_style");
        i
    }

    #[test]
    fn finds_the_box_and_the_kind_of_its_pane() {
        let ask = |change: fn(&mut Image)| {
            let mut i = image();
            change(&mut i);
            i.ask(|cx, at| {
                let found = message_box(cx, &cx.code(at["draw"]).unwrap());
                let kind = found.as_ref().ok().and_then(kind);
                (found.map(|c| c.begin == at["box"]), kind)
            })
        };
        assert_eq!(ask(|_| {}), (Ok(true), Some(0x2772)));
        assert_eq!(ask(|i| i.ops("box").insert(6, byte_at(0x2288))), (Ok(true), None), "two that could be it");
        assert_eq!(ask(|i| i.replace("box", byte_at(0x2288), b(&[0x90]))), (Ok(true), Some(0x2772)));
        assert_eq!(ask(|i| i.ops("draw").insert(1, Call("move"))), (Err(Missing), None), "more than the box");
        assert_eq!(ask(|i| i.replace("box", b(SIXTH), b(&[0x90]))), (Err(Missing), None), "no sixth");
        assert_eq!(ask(|i| i.ops("box").insert(3, b(&[0x48, 0x8B, 0xBD, 0x60, 0x2D, 0, 0]))), (Err(Missing), None), "a seventh");
        assert_eq!(ask(|i| i.replace("draw", b(PASSES), b(&PASSES[..PASSES.len() - 5]))), (Err(Missing), None), "one is not passed on");
        assert_eq!(ask(|i| i.replace("box", b(FRAME), b(&FRAME[..3]))), (Err(Missing), None), "another frame");
        assert_eq!(ask(|i| i.ops("box").insert(0, Call("probe"))), (Err(Missing), None), "a call where the jump goes");
    }

    #[test]
    fn finds_the_setter_that_is_like_the_other() {
        let ask = |change: fn(&mut Image)| {
            let mut i = image();
            change(&mut i);
            i.ask(|cx, at| div_left(cx, &cx.code(at["left"]).unwrap()).map(|f| f == at["space"] || f == at["space2"]))
        };
        assert_eq!(ask(|_| {}), Ok(true));
        let gone = |i: &mut Image| ["space", "space2"].iter().for_each(|n| i.retarget(n, 0, "other_style"));
        assert_eq!(ask(gone), Err(Missing));
    }
}
