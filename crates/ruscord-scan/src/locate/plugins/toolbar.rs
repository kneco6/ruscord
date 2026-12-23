//! The buttons at the right of a channel's header: the function that makes
//! them, the first of those it always calls, which is where Ruscord adds its
//! own, and how Discord builds one.

use iced_x86::Register;

use super::super::code::{lea_target, Call, Code};
use super::super::signature::takes;
use super::super::{only, Ctx, Pick, Picks};
use super::title_bar::{on_click, stack_params};
use super::{fill, only_call, only_using, place, Area, Find, Finish};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

const TOOLBAR: &str = "tb-toolbar";
const INVITE: &str = "gdm-invite-button-bounds";
/// The button that opens an activity in its own window.
const POP_OUT: &str = "tb-app-sound";
const CLICKABLE: &str = "leyline::hosted::clickable::Clickable";

const ROLES: [&str; 4] = ["navigation.toolbar", "navigation.toolbar_first", "navigation.toolbar_button", "navigation.toolbar_element"];
const ON_CLICK: &str = "navigation.toolbar_click";

pub(super) const AREA: Area = Area {
    roles: &ROLES,
    strings: &[TOOLBAR, INVITE, POP_OUT, CLICKABLE],
    icons: &["ArrowLargeUp", "ChannelList", "Server"],
    find: Find::Callers(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("navigation.toolbar", 0x89FB5F5),
        ("navigation.toolbar_first", 0x891DEE7),
        ("navigation.toolbar_button", 0x9684681),
        ("navigation.toolbar_element", 0xB060660),
    ],
    leaves: &[],
    constants: &[("navigation.toolbar_click", 0x6B0), ("icon.ArrowLargeUp", 0x1D), ("icon.ChannelList", 0x56), ("icon.Server", 0x228)],
    hooked: &["navigation.toolbar", "navigation.toolbar_first"],
};

/// Bytes of a button and of a box. Ruscord has room for exactly these.
const BUTTON_SIZE: u64 = 0x6F8;
const DIV_SIZE: u64 = 0x88;
/// How many steps make the row before the first button may go in.
const STEPS: usize = 8;

struct Toolbar(Pick<Code>);

fn find(cx: &Ctx) -> Box<dyn Finish> {
    Box::new(Toolbar(only_using(cx, &[TOOLBAR, INVITE])))
}

impl Finish for Toolbar {
    fn callers_of(&self) -> Vec<u32> {
        self.0.iter().map(|c| c.begin).collect()
    }

    /// Runs after the title bar's area: the row must be made of its boxes.
    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        let role = |name: &str| out.functions.get(name).and_then(|f| f.ok());
        let boxes = [role("read-state.div"), role("read-state.div_flex"), role("read-state.div_center")];
        // Out, the workspace, whether there is a channel and which, the menu's
        // state, the window and the workspace's context.
        let found = self.0.and_then(|code| {
            only_call(cx, sites, code.begin, 7)?;
            parts(cx, &code, boxes).ok_or(Status::Missing)
        });
        if let Ok((_, at)) = found {
            out.constants.insert(ON_CLICK.into(), at);
        }
        fill(out, &ROLES, found.map(|(roles, _)| roles));
    }
}

fn parts(cx: &Ctx, toolbar: &Code, boxes: [Option<u32>; 3]) -> Option<([u32; 4], u32)> {
    let [Some(div), Some(flex), Some(center)] = boxes else { return None };
    let names = cx.refs.strings(POP_OUT);
    let is_first = |c: &Call| cx.code(c.target).filter(|f| f.ins.iter().filter_map(lea_target).any(|t| names.contains(&t)));
    let calls = toolbar.calls();
    let (at, first) = only(calls.iter().enumerate().filter_map(|(n, c)| Some((n, is_first(c)?)))).ok()?;

    let steps = made_by(toolbar, &calls, at);
    let row_ok = steps.last() == Some(&div) && [flex, center].iter().all(|b| steps.contains(b));
    let moves = first.calls().iter().any(|c| super::super::code::sets(first.args(c.index), Register::R8, DIV_SIZE));
    let hooks_ok = toolbar.has_movable_prologue() && first.has_movable_prologue() && takes(cx, &first, 3);
    let (button, element, click) = button(cx, &first)?;
    (row_ok && moves && hooks_ok).then_some(([toolbar.begin, first.begin, button, element], click))
}

