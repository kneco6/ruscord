//! The function that draws the messages of a channel, for JumpToTop: with it
//! Discord shows which view has which channel.

use iced_x86::{Mnemonic, OpKind, Register};

use super::super::code::{copies, Code};
use super::super::{only, Ctx, Pick, Picks};
use super::{only_call, takes_a_jump, Area, Find, Finish};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;

const PANE: &str = "chat-pane";
const HEADING: &str = "chat-heading";
const MESSAGES: &str = "discord_desktop_chat::chat::pane_parts::MessagesView";

pub(super) const AREA: Area =
    Area { roles: &["navigation.pane"], strings: &[PANE, HEADING, MESSAGES], icons: &[], find: Find::Callers(find) };

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected =
    Expected { functions: &[("navigation.pane", 0x6067BD6)], leaves: &[], constants: &[], hooked: &["navigation.pane"] };

struct Pane(Pick);

fn find(cx: &Ctx) -> Box<dyn Finish> {
    let others: Vec<Vec<u32>> = [HEADING, MESSAGES].iter().map(|t| cx.functions_using(t).iter().map(|c| c.begin).collect()).collect();
    let users = cx.functions_using(PANE).into_iter().filter(|c| others.iter().all(|o| o.contains(&c.begin)));
    Box::new(Pane(only(users.filter(|c| takes_a_jump(c) && reads_channel(c)).map(|c| c.begin))))
}

impl Finish for Pane {
    fn callers_of(&self) -> Vec<u32> {
        self.0.into_iter().collect()
    }

    /// Out, the pane, the window and the pane's context.
    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        out.functions.insert("navigation.pane", self.0.and_then(|draw| only_call(cx, sites, draw, 4).map(|_| draw)));
    }
}

/// Whether it reads, one after the other, the two words the pane starts with:
/// whether there is a channel, and which.
fn reads_channel(code: &Code) -> bool {
    let load = |i: &iced_x86::Instruction, at: u64| {
        let plain = i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.op1_kind() == OpKind::Memory;
        (plain && i.memory_displacement64() == at && i.memory_index() == Register::None).then(|| i.memory_base())
    };
    let pairs = code.ins.windows(2).enumerate().filter_map(|(n, w)| Some((n, load(&w[0], 0)?, load(&w[1], 8)?)));
    let mut same = pairs.filter(|(_, a, b)| a == b);
    same.any(|(n, base, _)| copies(&code.ins[..n], base, Register::RDX))
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, Image, Op, Reg, Run};
    use super::*;
    use crate::report::Status::{Ambiguous, Missing};
    use Op::{Call, Lea};

    /// Pushes, and mov r14,r9; mov rbx,r8; mov rdi,rdx; mov rsi,rcx.
    const ENTER: &[u8] = &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x28, 0x4D, 0x89, 0xCE, 0x4C, 0x89, 0xC3, 0x48, 0x89, 0xD7, 0x48, 0x89, 0xCE];
    const LOADS: &[u8] = &[0x48, 0x8B, 0x0F, 0x48, 0x8B, 0x57, 8]; // mov rcx,[rdi]; mov rdx,[rdi+8]
    /// mov rcx,rax; mov rdx,r12; mov r8,rbx; mov r9,rdi
    const FOUR: &[u8] = &[0x48, 0x89, 0xC1, 0x4C, 0x89, 0xE2, 0x49, 0x89, 0xD8, 0x49, 0x89, 0xF9];
    const LEAVE: &[u8] = &[0x48, 0x83, 0xC4, 0x28, 0x5B, 0x5F, 0x5E, 0x41, 0x5E, 0xC3];

    fn image() -> Image {
        let mut i = Image::default();
        let [pane, heading, messages] = [PANE, HEADING, MESSAGES].map(|s| i.string(s));
        i.func("other", vec![b(&[0xC3])]);
        i.func("pane", vec![b(ENTER), b(LOADS), Call("other"), Lea(Reg::R8, pane), Lea(Reg::Rdx, heading), Lea(Reg::Rax, messages), b(LEAVE)]);
        i.func("focus", vec![b(ENTER), b(LOADS), Lea(Reg::R8, pane), b(LEAVE)]);
        i.func("caller", vec![b(FOUR), Call("pane"), b(&[0xC3])]);
        i
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    #[test]
    fn finds_the_one_that_draws_the_pane() {
        run(|_| {}).assert_at("navigation.pane", "pane");
    }

    #[test]
    fn anything_else_is_missing() {
        let cases: [(&str, fn(&mut Image)); 6] = [
            ("three parameters", |i| i.replace("caller", b(FOUR), b(&FOUR[..9]))),
            ("nobody calls it", |i| i.retarget("caller", 0, "other")),
            ("a call where the jump goes", |i| i.ops("pane").insert(0, Call("other"))),
            ("no channel", |i| i.replace("pane", b(LOADS), b(&[0x48, 0x8B, 0x0F, 0x48, 0x8B, 0x57, 0x10]))),
            ("of another parameter", |i| i.replace("pane", b(LOADS), b(&[0x48, 0x8B, 0x0E, 0x48, 0x8B, 0x56, 8]))),
            ("no heading", |i| i.ops("pane").retain(|o| !matches!(o, Lea(Reg::Rdx, _)))),
        ];
        for (what, change) in cases {
            assert_eq!(run(change).status("navigation.pane"), Missing, "{what}");
        }
        let two = run(|i| {
            let code = i.ops("pane").clone();
            i.func("pane2", code);
        });
        assert_eq!(two.status("navigation.pane"), Ambiguous);
    }
}
