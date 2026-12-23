//! What PinDMs' headings need to look and work like Discord's own: the icon,
//! a few settings of a page part, the right-click on a gpui `Div`, and the way
//! into the shared right-click menu.
//!
//! The menu is read from the one behind a channel tab, which has a text of its
//! own. Everything that listens for a right-click is made by the same
//! template, so all those with Discord's name for it must agree.

use std::collections::BTreeSet;

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::super::code::{copies, lea_target, sets, stacks, store, Code, Store, Value};
use super::super::signature::{passes, takes};
use super::super::{icons, only, Ctx, Pick, Picks};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use super::{fill, Area, Find, Finish};
use crate::report::Status;

/// The heading above the list, which knows how far in it starts.
const HEADER: &str = "dm-header-more-tree";
const RIGHT_CLICK: &str = "ManaContextMenuKey";
const TAB_MENU: &str = "CHANNEL_TABS_TAB_ACTIONS_MENU_LABEL";
const WORKSPACE: &str = "discord_desktop_workspace::workspace::Workspace";
const LEAVE_GROUP: &str = "LEAVE_GROUP_DM";

const LISTEN: [&str; 4] = ["lists.interactivity", "lists.listener_grow", "lists.hovered", "lists.event_at"];
const MENU: [&str; 4] = ["lists.entity_upgrade", "lists.entity_update", "lists.entity_drop", "lists.menu_open"];
/// How many updates of the app are running.
const UPDATES: &str = "app.pending_updates";

pub(super) const AREA: Area = Area {
    roles: &[
        "lists.items_center",
        "lists.truncate",
        "lists.inset",
        "lists.icon_path",
        "lists.icon",
        "lists.icon_child",
        LISTEN[0],
        LISTEN[1],
        LISTEN[2],
        LISTEN[3],
        MENU[0],
        MENU[1],
        MENU[2],
        MENU[3],
        "lists.menu_tone",
    ],
    strings: &[HEADER, RIGHT_CLICK, TAB_MENU, WORKSPACE, LEAVE_GROUP],
    icons: &["ChevronSmallDown", "ChevronSmallRight"],
    find: Find::Callers(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("lists.items_center", 0xB0CA1B0),
        ("lists.truncate", 0xB0CC6D0),
        ("lists.inset", 0x11DEB7DD),
        ("lists.icon_path", 0xD3AF9DB),
        ("lists.icon", 0xACBE8D0),
        ("lists.icon_child", 0xAB55D10),
        ("lists.interactivity", 0xCFEA780),
        ("lists.listener_grow", 0x25F640),
        ("lists.hovered", 0xB92D7D0),
        ("lists.event_at", 0xB746450),
        ("lists.entity_upgrade", 0x64A6C4E),
        ("lists.entity_update", 0xB927DA0),
        ("lists.entity_drop", 0x773B),
        ("lists.menu_open", 0x8C17BB6),
        ("lists.menu_tone", 0x8D05541),
    ],
    leaves: &["lists.icon_path"],
    constants: &[(UPDATES, 0x5F0), ("icon.ChevronSmallDown", 0x75), ("icon.ChevronSmallRight", 0x77)],
    // By the icons that Discord has not.
    hooked: &["lists.icon_path"],
};

/// Offsets in a style, from the one of `align-items`, and what to set.
const ALIGN_CENTER: u64 = 4;
const OVERFLOW: [i64; 2] = [-9, -8];
const OVERFLOW_HIDDEN: u64 = 2;
/// The parts' settings are compiled next to each other.
const NEARBY: u32 = 0x8000;
/// Half of the heading's left edge, for the three densities.
const INSETS: [f32; 3] = [6.0, 8.0, 10.0];
/// Size of an icon as a child, its alignment, and the child's tag.
const ICON: (u64, u64) = (0x38, 8);
const CHILD_ICON: u64 = 9;
/// Size of gpui's `Div`.
const DIV_SIZE: u64 = 0x88;
const RIGHT_BUTTON: u64 = 3;
/// The list of listeners in a `Div`'s inside: room, pointer, length.
const LISTENERS: [u64; 3] = [0x198, 0x1A0, 0x1A8];
/// The button in a click.
const BUTTON: u64 = 0x10;
/// `call_mut` and `call` in a closure's vtable.
const CALL_MUT: u32 = 0x20;
const CALL: u32 = 0x28;
/// The tone in a row that can be clicked, and the red one.
const TONE: i64 = 0x1EE;
const RED: u64 = 2;

