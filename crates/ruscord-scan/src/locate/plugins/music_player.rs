//! For MusicControls: where the panel at the bottom left is drawn, and where it
//! puts its parts together, those above the name and the buttons.

use std::collections::BTreeSet;

use iced_x86::{Mnemonic, OpKind, Register};

use super::super::code::Code;
use super::super::{only, Ctx, Pick, Picks};
use super::user_panel_box::stack_params;
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use super::{theme_color, Area, Find, Finish};
use crate::report::Status::Missing;

/// Only what draws the contents of the panel has this.
const HOST: &str = "user-panels-host";
/// The colour of an icon below the pointer, and what it is called here.
const HOVER: (&str, &str) = ("interactive-icon-hover", "theme.interactive_icon_hover");

pub(super) const AREA: Area = Area {
    roles: &["player.draw", "player.parts"],
    strings: &[HOST, HOVER.0],
    icons: &[],
    find: Find::Callers(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[("player.draw", 0x8D9B544), ("player.parts", 0x8D85FB2)],
    leaves: &[],
    constants: &[(HOVER.1, 0x6A4)],
    hooked: &["player.draw", "player.parts"],
};

/// Bytes of one part of the panel.
const PART: u64 = 0x168;

struct Panel {
    host: Pick,
}

fn find(cx: &Ctx) -> Box<dyn Finish> {
    Box::new(Panel { host: only(cx.functions_using(HOST)).map(|c| c.begin) })
}

impl Finish for Panel {
    fn callers_of(&self) -> Vec<u32> {
        self.host.iter().copied().collect()
    }

    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        if let Some(color) = theme_color(cx, out, HOVER.0) {
            out.constants.insert(HOVER.1.into(), color);
        }
        let draw = self.host.and_then(|host| {
            let (code, _) = cx.only_caller(sites, host).ok_or(Missing)?;
            if draws(&code) { Ok(code.begin) } else { Err(Missing) }
        });
        out.functions.insert("player.draw", draw);
        out.functions.insert("player.parts", self.host.and_then(|host| parts(cx, host)));
    }
}

/// Draws the panel: out, the view, the window, the context. It has a large
/// frame, and keeps all four before it calls anything but the check for that.
fn draws(code: &Code) -> bool {
    let Some(second) = code.calls().get(1).map(|c| c.index) else { return false };
    let start = &code.ins[..second];
    let keeps = |reg: Register| start.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Register && i.op1_register() == reg);
    [Register::RCX, Register::RDX, Register::R8, Register::R9].into_iter().all(keeps)
        && stack_params(code) == Some(BTreeSet::new())
        && code.has_movable_start()
}

