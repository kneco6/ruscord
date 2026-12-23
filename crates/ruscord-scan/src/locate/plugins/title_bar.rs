//! The place in Discord's title bar that it leaves empty, and how it builds
//! the buttons next to it.

use std::collections::BTreeSet;

use iced_x86::{FlowControl, Mnemonic, OpKind, Register};

use super::super::code::{last_write, lea_target, sets, store, Call, Code, Value};
use super::super::signature::{takes, Base, Flow};
use super::super::{only, Ctx, Picks};
use super::{fill, only_using, place, Area, Find};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

/// The box around the slot, in the function that draws the title bar.
const SLOT: &str = "wand_button";
const TITLE_BAR: &str = "app-title-project-icon";
const APP_ICON: &str = "app-title-app-icon";
/// The buttons for the friends list and the inbox.
const FRIENDS: &str = "title-bar:friends";
const FRIENDS_ID: &str = "friends-button";
const INBOX: &str = "title-bar:inbox";
const CLICKABLE: &str = "mana_gpui::components::clickable::Clickable";

const STRINGS: &[&str] = &[SLOT, TITLE_BAR, APP_ICON, FRIENDS, FRIENDS_ID, INBOX, CLICKABLE];

pub(super) const AREA: Area = Area {
    roles: &[
        "read-state.title_slot",
        "read-state.div",
        "read-state.div_flex",
        "read-state.div_center",
        "read-state.div_child",
        "read-state.div_element",
        "read-state.icon_button",
        "read-state.button_element",
        "read-state.session",
    ],
    strings: STRINGS,
    icons: &[],
    find: Find::Now(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("read-state.title_slot", 0x8AB9BA9),
        ("read-state.div", 0xCFD50A0),
        ("read-state.div_flex", 0xCFFD720),
        ("read-state.div_center", 0xB524A60),
        ("read-state.div_child", 0xDCBCD50),
        ("read-state.div_element", 0xCFFDC80),
        ("read-state.icon_button", 0xE04D771),
        ("read-state.button_element", 0xB4981D0),
        ("read-state.session", 0xA403F53),
    ],
    leaves: &["read-state.div_element"],
    constants: &[("read-state.on_click", 0x278)],
    hooked: &["read-state.title_slot"],
};

const ROW: [&str; 6] = [
    "read-state.title_slot",
    "read-state.div",
    "read-state.div_flex",
    "read-state.div_center",
    "read-state.div_child",
    "read-state.div_element",
];
const BUTTON: [&str; 3] = ["read-state.icon_button", "read-state.button_element", "read-state.session"];

/// Bytes of a button. Ruscord has room for exactly these.
const BUTTON_SIZE: u64 = 0x2D8;
/// Bytes of the closure Discord puts in, its vtable's size field.
const CLOSURE_SIZE: u64 = 0x20;
/// `FnOnce`, `FnMut` and `Fn` follow drop, size and align.
const VTABLE_CALL: u32 = 0x28;

fn find(cx: &Ctx, out: &mut Picks) {
    let found = only_using(cx, &[SLOT, TITLE_BAR]).and_then(|code| row(cx, &code).ok_or(Status::Missing));
    fill(out, &ROW, found);

    let buttons = only_using(cx, &[FRIENDS]).and_then(|f| Ok((f, only_using(cx, &[INBOX])?)));
    let found = buttons.and_then(|(friends, inbox)| button(cx, &friends, &inbox).ok_or(Status::Missing));
    if let Ok((_, at)) = found {
        out.constants.insert("read-state.on_click".into(), at);
    }
    fill(out, &BUTTON, found.map(|(roles, _)| roles));
}