struct Heading {
    icon_path: Option<u32>,
}

fn find(cx: &Ctx) -> Box<dyn Finish> {
    Box::new(Heading { icon_path: icons::path(cx) })
}

impl Finish for Heading {
    fn callers_of(&self) -> Vec<u32> {
        self.icon_path.into_iter().collect()
    }

    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        let [center, truncate] = settings(cx, out).map_or([Err(Status::Missing); 2], |s| s);
        let icon = self.icon_path.ok_or(Status::Missing).and_then(|path| icon(cx, sites, path));
        for (role, pick) in [
            ("lists.items_center", center),
            ("lists.truncate", truncate),
            ("lists.inset", inset(cx)),
            ("lists.icon_path", self.icon_path.ok_or(Status::Missing)),
            ("lists.icon", icon.map(|i| i.0)),
            ("lists.icon_child", icon.map(|i| i.1)),
            ("lists.menu_tone", tone(cx)),
        ] {
            out.functions.insert(role, pick);
        }
        fill(out, &LISTEN, listener(cx));
        let menu = menu(cx);
        fill(out, &MENU, menu);
        if let Some(updates) = menu.ok().and_then(|m| updates(&cx.code(m[1])?)) {
            out.constants.insert(UPDATES.into(), updates);
        }
    }
}

/// Setting one byte of the style, or two next to each other.
fn sets_bytes(code: &Code, want: &[(i64, u64)]) -> bool {
    code.object_stores().iter().map(Store::constant).eq(want.iter().map(|&(at, value)| (at, 1, Some(value))))
}

/// The twin of `items_start`, and the one that cuts a text off with dots: it
/// calls a setting that hides what is too wide, a second one, and goes on in
/// the third.
fn settings(cx: &Ctx, out: &Picks) -> Option<[Pick; 2]> {
    let start = cx.code(out.functions.get("kit.items_start")?.ok()?)?;
    let [align] = start.object_stores()[..] else { return None };
    let near = near(cx, start.begin);
    let center = near.iter().filter(|c| sets_bytes(c, &[(align.offset, ALIGN_CENTER)])).map(|c| c.begin);
    let hides = OVERFLOW.map(|at| (align.offset + at, OVERFLOW_HIDDEN));
    let cuts = |c: &&Code| {
        let [first, second] = c.calls()[..] else { return false };
        let is_hiding = cx.code(first.target).is_some_and(|f| sets_bytes(&f, &hides));
        is_hiding && c.tail_jump(c.ins.len() - 1).is_some() && c.ins.len() < 10 && copies(c.args(second.index), Register::RCX, Register::RAX)
    };
    Some([only(center), only(near.iter().filter(cuts).map(|c| c.begin))])
}

fn near(cx: &Ctx, at: u32) -> Vec<Code> {
    let mut rva = at.saturating_sub(NEARBY);
    let mut found = Vec::new();
    while rva < at + NEARBY {
        match cx.pdata.containing(rva) {
            Some(func) => {
                found.extend(cx.code(func.begin));
                rva = func.end;
            }
            None => rva += 1,
        }
    }
    found
}

/// Takes the density's entry of a table times the scale.
fn inset(cx: &Ctx) -> Pick {
    let fits = |code: &Code| {
        let table = |i: &Instruction| {
            let bytes = cx.bytes(lea_target(i)?, size_of_val(&INSETS))?;
            Some(bytes.chunks(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).eq(INSETS))
        };
        code.calls().len() == 2
            && code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Mulss && i.op0_register() == Register::XMM0)
            && code.ins.iter().any(|i| table(i) == Some(true))
    };
    let targets: BTreeSet<u32> = cx.functions_using(HEADER).iter().flat_map(|c| c.calls()).map(|c| c.target).collect();
    only(targets.into_iter().filter_map(|t| cx.code(t)).filter(fits).map(|c| c.begin))
}