/// Makes a list of the parts that are there: out, the parts behind three
/// words, which say that there are any, which is the first, and how many. A
/// part's first word is -1 if it is not there, and -2 behind the last one.
///
/// A hook moves its check for the large frame too. That one cannot unwind.
fn parts(cx: &Ctx, host: u32) -> Pick {
    let targets: BTreeSet<u32> = cx.code(host).ok_or(Missing)?.calls().iter().map(|c| c.target).collect();
    let fits = |code: &Code| {
        let any = code.ins.iter().take(16).any(|i| {
            i.mnemonic() == Mnemonic::Cmp && i.op0_kind() == OpKind::Memory && (i.memory_base(), i.memory_displacement64()) == (Register::RDX, 0) && i.try_immediate(1).ok() == Some(1)
        });
        let step = code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Imul && i.op_count() == 3 && i.try_immediate(2).ok() == Some(PART));
        let first = code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Lea && i.memory_index() != Register::None && i.memory_displacement64() == 0)
            && code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Add && i.try_immediate(1).ok() == Some(0x20));
        let is = |value: i64| code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Cmp && i.op0_kind() == OpKind::Register && i.try_immediate(1).ok() == Some(value as u64));
        any && step && first && is(-1) && is(-2) && stack_params(code) == Some(BTreeSet::new())
    };
    only(targets.into_iter().filter_map(|t| cx.code(t)).filter(fits)).map(|c| c.begin)
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::*;
    use crate::report::Status::{self, Ambiguous};
    use Op::{Call, Lea};

    const RET: &[u8] = &[0xC3];
    /// push rbp, r15, r14, r13, r12, rsi, rdi, rbx; mov eax,2D68h
    const LARGE: &[u8] = &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0xB8, 0x68, 0x2D, 0, 0];
    const FRAME: &[u8] = &[0x48, 0x29, 0xC4, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0, 0, 0]; // sub rsp,rax; lea rbp,[rsp+80h]
    /// mov rdi,rcx; mov rbx,rdx; mov r12,r9
    const KEEPS: &[u8] = &[0x48, 0x89, 0xCF, 0x48, 0x89, 0xD3, 0x4D, 0x89, 0xCC];
    const KEEPS_R8: &[u8] = &[0x4D, 0x89, 0xC5]; // mov r13,r8
    const ANY: &[u8] = &[0x83, 0x3A, 1]; // cmp dword ptr [rdx],1
    const STEP: &[u8] = &[0x49, 0x69, 0xC8]; // imul rcx,r8,n
    const FIRST: &[u8] = &[0x4A, 0x8D, 0x14, 0x09, 0x48, 0x83, 0xC2, 0x20]; // lea rdx,[rcx+r9]; add rdx,20h
    const ENDS: &[u8] = &[0x48, 0x83, 0xFB, 0xFF, 0x48, 0x83, 0xFB, 0xFE]; // cmp rbx,-1; cmp rbx,-2

    fn image() -> Image {
        let mut i = Image::default();
        let host = i.string(HOST);
        for name in ["probe", "other"] {
            i.func(name, vec![b(RET)]);
        }
        i.func("draw", vec![b(LARGE), Call("probe"), b(FRAME), b(KEEPS), b(KEEPS_R8), Call("contents"), b(RET)]);
        i.func("contents", vec![Lea(Reg::Rdx, host), Call("other"), Call("collects"), b(RET)]);
        i.func("collects", vec![b(LARGE), Call("probe"), b(FRAME), b(ANY), with32(STEP, 0x168, &[]), b(FIRST), b(ENDS), b(RET)]);
        i
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    const AT: [(&str, &str); 2] = [
        ("player.draw", "draw"),
        ("player.parts", "collects"),
    ];

    #[test]
    fn finds_the_panel_and_its_parts() {
        let r = run(|_| {});
        for (role, name) in AT {
            r.assert_at(role, name);
        }
    }

    /// Only these roles are gone, and the others are found as before.
    fn only_gone(what: &str, gone: &[&str], change: impl Fn(&mut Image)) {
        let r = run(change);
        for (role, name) in AT {
            if gone.contains(&role) {
                assert_ne!(r.status(role), Status::Found, "{what}: {role}");
            } else {
                r.assert_at(role, name);
            }
        }
    }

    #[test]
    fn a_panel_that_is_put_together_in_another_way_is_left_alone() {
        only_gone("a window is not kept", &["player.draw"], |i| i.replace("draw", b(KEEPS_R8), b(&[0x90])));
        only_gone("two draw the contents", &["player.draw"], |i| i.func("draw2", vec![Call("contents"), b(RET)]));
        for (what, old, new) in [
            ("another size of a part", with32(STEP, 0x168, &[]), with32(STEP, 0x170, &[])),
            ("no word before the parts", b(ANY), b(&[0x90])),
            ("no mark for a part that is not there", b(ENDS), b(&ENDS[4..])),
            ("they start elsewhere", b(FIRST), b(&[0x4A, 0x8D, 0x14, 0x09, 0x48, 0x83, 0xC2, 0x28])),
        ] {
            only_gone(what, &["player.parts"], |i| i.replace("collects", old.clone(), new.clone()));
        }
        let r = run(|i| {
            let again = i.ops("collects").clone();
            i.func("collects2", again);
            i.retarget("contents", 0, "collects2");
        });
        assert_eq!(r.status("player.parts"), Ambiguous);
    }
}
