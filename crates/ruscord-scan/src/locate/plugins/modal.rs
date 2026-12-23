//! For windows inside Discord: how its own dialogs are opened, closed and
//! found, what a click in one carries, how a picture is drawn, and the layout
//! helpers and colours that a window needs besides the settings' ones.
//!
//! Each starts from a small dialog of Discord's with an id of its own.

use std::collections::{BTreeMap, BTreeSet};

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::super::code::{last_write, sets, store, Code, Store, Value};
use super::super::kit;
use super::super::signature::takes;
use super::super::{only, Ctx, Pick, Picks};
use super::{Area, Find, Finish};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

/// A dialog with a builder, an opener and a handler for its clicks.
const DIALOG: &str = "stage-welcome";
/// One that is closed only if it is still the one that was opened.
const FOUND: &str = "quick-switcher";
/// What two that need the window's layers say if there are none.
const NO_LAYERS: [&str; 2] = ["activity feedback: the window has no layers", "call feedback: the window has no layers"];
/// The type of a click in a dialog.
const ACT: &str = "leyline::modal::ModalMsg";
/// What it becomes on its way to the dialog, which accepts nothing else.
const EVENT: &str = "leyline::modal::ModalEvent";
/// A picture and nothing else.
const PICTURE: &str = "thread-members-empty-stars";
/// A dialog that shows its body only, without title and X.
const HEADERLESS: &str = "safety-risky-perms";
/// Only what draws a dialog has a part of this name.
const PART: &str = "modal-notice-above";
/// Only what draws a dialog's body has a part of this name.
const BODY: &str = "modal-body-scroller";
/// First of the names of the theme's colours, which are sorted.
const FIRST_COLOR: &str = "activity-timebar-progress-background";

/// The colours to look up, and the constants they become.
const COLORS: &[(&str, &str)] = &[
    ("background-mod-normal", "theme.background_mod_normal"),
    ("background-mod-strong", "theme.background_mod_strong"),
    ("background-mod-subtle", "theme.background_mod_subtle"),
    ("background-surface-high", "theme.background_surface_high"),
    ("border-normal", "theme.border_normal"),
    ("interactive-icon-active", "theme.interactive_icon_active"),
    ("interactive-icon-default", "theme.interactive_icon_default"),
    ("interactive-muted", "theme.interactive_muted"),
    ("mention-background", "theme.mention_background"),
    ("mention-foreground", "theme.mention_foreground"),
    ("scrollbar-thin-thumb", "theme.scrollbar_thin_thumb"),
    ("status-danger", "theme.status_danger"),
    ("status-positive", "theme.status_positive"),
    ("text-brand", "theme.text_brand"),
    ("text-link", "theme.text_link"),
];

pub(super) const AREA: Area = Area {
    roles: &[
        "modal.host",
        "modal.drop_host",
        "modal.new",
        "modal.open",
        "modal.close",
        "modal.entity",
        "modal.alloc",
        "modal.picture",
        "modal.add_picture",
        "modal.items_center",
        "modal.justify_center",
        "modal.width",
        "modal.height",
        "modal.full_width",
        "modal.map_clicks",
        "modal.receive",
        "modal.absolute",
        "modal.scroll_y",
        "modal.hover_fields",
        "modal.hover_style",
        "modal.hover_tint",
        "modal.hover_set",
        "modal.hover_underline",
        "modal.new_scroll",
        "modal.track_scroll",
    ],
    strings: &[DIALOG, FOUND, NO_LAYERS[0], NO_LAYERS[1], ACT, EVENT, PICTURE, HEADERLESS, PART, BODY, FIRST_COLOR],
    icons: &["XLarge", "CheckmarkLarge", "Crown"],
    find: Find::Callers(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("modal.host", 0xAEC5F00),
        ("modal.drop_host", 0x9A132D),
        ("modal.new", 0xA009627),
        ("modal.open", 0xABD59B0),
        ("modal.close", 0xAEC5100),
        ("modal.entity", 0xAEC6DE0),
        ("modal.alloc", 0x69901C0),
        ("modal.picture", 0xACBE7E0),
        ("modal.add_picture", 0xAB55FA0),
        ("modal.items_center", 0xB0CA1B0),
        ("modal.justify_center", 0xB0CAAA0),
        ("modal.width", 0xAD3BD00),
        ("modal.height", 0xAD3BA10),
        ("modal.full_width", 0xB0CBC00),
        ("modal.map_clicks", 0xABC2E50),
        ("modal.receive", 0xA5D8C30),
        ("modal.absolute", 0xB0CC100),
        ("modal.scroll_y", 0xAB71830),
        ("modal.hover_fields", 0xB01ECE0),
        ("modal.hover_style", 0xCFEF7D0),
        ("modal.hover_tint", 0xB7CBD20),
        ("modal.hover_set", 0xAE2E9B0),
        ("modal.hover_underline", 0xAB3AEE0),
        ("modal.new_scroll", 0xCFC6150),
        ("modal.track_scroll", 0xAE30910),
    ],
    leaves: &["modal.hover_fields", "modal.hover_style", "modal.hover_set"],
    constants: &[
        ("icon.XLarge", 0x2C0),
        ("icon.CheckmarkLarge", 0x6D),
        ("icon.Crown", 0x9C),
        ("modal.hover_size", 0x280),
        ("theme.interactive_muted", 0x6A8),
        ("theme.scrollbar_thin_thumb", 0x994),
        ("modal.scroll_offset", 0x40),
        ("modal.scroll_offset_y", 0x1C),
        ("modal.scroll_bounds", 0x50),
        ("modal.scroll_max", 0x60),
        ("modal.act", 0x14426560),
        ("modal.body_mode", 0x589),
        ("modal.event_id", 0x175269A0),
        ("modal.max_height", 0x100),
        ("modal.no_header", 0x56B),
        ("modal.picture_radius", 0x90),
        ("modal.picture_size", 0xA8),
        ("modal.size", 0x590),
        ("modal.view_size", 0x5D0),
        ("theme.background_mod_normal", 0xA8),
        ("theme.background_mod_strong", 0xAC),
        ("theme.background_mod_subtle", 0xB0),
        ("theme.background_surface_high", 0xC0),
        ("theme.border_normal", 0x1AC),
        ("theme.interactive_icon_active", 0x69C),
        ("theme.interactive_icon_default", 0x6A0),
        ("theme.mention_background", 0x6D0),
        ("theme.mention_foreground", 0x6D4),
        ("theme.status_danger", 0x9D0),
        ("theme.status_positive", 0x9D8),
        ("theme.text_brand", 0xA54),
        ("theme.text_link", 0xACC),
    ],
    hooked: &["modal.receive"],
};

/// Size and alignment of a click, and which of its variants closes.
const ACT_LAYOUT: [u64; 2] = [0x30, 8];
const ACT_CLOSE: u64 = 3;
/// Size and alignment of a picture in an element: two counters and itself.
const COUNTERS: u64 = 0x10;
/// Size of an element's two functions for clicks, one after the other, with
/// the counters.
const BOTH_MAPS: u64 = 0x30;
/// Style setters are smaller than this.
const SETTER_MAX: u32 = 0x200;
/// Fields of a style, from the one `flex` or `gap` writes.
const ALIGN_ITEMS: i64 = 2;
const JUSTIFY: i64 = 5;
const POSITION: i64 = -2;
const ABSOLUTE: u64 = 1;
const OVERFLOW_Y: i64 = -6;
const SCROLL: u64 = 3;
const CENTER: u64 = 4;
const WIDTH: i64 = 0x30;
const HEIGHT: i64 = 0x38;
/// 100 %, as a style keeps it.
const FULL: u64 = 0x3F80_0000_0000_0002;

struct Modal {
    style: kit::Style,
    picks: Picks,
}