/// Whoever wants an icon asks for its file and hands that to what makes the
/// icon, which then becomes a child.
fn icon(cx: &Ctx, sites: &[(u32, u32)], path: u32) -> Pick<(u32, u32)> {
    let (mut icons, mut children) = (BTreeSet::new(), BTreeSet::new());
    for at in cx.real_sites(sites, path) {
        let Some(code) = cx.pdata.containing(at).and_then(|f| cx.code(f.begin)) else { continue };
        let calls = code.calls();
        let Some(asked) = calls.iter().position(|c| code.ins[c.index].ip() == at as u64) else { continue };
        let [_, icon, child, ..] = calls[asked..] else { continue };
        if copies(code.args(icon.index), Register::R8, Register::RDX) && cx.code(icon.target).is_some_and(|c| makes_icon(&c)) {
            icons.insert(icon.target);
            children.extend(cx.code(child.target).filter(takes_icon).map(|c| c.begin));
        }
    }
    Ok((only(icons)?, only(children)?))
}

/// No tag, no colour, the size from xmm3, and the defaults behind it.
fn makes_icon(code: &Code) -> bool {
    let stores: Vec<_> = code.object_stores().iter().map(Store::constant).collect();
    stores == [(0x28, 4, None), (0, 4, Some(0)), (8, 4, Some(0)), (0x2C, 4, Some(0)), (0x30, 2, Some(0x200))]
}

fn takes_icon(code: &Code) -> bool {
    let calls = code.calls();
    let allocates = |args: &[Instruction]| sets(args, Register::RCX, ICON.0) && sets(args, Register::RDX, ICON.1);
    calls.iter().any(|c| allocates(code.args(c.index))) && calls.iter().any(|c| stacks(code.args(c.index), None, 4, CHILD_ICON))
}

/// The inside of a `Div`, the growth of its list of listeners, and what such a
/// listener asks first: is the mouse there, and where.
fn listener(cx: &Ctx) -> Pick<[u32; 4]> {
    let mut found = BTreeSet::new();
    for user in cx.functions_using(RIGHT_CLICK) {
        let steps: BTreeSet<u32> = user.calls().iter().map(|c| c.target).collect();
        for code in steps.into_iter().filter_map(|t| cx.code(t)) {
            found.extend(right_click(cx, &code));
        }
    }
    only(found)
}

fn right_click(cx: &Ctx, code: &Code) -> Option<[u32; 4]> {
    let calls = code.calls();
    let args = |n: usize| code.args(calls[n].index);
    let of_div = (0..calls.len()).any(|n| sets(args(n), Register::R8, DIV_SIZE));
    let adds = (1..calls.len()).find(|&n| sets(args(n), Register::DL, RIGHT_BUTTON) && copies(args(n), Register::RCX, Register::RAX))?;
    let add = cx.code(calls[adds].target).filter(|_| of_div)?;

    let uses = |at: u64| add.ins.iter().any(|i| i.memory_displacement64() == at && i.memory_base() != Register::RBP);
    let is_list = |i: &Instruction| i.mnemonic() == Mnemonic::Lea && i.memory_displacement64() == LISTENERS[0];
    let grow = add.calls().into_iter().find(|c| add.args(c.index).last().is_some_and(is_list))?;
    let vtable = add.ins.iter().filter_map(lea_target).find(|&t| cx.ptr_at(t + CALL).is_some_and(|f| cx.pdata.containing(f).is_some()))?;
    let listens = cx.code(cx.ptr_at(vtable + CALL)?)?;
    let [hovered, event_at, ..] = listens.calls()[..] else { return None };
    let reads_button = listens.ins.iter().any(|i| {
        i.op0_kind() == OpKind::Register && i.memory_base() == Register::RDX && i.memory_displacement64() == BUTTON && i.memory_size().size() == 1
    });
    let fits = LISTENERS.into_iter().all(uses)
        && reads_button
        && copies(listens.args(hovered.index), Register::RCX, Register::R9)
        && takes(cx, &cx.code(event_at.target)?, 3);
    fits.then_some([calls[adds - 1].target, grow.target, hovered.target, event_at.target])
}