/// The functions that made the box which the call number `at` gets, the last
/// one first: each gets in rdx what the one before put out through rcx.
fn made_by(code: &Code, calls: &[Call], at: usize) -> Vec<u32> {
    let (mut at, mut steps) = (at, Vec::new());
    while steps.len() < STEPS {
        let Some(from) = place(code.args(calls[at].index), Register::RDX) else { break };
        let Some(prev) = calls[..at].iter().rposition(|c| place(code.args(c.index), Register::RCX) == Some(from)) else { break };
        steps.push(calls[prev].target);
        at = prev;
    }
    steps
}

/// What makes a button and what makes it an element, and where its click goes.
fn button(cx: &Ctx, code: &Code) -> Option<(u32, u32, u32)> {
    let calls = code.calls();
    let build = only(calls.iter().filter(|c| cx.passes_str(code.args(c.index), Register::RDX, Register::R8, POP_OUT))).ok()?;
    let build_ok = stack_params(&cx.code(build.target)?)? == [0x28, 0x30, 0x38, 0x40].into();

    let names = cx.refs.strings(CLICKABLE);
    let clickable = |c: &Call| cx.code(c.target).is_some_and(|f| f.ins.iter().filter_map(lea_target).any(|t| names.contains(&t)));
    let element = only((0..calls.len()).filter(|&n| clickable(&calls[n]))).ok()?;
    let (click, element) = (calls.get(element.checked_sub(1)?)?, &calls[element]);
    let from = place(code.args(click.index), Register::RCX);
    let chained = from.is_some() && from == place(code.args(element.index), Register::RDX) && build.index < click.index;
    let element_ok = stack_params(&cx.code(element.target)?)?.is_empty();

    let at = on_click(cx, &cx.code(click.target)?, BUTTON_SIZE, None)?;
    (build_ok && chained && element_ok).then_some((build.target, element.target, at))
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::super::title_bar::tests::{image as title_bar, r8d, r9d, rcx, rdx};
    use super::*;
    use crate::report::Status::{Ambiguous, Missing};
    use Op::{Call, Lea};

    const NAMES: [&str; 4] = ["toolbar", "first", "tb_button", "tb_element"];
    const RET: &[u8] = &[0xC3];
    /// mov r8,rbx; mov r9,rdi; mov [rsp+30h],rax; mov [rsp+28h],rax;
    /// mov [rsp+20h],rax; mov rcx,rsi; mov rdx,rsi
    const SEVEN: &[u8] = &[
        0x49, 0x89, 0xD8, 0x49, 0x89, 0xF9, 0x48, 0x89, 0x44, 0x24, 0x30, 0x48, 0x89, 0x44, 0x24, 0x28, 0x48, 0x89, 0x44, 0x24, 0x20, 0x48,
        0x89, 0xF1, 0x48, 0x89, 0xF2,
    ];
    /// Eight pushes, sub rsp,978h and movs, as Discord's.
    const ENTER: &[u8] = &[
        0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0x78, 9, 0, 0, 0x90, 0x90, 0x90, 0x90,
        0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
    ];
    const LEAVE: &[u8] = &[0x48, 0x81, 0xC4, 0x78, 9, 0, 0, 0x5B, 0x5F, 0x5E, 0x41, 0x5C, 0x41, 0x5D, 0x41, 0x5E, 0x41, 0x5F, 0x5D, 0xC3];

    fn image() -> Image {
        let mut i = title_bar();
        let [toolbar, invite, pop_out, clickable] = [TOOLBAR, INVITE, POP_OUT, CLICKABLE].map(|s| i.string(s));
        i.func(
            "toolbar",
            vec![
                b(ENTER),
                rcx(0x10), Call("div"),
                rcx(0x20), rdx(0x10), Call("flex"),
                rcx(0x10), rdx(0x20), Call("center"),
                Call("global"), // the gap's size
                rcx(0x20), rdx(0x10), Call("wrap"),
                rcx(0x10), rdx(0x20), with32(&[0x4C, 0x8D, 0x85], 0x90, &[]), Call("first"),
                Lea(Reg::Rcx, toolbar), Lea(Reg::Rdx, invite), Call("none"),
                b(LEAVE),
            ],
        );
        i.func("header", vec![b(&[0x55]), b(SEVEN), Call("toolbar"), b(&[0x5D, 0xC3])]);
        i.func(
            "first",
            vec![
                b(ENTER),
                b(&[0x49, 0x8B, 0x00]), // mov rax,[r8]
                r8d(0x88), Call("memcpy"),
                Lea(Reg::Rdx, pop_out), r8d(12), rcx(0x30), r9d(7), Call("tb_button"),
                rcx(0x40), rdx(0x30), Call("tb_click"),
                rcx(0x30), rdx(0x40), Call("tb_element"),
                b(LEAVE),
            ],
        );
        // sub rsp,78h; rax,rcx,r10,r11=[rsp+0A0h..0B8h]; add rsp,78h; ret
        let loads = (0..4u32).flat_map(|n| [&[0x48, 0x8B, 0x84, 0x24][..], &(0xA0 + n * 8).to_le_bytes()].concat()).collect::<Vec<u8>>();
        i.func("tb_button", vec![b(&[0x48, 0x83, 0xEC, 0x78]), b(&loads), Call("large"), b(&[0x48, 0x83, 0xC4, 0x78, 0xC3])]);
        i.func("tb_element", vec![Lea(Reg::Rax, clickable), b(&[0x48, 0x8B, 0x02, 0x48, 0x89, 0xC8, 0xC3])]);
        let code = click(&mut i, 0x6B0, 0x30);
        i.func("tb_click", code);
        i
    }

    fn click(i: &mut Image, at: u32, size: u64) -> Vec<Op> {
        let vtable = i.words(&[0, size, 8, 0]);
        assert_eq!(i.vtable(&[(0, "clicked"), (8, "clicked")]), vtable + 0x20);
        vec![
            b(&[0x57, 0x48, 0x89, 0xD7, 0x49, 0x8B, 0x00]), // push rdi; rdi=rdx; rax=[r8]
            with32(&[0x48, 0x8B, 0x87], at, &[]),
            with32(&[0x48, 0x89, 0x87], at, &[]),
            Lea(Reg::Rax, vtable),
            with32(&[0x48, 0x89, 0x87], at + 8, &[]),
            r8d(0x6F8),
            Call("memcpy"),
            b(&[0x5F, 0xC3]),
        ]
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    fn nothing(what: &str, status: Status, change: impl Fn(&mut Image)) {
        let r = run(change);
        for role in ROLES {
            assert_eq!(r.status(role), status, "{what}: {role}");
        }
        assert!(!r.located.constants.contains_key(ON_CLICK), "{what}");
    }

    #[test]
    fn finds_the_toolbar_its_first_button_and_how_it_is_built() {
        let r = run(|_| {});
        for (role, name) in ROLES.iter().zip(NAMES) {
            r.assert_at(role, name);
        }
        assert_eq!(r.located.constants.get(ON_CLICK), Some(&0x6B0));
    }

    #[test]
    fn the_row_must_be_made_of_the_title_bars_boxes() {
        nothing("another box", Missing, |i| i.retarget("toolbar", 0, "wrap"));
        nothing("not a row", Missing, |i| i.retarget("toolbar", 1, "wrap"));
        nothing("not centred", Missing, |i| i.retarget("toolbar", 2, "wrap"));
        nothing("no title bar", Missing, |i| i.retarget("title_bar", 5, "wrap"));
        nothing("a box of another size", Missing, |i| i.replace("first", r8d(0x88), r8d(0x90)));
    }

    #[test]
    fn both_must_be_the_only_ones_and_take_a_hook() {
        nothing("two toolbars", Ambiguous, |i| {
            let code = i.ops("toolbar").clone();
            i.func("toolbar2", code);
        });
        for name in ["toolbar", "first"] {
            nothing("a call where the jump goes", Missing, |i| i.ops(name).insert(0, Call("global")));
        }
        nothing("two parameters", Missing, |i| i.replace("first", b(&[0x49, 0x8B, 0x00]), b(&[0x90])));
        nothing("six parameters", Missing, |i| {
            i.replace("header", b(SEVEN), b(&[&SEVEN[..6], &SEVEN[11..]].concat()));
        });
        nothing("nobody calls it", Missing, |i| i.retarget("header", 0, "none"));
    }

    #[test]
    fn the_button_must_be_the_known_one() {
        nothing("another builder", Missing, |i| i.retarget("first", 1, "none"));
        nothing("another element", Missing, |i| i.retarget("first", 3, "none"));
        nothing("click elsewhere", Missing, |i| i.replace("tb_click", r8d(0x6F8), r8d(0x700)));
        nothing("a click outside the button", Missing, |i| {
            let code = click(i, 0x6F0, 0x30);
            i.func("tb_click", code);
        });
        nothing("no return", Missing, |i| i.func("tb_button", vec![b(RET)]));
    }
}