fn find(cx: &Ctx) -> Box<dyn Finish> {
    let mut picks = Picks::default();
    let mut put = |role: &'static str, pick: Pick| _ = picks.functions.insert(role, pick);
    let closer = closer(cx);
    put("modal.close", closer.map(|(_, close)| close));
    let host = host(cx);
    put("modal.host", host.map(|(host, _)| host));
    put("modal.drop_host", host.map(|(_, drop)| drop));
    put("modal.entity", closer.and_then(|(wrapper, _)| entity(cx, wrapper, host?.1)));
    let dialog = dialog(cx);
    put("modal.new", dialog.map(|d| d.new));
    put("modal.open", dialog.map(|d| d.open));
    let scroll = dialog.ok().and_then(|d| scroll(cx, d));
    put("modal.new_scroll", scroll.as_ref().map(|s| s.new).ok_or(Status::Missing));
    put("modal.track_scroll", scroll.as_ref().map(|s| s.track).ok_or(Status::Missing));
    let picture = picture(cx);
    put("modal.picture", picture.map(|p| p.make));
    put("modal.add_picture", picture.map(|p| p.add));
    put("modal.alloc", picture.map(|p| p.alloc));
    let receiver = receiver(cx);
    put("modal.receive", receiver.map(|(receive, _)| receive));
    let constants = &mut picks.constants;
    if let Ok((_, id)) = receiver {
        constants.insert("modal.event_id".into(), id);
    }
    if let Ok(d) = dialog {
        constants.extend([("modal.size".into(), d.size), ("modal.view_size".into(), d.view)]);
        if let Ok(at) = no_header(cx, d.size) {
            constants.insert("modal.no_header".into(), at);
        }
        if let Ok(at) = max_height(cx, d.size) {
            constants.insert("modal.max_height".into(), at);
        }
        for (name, at) in ["offset", "offset_y", "bounds", "max"].into_iter().zip(scroll.iter().flat_map(|s| s.at)) {
            constants.insert(format!("modal.scroll_{name}"), at);
        }
        if let Ok(at) = body_mode(cx, d.size) {
            constants.insert("modal.body_mode".into(), at);
        }
    }
    if let Ok(p) = picture {
        constants.extend([("modal.picture_radius".into(), p.radius), ("modal.picture_size".into(), p.size)]);
    }
    if let Ok(act) = act(cx) {
        constants.insert("modal.act".into(), act);
    }
    Box::new(Modal { style: kit::find(cx).style(), picks })
}

/// The dialog's functions, whose id is passed in rdx and r8.
fn passing_id<'a>(cx: &'a Ctx, code: &'a Code, id: &'a str) -> impl Iterator<Item = u32> + 'a {
    code.calls().into_iter().filter(move |c| cx.passes_str(code.args(c.index), Register::RDX, Register::R8, id)).map(|c| c.target)
}

#[derive(Clone, Copy)]
struct Dialog {
    new: u32,
    open: u32,
    /// The bytes of a dialog, and where its size is.
    view: u32,
    size: u32,
}

fn dialog(cx: &Ctx) -> Pick<Dialog> {
    let users = cx.functions_using(DIALOG);
    // The title comes from a buffer, body and clicks as a pointer and a
    // vtable each.
    let built = users.iter().flat_map(|code| {
        code.calls().into_iter().filter_map(move |c| {
            let args = code.args(c.index);
            let stack: BTreeSet<i64> = args.iter().filter_map(store).filter(|s| s.base == Register::RSP && s.size == 8).map(|s| s.offset).collect();
            let fits = cx.passes_str(args, Register::RDX, Register::R8, DIALOG)
                && stack == BTreeSet::from([0x20, 0x28, 0x30, 0x38])
                && last_write(args, Register::R9).is_some_and(|i| i.mnemonic() == Mnemonic::Lea);
            let small = |s: &Store| s.size == 1 && !s.on_stack() && s.offset > 0x100 && matches!(s.value, Value::Imm(0..=4));
            let size = code.ins[c.index + 1..].iter().take_while(|i| !i.is_call_near()).filter_map(store).find(small);
            Some((code.begin, c.target, size?.offset as u32)).filter(|_| fits)
        })
    });
    let (builder, new, size) = only(built)?;
    let opened = users.iter().filter(|c| c.calls().iter().any(|c| c.target == builder)).flat_map(|code| passing_id(cx, code, DIALOG).collect::<Vec<_>>());
    let open = only(opened)?;
    // Both move a whole dialog; what was given to `new` comes last in it.
    let made = cx.code(new).ok_or(Status::Missing)?;
    let moves = |code: &Code| -> BTreeSet<u32> {
        let sizes = code.calls().into_iter().filter_map(|c| last_write(code.args(c.index), Register::R8)?.try_immediate(1).ok());
        sizes.filter_map(|s| u32::try_from(s).ok()).filter(|&s| s > size && s < 0x1000).collect()
    };
    let view = only(moves(&cx.code(open).ok_or(Status::Missing)?))?;
    let kept: Vec<i64> = made.object_stores().iter().filter(|s| s.size == 8 && s.offset > size as i64).map(|s| s.offset).collect();
    let first = only(moves(&made))? as i64;
    let fits = kept == (0..7).map(|n| first + n * 8).collect::<Vec<_>>() && first + 0x38 == view as i64;
    fits.then_some(Dialog { new, open, view, size }).ok_or(Status::Missing)
}

/// Where a dialog has the switch that leaves its header out. Discord sets it
/// together with the one behind it, that the dialog can be closed.
fn no_header(cx: &Ctx, size: u32) -> Pick {
    let in_dialog = |s: &Store| s.size == 2 && !s.on_stack() && (0x100..i64::from(size)).contains(&s.offset) && s.value == Value::Imm(0x101);
    let set = cx.functions_using(HEADERLESS).into_iter().flat_map(|c| c.ins.iter().filter_map(store).filter(in_dialog).collect::<Vec<_>>());
    let at = only(set.map(|s| s.offset as u32).collect::<BTreeSet<_>>())?;
    let draws = only(cx.functions_using(PART))?;
    let asks = |i: &Instruction| i.mnemonic() == Mnemonic::Movzx && i.memory_size().size() == 1 && i.memory_displacement64() == u64::from(at);
    draws.ins.iter().any(asks).then_some(at).ok_or(Status::Missing)
}

/// Where a dialog has the most it may be high, instead of what Discord takes
/// by itself: an `Option<f32>`, whose word is 0 for none. What draws it reads
/// both words, and gives the length on as its fourth parameter.
fn max_height(cx: &Ctx, size: u32) -> Pick {
    const NEAR: usize = 40;
    let draws = only(cx.functions_using(PART))?;
    let field = |i: &Instruction, op| i.mnemonic() == op && i.op0_kind() == OpKind::Register && i.op1_kind() == OpKind::Memory && i.memory_size().size() == 4;
    let read = draws.ins.windows(2).enumerate().filter_map(|(n, two)| {
        let (tag, length) = (&two[0], &two[1]);
        let at = tag.memory_displacement64();
        let pair = field(tag, Mnemonic::Mov) && field(length, Mnemonic::Movss) && tag.memory_base() == length.memory_base();
        let fits = pair && (0x40..u64::from(size)).contains(&at) && length.memory_displacement64() == at + 4;
        let given = |i: &Instruction| i.mnemonic() == Mnemonic::Movaps && i.op0_register() == Register::XMM3 && i.op1_register() == length.op0_register();
        let behind = &draws.ins[n + 2..draws.ins.len().min(n + 2 + NEAR)];
        let asked = behind.iter().any(|i| i.mnemonic() == Mnemonic::Test && i.op0_register() == tag.op0_register() && i.op1_register() == tag.op0_register());
        let last = behind.iter().position(given).is_some_and(|g| behind.get(g + 1).is_some_and(Instruction::is_call_near));
        (fits && asked && last).then_some(at as u32)
    });
    only(read.collect::<BTreeSet<_>>())
}

/// How a dialog knows how far it is scrolled.
struct Scroll {
    /// Makes what keeps that, with one count.
    new: u32,
    /// Gives it to an element.
    track: u32,
    /// In it: where the offset is kept, in that the vertical one, where the
    /// element is, and how far it can be scrolled.
    at: [u32; 4],
}

fn scroll(cx: &Ctx, dialog: Dialog) -> Option<Scroll> {
    const NEAR: usize = 8;
    let draws = only(cx.functions_using(BODY)).ok()?;
    let is_load = |i: &Instruction| i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.op1_kind() == OpKind::Memory && i.memory_size().size() == 8;
    // The dialog keeps one, so it counts it before giving it on.
    let given = draws.calls().into_iter().filter_map(|c| {
        let args = draws.args(c.index);
        let at = last_write(args, Register::RDX).filter(|i| is_load(i))?.memory_displacement64();
        let counted = args[args.len().saturating_sub(NEAR)..].iter().any(|i| i.mnemonic() == Mnemonic::Inc && i.memory_base() == Register::RDX);
        (counted && (0x100..u64::from(dialog.size)).contains(&at)).then_some((c.target, at))
    });
    let (track, field) = only(given.collect::<BTreeSet<_>>()).ok()?;
    let made = cx.code(dialog.new)?.calls().into_iter().filter_map(|c| cx.code(c.target)).filter_map(|code| {
        let kept = code.ins.iter().position(|i| store(i).is_some_and(|s| !s.on_stack() && s.offset as u64 == field && s.size == 8))?;
        let from = code.ins[kept].op1_register();
        let copy = code.ins[..kept].iter().rposition(|i| i.op0_kind() == OpKind::Register && i.op0_register() == from && i.mnemonic() != Mnemonic::Push)?;
        let from_call = code.ins[copy].mnemonic() == Mnemonic::Mov && code.ins[copy].op1_register() == Register::RAX;
        let call = code.ins[..copy].iter().rposition(|i| i.mnemonic() != Mnemonic::Nop).filter(|_| from_call)?;
        code.calls().into_iter().find(|c| c.index == call).map(|c| c.target)
    });
    let new = only(made.collect::<BTreeSet<_>>()).ok()?;
    Some(Scroll { new, track, at: scroll_fields(cx, new)? })
}