/// The tab's menu opens from inside an update of the workspace: a closure that
/// is only in one vtable, whose one user makes the handle strong, updates, and
/// gives the handle up.
fn menu(cx: &Ctx) -> Pick<[u32; 4]> {
    let mut found = BTreeSet::new();
    for closure in cx.functions_using(TAB_MENU) {
        let opens = closure.calls().into_iter().find(|c| {
            let args = closure.args(c.index);
            let stacked = |at: i64| args.iter().filter_map(store).any(|s| s.base == Register::RSP && s.offset == at && matches!(s.value, Value::Reg(_)));
            let float = |reg: Register| super::super::code::last_write(args, reg).is_some_and(|i| i.mnemonic() == Mnemonic::Movaps);
            [0x20, 0x28, 0x30].into_iter().all(stacked) && float(Register::XMM2) && float(Register::XMM3)
        });
        let (Some(opens), [slot]) = (opens, &cx.pointers_to(closure.begin)[..]) else { continue };
        let vtable = slot - CALL_MUT;
        found.extend(small_users(cx, WORKSPACE).iter().filter_map(|c| updates_with(cx, c, vtable)).map(|[a, b, c]| [a, b, c, opens.target]));
    }
    only(found)
}

/// Many functions use this name; the right one is short.
fn small_users(cx: &Ctx, text: &str) -> Vec<Code> {
    let texts = cx.refs.strings(text);
    let users = cx.refs.refs.iter().filter(|(_, to)| texts.contains(to)).filter_map(|&(at, _)| cx.pdata.containing(at));
    let begins: BTreeSet<u32> = users.filter(|f| f.end - f.begin < 0x200).map(|f| f.begin).collect();
    begins.into_iter().filter_map(|b| cx.code(b)).collect()
}

fn updates_with(cx: &Ctx, code: &Code, vtable: u32) -> Option<[u32; 3]> {
    let [upgrade, update, drop, ..] = code.calls()[..] else { return None };
    let args = code.args(update.index);
    let fits = args.iter().any(|i| lea_target(i) == Some(vtable))
        && cx.passes_str(args, Register::R8, Register::R9, WORKSPACE)
        && passes(code.args(upgrade.index), 2)
        && updates(&cx.code(update.target)?).is_some()
        && passes(code.args(drop.index), 1);
    fits.then_some([upgrade.target, update.target, drop.target])
}

/// An update first counts itself in the app, its first parameter.
fn updates(code: &Code) -> Option<u32> {
    let counts = code.ins.iter().take_while(|i| !i.is_call_near()).find(|i| i.mnemonic() == Mnemonic::Inc && i.memory_size().size() == 8)?;
    (counts.memory_base() == Register::RCX).then(|| u32::try_from(counts.memory_displacement64()).ok())?
}

/// "Leave Group" is red.
fn tone(cx: &Ctx) -> Pick {
    let mut found = BTreeSet::new();
    for code in cx.functions_using(LEAVE_GROUP) {
        let reds = code.calls().into_iter().filter(|c| sets(code.args(c.index), Register::R8, RED));
        found.extend(reds.filter_map(|c| cx.code(c.target)).filter(colors_row).map(|c| c.begin));
    }
    only(found)
}

