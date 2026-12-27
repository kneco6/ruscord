//! How an element tells where it is and where it is dragged to, for a slider
//! like Discord's own.

use std::collections::BTreeSet;

use iced_x86::{OpKind, Register};

use super::super::code::{lea_target, Code, Value};
use super::super::signature::takes;
use super::super::{only, Ctx, Pick, Picks};
use super::messages::is_box;
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use super::{Area, Find};
use crate::report::Status;

/// Only what builds a slider has both. There are several copies.
const LEVEL: &str = "bar-level";
const FOCUS: &str = "focus-ring";

/// `fn(place) -> event`, which keeps nothing, by its size and alignment.
const MAKER: (u64, u64) = (0, 1);
/// In its vtable: by value, by unique and by shared reference, all the same.
const CALLS: [u32; 3] = [0x18, 0x20, 0x28];
/// What a slider says: a byte for what happened, and up to four floats.
const EVENT: (u64, u64) = (0x14, 4);
/// Behind the counters of the `Rc`.
const HAPPENED: i64 = 0x10;

/// What happened, and how many bytes come with it: begin, move or end of a
/// drag with the pointer's position, and the element's bounds.
const DRAGGED: (u64, i64) = (0, 12);
const PLACED: (u64, i64) = (1, 16);

/// Whether the pointer is on the element, in the byte behind the number.
const HOVERED: u64 = 3;
const IS_ON: i64 = HAPPENED + 1;

const ROLES: &[&str] = &["slider.on_drag", "slider.on_bounds", "slider.on_hover"];

pub(super) const AREA: Area = Area { roles: ROLES, strings: &[LEVEL, FOCUS], icons: &[], find: Find::Now(find) };

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[("slider.on_drag", 0xAB98150), ("slider.on_bounds", 0xAB97F20), ("slider.on_hover", 0xAB98410)],
    leaves: &[],
    constants: &[("slider.event", 0x175623A0)],
    hooked: &[],
};

fn find(cx: &Ctx, out: &mut Picks) {
    let focus: BTreeSet<u32> = cx.functions_using(FOCUS).iter().map(|c| c.begin).collect();
    let builders = cx.functions_using(LEVEL).into_iter().filter(|c| focus.contains(&c.begin));
    let called: BTreeSet<u32> = builders.flat_map(|c| c.calls().into_iter().map(|c| c.target).collect::<Vec<_>>()).collect();
    let adder = |what| only(called.iter().filter_map(|&f| Some((f, event_of(cx, f, what)?))));
    let found = adder(DRAGGED).and_then(|drag| {
        let place = adder(PLACED)?;
        if drag.1 == place.1 { Ok((drag, place)) } else { Err(Status::Missing) }
    });
    let hover = found.and_then(|f| {
        let hover = only(called.iter().filter(|&&a| hover_event_of(cx, a).is_some()))?;
        if hover_event_of(cx, *hover) == Some(f.0 .1) { Ok(*hover) } else { Err(Status::Missing) }
    });
    let picks: [Pick; 3] = [found.map(|f| f.0 .0), found.map(|f| f.1 .0), hover];
    out.functions.extend(ROLES.iter().copied().zip(picks));
    out.constants.extend(found.ok().map(|f| ("slider.event".to_string(), f.0 .1)));
}

/// The vtable of the event that the listener added by `adder` makes, if that
/// is `what` happened.
fn event_of(cx: &Ctx, adder: u32, (what, size): (u64, i64)) -> Option<u32> {
    let make = maker(cx, adder, what)?;
    // It copies the whole place, and only that.
    let ends = make.ins.iter().filter(|i| i.memory_base() == Register::RDX && i.memory_index() == Register::None && lea_target(i).is_none());
    let copied = ends.map(|i| i.memory_displacement64() as i64 + i.memory_size().size() as i64).max();
    if copied != Some(size) {
        return None;
    }
    only(boxes(cx, &make, EVENT)).ok()
}

/// The same for a listener that is told whether the pointer is on the element.
fn hover_event_of(cx: &Ctx, adder: u32) -> Option<u32> {
    let make = maker(cx, adder, HOVERED)?;
    let tells = make.object_stores().iter().any(|s| (s.base, s.offset, s.size) == (Register::RAX, IS_ON, 1) && matches!(s.value, Value::Reg(_)));
    let given = make.ins.iter().any(|i| i.op1_kind() == OpKind::Register && i.op1_register().full_register() == Register::RDX);
    if tells && given { only(boxes(cx, &make, EVENT)).ok() } else { None }
}

fn boxes(cx: &Ctx, code: &Code, kind: (u64, u64)) -> BTreeSet<u32> {
    code.ins.iter().filter_map(lea_target).filter(|&t| is_box(cx, t, kind)).collect()
}