/// What asks for each of them stands near what makes it.
fn scroll_fields(cx: &Ctx, new: u32) -> Option<[u32; 4]> {
    const NEARBY: u32 = 0x400;
    let mut near = Vec::new();
    let mut rva = new.saturating_sub(NEARBY);
    while rva < new + NEARBY {
        rva = match cx.pdata.containing(rva) {
            Some(f) => {
                near.extend(cx.code(f.begin));
                f.end.max(rva + 1)
            }
            None => rva + 1,
        };
    }
    let load = |c: &Code, reg: Register, base: Register| {
        let mut all = c.ins.iter().filter(|i| i.mnemonic() == Mnemonic::Mov && i.op0_register() == reg && i.op1_kind() == OpKind::Memory && i.memory_base() == base);
        all.next().map(|i| i.memory_displacement64() as u32).filter(|_| all.next().is_none())
    };
    // Two floats next to each other: the register with their address, and
    // where the second one is.
    let pair = |c: &Code| {
        let (one, two) = c.ins.iter().zip(c.ins.iter().skip(1)).find(|(a, b)| {
            [a, b].iter().all(|i| i.mnemonic() == Mnemonic::Movss && i.op1_kind() == OpKind::Memory)
                && (a.op0_register(), b.op0_register()) == (Register::XMM0, Register::XMM1)
        })?;
        let at = two.memory_displacement64();
        (one.memory_base() == two.memory_base() && one.memory_displacement64() + 4 == at).then_some((two.memory_base(), at as u32))
    };
    // The offset is behind a second pointer, as others share it.
    let offset = only(near.iter().filter_map(|c| {
        let (inner, y) = pair(c)?;
        let shared = c.ins.iter().find(|i| i.mnemonic() == Mnemonic::Mov && i.op0_register() == inner && i.op1_kind() == OpKind::Memory)?;
        let outer = shared.memory_base();
        (load(c, outer, Register::RCX) == Some(0) && shared.memory_displacement64() > 0).then_some((shared.memory_displacement64() as u32, y))
    })).ok()?;
    let max = only(near.iter().filter_map(|c| {
        let (inner, height) = pair(c)?;
        (load(c, inner, Register::RCX) == Some(0)).then_some(height - 4)
    })).ok()?;
    let bounds = only(near.iter().filter_map(|c| {
        let read = c.ins.iter().find(|i| i.mnemonic() == Mnemonic::Movups && i.op0_register() == Register::XMM0)?;
        let [kept] = c.object_stores()[..] else { return None };
        let whole = kept.size == 16 && kept.offset == 0 && kept.base == Register::RCX;
        (whole && load(c, read.memory_base(), Register::RDX) == Some(0)).then_some(read.memory_displacement64() as u32)
    })).ok()?;
    (bounds + 0x10 == max).then_some([offset.0, offset.1, bounds, max])
}

/// Where a dialog says how its body is drawn: 0 scrolls all of it, 1 is the
/// same without scrolling, 2 leaves both that and the room around to what is
/// inside.
fn body_mode(cx: &Ctx, size: u32) -> Pick {
    let draws = only(cx.functions_using(BODY))?;
    let mut asked: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
    for i in &draws.ins {
        if i.mnemonic() == Mnemonic::Cmp && i.op0_kind() == OpKind::Memory && i.memory_size().size() == 1 && (0x100..u64::from(size)).contains(&i.memory_displacement64()) {
            asked.entry(i.memory_displacement64()).or_default().extend(i.try_immediate(1).ok());
        }
    }
    only(asked.into_iter().filter(|(_, with)| *with == BTreeSet::from([0, 1, 2])).map(|(at, _)| at as u32))
}

/// What closes a dialog without asking further, and the function with a flag
/// behind it: a click on a button goes to the first, on the X to the second.
fn closer(cx: &Ctx) -> Pick<(u32, u32)> {
    let found = cx.functions_using(DIALOG).into_iter().filter_map(|code| {
        let jump = (0..code.ins.len()).find(|&i| {
            code.tail_jump(i).is_some() && cx.passes_str(code.args(i), Register::RDX, Register::R8, DIALOG)
        })?;
        let wrapper = code.tail_jump(jump)?;
        let knows = code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Cmp && i.op0_register() == Register::RAX && i.try_immediate(1).ok() == Some(ACT_CLOSE));
        let flag = |args: &[Instruction]| {
            last_write(args, Register::R9L).is_some_and(|i| i.op1_kind() == OpKind::Memory && i.memory_displacement64() == 8 && i.memory_size().size() == 1)
        };
        // The handler gets its own data, the message and the app, and no
        // window: what comes third goes to the closing function as its fifth.
        let third = code.ins.iter().take_while(|i| !i.is_call_near()).find(|i| {
            i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.op1_register() == Register::R8
        });
        let app = third?.op0_register();
        let gives_app = |args: &[Instruction]| {
            args.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.memory_base() == Register::RSP && i.memory_displacement64() == 0x20 && i.op1_register() == app)
        };
        let closes = code.calls().into_iter().filter(|c| {
            let args = code.args(c.index);
            flag(args) && cx.passes_str(args, Register::RDX, Register::R8, DIALOG)
        });
        let close = only(closes.filter(|c| gives_app(code.args(c.index))).map(|c| c.target)).ok()?;
        let inner = cx.code(wrapper)?;
        let [call] = inner.calls()[..] else { return None };
        (knows && call.target == close && sets(inner.args(call.index), Register::R9L, 1)).then_some((wrapper, close))
    });
    only(found)
}

/// What gives a window's layer for dialogs, if there is one, and what frees it.
fn host(cx: &Ctx) -> Pick<(u32, u32)> {
    let mut users = Vec::new();
    for text in NO_LAYERS {
        users.push(only(cx.functions_using(text))?);
    }
    let drops = |code: &Code| {
        let kind = |i: &Instruction| {
            i.mnemonic() == Mnemonic::Cmp && i.op0_kind() == OpKind::Memory && i.memory_base() == Register::RCX && i.memory_displacement64() == 0 && i.memory_size().size() == 4
        };
        let counts = code.ins.iter().filter(|i| i.mnemonic() == Mnemonic::Dec && i.memory_size().size() == 8);
        code.ins.iter().any(kind) && counts.count() == 2
    };
    let host = |code: &Code| {
        // `if let Some(host)`: the tag is a word, the host behind it.
        let hosts = code.calls().into_iter().filter(|c| {
            let Some(out) = last_write(code.args(c.index), Register::RCX).filter(|i| i.mnemonic() == Mnemonic::Lea) else { return false };
            let after: Vec<&Instruction> = code.ins[c.index + 1..].iter().filter(|i| i.mnemonic() != Mnemonic::Nop).take(3).collect();
            let [test, jump, value] = after[..] else { return false };
            let at = |i: &Instruction, off: u64| i.memory_base() == out.memory_base() && i.memory_displacement64() == out.memory_displacement64().wrapping_add(off);
            test.mnemonic() == Mnemonic::Cmp && at(test, 0) && test.try_immediate(1).ok() == Some(1)
                && jump.mnemonic() == Mnemonic::Jne
                && value.mnemonic() == Mnemonic::Lea && at(value, 8)
        });
        only(hosts.map(|c| c.target))
    };
    let (one, other) = (host(&users[0])?, host(&users[1])?);
    let calls = |code: &Code| -> BTreeSet<u32> { code.calls().iter().map(|c| c.target).collect() };
    let both: Vec<u32> = calls(&users[0]).intersection(&calls(&users[1])).copied().collect();
    let drop = only(both.into_iter().filter(|&t| cx.code(t).is_some_and(|c| drops(&c))))?;
    if one == other { Ok((one, drop)) } else { Err(Status::Missing) }
}

/// What looks for an open dialog: its number and version, or 0.
fn entity(cx: &Ctx, wrapper: u32, drop: u32) -> Pick {
    let found = cx.functions_using(FOUND).into_iter().filter_map(|code| {
        let [find, close] = code.calls()[..] else { return None };
        let given = [find, close].iter().all(|c| cx.passes_str(code.args(c.index), Register::RDX, Register::R8, FOUND));
        let after = code.ins[find.index + 1..].iter().find(|i| i.mnemonic() != Mnemonic::Nop)?;
        let tested = after.mnemonic() == Mnemonic::Test && after.op0_register() == Register::EAX && after.op1_register() == Register::EAX;
        let version = code.ins[find.index..close.index].iter().any(|i| i.mnemonic() == Mnemonic::Cmp && i.op0_register() == Register::EDX);
        let frees = (0..code.ins.len()).any(|i| code.tail_jump(i) == Some(drop));
        (given && tested && version && frees && close.target == wrapper).then_some(find.target)
    });
    only(found)
}