/// The slot, and the calls that build a row, in the order of `ROW`. Discord
/// wraps what the slot gives it into two boxes, and that is what to look for:
/// div, flex, center, a, b; div, a, flex, b, child; id, child.
fn row(cx: &Ctx, code: &Code) -> Option<[u32; 6]> {
    let loads = |text: &str| {
        let at = cx.refs.strings(text);
        only((0..code.ins.len()).filter(|&i| lea_target(&code.ins[i]).is_some_and(|t| at.contains(&t)))).ok()
    };
    let calls = code.calls();
    let first_after = |index: usize| calls.iter().position(|c| c.index > index);

    let id = first_after(loads(SLOT)?)?;
    let around = calls.get(id.checked_sub(11)?..=id + 1)?;
    let [slot, div, flex, center, a, b, div2, a2, flex2, b2, child, _, child2] = around else { return None };
    let same = [(div, div2), (flex, flex2), (a, a2), (b, b2), (child, child2)].iter().all(|(x, y)| x.target == y.target);
    let straight = code.ins[slot.index..child2.index].iter().all(|i| i.flow_control() != FlowControl::IndirectCall);

    // What one gives back, the next one gets.
    let into = |next: &Call, prev: &Call| {
        let from = place(code.args(prev.index), Register::RCX);
        from.is_some() && from == place(code.args(next.index), Register::RDX)
    };
    let chained = into(flex, div) && into(center, flex) && into(flex2, a2) && into(child, b2) && into(child2, child);

    let box_ok = setter(cx, flex.target)
        .zip(setter(cx, center.target))
        .is_some_and(|(f, c)| (f.1, c) == (1, (f.0 + 2, 4)));
    let takes_n = |c: &Call, n| cx.code(c.target).is_some_and(|code| takes(cx, &code, n));
    let params_ok = takes_n(div, 1) && takes_n(flex, 2) && takes_n(center, 2) && takes_n(child, 3);

    // The app's icon goes into a box too, and that becomes an element.
    let icon = first_after(loads(APP_ICON)?)?;
    let [_, icon_child, element] = calls.get(icon..icon + 3)? else { return None };
    let element_ok = icon_child.target == child.target && into(element, icon_child) && takes_n(element, 2);

    let ok = same && straight && chained && box_ok && params_ok && element_ok && slot_ok(cx, code, slot);
    ok.then_some([slot.target, div.target, flex.target, center.target, child.target, element.target])
}

/// The one byte a setter changes in the style, and to what.
fn setter(cx: &Ctx, rva: u32) -> Option<(i64, u64)> {
    let stores = cx.code(rva)?.object_stores();
    let [(at, 1, Some(value))] = stores.iter().map(|s| s.constant()).collect::<Vec<_>>()[..] else { return None };
    Some((at, value))
}

/// Whether the slot can be hooked, and gives nothing if there is no renderer:
/// one indirect call or a 0 through the first parameter, which the title bar
/// then compares with 0.
fn slot_ok(cx: &Ctx, title_bar: &Code, call: &Call) -> bool {
    let out = place(title_bar.args(call.index), Register::RCX);
    let mut after = title_bar.ins[call.index + 1..].iter().filter(|i| i.mnemonic() != Mnemonic::Nop);
    let tested = after.next().is_some_and(|i| {
        i.mnemonic() == Mnemonic::Cmp
            && i.op0_kind() == OpKind::Memory
            && i.memory_size().size() == 8
            && i.try_immediate(1).ok() == Some(0)
            && Some((i.memory_base(), i.memory_displacement64())) == out
    }) && after.next().is_some_and(|i| i.mnemonic() == Mnemonic::Je);

    let Some(slot) = cx.code(call.target) else { return false };
    let renderers = slot.ins.iter().filter(|i| i.flow_control() == FlowControl::IndirectCall).count();
    let nothing = matches!(slot.object_stores()[..], [s] if s.constant() == (0, 8, Some(0)));
    tested && renderers == 1 && nothing && slot.has_movable_prologue() && takes(cx, &slot, 4)
}