fn colors_row(code: &Code) -> bool {
    matches!(code.object_stores()[..], [s] if (s.offset, s.size, s.value) == (TONE, 1, Value::Reg(Register::R8L)))
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::super::super::Picks;
    use super::{settings, HEADER, INSETS, LEAVE_GROUP, LISTEN, MENU, RIGHT_CLICK, TAB_MENU, UPDATES, WORKSPACE};
    use crate::report::Status::{Ambiguous, Found, Missing};
    use Op::{Call, Jmp, Lea};

    const ENTER: &[u8] = &[0x48, 0x83, 0xEC, 0x28]; // sub rsp,28h
    const EXIT: &[u8] = &[0x48, 0x83, 0xC4, 0x28, 0xC3]; // add rsp,28h; ret
    const NEXT: &[u8] = &[0x48, 0x89, 0xC1]; // mov rcx,rax
    const RIGHT: &[u8] = &[0xB2, 3]; // mov dl,3
    const IS_THERE: &[u8] = &[0x8A, 0x42, 0x10, 0x4C, 0x89, 0xC9]; // mov al,[rdx+10h]; mov rcx,r9
    /// mov rax,[rcx]; mov rax,[rdx]; mov rax,[r8]
    const THREE: &[u8] = &[0x48, 0x8B, 0x01, 0x48, 0x8B, 0x02, 0x49, 0x8B, 0x00];
    const TONE: &[u8] = &[0x44, 0x88, 0x84, 0x02, 0xEE, 1, 0, 0]; // mov [rdx+rax+1EEh],r8b
    const RED: &[u8] = &[0x41, 0xB0, 2]; // mov r8b,2
    const FILE: &[u8] = &[0x49, 0x89, 0xD0]; // mov r8,rdx
    /// mov [rsp+20h],r14; mov [rsp+28h],rbx; mov [rsp+30h],rax
    const HANDED: &[u8] = &[0x4C, 0x89, 0x74, 0x24, 0x20, 0x48, 0x89, 0x5C, 0x24, 0x28, 0x48, 0x89, 0x44, 0x24, 0x30];
    const AT: &[u8] = &[0x0F, 0x28, 0xD6, 0x0F, 0x28, 0xDF]; // movaps xmm2,xmm6; movaps xmm3,xmm7

    /// What every setting writes: `mov byte [rax+at],value`.
    fn byte(at: u32, value: u8) -> Op {
        with32(&[0xC6, 0x80], at, &[value])
    }
    fn within(ops: Vec<Op>) -> Vec<Op> {
        [vec![b(ENTER)], ops, vec![b(EXIT)]].concat()
    }
    fn div_size(size: u32) -> Op {
        with32(&[0x41, 0xB8], size, &[]) // mov r8d,size
    }
    fn name_len(len: usize) -> Op {
        with32(&[0x41, 0xB9], len as u32, &[]) // mov r9d,len
    }

    fn image() -> Image {
        let mut i = Image::default();
        for name in ["other", "alloc", "push", "hovered", "l10n", "open", "key_id", "upgrade", "drop"] {
            i.func(name, vec![b(&[0xC3])]);
        }
        // The edge of the heading.
        let header = i.string(HEADER);
        let bits = INSETS.map(|v| v.to_bits() as u64);
        let insets = i.words(&[bits[0] | bits[1] << 32, bits[2]]);
        // mulss xmm0,[rax]
        i.func("inset", within(vec![Call("other"), Lea(Reg::Rax, insets), Call("other"), b(&[0xF3, 0x0F, 0x59, 0x00])]));
        i.func("header", within(vec![Lea(Reg::Rdx, header), Call("other"), Call("inset"), Call("push")]));

        // The icon.
        let icons = i.words(&[0; 4]);
        let start = [0x0F, 0xB7, 0xC1, 0x48, 0x8D, 0x04, 0x80, 0xC1, 0xE0, 0x04];
        let end = [0x48, 0x8B, 0x4C, 0x08, 0x10, 0x48, 0x8B, 0x41, 0x18, 0x48, 0x8B, 0x51, 0x20, 0xC3];
        i.leaf("path", vec![b(&start), Lea(Reg::Rcx, icons), b(&end)]);
        i.func("icon", within(vec![
            b(&[0xF3, 0x0F, 0x11, 0x76, 0x28]),       // movss [rsi+28h],xmm6
            b(&[0xC7, 0x06, 0, 0, 0, 0]),             // mov dword [rsi],0
            b(&[0xC7, 0x46, 0x08, 0, 0, 0, 0]),       // mov dword [rsi+8],0
            b(&[0xC7, 0x46, 0x2C, 0, 0, 0, 0]),       // mov dword [rsi+2Ch],0
            b(&[0x66, 0xC7, 0x46, 0x30, 0x00, 0x02]), // mov word [rsi+30h],200h
        ]));
        let size = with32(&[0xB9], 0x38, &[0xBA, 8, 0, 0, 0]); // mov ecx,38h; mov edx,8
        let tag = b(&[0xC7, 0x44, 0x24, 0x20, 9, 0, 0, 0]); // mov dword [rsp+20h],9
        i.func("icon_child", within(vec![size, Call("alloc"), tag, Call("push")]));
        i.func("draws", within(vec![Call("path"), b(FILE), Call("icon"), Call("icon_child")]));

        // The right-click.
        let (key, listener) = (i.string(RIGHT_CLICK), i.vtable(&[(0x28, "listens")]));
        i.func("inside", vec![b(&[0x48, 0x8B, 0x41, 8, 0xC3])]);
        i.func("event", vec![b(THREE), b(&[0xC3])]);
        i.func("grow", within(vec![Call("other")]));
        i.func("add", within(vec![
            Lea(Reg::Rax, listener),
            with32(&[0x48, 0x8B, 0x99], 0x1A8, &[]), // mov rbx,[rcx+1A8h]
            with32(&[0x48, 0x3B, 0x99], 0x198, &[]), // cmp rbx,[rcx+198h]
            with32(&[0x48, 0x8D, 0x89], 0x198, &[]), // lea rcx,[rcx+198h]
            Call("grow"),
            with32(&[0x48, 0x8B, 0x86], 0x1A0, &[]), // mov rax,[rsi+1A0h]
        ]));
        i.func("listens", within(vec![b(IS_THERE), Call("hovered"), Call("event"), Call("other")]));
        i.func("attach", within(vec![div_size(0x88), Call("other"), Call("inside"), b(NEXT), b(RIGHT), Call("add")]));
        i.func("row", within(vec![Lea(Reg::Rdx, key), Call("key_id"), Call("attach")]));

        // The menu.
        let (label, name) = (i.string(TAB_MENU), i.string(WORKSPACE));
        i.func("shows", within(vec![Lea(Reg::Rdx, label), Call("l10n"), b(HANDED), b(AT), Call("open"), Call("other")]));
        let closure = i.vtable(&[(0x20, "shows")]);
        i.func("update", vec![with32(&[0x48, 0xFF, 0x81], 0x5F0, &[]), Call("other"), b(&[0xC3])]); // inc qword [rcx+5F0h]
        i.func("click", within(vec![
            b(&[0x48, 0x89, 0xCA, 0x4C, 0x89, 0xF1]), // mov rdx,rcx; mov rcx,r14
            Call("upgrade"),
            Lea(Reg::Rax, closure),
            Lea(Reg::R8, name),
            name_len(WORKSPACE.len()),
            Call("update"),
            b(NEXT),
            Call("drop"),
        ]));

        // The red row.
        let leave = i.string(LEAVE_GROUP);
        i.func("tone", vec![b(TONE), b(&[0xC3])]);
        i.func("group", within(vec![Lea(Reg::Rdx, leave), Call("l10n"), b(RED), Call("tone")]));
        i
    }

    const ALL: [(&str, &str); 13] = [
        ("lists.inset", "inset"),
        ("lists.icon_path", "path"),
        ("lists.icon", "icon"),
        ("lists.icon_child", "icon_child"),
        (LISTEN[0], "inside"),
        (LISTEN[1], "grow"),
        (LISTEN[2], "hovered"),
        (LISTEN[3], "event"),
        (MENU[0], "upgrade"),
        (MENU[1], "update"),
        (MENU[2], "drop"),
        (MENU[3], "open"),
        ("lists.menu_tone", "tone"),
    ];

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    fn assert_missing(what: &str, missing: &[&str], change: impl Fn(&mut Image)) {
        let r = run(change);
        for (role, _) in ALL {
            assert_eq!(r.status(role), if missing.contains(&role) { Missing } else { Found }, "{what}: {role}");
        }
    }

    #[test]
    fn finds_all() {
        let r = run(|_| {});
        for (role, name) in ALL {
            r.assert_at(role, name);
        }
        assert_eq!(r.located.constants.get(UPDATES), Some(&0x5F0));
    }

    #[test]
    fn an_icon_is_what_gets_the_file() {
        let icon = &["lists.icon", "lists.icon_child"];
        assert_missing("without the file", icon, |i| i.replace("draws", b(FILE), b(&[0x90])));
        assert_missing("another thing first", icon, |i| i.retarget("draws", 1, "other"));
        assert_missing("not made a child", icon, |i| i.retarget("draws", 2, "other"));
    }

    #[test]
    fn insets_are_the_known_ones() {
        assert_missing("no table", &["lists.inset"], |i| i.func("inset", within(vec![Call("other"), Call("other")])));
    }

    #[test]
    fn a_listener_is_for_the_right_button_of_a_div() {
        assert_missing("the left button", &LISTEN, |i| i.replace("attach", b(RIGHT), b(&[0xB2, 2])));
        assert_missing("not a div", &LISTEN, |i| i.replace("attach", div_size(0x88), div_size(0x2D8)));
        assert_missing("another list", &LISTEN, |i| {
            i.replace("add", with32(&[0x48, 0x8B, 0x86], 0x1A0, &[]), with32(&[0x48, 0x8B, 0x86], 0x1B8, &[]))
        });
        assert_missing("the button elsewhere", &LISTEN, |i| i.replace("listens", b(IS_THERE), b(&[0x8A, 0x42, 0x18, 0x4C, 0x89, 0xC9])));
    }

    #[test]
    fn listeners_must_agree() {
        let r = run(|i| {
            i.func("inside2", vec![b(&[0xC3])]);
            let mut attach = i.ops("attach").clone();
            attach.iter_mut().filter(|o| **o == Call("inside")).for_each(|o| *o = Call("inside2"));
            i.func("attach2", attach);
            let mut row = i.ops("row").clone();
            row.insert(3, Call("attach2"));
            i.func("row", row);
        });
        assert_eq!(r.status(LISTEN[0]), Ambiguous);
    }

    #[test]
    fn the_menu_opens_from_an_update_of_the_workspace() {
        assert_missing("no place", &MENU, |i| i.replace("shows", b(AT), b(&[0x90])));
        assert_missing("not handed over", &MENU, |i| i.replace("shows", b(HANDED), b(&[0x90])));
        assert_missing("not from there", &MENU, |i| i.retarget_pointers("shows", "other"));
        assert_missing("another name", &MENU, |i| i.replace("click", name_len(WORKSPACE.len()), name_len(5)));
        assert_missing("counts no update", &MENU, |i| i.func("update", vec![b(&[0xC3])]));
    }

    #[test]
    fn a_tone_goes_into_the_row() {
        let tone = &["lists.menu_tone"];
        assert_missing("another field", tone, |i| i.replace("tone", b(TONE), b(&[0x44, 0x88, 0x84, 0x02, 0xED, 1, 0, 0])));
        assert_missing("another tone", tone, |i| i.replace("group", b(RED), b(&[0x41, 0xB0, 1])));
    }

    #[test]
    fn settings_are_near_their_twin() {
        let mut i = Image::default();
        let one = |at, value| vec![byte(at, value), b(&[0xC3])];
        i.func("start", one(0x289, 2));
        i.func("center", one(0x289, 4));
        i.func("end", one(0x289, 3));
        i.func("hide", vec![byte(0x280, 2), byte(0x281, 2), b(&[0xC3])]);
        i.func("one_line", one(0xDD, 1));
        i.func("dots", vec![b(&[0xC3])]);
        let cut = |first| vec![b(ENTER), Call(first), b(NEXT), Call("one_line"), b(NEXT), b(&EXIT[..4]), Jmp("dots")];
        i.func("truncate", cut("hide"));
        i.func("not_hidden", cut("one_line"));
        i.ask(|cx, rvas| {
            let mut out = Picks::default();
            assert!(settings(cx, &out).is_none());
            out.functions.insert("kit.items_start", Ok(rvas["start"]));
            assert!(settings(cx, &out) == Some([Ok(rvas["center"]), Ok(rvas["truncate"])]));
        });
    }
}