/// What gets every message from inside a dialog, borrowed as a pointer to a
/// value and its vtable, and ends the program at any other type. With it goes
/// the address of the id of the type it wants.
fn receiver(cx: &Ctx) -> Pick<(u32, u32)> {
    let found = cx.functions_using(EVENT).into_iter().filter_map(|code| {
        let gives_up = code.calls().into_iter().any(|c| cx.passes_str(code.args(c.index), Register::RCX, Register::RDX, EVENT));
        let compare = only(code.ins.iter().filter(|i| i.mnemonic() == Mnemonic::Pcmpeqb && i.is_ip_rel_memory_operand())).ok()?;
        let id = u32::try_from(compare.ip_rel_memory_address()).ok().filter(|&at| cx.bytes(at, 16).is_some())?;
        // The message comes second.
        let message = code.ins.iter().take_while(|i| !i.is_call_near()).any(|i| {
            i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Memory && i.memory_base() == Register::RDX && i.memory_displacement64() == 0
        });
        (gives_up && message && code.has_movable_prologue()).then_some((code.begin, id))
    });
    only(found)
}

/// A vtable of a click as `dyn Any`: what receives it compares its type with a
/// constant. The program has many that give the same, so any will do.
fn act(cx: &Ctx) -> Pick {
    let ids = cx.functions_using(ACT).into_iter().filter_map(|code| {
        let compare = code.ins.iter().find(|i| i.mnemonic() == Mnemonic::Pcmpeqb && i.is_ip_rel_memory_operand())?;
        cx.bytes(u32::try_from(compare.ip_rel_memory_address()).ok()?, 16)
    });
    let id = only(ids.collect::<BTreeSet<_>>())?;
    let gives = |at: u32| {
        cx.code(at).is_some_and(|c| {
            let [_, load, write, ..] = c.ins[..] else { return false };
            let loaded = load.is_ip_rel_memory_operand().then(|| load.ip_rel_memory_address() as u32);
            loaded.and_then(|at| cx.bytes(at, 16)) == Some(id) && write.memory_base() == Register::RCX && write.memory_displacement64() == 0
        })
    };
    let rdata = cx.pe.section(".rdata").ok_or(Status::Missing)?;
    let layout = ACT_LAYOUT.map(u64::to_le_bytes).concat();
    let tables = memchr::memmem::find_iter(cx.pe.section_bytes(rdata), &layout).filter_map(|at| (rdata.rva + at as u32).checked_sub(8));
    tables.filter(|t| t % 8 == 0).find(|t| cx.ptr_at(t + 0x18).is_some_and(gives)).ok_or(Status::Missing)
}

#[derive(Clone, Copy)]
struct Picture {
    make: u32,
    add: u32,
    alloc: u32,
    size: u32,
    radius: u32,
}

/// Makes a picture from an address, a width and a height, and puts it into a
/// new element.
fn picture(cx: &Ctx) -> Pick<Picture> {
    let made = cx.functions_using(PICTURE).into_iter().filter_map(|code| {
        let calls = code.calls();
        let [_, make, add] = calls.get(..3)? else { return None };
        let out = last_write(code.args(make.index), Register::RCX)?;
        let given = last_write(code.args(add.index), Register::RDX)?;
        let same = [out, given].iter().all(|i| i.mnemonic() == Mnemonic::Lea)
            && (out.memory_base(), out.memory_displacement64()) == (given.memory_base(), given.memory_displacement64());
        let height = code.args(make.index).iter().filter_map(store).any(|s| s.base == Register::RSP && s.offset == 0x20 && s.size == 4);
        let width = last_write(code.args(make.index), Register::XMM3).is_some();
        // Width, height and corners stand next to each other.
        let stores = cx.code(make.target)?.object_stores();
        let sides = stores.windows(3).find(|w| {
            w.iter().all(|s| s.size == 4)
                && (w[1].offset, w[2].offset) == (w[0].offset + 4, w[0].offset + 8)
                && w[..2].iter().all(|s| matches!(s.value, Value::Reg(_)))
                && w[2].value == Value::Imm(0)
        })?;
        let adder = cx.code(add.target)?;
        let calls = adder.calls();
        let size = calls.iter().find_map(|c| last_write(adder.args(c.index), Register::R8)?.try_immediate(1).ok())?;
        let alloc = calls.iter().find(|c| {
            let args = adder.args(c.index);
            sets(args, Register::RCX, size + COUNTERS) && sets(args, Register::RDX, 8)
        })?;
        let fits = same && height && width && (0x40..0x200).contains(&size);
        fits.then_some(Picture { make: make.target, add: add.target, alloc: alloc.target, size: size as u32, radius: sides[2].offset as u32 })
    });
    only(made)
}

/// Where the theme has the colour `name`: they stand in the order of the names,
/// four bytes each. Right only if the settings page takes `known` from there.
fn color(cx: &Ctx, table: u32, name: &str) -> Option<u32> {
    const MOST: u32 = 4096;
    let mut last: &[u8] = &[];
    for n in 0..MOST {
        let text = cx.str_at(table.checked_add(n * 16)?)?;
        if text <= last {
            return None;
        }
        if text == name.as_bytes() {
            return Some(n * 4);
        }
        last = text;
    }
    None
}

/// The lists of the names. The program has more than one copy.
fn color_tables(cx: &Ctx, known: &BTreeMap<String, u32>) -> Vec<u32> {
    let agrees = |table: &u32| {
        [("text-strong", "theme.text_strong"), ("text-muted", "theme.text_muted")]
            .iter()
            .all(|(name, constant)| known.get(*constant).is_some_and(|at| color(cx, *table, name) == Some(*at)))
    };
    cx.refs.strings(FIRST_COLOR).iter().flat_map(|&text| cx.pointers_to(text)).filter(agrees).collect()
}

/// Puts a function on an element that every click in it goes through. One that
/// is already there stays and comes first.
fn maps_clicks(code: &Code, deref_mut: u32) -> bool {
    let calls = code.calls();
    let muts: Vec<usize> = calls.iter().filter(|c| c.target == deref_mut).map(|c| c.index).collect();
    let [first, second] = muts[..] else { return false };
    // Discord counts the function, which comes as a reference.
    let counts = code.ins[..first].windows(2).any(|w| {
        w[0].memory_base() == Register::RCX && w[0].memory_displacement64() == 0 && w[1].mnemonic() == Mnemonic::Inc && w[1].memory_base() == w[0].op0_register()
    });
    let joins = calls.iter().any(|c| {
        let args = code.args(c.index);
        c.index > first && c.index < second && sets(args, Register::RCX, BOTH_MAPS) && sets(args, Register::RDX, 8)
    });
    let moves = |i: &Instruction| i.mnemonic() == Mnemonic::Mov && i.memory_size().size() == 8 && i.memory_base() != Register::RBP && i.memory_base() != Register::RSP;
    let taken: Vec<u64> = code.ins[first + 1..]
        .iter()
        .take_while(|i| !i.is_call_near())
        .filter(|i| moves(i) && i.op1_kind() == OpKind::Memory && i.memory_base() == Register::RAX)
        .map(Instruction::memory_displacement64)
        .collect();
    let [old, vtable] = taken[..] else { return false };
    let put: Vec<u64> = code.ins[second + 1..]
        .iter()
        .filter(|i| moves(i) && i.op0_kind() == OpKind::Memory)
        .map(Instruction::memory_displacement64)
        .collect();
    counts && joins && vtable == old + 8 && put == [old, vtable]
}

/// The four steps of `format-bar.hover`, which knows one colour only: the
/// element's fields, a style with nothing in it, that with a background, and
/// putting it into the fields. With them goes the size of a style.
fn hover(cx: &Ctx, hover: u32) -> Option<([u32; 4], u32)> {
    let [fields, style, tint, set] = cx.code(hover)?.calls()[..] else { return None };
    // Moves the style in and out.
    let tints = cx.code(tint.target)?;
    let moved: Vec<u64> = tints.calls().iter().filter_map(|c| last_write(tints.args(c.index), Register::R8)?.try_immediate(1).ok()).collect();
    let [size, again] = moved[..] else { return None };
    let fits = size == again && (0x100..0x400).contains(&size);
    fits.then_some(([fields.target, style.target, tint.target, set.target], size as u32))
}