/// The functions of `BUTTON`, and where in a button its click goes.
fn button(cx: &Ctx, friends: &Code, inbox: &Code) -> Option<([u32; 3], u32)> {
    let calls = friends.calls();
    let shared: BTreeSet<u32> = inbox.calls().iter().map(|c| c.target).collect();
    let both = |c: &&Call| shared.contains(&c.target);
    let icon = |code: &Code, c: &Call| {
        last_write(code.args(c.index), Register::R9)
            .is_some_and(|i| i.mnemonic() == Mnemonic::Mov && i.try_immediate(1).is_ok_and(|n| n != 0))
    };

    let builds = |c: &&Call| cx.passes_str(friends.args(c.index), Register::RDX, Register::R8, FRIENDS_ID) && icon(friends, c);
    let build = only(calls.iter().filter(both).filter(builds)).ok()?;
    let same_way = inbox.calls().iter().any(|c| c.target == build.target && icon(inbox, c));
    let build_ok = same_way && stack_params(&cx.code(build.target)?)? == (0..6).map(|n| 0x28 + n * 8).collect();

    let names = cx.refs.strings(CLICKABLE);
    let clickable = |c: &&Call| {
        cx.code(c.target).is_some_and(|f| f.ins.iter().filter_map(lea_target).any(|t| names.contains(&t)))
    };
    let element = calls.iter().position(|c| only(calls.iter().filter(both).filter(clickable)).is_ok_and(|e| e.index == c.index))?;
    let (click, element) = (calls.get(element.checked_sub(1)?)?, &calls[element]);
    let from = place(friends.args(click.index), Register::RCX);
    let chained = from.is_some() && from == place(friends.args(element.index), Register::RDX) && build.index < click.index;
    let click_code = cx.code(click.target)?;
    let params_ok = stack_params(&cx.code(element.target)?)?.is_empty() && stack_params(&click_code)?.is_empty();

    let at = on_click(cx, &click_code, BUTTON_SIZE, Some(CLOSURE_SIZE))?;
    let session = session(cx, calls.first()?.target)?;
    (build_ok && chained && params_ok).then_some(([build.target, element.target, session], at))
}

/// The stack parameters `code` reads, by their offset from rsp at entry. The
/// ones in registers go straight on to functions too large to follow; the
/// calls show those.
pub(super) fn stack_params(code: &Code) -> Option<BTreeSet<i64>> {
    Some(Flow::of(code)?.reads.iter().filter(|r| r.0 == Base::Stack).map(|r| r.1).collect())
}

/// Where the button keeps its click: a pointer and, behind it, the vtable of
/// a closure with one vtable's worth of plausible fields. `button` and
/// `closure`: their sizes; a closure of another button may have any small one.
pub(super) fn on_click(cx: &Ctx, code: &Code, button: u64, closure: Option<u64>) -> Option<u32> {
    let pointers: Vec<_> = code.ins.iter().enumerate().filter_map(|(i, ins)| Some((i, store(ins)?))).collect();
    let is_vtable = |i: usize, reg: Register| {
        let field = |at: u32, off| Some(u64::from_le_bytes(cx.bytes(at.checked_add(off)?, 8)?.try_into().ok()?));
        last_write(&code.ins[..i], reg).and_then(lea_target).is_some_and(|at| {
            let call = at.checked_add(VTABLE_CALL).and_then(|c| cx.ptr_at(c));
            let size_ok = field(at, 8).is_some_and(|size| closure.map_or(size < 0x100, |c| c == size));
            size_ok && field(at, 0x10) == Some(8) && call.is_some_and(|c| cx.code(c).is_some())
        })
    };
    let pairs = pointers.iter().filter_map(|(i, vtable)| {
        let Value::Reg(reg) = vtable.value else { return None };
        let at = vtable.offset - 8;
        let has_data = pointers.iter().any(|(_, s)| !s.on_stack() && (s.base, s.offset, s.size) == (vtable.base, at, 8));
        (!vtable.on_stack() && vtable.size == 8 && has_data && is_vtable(*i, reg)).then_some(at)
    });
    let at = u32::try_from(only(pairs).ok()?).ok()?;
    // The old closure is dropped first, so there is a place for just one.
    let loaded = code.ins.iter().any(|i| {
        i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Memory && i.memory_displacement64() == at as u64
    });
    let copied = code.calls().iter().any(|c| sets(code.args(c.index), Register::R8, button));
    (loaded && copied && at % 8 == 0 && at as u64 + 0x10 <= button).then_some(at)
}