/// What makes the event of the listener that `adder` adds, if `what` happened.
fn maker(cx: &Ctx, adder: u32, what: u64) -> Option<Code> {
    let code = cx.code(adder).filter(|c| takes(cx, c, 1))?;
    let maker = only(boxes(cx, &code, MAKER)).ok()?;
    let made = CALLS.map(|at| cx.ptr_at(maker + at));
    let make = cx.code(made[0].filter(|_| made.iter().all(|m| *m == made[0]))?)?;
    let says = make.object_stores().iter().any(|s| s.base == Register::RAX && s.constant() == (HAPPENED, 1, Some(what)));
    says.then_some(make)
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, Image, Op, Reg, Run};
    use super::*;
    use crate::report::Status::{Ambiguous, Missing};
    use Op::{Call, Lea};

    /// sub rsp,28h; mov [rsp+20h],rcx
    const ENTER: &[u8] = &[0x48, 0x83, 0xEC, 0x28, 0x48, 0x89, 0x4C, 0x24, 0x20];
    /// mov ebx,edx; mov [rax+11h],bl
    const HOVER: &[u8] = &[0x89, 0xD3, 0x88, 0x58, 0x11];
    const LEAVE: &[u8] = &[0x48, 0x83, 0xC4, 0x28, 0xC3];
    /// mov eax,[rdx+8]; mov rax,[rdx]
    const TWELVE: &[u8] = &[0x8B, 0x42, 8, 0x48, 0x8B, 2];
    /// movups xmm0,[rdx]
    const SIXTEEN: &[u8] = &[0x0F, 0x10, 2];
    /// mov byte ptr [rax+10h],n
    const fn says(n: u8) -> [u8; 4] {
        [0xC6, 0x40, 0x10, n]
    }

    fn image() -> Image {
        let mut i = Image::default();
        let [level, focus] = [LEVEL, FOCUS].map(|s| i.string(s));
        let event = i.box_vtable(0x14, 4, &[]);
        i.func("other", vec![b(&[0xC3])]);
        for (add, make, n, copy) in [("drag", "dragged", 0, TWELVE), ("bounds", "placed", 1, SIXTEEN), ("hover", "hovered", 3, HOVER)] {
            i.func(make, vec![b(copy), b(&says(n)), Lea(Reg::Rdx, event), b(&[0xC3])]);
            let table = i.box_vtable(0, 1, &[(0x18, make), (0x20, make), (0x28, make)]);
            i.func(add, vec![b(ENTER), Lea(Reg::Rax, table), b(LEAVE)]);
        }
        let build = vec![Lea(Reg::Rdx, level), Call("other"), Lea(Reg::Rdx, focus), Call("hover"), Call("bounds"), Call("drag"), b(&[0xC3])];
        i.func("one", build.clone());
        i.func("two", build);
        i
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    #[test]
    fn finds_both_listeners_and_their_event() {
        let r = run(|_| {});
        r.assert_at("slider.on_drag", "drag");
        r.assert_at("slider.on_bounds", "bounds");
        r.assert_at("slider.on_hover", "hover");
        assert!(r.located.constants.contains_key("slider.event"));
    }

    #[test]
    fn one_alone_is_of_no_use() {
        let cases: [(&str, fn(&mut Image)); 6] = [
            ("another number", |i| i.replace("dragged", b(&says(0)), b(&says(2)))),
            ("a position of another size", |i| i.replace("dragged", b(TWELVE), b(SIXTEEN))),
            ("bounds of another size", |i| i.replace("placed", b(SIXTEEN), b(TWELVE))),
            ("nobody adds it", |i| {
                for f in ["one", "two"] {
                    i.retarget(f, 3, "other");
                }
            }),
            ("another event", |i| {
                let event = i.box_vtable(0x14, 4, &[]);
                i.ops("placed")[2] = Lea(Reg::Rdx, event);
            }),
            ("a larger event", |i| {
                let event = i.box_vtable(0x18, 4, &[]);
                i.ops("placed")[2] = Lea(Reg::Rdx, event);
            }),
        ];
        for (what, change) in cases {
            let r = run(change);
            assert_eq!(ROLES.iter().map(|role| r.status(role)).collect::<Vec<_>>(), [Missing; 3], "{what}");
            assert!(!r.located.constants.contains_key("slider.event"), "{what}");
        }
    }

    #[test]
    fn without_the_hover_the_rest_is_found() {
        let r = run(|i| i.replace("hovered", b(HOVER), b(&[0x90])));
        r.assert_at("slider.on_drag", "drag");
        assert_eq!(r.status("slider.on_hover"), Missing);
    }

    #[test]
    fn two_that_fit_are_not_guessed_between() {
        let r = run(|i| {
            let again = i.ops("drag").clone();
            i.func("drag2", again);
            i.retarget("two", 3, "drag2");
        });
        assert_eq!(r.status("slider.on_drag"), Ambiguous);
    }
}