/// What underlines the text in such a style of `size`: one pixel, no colour of
/// its own, not wavy.
fn underline(cx: &Ctx, size: u32) -> Pick {
    const ONE: u32 = 0x3F80_0000;
    /// From the colour to the thickness, and from there to the flag for waves.
    const THICKNESS: i64 = 0x14;
    const WAVY: i64 = 4;
    let text = cx.pe.section(".text").ok_or(Status::Missing)?;
    // The end of one store and the start of the next, both through rax.
    let thick = [&ONE.to_le_bytes()[..], &[0xC6, 0x80]].concat();
    let hits = memchr::memmem::find_iter(cx.pe.section_bytes(text), &thick).map(|at| text.rva + at as u32);
    let begins: BTreeSet<u32> = hits.filter_map(|at| Some(cx.pdata.containing(at)?.begin)).collect();
    let fits = |c: &Code| {
        let [color, thick, wavy] = c.object_stores()[..] else { return false };
        let at = color.offset;
        [color.constant(), thick.constant(), wavy.constant()] == [(at, 4, Some(0)), (at + THICKNESS, 4, Some(ONE.into())), (at + THICKNESS + WAVY, 1, Some(0))]
            && c.calls().last().is_some_and(|l| sets(c.args(l.index), Register::R8, size.into()))
            && takes(cx, c, 2)
    };
    only(begins.into_iter().filter_map(|begin| cx.code(begin)).filter(fits).map(|c| c.begin))
}