/// The lookup that `of_view` starts with. It hands on the two halves of the
/// view's id and the app from its context, and checks the result for null.
fn session(cx: &Ctx, of_view: u32) -> Option<u32> {
    let code = cx.code(of_view)?;
    let first = *code.calls().first()?;
    let before = &code.ins[..first.index];
    let field = |reg: Register| {
        let copy = last_write(before, reg).filter(|i| i.op1_kind() == OpKind::Register)?;
        let load = last_write(before, copy.op1_register()).filter(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Memory)?;
        Some((load.memory_base(), load.memory_displacement64(), load.memory_size().size()))
    };
    let fields_ok = field(Register::RCX) == Some((Register::RCX, 8, 4))
        && field(Register::RDX) == Some((Register::RCX, 0xC, 4))
        && field(Register::R8) == Some((Register::RCX, 0, 8));
    let mut after = code.ins[first.index + 1..].iter().filter(|i| i.mnemonic() != Mnemonic::Nop);
    let checked = after.next().is_some_and(|i| {
        i.mnemonic() == Mnemonic::Test && (i.op0_register(), i.op1_register()) == (Register::RAX, Register::RAX)
    });
    let params_ok = takes(cx, &code, 1) && takes(cx, &cx.code(first.target)?, 3);
    (fields_ok && checked && params_ok).then_some(first.target)
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::*;
    use crate::report::Status::{Ambiguous, Missing};
    use Op::{Call, Lea};

    const ROW: [(&str, &str); 6] = [
        ("read-state.title_slot", "slot"),
        ("read-state.div", "div"),
        ("read-state.div_flex", "flex"),
        ("read-state.div_center", "center"),
        ("read-state.div_child", "child"),
        ("read-state.div_element", "into_element"),
    ];
    const BUTTON: [(&str, &str); 3] =
        [("read-state.icon_button", "icon_button"), ("read-state.button_element", "element"), ("read-state.session", "session")];
    const RET: &[u8] = &[0xC3];

    /// lea rcx / rdx / r8,[rbp+at]
    pub fn rcx(at: u32) -> Op {
        with32(&[0x48, 0x8D, 0x8D], at, &[])
    }
    pub fn rdx(at: u32) -> Op {
        with32(&[0x48, 0x8D, 0x95], at, &[])
    }
    pub fn r8(at: u32) -> Op {
        with32(&[0x4C, 0x8D, 0x85], at, &[])
    }
    /// mov r8d / r9d,value
    pub fn r8d(value: u32) -> Op {
        with32(&[0x41, 0xB8], value, &[])
    }
    pub fn r9d(value: u32) -> Op {
        with32(&[0x41, 0xB9], value, &[])
    }

    /// A setter: mov rax,[rdx+8]; mov byte [rax+at],value; mov rax,rcx; ret
    fn setter(at: u32, value: u8) -> Vec<Op> {
        vec![b(&[0x48, 0x8B, 0x42, 8]), with32(&[0xC6, 0x80], at, &[value]), b(&[0x48, 0x89, 0xC8, 0xC3])]
    }

    /// Reads rdx, returns rcx.
    const TWO: &[u8] = &[0x48, 0x8B, 0x02, 0x48, 0x89, 0xC8, 0xC3];
    /// Reads rdx and r8, returns rcx.
    const THREE: &[u8] = &[0x48, 0x8B, 0x02, 0x49, 0x8B, 0x00, 0x48, 0x89, 0xC8, 0xC3];

    pub fn image() -> Image {
        let mut i = Image::default();
        let [slot, title, app_icon, friends, friends_id, inbox, clickable] =
            [SLOT, TITLE_BAR, APP_ICON, FRIENDS, FRIENDS_ID, INBOX, CLICKABLE].map(|s| i.string(s));

        i.func("div", vec![b(&[0x48, 0xC7, 0x01, 0, 0, 0, 0, 0x48, 0x89, 0xC8, 0xC3])]); // mov qword [rcx],0
        i.func("flex", setter(0x277, 1));
        i.func("center", setter(0x279, 4));
        for name in ["wrap", "none", "app_icon", "global", "listener", "memcpy", "smol"] {
            i.func(name, vec![b(TWO)]);
        }
        i.func("child", vec![b(THREE)]);
        i.func("id", vec![b(THREE)]);
        i.func("really_into", vec![b(TWO)]);
        i.leaf("into_element", vec![Op::Jmp("really_into")]);
        i.func(
            "slot",
            vec![
                b(&[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0x50, 2, 0, 0]), // 5 pushes; sub rsp,250h
                b(&[0x4C, 0x89, 0xCF, 0x4C, 0x89, 0xC3, 0x49, 0x89, 0xD6, 0x48, 0x89, 0xCE]), // rdi=r9; rbx=r8; r14=rdx; rsi=rcx
                b(&[0x49, 0x8B, 0x11, 0x4C, 0x8D, 0x7C, 0x24, 0x28, 0x4C, 0x89, 0xF9]), // rdx=[r9]; r15=&[rsp+28h]; rcx=r15
                Call("global"),
                b(&[0x49, 0x83, 0x3F, 0, 0x74, 0x14]), // cmp qword [r15],0; je +14h
                b(&[0x48, 0x89, 0xF1, 0x4C, 0x89, 0xF2, 0x49, 0x89, 0xD8, 0x49, 0x89, 0xF9]), // the four parameters
                b(&[0xFF, 0x15, 0, 0, 0, 0, 0xEB, 7]), // call [rip+0]; jmp +7
                b(&[0x48, 0xC7, 0x06, 0, 0, 0, 0]), // mov qword [rsi],0
                b(&[0x48, 0x89, 0xF0, 0x48, 0x81, 0xC4, 0x50, 2, 0, 0, 0x5B, 0x5F, 0x5E, 0x41, 0x5E, 0x41, 0x5F, 0xC3]),
            ],
        );
        i.func(
            "title_bar",
            vec![
                Lea(Reg::Rdx, title),
                Call("none"),
                Lea(Reg::Rdx, app_icon),
                Call("app_icon"),
                rcx(0xAD0), rdx(0x10C0), r8(0), Call("child"),
                rcx(0x13B0), rdx(0xAD0), Call("into_element"),
                rcx(0x12D0), b(&[0x4C, 0x89, 0xE2, 0x49, 0x89, 0xF8, 0x4D, 0x89, 0xF1]), // rdx=r12; r8=rdi; r9=r14
                Call("slot"),
                b(&[0x48, 0x83, 0xBD, 0xD0, 0x12, 0, 0, 0, 0x74, 0]), // cmp qword [rbp+12D0h],0; je +0
                rcx(0xAD0), Call("div"),
                rcx(0x560), rdx(0xAD0), Call("flex"),
                rcx(0xAD0), rdx(0x560), Call("center"),
                rcx(0x560), rdx(0xAD0), Call("none"),
                rcx(0x10), rdx(0x560), Call("wrap"),
                rcx(0xAD0), Call("div"),
                rcx(0x560), rdx(0xAD0), Call("none"),
                rcx(0xAD0), rdx(0x560), Call("flex"),
                rcx(0x560), rdx(0xAD0), Call("wrap"),
                rcx(0xAD0), rdx(0x560), r8(0x1230), Call("child"),
                Lea(Reg::Rdx, slot), rcx(0x1230), Call("id"),
                rcx(0x560), rdx(0xAD0), r8(0x1230), Call("child"),
                b(RET),
            ],
        );

        // rax to [rsp+670h] and on: parameters 5 to 10
        let six = (0..6u32).flat_map(|n| [&[0x48, 0x8B, 0x84, 0x24][..], &(0x650 + n * 8).to_le_bytes()].concat()).collect::<Vec<u8>>();
        i.func(
            "icon_button",
            vec![
                b(&[0x48, 0x81, 0xEC, 0x28, 6, 0, 0]), // sub rsp,628h
                b(&six),
                Call("large"),
                b(&[0x48, 0x81, 0xC4, 0x28, 6, 0, 0, 0xC3]),
            ],
        );
        // Its frame is made by a helper, so it can't be followed: sub rsp,rax
        i.func("large", vec![Call("none"), b(&[0x48, 0x29, 0xC4, 0xC3])]);
        i.func("element", vec![Lea(Reg::Rax, clickable), b(TWO)]);
        i.func("clicked", vec![b(RET)]);
        let code = on_click(&mut i, 0x278, 0x20);
        i.func("on_click", code);
        i.func("session", vec![b(&[0x89, 0xC8, 0x89, 0xD0, 0x4C, 0x89, 0xC0, 0xC3])]); // eax=ecx; eax=edx; rax=r8
        i.func(
            "of_view",
            vec![
                b(&[0x57, 0x56, 0x53, 0x48, 0x83, 0xEC, 0x20]), // pushes; sub rsp,20h
                b(&[0x8B, 0x79, 8, 0x8B, 0x59, 0x0C, 0x48, 0x8B, 0x31]), // edi=[rcx+8]; ebx=[rcx+0Ch]; rsi=[rcx]
                b(&[0x89, 0xF9, 0x89, 0xDA, 0x49, 0x89, 0xF0]), // ecx=edi; edx=ebx; r8=rsi
                Call("session"),
                b(&[0x48, 0x85, 0xC0, 0x75, 0]), // test rax,rax; jne +0
                b(&[0x48, 0x83, 0xC4, 0x20, 0x5B, 0x5E, 0x5F, 0xC3]),
            ],
        );
        let button = |id: Op, icon: u32, name: u32| {
            vec![
                id, r8d(14), r9d(icon), rcx(0x2B0), Call("icon_button"),
                Lea(Reg::Rdx, name), Call("id"),
                rcx(0x2B0), rdx(0x10), r8(0x5C8), Call("on_click"),
                rcx(0x10), rdx(0x2B0), Call("element"),
                b(RET),
            ]
        };
        let mut code = vec![b(&[0x4C, 0x89, 0xC9]), Call("of_view")]; // rcx=r9
        code.extend(button(Lea(Reg::Rdx, friends_id), 0x13B, friends));
        i.func("friends", code);
        i.func("other_click", vec![b(THREE)]);
        i.func("inbox", button(b(&[0x48, 0x89, 0xF2]), 0x16F, inbox)); // rdx=rsi
        i.retarget("inbox", 2, "other_click");
        i
    }

    /// Puts a closure of `size` bytes into the button at `at`.
    fn on_click(i: &mut Image, at: u32, size: u64) -> Vec<Op> {
        let vtable = i.words(&[0, size, 8, 0]);
        assert_eq!(i.vtable(&[(0, "clicked"), (8, "clicked")]), vtable + 0x20);
        vec![
            b(&[0x57, 0x48, 0x89, 0xD7, 0x49, 0x8B, 0x00]), // push rdi; rdi=rdx; rax=[r8]
            with32(&[0x48, 0x8B, 0x87], at, &[]),            // mov rax,[rdi+at]
            b(&[0x48, 0x85, 0xC0, 0x74, 0]),
            with32(&[0x48, 0x89, 0x87], at, &[]), // mov [rdi+at],rax
            Lea(Reg::Rax, vtable),
            with32(&[0x48, 0x89, 0x87], at + 8, &[]),
            r8d(0x2D8),
            Call("memcpy"),
            b(&[0x5F, 0xC3]),
            r8d(0x30), // no memory left: a call that never returns
            Call("none"),
        ]
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    fn assert_all(r: &Run, roles: &[(&str, &str)], status: crate::report::Status, what: &str) {
        for (role, _) in roles {
            assert_eq!(r.status(role), status, "{what}: {role}");
        }
    }

    fn no_row(what: &str, change: impl Fn(&mut Image)) {
        assert_all(&run(change), &ROW, Missing, what);
    }

    fn no_button(what: &str, change: impl Fn(&mut Image)) {
        let r = run(change);
        assert_all(&r, &BUTTON, Missing, what);
        assert!(!r.located.constants.contains_key("read-state.on_click"), "{what}");
    }

    #[test]
    fn finds_the_slot_the_row_and_the_button() {
        let r = run(|_| {});
        for (role, name) in ROW.iter().chain(&BUTTON) {
            r.assert_at(role, name);
        }
        assert_eq!(r.located.constants.get("read-state.on_click"), Some(&0x278));
    }

    #[test]
    fn the_title_bar_must_be_one_function() {
        no_row("no slot", |i| i.ops("title_bar").retain(|o| *o != Lea(Reg::Rdx, 0x10_0000)));
        let r = run(|i| {
            let code = i.ops("title_bar").clone();
            i.func("title_bar2", code);
        });
        assert_all(&r, &ROW, Ambiguous, "twice");
    }

    #[test]
    fn the_wrapping_around_the_slot_must_be_the_known_one() {
        for (nth, what) in [(5, "div"), (6, "flex"), (10, "second div"), (12, "second flex"), (14, "child"), (16, "second child")] {
            no_row(what, |i| i.retarget("title_bar", nth, "wrap"));
        }
        no_row("not tested", |i| i.replace("title_bar", b(&[0x48, 0x83, 0xBD, 0xD0, 0x12, 0, 0, 0, 0x74, 0]), b(&[0x90])));
        no_row("another setter", |i| i.func("flex", setter(0x276, 1)));
        no_row("another value", |i| i.func("center", setter(0x279, 5)));
        no_row("no element from the child", |i| i.retarget("title_bar", 2, "none"));
    }

    #[test]
    fn the_slot_must_be_hookable_and_empty_by_default() {
        no_row("never empty", |i| i.replace("slot", b(&[0x48, 0xC7, 0x06, 0, 0, 0, 0]), b(&[0x90; 7])));
        no_row("no renderer", |i| i.replace("slot", b(&[0xFF, 0x15, 0, 0, 0, 0, 0xEB, 7]), b(&[0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0xEB, 7])));
        no_row("three parameters", |i| {
            i.replace("slot", b(&[0x4C, 0x89, 0xCF, 0x4C, 0x89, 0xC3, 0x49, 0x89, 0xD6, 0x48, 0x89, 0xCE]), b(&[0x4C, 0x89, 0xC7, 0x4C, 0x89, 0xC3, 0x49, 0x89, 0xD6, 0x48, 0x89, 0xCE]));
            i.replace("slot", b(&[0x49, 0x8B, 0x11, 0x4C, 0x8D, 0x7C, 0x24, 0x28, 0x4C, 0x89, 0xF9]), b(&[0x49, 0x8B, 0x10, 0x4C, 0x8D, 0x7C, 0x24, 0x28, 0x4C, 0x89, 0xF9]));
        });
    }

    #[test]
    fn both_buttons_must_be_built_the_same_way() {
        no_button("another builder", |i| i.retarget("inbox", 0, "none"));
        no_button("another element", |i| i.retarget("inbox", 3, "none"));
        no_button("fewer parameters", |i| i.func("icon_button", vec![b(THREE)]));
        no_button("no icon", |i| i.replace("friends", r9d(0x13B), b(&[0x90])));
    }

    #[test]
    fn the_click_must_fit_in_the_button() {
        no_button("a closure of another size", |i| {
            let code = on_click(i, 0x278, 0x28);
            i.func("on_click", code);
        });
        no_button("outside the button", |i| {
            let code = on_click(i, 0x2D0, 0x20);
            i.func("on_click", code);
        });
        no_button("another button size", |i| i.replace("on_click", r8d(0x2D8), r8d(0x2E0)));
        let moved = run(|i| {
            let code = on_click(i, 0x268, 0x20);
            i.func("on_click", code);
        });
        assert_eq!(moved.located.constants.get("read-state.on_click"), Some(&0x268));
    }

    #[test]
    fn the_session_is_looked_up_by_view() {
        no_button("other fields", |i| i.replace("of_view", b(&[0x89, 0xF9, 0x89, 0xDA, 0x49, 0x89, 0xF0]), b(&[0x89, 0xD9, 0x89, 0xFA, 0x49, 0x89, 0xF0])));
        no_button("result not checked", |i| i.replace("of_view", b(&[0x48, 0x85, 0xC0, 0x75, 0]), b(&[0x90])));
    }
}
