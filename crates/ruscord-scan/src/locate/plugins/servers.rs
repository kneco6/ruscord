//! The list of servers at the left, for CollapsibleUI.

use iced_x86::Register;

use super::super::code::sets;
use super::super::{Ctx, Pick, Picks};
use super::{only_call, only_using, place, takes_a_jump, Area, Find, Finish};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

const SCROLL: &str = "rail-scroll";
const JUMP: &str = "rail-jump-section";
/// Bytes of the box it draws.
const DIV_SIZE: u64 = 0x88;

pub(super) const AREA: Area =
    Area { roles: &["lists.servers"], strings: &[SCROLL, JUMP], icons: &[], find: Find::Callers(find) };

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected =
    Expected { functions: &[("lists.servers", 0x268E7E4)], leaves: &[], constants: &[], hooked: &["lists.servers"] };

struct Servers(Pick);

fn find(cx: &Ctx) -> Box<dyn Finish> {
    let draw = only_using(cx, &[SCROLL, JUMP]);
    Box::new(Servers(draw.and_then(|c| if takes_a_jump(&c) { Ok(c.begin) } else { Err(Status::Missing) })))
}

impl Finish for Servers {
    fn callers_of(&self) -> Vec<u32> {
        self.0.into_iter().collect()
    }

    /// Out, the list, the window and the list's context. The caller moves the
    /// box on, which shows its size.
    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        let found = self.0.and_then(|draw| {
            let (code, call) = only_call(cx, sites, draw, 4)?;
            let drawn = place(code.args(call.index), Register::RCX);
            let moved = code.calls().iter().filter(|c| c.index > call.index).any(|c| {
                let args = code.args(c.index);
                sets(args, Register::R8, DIV_SIZE) && drawn.is_some() && place(args, Register::RDX) == drawn
            });
            if moved { Ok(draw) } else { Err(Status::Missing) }
        });
        out.functions.insert("lists.servers", found);
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, Image, Op, Reg, Run};
    use super::super::title_bar::tests::{r8d, rcx, rdx};
    use super::*;
    use crate::report::Status::{Ambiguous, Missing};
    use Op::{Call, Lea};

    /// Pushes, and mov r14,r9; mov rbx,r8; mov rdi,rdx; mov rsi,rcx.
    const ENTER: &[u8] = &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x28, 0x4D, 0x89, 0xCE, 0x4C, 0x89, 0xC3, 0x48, 0x89, 0xD7, 0x48, 0x89, 0xCE];
    /// mov rdx,r12; mov r8,rbx; mov r9,rdi
    const THREE: &[u8] = &[0x4C, 0x89, 0xE2, 0x49, 0x89, 0xD8, 0x49, 0x89, 0xF9];
    const LEAVE: &[u8] = &[0x48, 0x83, 0xC4, 0x28, 0x5B, 0x5F, 0x5E, 0x41, 0x5E, 0xC3];

    fn image() -> Image {
        let mut i = Image::default();
        let [scroll, jump] = [SCROLL, JUMP].map(|s| i.string(s));
        i.func("other", vec![b(&[0xC3])]);
        i.func("draw", vec![b(ENTER), Call("other"), Lea(Reg::Rcx, scroll), Lea(Reg::Rcx, jump), b(LEAVE)]);
        i.func("caller", vec![b(THREE), rcx(0x20), Call("draw"), rcx(0x30), Call("other"), rdx(0x20), r8d(0x88), Call("other"), b(&[0xC3])]);
        i
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    #[test]
    fn finds_the_list() {
        run(|_| {}).assert_at("lists.servers", "draw");
    }

    #[test]
    fn anything_else_is_missing() {
        let cases: [(&str, fn(&mut Image)); 5] = [
            ("three parameters", |i| i.replace("caller", b(THREE), b(&THREE[..6]))),
            ("a call where the jump goes", |i| i.ops("draw").insert(0, Call("other"))),
            ("another size", |i| i.replace("caller", r8d(0x88), r8d(0x90))),
            ("something else is moved", |i| i.replace("caller", rdx(0x20), rdx(0x30))),
            ("nobody calls it", |i| i.retarget("caller", 0, "other")),
        ];
        for (what, change) in cases {
            assert_eq!(run(change).status("lists.servers"), Missing, "{what}");
        }
        let two = run(|i| {
            let code = i.ops("caller").clone();
            i.func("caller2", code);
        });
        assert_eq!(two.status("lists.servers"), Ambiguous);
    }
}