impl Finish for Modal {
    fn callers_of(&self) -> Vec<u32> {
        self.style.deref_mut.into_iter().collect()
    }

    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        let tables = color_tables(cx, &out.constants);
        out.functions.extend(self.picks.functions);
        out.constants.extend(self.picks.constants);
        let hover = out.functions.get("format-bar.hover").and_then(|h| hover(cx, (*h).ok()?));
        for (n, role) in ["modal.hover_fields", "modal.hover_style", "modal.hover_tint", "modal.hover_set"].into_iter().enumerate() {
            out.functions.insert(role, hover.map(|h| h.0[n]).ok_or(Status::Missing));
        }
        out.functions.insert("modal.hover_underline", hover.ok_or(Status::Missing).and_then(|h| underline(cx, h.1)));
        out.constants.extend(hover.map(|h| ("modal.hover_size".to_string(), h.1)));
        for (name, constant) in COLORS {
            if let Ok(Some(at)) = only(tables.iter().map(|&t| color(cx, t, name)).collect::<BTreeSet<_>>()) {
                out.constants.insert(constant.to_string(), at);
            }
        }
        let kit::Style { deref_mut: Some(deref_mut), display: Some(display), gap: Some(gap) } = self.style else { return };
        let callers: BTreeSet<u32> = sites
            .iter()
            .filter(|&&(_, target)| target == deref_mut)
            .filter_map(|&(at, _)| Some(cx.pdata.containing(at).filter(|f| f.end - f.begin < SETTER_MAX)?.begin))
            .collect();
        let setters: Vec<(Code, Vec<Store>)> = callers
            .into_iter()
            .filter_map(|begin| cx.code(begin))
            .filter(|c| c.calls().first().is_some_and(|first| first.target == deref_mut))
            .map(|c| {
                let stores = c.object_stores();
                (c, stores)
            })
            .collect();
        let mut put = |role: &'static str, fits: &dyn Fn(&Code, &[Store]) -> bool| {
            out.functions.insert(role, only(setters.iter().filter(|(c, s)| fits(c, s)).map(|(c, _)| c.begin)));
        };
        let one = |s: &[Store], want| matches!(s, [s] if s.constant() == want);
        put("modal.items_center", &|_, s| one(s, (display + ALIGN_ITEMS, 1, Some(CENTER))));
        put("modal.justify_center", &|_, s| one(s, (display + JUSTIFY, 1, Some(CENTER))));
        put("modal.absolute", &|_, s| one(s, (display + POSITION, 1, Some(ABSOLUTE))));
        put("modal.map_clicks", &|c, _| maps_clicks(c, deref_mut));
        // Two switches come along, kept in one number.
        let switches = |c: &Code| {
            let taken: BTreeSet<_> = c.ins.iter().take_while(|i| !i.is_call_near()).filter(|i| i.mnemonic() == Mnemonic::Mov).map(Instruction::op1_register).collect();
            [Register::DL, Register::R8L].iter().all(|r| taken.contains(r))
        };
        put("modal.scroll_y", &|c, s| {
            matches!(s, [kept, y] if kept.size == 8 && matches!(kept.value, Value::Reg(_)) && y.constant() == (display + OVERFLOW_Y, 1, Some(SCROLL))) && switches(c)
        });
        // A number of pixels comes in xmm1.
        let pixels = |c: &Code| c.ins.iter().take_while(|i| !i.is_call_near()).any(|i| matches!(i.mnemonic(), Mnemonic::Movaps | Mnemonic::Movdqa) && i.op1_register() == Register::XMM1);
        let full = |c: &Code| c.ins.iter().any(|i| i.try_immediate(1).ok() == Some(FULL));
        put("modal.width", &|c, s| one(s, (gap + WIDTH, 8, None)) && pixels(c));
        put("modal.height", &|c, s| one(s, (gap + HEIGHT, 8, None)) && pixels(c));
        put("modal.full_width", &|c, s| one(s, (gap + WIDTH, 8, None)) && full(c));
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::super::super::kit::tests::{byte, image as kit_image, setter, DISPLAY};
    use super::*;
    use crate::report::Status::{Ambiguous, Missing};
    use Op::{Call, Jmp, Lea, Rip};

    const RET: &[u8] = &[0xC3];
    /// mov [rsp+20h],rsi
    const GIVE_APP: &[u8] = &[0x48, 0x89, 0x74, 0x24, 0x20];
    /// As in the kit's own image.
    const GAP: u32 = 0x120;
    /// Unlike the real ones.
    const VIEW: u32 = 0x4C0;
    const SIZE: u32 = 0x480;
    const PICTURE_SIZE: u32 = 0x98;
    // push rbp; push r15; push r14; push rsi; push rdi; push rbx; sub rsp,148h; lea rbp,[rsp+80h];
    // mov qword [rbp+0C0h],-2
    const RECEIVE: &[u8] = &[0x55, 0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0x48, 1, 0, 0, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0, 0, 0, 0x48, 0xC7, 0x85, 0xC0, 0, 0, 0, 0xFE, 0xFF, 0xFF, 0xFF];
    const MESSAGE: &[u8] = &[0x48, 0x8B, 0x02]; // mov rax,[rdx]
    const NO_HEADER: &[u8] = &[0x66, 0x41, 0xC7, 0x86, 0x6B, 4, 0, 0, 1, 1]; // mov word [r14+46Bh],101h
    const HAS_HEADER: &[u8] = &[0x0F, 0xB6, 0x8E, 0x6B, 4, 0, 0]; // movzx ecx,byte [rsi+46Bh]
    // mov ebx,[rsi+100h]; movss xmm6,[rsi+104h]
    const MOST: &[u8] = &[0x8B, 0x9E, 0, 1, 0, 0, 0xF3, 0x0F, 0x10, 0xB6, 4, 1, 0, 0];
    const GIVES_MOST: &[u8] = &[0x0F, 0x28, 0xDE]; // movaps xmm3,xmm6
    const SCROLL: u32 = 0x278;
    const KEEP_PIXELS: &[u8] = &[0x0F, 0x28, 0xF1]; // movaps xmm6,xmm1
    const SWITCHES: &[u8] = &[0x44, 0x88, 0xC6, 0x88, 0xD3]; // mov sil,r8b; mov bl,dl

    fn len(text: &str) -> Op {
        with32(&[0x41, 0xB8], text.len() as u32, &[]) // mov r8d,len
    }

    /// `mov [rsp+at],rdi`
    fn arg(at: u8) -> Op {
        b(&[0x48, 0x89, 0x7C, 0x24, at])
    }

    /// `mov [rax+off],rcx`
    fn rcx(off: u32) -> Op {
        with32(&[0x48, 0x89, 0x88], off, &[])
    }

    /// movss xmm0,[rax+50h]; movss xmm1,[rax+54h]
    const MAX: &[u8] = &[0xF3, 0x0F, 0x10, 0x40, 0x50, 0xF3, 0x0F, 0x10, 0x48, 0x54];
    const BOUNDS: &[u8] = &[0x0F, 0x10, 0x40, 0x40];

    /// mov rdx,[rcx+..]
    fn own_scroll() -> Op {
        with32(&[0x48, 0x8B, 0x91], SCROLL, &[])
    }

    fn pixels(stores: Vec<Op>) -> Vec<Op> {
        [vec![b(KEEP_PIXELS)], setter(stores)].concat()
    }

    /// cmp byte [rax+479h],n
    fn asks_mode(n: u8) -> Op {
        with32(&[0x80, 0xB8], 0x479, &[n])
    }

    /// mov r8d,240h
    fn style_size() -> Op {
        with32(&[0x41, 0xB8], 0x240, &[])
    }

    /// mov rsi,rcx; mov rcx,rdx; ..; mov dword [rax+0B0h],0; mov dword [rax+0C4h],1.0; mov byte [rax+0C8h],wavy
    fn underlines(wavy: u8) -> Vec<Op> {
        let line = [&[0xC7, 0x80, 0xB0, 0, 0, 0, 0, 0, 0, 0, 0xC7, 0x80, 0xC4, 0, 0, 0, 0, 0, 0x80, 0x3F, 0xC6, 0x80, 0xC8, 0, 0, 0][..], &[wavy]].concat();
        vec![b(&[0x48, 0x89, 0xCE, 0x48, 0x89, 0xD1]), Call("m_other"), b(&line), style_size(), Call("m_moves"), b(RET)]
    }

    fn scroll(how: u8) -> Vec<Op> {
        [vec![b(SWITCHES)], setter(vec![rcx(0x90), byte(DISPLAY - 6, how)])].concat()
    }

    fn image() -> Image {
        let mut i = kit_image();
        let (dialog, found, act, picture) = (i.string(DIALOG), i.string(FOUND), i.string(ACT), i.string(PICTURE));
        let layers = NO_LAYERS.map(|t| i.string(t));
        for name in ["m_other", "m_moves", "m_free", "m_alloc", "m_push", "m_entity"] {
            i.func(name, vec![b(RET)]);
        }

        let title = b(&[0x4C, 0x8D, 0x4D, 0x90]); // lea r9,[rbp-70h]
        let body = [arg(0x20), arg(0x28), arg(0x30), arg(0x38), Lea(Reg::Rdx, dialog), title, len(DIALOG), Call("m_new")];
        i.func("m_builder", [&body[..], &[with32(&[0xC6, 0x82], SIZE, &[1]), Call("m_moves"), b(RET)]].concat());
        // mov [rsi+..],rax for what `new` is given, and three words of its own
        let kept = (0..7).map(|n| with32(&[0x48, 0x89, 0x86], VIEW - 0x38 + n * 8, &[]));
        i.func("m_new", [Call("m_inner"), with32(&[0x41, 0xB8], VIEW - 0x38, &[]), Call("m_moves")].into_iter().chain(kept).chain([b(RET)]).collect());
        i.func("m_open", vec![with32(&[0x41, 0xB8], VIEW, &[]), Call("m_moves"), b(RET)]);
        i.func("m_opener", vec![Call("m_builder"), arg(0x20), Lea(Reg::Rdx, dialog), len(DIALOG), Call("m_open"), b(RET)]);

        i.func(
            "m_clicked",
            vec![
                b(&[0x4C, 0x89, 0xC6]),    // mov rsi,r8
                b(&[0x48, 0x83, 0xF8, 3]), // cmp rax,3
                b(&[0x44, 0x8A, 0x4B, 8]), // mov r9b,[rbx+8]
                b(GIVE_APP),
                Lea(Reg::Rdx, dialog),
                len(DIALOG),
                Call("m_close"),
                Lea(Reg::Rdx, dialog),
                len(DIALOG),
                Jmp("m_close_all"),
            ],
        );
        i.func("m_close_all", vec![b(&[0x41, 0xB1, 1]), Call("m_close"), b(RET)]); // mov r9b,1
        i.func("m_close", vec![Call("m_other"), b(RET)]);

        i.func("m_host", vec![Call("m_other"), b(RET)]);
        // cmp dword [rcx],0; dec qword [rax]; dec qword [rax]
        i.func("m_drop", vec![b(&[0x83, 0x39, 0, 0x48, 0xFF, 0x08, 0x48, 0xFF, 0x08]), Call("m_free"), b(RET)]);
        for (name, text) in [("m_layers1", layers[0]), ("m_layers2", layers[1])] {
            i.func(
                name,
                vec![
                    b(&[0x48, 0x8D, 0x4D, 0xA0]), // lea rcx,[rbp-60h]
                    Call("m_host"),
                    b(&[0x83, 0x7D, 0xA0, 1, 0x75, 0, 0x48, 0x8D, 0x75, 0xA8]), // cmp dword [rbp-60h],1; jne; lea rsi,[rbp-58h]
                    Lea(Reg::Rdx, text),
                    Call("m_other"),
                    Call("m_drop"),
                    b(RET),
                ],
            );
        }
        i.func(
            "m_found",
            vec![
                Lea(Reg::Rdx, found),
                len(FOUND),
                Call("m_entity"),
                b(&[0x85, 0xC0, 0x3B, 0x57, 4]), // test eax,eax; cmp edx,[rdi+4]
                Lea(Reg::Rdx, found),
                len(FOUND),
                Call("m_close_all"),
                Jmp("m_drop"),
            ],
        );

        let [id, same, other] = [[1, 2], [1, 2], [1, 3]].map(|w| i.words(&w));
        // pcmpeqb xmm0,[id]
        i.func("m_receiver", vec![Rip(&[0x66, 0x0F, 0x74, 0x05], id), Lea(Reg::Rcx, act), Call("m_other"), b(RET)]);
        let event = i.string(EVENT);
        i.func(
            "m_receive",
            vec![
                b(RECEIVE),
                b(MESSAGE),
                Call("m_other"),
                Rip(&[0x66, 0x0F, 0x74, 0x05], other),
                Lea(Reg::Rcx, event),
                with32(&[0xBA], EVENT.len() as u32, &[]), // mov edx,len
                Call("m_other"),
                b(RET),
            ],
        );
        for (name, id) in [("m_type", same), ("m_type2", other)] {
            // mov rax,rcx; movups xmm0,[id]; movups [rcx],xmm0
            i.leaf(name, vec![b(&[0x48, 0x89, 0xC8]), Rip(&[0x0F, 0x10, 0x05], id), b(&[0x0F, 0x11, 0x01, 0xC3])]);
        }
        i.box_vtable(0x30, 8, &[(0x18, "m_type2")]);
        i.box_vtable(0x30, 8, &[(0x18, "m_type")]);
        i.box_vtable(0x30, 8, &[(0x18, "m_type")]);

        let (headerless, part) = (i.string(HEADERLESS), i.string(PART));
        i.func("m_headerless", vec![Lea(Reg::Rdx, headerless), Call("m_other"), b(NO_HEADER), b(RET)]);
        let limited = [b(MOST), Call("m_other"), b(&[0x85, 0xDB]), b(GIVES_MOST), Call("m_other")]; // test ebx,ebx
        i.func("m_draw", [&[b(HAS_HEADER), Lea(Reg::Rdx, part), Call("m_other")][..], &limited, &[b(RET)]].concat());
        let body = i.string(BODY);
        let gives = [own_scroll(), b(&[0x48, 0xFF, 0x02]), own_scroll(), b(&[0x48, 0x89, 0xC1]), Call("m_track")]; // inc [rdx]; mov rcx,rax
        i.func("m_body", [&[asks_mode(2), asks_mode(0), Lea(Reg::Rdx, body), Call("m_other"), asks_mode(1)][..], &gives, &[b(RET)]].concat());
        i.func("m_track", vec![with32(&[0x48, 0x89, 0x91], 0x2F8, &[]), b(RET)]); // mov [rcx+2F8h],rdx
        // mov rdi,rax; mov [rsi+..],rdi
        i.func("m_inner", vec![Call("m_scrolls"), b(&[0x90, 0x48, 0x89, 0xC7]), Call("m_other"), with32(&[0x48, 0x89, 0xBE], SCROLL, &[]), b(RET)]);
        i.func("m_scroll_max", vec![b(&[0x48, 0x8B, 0x01]), b(MAX), b(RET)]); // mov rax,[rcx]
        i.func("m_scrolls", vec![Call("m_alloc"), b(RET)]);
        // mov rax,[rdx]; movups xmm0,[rax+40h]; movups [rcx],xmm0
        i.func("m_scroll_bounds", vec![b(&[0x48, 0x8B, 0x02]), b(BOUNDS), b(&[0x0F, 0x11, 0x01]), b(RET)]);
        // mov r8,[rcx]; mov rdx,[r8+30h]; movss xmm0,[rdx+18h]; movss xmm1,[rdx+1Ch]
        i.func("m_scroll_offset", vec![b(&[0x4C, 0x8B, 0x01, 0x49, 0x8B, 0x50, 0x30, 0xF3, 0x0F, 0x10, 0x42, 0x18, 0xF3, 0x0F, 0x10, 0x4A, 0x1C]), b(RET)]);

        i.func(
            "m_star",
            vec![
                Call("new"),
                b(&[0xC7, 0x44, 0x24, 0x20, 0, 0, 0xA0, 0x42]), // mov dword [rsp+20h],80.0
                b(&[0x48, 0x8D, 0x4D, 0xB0, 0x0F, 0x28, 0xD8]), // lea rcx,[rbp-50h]; movaps xmm3,xmm0
                Call("m_picture"),
                b(&[0x48, 0x8D, 0x55, 0xB0]), // lea rdx,[rbp-50h]
                Call("m_add"),
                Lea(Reg::Rdx, picture),
                Call("m_other"),
                b(RET),
            ],
        );
        i.func(
            "m_picture",
            vec![
                Call("smol_new"),
                with32(&[0xF3, 0x0F, 0x11, 0xB6], 0x80, &[]), // movss [rsi+80h],xmm6
                with32(&[0xF3, 0x0F, 0x11, 0xBE], 0x84, &[]), // movss [rsi+84h],xmm7
                with32(&[0xC7, 0x86], 0x88, &[0; 4]),
                b(RET),
            ],
        );
        i.func(
            "m_add",
            vec![
                with32(&[0x41, 0xB8], PICTURE_SIZE, &[]),
                Call("m_moves"),
                with32(&[0xB9], PICTURE_SIZE + 0x10, &[0xBA, 8, 0, 0, 0]), // mov ecx,..; mov edx,8
                Call("m_alloc"),
                Call("m_push"),
                b(RET),
            ],
        );

        i.func("m_absolute", setter(vec![byte(DISPLAY - 2, 1)]));
        i.func("m_relative", setter(vec![byte(DISPLAY - 2, 0)]));
        i.func("m_scroll", scroll(3));
        // As the formatting toolbar's: white at 10 %.
        i.leaf("m_fields", vec![Jmp("deref_mut")]);
        i.leaf("m_style", vec![b(&[0x48, 0x89, 0xC8, 0xC3])]);
        i.func("m_tint", vec![style_size(), Call("m_moves"), Call("m_other"), style_size(), Call("m_moves"), b(RET)]);
        i.leaf("m_set", vec![b(&[0x48, 0x83, 0xC1, 0x78]), Jmp("m_other")]);
        let white = with32(&[0x41, 0xB8], 0xFFFF_FF1A, &[]);
        i.func("m_hover", vec![b(&[0x48, 0x8B, 0x01]), Call("m_fields"), Call("m_style"), white, Call("m_tint"), Call("m_set"), b(RET)]);
        i.func("m_underline", underlines(0));
        i.func("m_wavy", underlines(1));
        i.func("m_hidden", setter(vec![byte(DISPLAY - 6, 2)]));
        i.func("m_width", pixels(vec![rcx(GAP + 0x30)]));
        i.func("m_height", pixels(vec![rcx(GAP + 0x38)]));
        i.func("m_full", setter(vec![b(&[0x48, 0xB9, 2, 0, 0, 0, 0, 0, 0x80, 0x3F]), rcx(GAP + 0x30)])); // mov rcx,100 %
        i.func(
            "m_map",
            vec![
                b(&[0x48, 0x8B, 0x01, 0x48, 0xFF, 0x00]), // mov rax,[rcx]; inc qword [rax]
                Call("deref_mut"),
                with32(&[0x48, 0x8B, 0x88], 0xC8, &[]), // mov rcx,[rax+C8h]
                with32(&[0x48, 0x8B, 0x90], 0xD0, &[]), // mov rdx,[rax+D0h]
                b(&[0xB9, 0x30, 0, 0, 0, 0xBA, 8, 0, 0, 0]), // mov ecx,30h; mov edx,8
                Call("m_alloc"),
                Call("deref_mut"),
                with32(&[0x48, 0x89, 0x81], 0xC8, &[]), // mov [rcx+C8h],rax
                with32(&[0x48, 0x89, 0x81], 0xD0, &[]),
                b(RET),
            ],
        );

        let names = [FIRST_COLOR, "background-mod-normal", "border-subtle", "status-danger", "text-default", "text-link"];
        // The kit's own image has the muted text at 30h and the strong one at 40h.
        let table: Vec<String> = names
            .map(String::from)
            .into_iter()
            .chain((6..12).map(|n| format!("text-m{n:02}")))
            .chain(["text-muted".into(), "text-n1".into(), "text-n2".into(), "text-n3".into(), "text-strong".into(), "white".into()])
            .collect();
        i.str_table(16, &table);
        i.str_table(16, &table);
        i
    }

    fn run(change: impl FnOnce(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    fn assert_missing(roles: &[&str], why: &str, change: impl FnOnce(&mut Image)) {
        let r = run(change);
        for role in AREA.roles {
            assert_eq!(r.status(role) == Missing, roles.contains(role), "{role}: {why}");
        }
    }

    #[test]
    fn finds_all() {
        let r = run(|_| {});
        let names = [
            "m_host", "m_drop", "m_new", "m_open", "m_close", "m_entity", "m_alloc", "m_picture", "m_add", "items_center",
            "justify_center", "m_width", "m_height", "m_full", "m_map", "m_receive", "m_absolute", "m_scroll", "m_fields", "m_style", "m_tint", "m_set",
            "m_underline", "m_scrolls", "m_track",
        ];
        assert_eq!(names.len(), AREA.roles.len());
        for (role, name) in AREA.roles.iter().zip(names) {
            r.assert_at(role, name);
        }
        let constant = |name: &str| r.located.constants.get(name).copied();
        assert_eq!((constant("modal.size"), constant("modal.view_size")), (Some(SIZE), Some(VIEW)));
        assert_eq!((constant("modal.picture_size"), constant("modal.picture_radius")), (Some(PICTURE_SIZE), Some(0x88)));
        assert!(constant("modal.act").is_some() && constant("modal.event_id").is_some());
        assert_eq!((constant("theme.background_mod_normal"), constant("theme.status_danger"), constant("theme.text_link")), (Some(4), Some(12), Some(20)));
        assert_eq!(constant("theme.status_positive"), None, "not in the list");
    }

    #[test]
    fn a_dialog_must_be_made_and_opened_as_known() {
        const ROLES: &[&str] = &["modal.new", "modal.open", "modal.new_scroll", "modal.track_scroll"];
        assert_missing(ROLES, "another number of parameters", |i| i.replace("m_builder", arg(0x38), b(&[0x90])));
        assert_missing(ROLES, "a shorter dialog", |i| i.replace("m_open", with32(&[0x41, 0xB8], VIEW, &[]), with32(&[0x41, 0xB8], VIEW - 8, &[])));
        assert_missing(ROLES, "opened under another name", |i| i.replace("m_opener", len(DIALOG), with32(&[0x41, 0xB8], 3, &[])));
        assert_missing(ROLES, "kept elsewhere", |i| i.replace("m_new", with32(&[0x48, 0x89, 0x86], VIEW - 0x30, &[]), b(&[0x90])));
    }

    #[test]
    fn the_switch_for_the_header_is_set_and_asked() {
        let at = |change: &dyn Fn(&mut Image)| run(change).located.constants.get("modal.no_header").copied();
        assert_eq!(at(&|_| {}), Some(0x46B));
        let other = |bytes: &[u8], n: usize, to: u8| b(&[&bytes[..n], &[to], &bytes[n + 1..]].concat());
        assert_eq!(at(&|i| i.replace("m_headerless", b(NO_HEADER), other(NO_HEADER, 9, 0))), None, "one of the two");
        assert_eq!(at(&|i| i.replace("m_headerless", b(NO_HEADER), other(NO_HEADER, 5, 5))), None, "behind the size");
        assert_eq!(at(&|i| i.replace("m_draw", b(HAS_HEADER), other(HAS_HEADER, 3, 0x6C))), None, "not asked when it draws");
    }

    #[test]
    fn the_most_it_may_be_high_is_asked_when_it_draws() {
        let at = |change: &dyn Fn(&mut Image)| run(change).located.constants.get("modal.max_height").copied();
        assert_eq!(at(&|_| {}), Some(0x100));
        let other = |n: usize, to: u8| b(&[&MOST[..n], &[to], &MOST[n + 1..]].concat());
        assert_eq!(at(&|i| i.replace("m_draw", b(MOST), other(10, 8))), None, "the two are not together");
        assert_eq!(at(&|i| i.replace("m_draw", b(MOST), other(9, 0xBE))), None, "another length is given on");
        assert_eq!(at(&|i| i.replace("m_draw", b(GIVES_MOST), b(&[0x0F, 0x28, 0xD6]))), None, "as another parameter");
        assert_eq!(at(&|i| i.replace("m_draw", b(&[0x85, 0xDB]), b(&[0x85, 0xC0]))), None, "nobody asks whether there is one");
    }

    #[test]
    fn the_body_has_three_ways() {
        let at = |change: &dyn Fn(&mut Image)| run(change).located.constants.get("modal.body_mode").copied();
        assert_eq!(at(&|_| {}), Some(0x479));
        assert_eq!(at(&|i| i.replace("m_body", asks_mode(1), asks_mode(0))), None, "only two");
        assert_eq!(at(&|i| i.replace("m_body", asks_mode(1), asks_mode(3))), None, "others");
    }

    #[test]
    fn a_hover_is_made_in_four_steps() {
        const ROLES: &[&str] = &["modal.hover_fields", "modal.hover_style", "modal.hover_tint", "modal.hover_set", "modal.hover_underline"];
        assert_eq!(run(|_| {}).located.constants.get("modal.hover_size"), Some(&0x240));
        assert_missing(ROLES, "another size", |i| i.ops("m_tint")[3] = with32(&[0x41, 0xB8], 0x248, &[]));
        assert_missing(ROLES, "no hover", |i| i.remove("m_hover"));
    }

    #[test]
    fn a_line_below_the_text_is_thin_and_straight() {
        const ROLE: &[&str] = &["modal.hover_underline"];
        run(|_| {}).assert_at(ROLE[0], "m_underline");
        assert_missing(ROLE, "wavy", |i| i.remove("m_underline"));
        assert_missing(ROLE, "of another style", |i| i.ops("m_underline")[3] = with32(&[0x41, 0xB8], 0x260, &[]));
        assert_eq!(run(|i| i.func("m_underline2", underlines(0))).status(ROLE[0]), Ambiguous);
    }

    #[test]
    fn a_scrolling_area_takes_two_switches() {
        const ROLE: &[&str] = &["modal.scroll_y"];
        assert_missing(ROLE, "hidden", |i| i.replace("m_scroll", byte(DISPLAY - 6, 3), byte(DISPLAY - 6, 2)));
        assert_missing(ROLE, "sideways", |i| i.replace("m_scroll", byte(DISPLAY - 6, 3), byte(DISPLAY - 7, 3)));
        assert_missing(ROLE, "nothing else", |i| i.replace("m_scroll", b(SWITCHES), b(&[0x90])));
        assert_eq!(run(|i| i.func("m_scroll2", scroll(3))).status("modal.scroll_y"), Ambiguous);
    }

    #[test]
    fn what_a_dialog_scrolls_with_is_made_kept_and_given_on() {
        const ROLES: &[&str] = &["modal.new_scroll", "modal.track_scroll"];
        let at = |r: &Run| ["offset", "offset_y", "bounds", "max"].map(|n| r.located.constants.get(&format!("modal.scroll_{n}")).copied());
        assert_eq!(at(&run(|_| {})), [0x30, 0x1C, 0x40, 0x50].map(Some));
        let missing = |why: &str, change: &dyn Fn(&mut Image)| {
            assert_missing(ROLES, why, change);
            assert_eq!(at(&run(change)), [None; 4], "{why}");
        };
        missing("not counted", &|i| i.replace("m_body", b(&[0x48, 0xFF, 0x02]), b(&[0x90])));
        missing("kept elsewhere", &|i| i.replace("m_inner", with32(&[0x48, 0x89, 0xBE], SCROLL, &[]), with32(&[0x48, 0x89, 0xBE], SCROLL + 8, &[])));
        missing("not from a call", &|i| i.replace("m_inner", b(&[0x90, 0x48, 0x89, 0xC7]), b(&[0x90, 0x48, 0x89, 0xCF])));
        missing("the two do not follow each other", &|i| i.replace("m_scroll_bounds", b(BOUNDS), b(&[0x0F, 0x10, 0x40, 0x48])));
        missing("nobody asks how far", &|i| i.remove("m_scroll_max"));
    }

    #[test]
    fn closing_must_ask_like_the_x() {
        const ROLES: &[&str] = &["modal.close", "modal.entity"];
        assert_missing(ROLES, "another flag", |i| i.replace("m_close_all", b(&[0x41, 0xB1, 1]), b(&[0x41, 0xB1, 0])));
        assert_missing(ROLES, "another kind of click", |i| i.replace("m_clicked", b(&[0x48, 0x83, 0xF8, 3]), b(&[0x48, 0x83, 0xF8, 4])));
        // mov rsi,r9 and mov [rsp+20h],rdi
        assert_missing(ROLES, "the app comes fourth", |i| i.replace("m_clicked", b(&[0x4C, 0x89, 0xC6]), b(&[0x4C, 0x89, 0xCE])));
        assert_missing(ROLES, "something else than the app", |i| i.replace("m_clicked", b(GIVE_APP), b(&[0x48, 0x89, 0x7C, 0x24, 0x20])));
        assert_missing(&ROLES[1..], "closes something else", |i| i.retarget("m_found", 1, "m_other"));
        assert_missing(&ROLES[1..], "the version is not looked at", |i| i.replace("m_found", b(&[0x85, 0xC0, 0x3B, 0x57, 4]), b(&[0x85, 0xC0])));
    }

    #[test]
    fn both_users_of_the_layers_must_agree() {
        const ROLES: &[&str] = &["modal.host", "modal.drop_host", "modal.entity"];
        assert_missing(ROLES, "the host is elsewhere", |i| {
            i.replace("m_layers2", b(&[0x83, 0x7D, 0xA0, 1, 0x75, 0, 0x48, 0x8D, 0x75, 0xA8]), b(&[0x83, 0x7D, 0xA0, 1, 0x75, 0, 0x48, 0x8D, 0x75, 0xB0]))
        });
        assert_missing(ROLES, "never freed", |i| i.remove_call("m_layers1", "m_drop"));
    }

    #[test]
    fn a_click_needs_the_type_that_is_asked_for() {
        let r = run(|i| i.retarget_pointers("m_type", "m_type2"));
        assert_eq!(r.located.constants.get("modal.act"), None);
    }

    #[test]
    fn what_receives_messages_must_ask_for_one_type() {
        const ROLE: &[&str] = &["modal.receive"];
        assert_missing(ROLE, "says something else", |i| i.replace("m_receive", with32(&[0xBA], EVENT.len() as u32, &[]), with32(&[0xBA], 3, &[])));
        assert_missing(ROLE, "the message is elsewhere", |i| i.replace("m_receive", b(MESSAGE), b(&[0x49, 0x8B, 0x00])));
        assert_missing(ROLE, "accepts all", |i| i.ops("m_receive").retain(|o| !matches!(o, Rip(..))));
    }

    #[test]
    fn a_picture_must_be_whole() {
        const ROLES: &[&str] = &["modal.alloc", "modal.picture", "modal.add_picture"];
        assert_missing(ROLES, "another size", |i| i.replace("m_add", with32(&[0x41, 0xB8], PICTURE_SIZE, &[]), with32(&[0x41, 0xB8], PICTURE_SIZE + 8, &[])));
        assert_missing(ROLES, "not the one just made", |i| i.replace("m_star", b(&[0x48, 0x8D, 0x55, 0xB0]), b(&[0x48, 0x8D, 0x55, 0xC0])));
    }

    #[test]
    fn layout_helpers_must_take_pixels_and_be_the_only_ones() {
        assert_missing(&["modal.absolute"], "another place", |i| i.replace("m_absolute", byte(DISPLAY - 2, 1), byte(DISPLAY - 2, 0)));
        assert_missing(&["modal.width"], "takes something else", |i| i.replace("m_width", b(KEEP_PIXELS), b(&[0x0F, 0x28, 0xF2])));
        let two = run(|i| i.func("m_width2", pixels(vec![rcx(GAP + 0x30)])));
        assert_eq!(two.status("modal.width"), Ambiguous);
    }

    #[test]
    fn a_map_for_clicks_must_keep_the_one_before() {
        const ROLE: &[&str] = &["modal.map_clicks"];
        assert_missing(ROLE, "kept elsewhere", |i| i.replace("m_map", with32(&[0x48, 0x89, 0x81], 0xD0, &[]), with32(&[0x48, 0x89, 0x81], 0xD8, &[])));
        assert_missing(ROLE, "not both", |i| i.replace("m_map", b(&[0xB9, 0x30, 0, 0, 0, 0xBA, 8, 0, 0, 0]), b(&[0xB9, 0x20, 0, 0, 0, 0xBA, 8, 0, 0, 0])));
        assert_missing(ROLE, "not counted", |i| i.replace("m_map", b(&[0x48, 0x8B, 0x01, 0x48, 0xFF, 0x00]), b(&[0x90])));
    }

    #[test]
    fn colours_must_agree_with_the_settings_page() {
        let mut i = image();
        i.str_table(16, &[FIRST_COLOR.to_string(), "text-muted".into(), "text-strong".into()]);
        assert_eq!(i.locate().located.constants["theme.text_link"], 20, "another list does not count");
    }
}
