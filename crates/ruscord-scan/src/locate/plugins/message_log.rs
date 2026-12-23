//! MessageLogger: the handlers of two message events, what the plugin calls
//! from them, and what draws a message in the chat.
//!
//! Discord keeps tables with the name and the handler of every event. A
//! handler gets the state, the event with its JSON text, and a list to which
//! it adds what it changed, as numbered entries.

use std::collections::BTreeSet;

use iced_x86::{FlowControl, Instruction, Mnemonic, OpKind, Register};

use super::super::code::{last_write, sets, store, Code, Store, Value};
use super::super::signature::{takes, Base, Flow};
use super::super::{only, Ctx, Pick, Picks};
use super::{names, Area, Find};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

/// Part of the name of the "(edited)" mark, with its length in front, as
/// Rust keeps the parts of a format string.
const EDITED: &str = "\u{f}message-edited-";
/// Shown when messages could not be loaded; it has a background colour.
const ERROR_BAR: &str = "messages-error-bar";

/// Written to the log by what sends edits and deletions again after the
/// connection was lost.
const REFUSED: &str = "a pending message edit or delete was refused";

/// Part of an id that what draws a message's text may give it, with its length
/// in front.
const TAG: &str = "\u{15}automod-official-tag-";

/// Two of the theme's colours: Discord's red, and that of links.
const DANGER: &str = "status-danger";
const LINK: &str = "text-link";

const STRINGS: &[&str] = &[EDITED, ERROR_BAR, REFUSED, TAG, DANGER, LINK];

pub(super) const AREA: Area = Area {
    roles: &[
        "history.message_delete",
        "history.message_update",
        "history.own_delete",
        "history.find_message",
        "history.forget_unread",
        "history.row",
        "history.content",
        "history.body",
        "history.bg",
        "history.new_text",
    ],
    strings: STRINGS,
    icons: &["Clock", "Eye", "UserMinus"],
    find: Find::Now(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("history.message_delete", 0xCE20EB0),
        ("history.message_update", 0xCE24220),
        ("history.own_delete", 0xC1AB0F0),
        ("history.find_message", 0xCD21B20),
        ("history.forget_unread", 0xCCA75A0),
        ("history.row", 0x7F88A96),
        ("history.content", 0x5F0F0B0),
        ("history.body", 0x8328C52),
        ("history.bg", 0xB0CD630),
        ("history.new_text", 0xDCE5663),
    ],
    leaves: &[],
    constants: &[
        ("history.badge_changed", 0x4D),
        ("history.message_changed", 0x1C),
        ("history.read_changed", 0x20),
        ("history.style", 0x1B8),
        ("history.text", 0x1D8),
        ("history.text_color", 0x464),
        ("icon.Clock", 136),
        ("icon.Eye", 287),
        ("icon.UserMinus", 665),
        ("theme.status_danger", 0x9D0),
        ("theme.text_link", 0xACC),
    ],
    hooked: &["history.message_delete", "history.message_update", "history.own_delete", "history.row", "history.body"],
};

/// Where a counted message has its id. The message itself starts 10h in.
const ID: i64 = 0x1F8;
/// The size of an entry in the list of changes.
const CHANGE: u64 = 0xA8;
/// What a hook overwrites.
const JUMP: u64 = 14;

fn find(cx: &Ctx, out: &mut Picks) {
    let [deleted, updated, acked] = handlers(cx, [&["MESSAGE_DELETE", "MESSAGE_DELETE_BULK"], &["MESSAGE_UPDATE"], &["MESSAGE_ACK"]]);
    let code = |found: Pick| found.and_then(|rva| cx.code(rva).ok_or(Status::Missing));
    let (deleted, updated, acked) = (code(deleted), code(updated), code(acked));

    let forget = match (&deleted, &acked) {
        (Ok(deleted), Ok(acked)) => forget_unread(cx, deleted, acked),
        _ => Err(Status::Missing),
    };
    out.functions.insert("history.own_delete", deleted.as_ref().map_err(|&s| s).and_then(|deleted| own_delete(cx, deleted)));
    if let Ok(updated) = &updated {
        insert(out, "history.message_changed", message_changed(updated));
        insert(out, "history.text", text(cx, updated));
    }
    if let Some((read, badge)) = acked.ok().and_then(|acked| read_changed(&acked)) {
        insert(out, "history.read_changed", Some(read));
        insert(out, "history.badge_changed", Some(badge));
    }
    out.functions.insert("history.find_message", forget.and_then(|forget| find_message(cx, forget)));
    out.functions.insert("history.forget_unread", forget);
    out.functions.insert("history.message_delete", deleted.and_then(|c| if deletes(cx, &c) { Ok(c.begin) } else { Err(Status::Missing) }));
    out.functions.insert("history.message_update", updated.and_then(|c| if movable(&c) { Ok(c.begin) } else { Err(Status::Missing) }));
    out.functions.insert("history.row", row(cx));
    insert(out, "history.style", names::style_theme(cx).and_then(|theme| style(cx, theme)));
    for (key, name) in [("theme.status_danger", DANGER), ("theme.text_link", LINK)] {
        let color = super::theme_color(cx, out, name);
        insert(out, key, color);
    }
    let text_color = out.functions.get("kit.text_color").copied();
    let content = text_color.unwrap_or(Err(Status::Missing)).and_then(|text_color| content(cx, text_color));
    insert(out, "history.text_color", content.ok().map(|c| c.1));
    out.functions.insert("history.content", content.map(|c| c.0));
    out.functions.insert("history.body", text_color.unwrap_or(Err(Status::Missing)).and_then(|text_color| body(cx, text_color)));
    out.functions.insert("history.new_text", new_text(cx, out));
    out.functions.insert("history.bg", text_color.unwrap_or(Err(Status::Missing)).and_then(|text_color| background(cx, text_color)));
}

fn insert(out: &mut Picks, name: &str, value: Option<u32>) {
    out.constants.extend(value.map(|v| (name.to_owned(), v)));
}

/// The one handler of all events of each group. The tables' rows are the
/// name, its length and the handler; other lists of names have no function
/// there.
fn handlers<const N: usize>(cx: &Ctx, groups: [&[&str]; N]) -> [Pick; N] {
    let mut found = groups.map(|_| BTreeSet::new());
    let Some(rdata) = cx.pe.section(".rdata") else { return [Err(Status::Missing); N] };
    let lens: BTreeSet<u64> = groups.iter().flat_map(|g| g.iter()).map(|name| name.len() as u64).collect();
    for (n, word) in cx.pe.section_bytes(rdata).chunks_exact(8).enumerate().skip(1) {
        if !lens.contains(&u64::from_le_bytes(word.try_into().unwrap())) {
            continue;
        }
        let row = rdata.rva + (n as u32 - 1) * 8;
        let Some(name) = cx.str_at(row) else { continue };
        let handler = cx.ptr_at(row + 16).filter(|&h| cx.pdata.containing(h).is_some_and(|f| f.begin == h));
        for (group, found) in groups.iter().zip(&mut found) {
            found.extend(handler.filter(|_| group.iter().any(|g| g.as_bytes() == name)));
        }
    }
    found.map(only)
}

/// Whether a hook can move what it overwrites, which is less than the
/// recorded bytes: MESSAGE_UPDATE soon makes room for its large stack frame.
fn movable(code: &Code) -> bool {
    let jump = code.begin as u64..code.begin as u64 + JUMP;
    let mut first = code.ins.iter().take_while(|i| jump.contains(&i.ip()));
    first.all(|i| i.flow_control() == FlowControl::Next && !i.is_ip_rel_memory_operand()) && !code.jumps_into(&jump)
}

/// Takes the four parameters of a handler, reads the JSON text from the
/// event, and says -2 for "done".
fn deletes(cx: &Ctx, code: &Code) -> bool {
    let Some(flow) = Flow::of(code) else { return false };
    let reads = |offset| flow.reads.contains(&(Base::Param(2), offset, 8));
    let done = code.object_stores().iter().any(|s| s.constant() == (0, 8, Some(-2i64 as u64)));
    code.has_movable_prologue() && flow.takes(cx, 4) && reads(0x10) && reads(0x18) && done
}

/// What takes a message out of the chat once Discord's server has confirmed
/// that the person deleted it: state, what to redraw and how much, pointers to
/// the channel and the message id, and a place in the source. The only one
/// that the function with `REFUSED` calls and that ends in the same removal as
/// the handler of MESSAGE_DELETE.
fn own_delete(cx: &Ctx, deleted: &Code) -> Pick {
    let retry = only(cx.functions_using(REFUSED))?;
    // cmp [..+1F8h],reg
    let by_id = |i: &Instruction| i.mnemonic() == Mnemonic::Cmp && i.op0_kind() == OpKind::Memory && i.memory_displacement64() as i64 == ID;
    let called: BTreeSet<u32> = deleted.calls().iter().map(|c| c.target).collect();
    let removes: BTreeSet<u32> = called.into_iter().filter(|&f| cx.code(f).is_some_and(|c| c.ins.iter().any(by_id) && takes(cx, &c, 2))).collect();
    let fits = |code: &Code| {
        let Some(flow) = Flow::of(code).filter(|f| f.takes(cx, 6)) else { return false };
        let is_id = |index: usize| {
            let mut before = &code.ins[..index];
            let mut written = |reg| {
                let i = last_write(before, reg).filter(|i| i.mnemonic() == Mnemonic::Mov)?;
                before = &before[..before.iter().position(|b| b.ip() == i.ip())?];
                Some(i)
            };
            // From the fifth parameter: mov a,[it]; mov b,[a]; mov rdx,b
            let from = |i: &Instruction| (i.op1_kind() == OpKind::Register).then(|| i.op1_register());
            let id = written(Register::RDX).and_then(from).and_then(&mut written);
            let id = id.filter(|i| i.op1_kind() == OpKind::Memory && i.memory_displacement64() == 0 && i.memory_index() == Register::None);
            let fifth = id.and_then(|i| written(i.memory_base()));
            fifth.is_some_and(|i| flow.places.get(&i.ip()) == Some(&(Base::Stack, 0x28, 8)))
        };
        let channel = flow.reads.contains(&(Base::Param(3), 0, 8));
        let mut calls = code.calls().into_iter().filter(|c| removes.contains(&c.target));
        code.has_movable_prologue() && channel && calls.next().is_some_and(|c| is_id(c.index)) && calls.next().is_none()
    };
    let called: BTreeSet<u32> = retry.calls().iter().map(|c| c.target).collect();
    only(called.into_iter().filter(|&f| cx.code(f).is_some_and(|c| fits(&c))))
}

/// The function that takes deleted messages out of a channel's unread ones:
/// the only one with four parameters that both handlers call.
fn forget_unread(cx: &Ctx, deleted: &Code, acked: &Code) -> Pick {
    let targets = |code: &Code| code.calls().iter().map(|c| c.target).collect::<BTreeSet<_>>();
    let both = targets(deleted).intersection(&targets(acked)).copied().collect::<Vec<_>>();
    only(both.into_iter().filter(|&f| cx.code(f).is_some_and(|c| takes(cx, &c, 4))))
}

/// Looks a message up by channel and id: compares two times with the id in
/// counted messages, and reads the same map of channels as `forget`.
fn find_message(cx: &Ctx, forget: u32) -> Pick {
    // cmp [rcx+1F8h],rsi; je
    let matches: Vec<u32> = functions_with(cx, &[0x48, 0x39, 0xB1, 0xF8, 1, 0, 0, 0x74]);
    let twice: BTreeSet<u32> = matches.windows(2).filter(|w| w[0] == w[1]).map(|w| w[0]).collect();
    let state = |code: &Code| Some(Flow::of(code)?.reads.into_iter().filter(|r| r.0 == Base::Param(0)).collect::<BTreeSet<_>>());
    let channels = cx.code(forget).and_then(|c| state(&c)).ok_or(Status::Missing)?;
    let fits = |code: &Code| {
        let only_reads = Flow::of(code).is_some_and(|f| f.writes.is_empty() && f.takes(cx, 3));
        // It returns the message, which starts after the counts.
        let skips = code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Add && i.op0_register() == Register::RCX && i.try_immediate(1).ok() == Some(0x10));
        only_reads && skips && state(code).is_some_and(|s| !s.is_empty() && s.is_subset(&channels))
    };
    only(twice.into_iter().filter(|&f| cx.code(f).is_some_and(|c| fits(&c))))
}

/// The functions that hold these bytes, once for each time.
pub(super) fn functions_with(cx: &Ctx, bytes: &[u8]) -> Vec<u32> {
    let Some(text) = cx.pe.section(".text") else { return Vec::new() };
    let hits = memchr::memmem::find_iter(cx.pe.section_bytes(text), bytes);
    hits.filter_map(|off| Some(cx.pdata.containing(text.rva + off as u32)?.begin)).collect()
}

fn loads_id(ins: &Instruction) -> bool {
    ins.mnemonic() == Mnemonic::Mov && ins.op0_kind() == OpKind::Register && ins.op1_kind() == OpKind::Memory && ins.memory_displacement64() as i64 == ID
}

/// What draws a message, with its "(edited)" mark.
fn draw_messages(cx: &Ctx) -> impl Iterator<Item = Code> {
    cx.functions_using(EDITED).into_iter().filter(|c| c.ins.iter().any(loads_id))
}

/// Where the second thing a row gets has the pointer to the style that the
/// message is drawn in, whose theme is at `theme`. What draws the message
/// first puts that pointer on the stack, and wherever it needs a colour it takes
/// the theme from there.
fn style(cx: &Ctx, theme: u32) -> Option<u32> {
    let of = |code: &Code| {
        let ins = &code.ins;
        // What is put on the stack there, only once, comes from the second
        // parameter: mov P,rdx; mov R,[P+N]; mov [slot],R
        let kept = |slot: (Register, i64)| {
            let stores = ins.iter().enumerate().filter_map(|(i, ins)| Some((i, store(ins).filter(|s| s.on_stack() && (s.base, s.offset, s.size) == (slot.0, slot.1, 8))?)));
            let (i, Store { value: Value::Reg(reg), .. }) = only(stores).ok()? else { return None };
            let index = |i: &Instruction| ins.iter().position(|j| j.ip() == i.ip());
            let load = last_write(&ins[..i], reg)?;
            let (from, at) = loads(load)?;
            let copy = last_write(&ins[..index(load)?], from).filter(|m| m.mnemonic() == Mnemonic::Mov && m.op1_kind() == OpKind::Register && m.op1_register() == Register::RDX)?;
            last_write(&ins[..index(copy)?], Register::RDX).is_none().then(|| u32::try_from(at).ok())?
        };
        let is_theme = |i: &Instruction| i.mnemonic() == Mnemonic::Lea && !i.is_ip_rel_memory_operand() && i.memory_index() == Register::None && i.memory_displacement64() == theme as u64;
        let places = (0..ins.len()).filter(|&i| is_theme(&ins[i])).filter_map(|i| kept(last_write(&ins[..i], ins[i].memory_base()).and_then(loads)?));
        places.collect::<BTreeSet<_>>()
    };
    only(draw_messages(cx).flat_map(|c| of(&c)).collect::<BTreeSet<_>>()).ok()
}

/// Wraps what draws a message: `sub rsp,68h` and two of eight parameters,
/// which all go on, packed, to a second function. That unpacks them for the
/// one that also draws the "(edited)" mark.
fn row(cx: &Ctx) -> Pick {
    // mov r10,[rsp+0A8h]; mov al,[rsp+98h]
    let wrappers = functions_with(cx, &[0x4C, 0x8B, 0x94, 0x24, 0xA8, 0, 0, 0, 0x8A, 0x84, 0x24, 0x98, 0, 0, 0]);
    let draws: Vec<u32> = draw_messages(cx).map(|c| c.begin).collect();
    let fits = |code: &Code| {
        // The message and what comes with it are packed first.
        let stores: Vec<Store> = code.ins.iter().filter_map(store).collect();
        let packs = stores.windows(2).any(|w| {
            (w[0].offset, w[0].value, w[1].offset, w[1].value) == (0, Value::Reg(Register::RCX), 8, Value::Reg(Register::RDX)) && w[0].base == w[1].base
        });
        let unpack = code.calls().first().and_then(|c| cx.code(c.target));
        let goes_on = unpack.is_some_and(|unpack| {
            let Some(flow) = Flow::of(&unpack).filter(|f| f.takes(cx, 2)) else { return false };
            unpack.calls().iter().filter(|c| draws.contains(&c.target)).any(|c| {
                let gets = |reg, offset| last_write(unpack.args(c.index), reg).is_some_and(|i| flow.places.get(&i.ip()) == Some(&(Base::Param(1), offset, 8)));
                gets(Register::RCX, 0) && gets(Register::RDX, 8)
            })
        });
        code.has_movable_prologue() && takes(cx, code, 8) && packs && goes_on
    };
    let wrappers: BTreeSet<u32> = wrappers.into_iter().collect();
    only(wrappers.into_iter().filter(|&f| cx.code(f).is_some_and(|c| fits(&c))))
}

/// `mov reg,[base+offset]`: the base and the offset.
fn loads(ins: &Instruction) -> Option<(Register, i64)> {
    let plain = ins.mnemonic() == Mnemonic::Mov && ins.op0_kind() == OpKind::Register && ins.op1_kind() == OpKind::Memory;
    (plain && ins.memory_index() == Register::None).then(|| (ins.memory_base(), ins.memory_displacement64() as i64))
}

/// Draws what Discord itself says in a message, such as that somebody joined,
/// and not what a person wrote: that is `body`. Of its nine parameters the second is the message's
/// id, the eighth the options and the ninth the app. The options may have a
/// colour; without one it takes the theme's, and where the app has that is
/// what comes second here.
fn content(cx: &Ctx, text_color: u32) -> Pick<(u32, u32)> {
    let to_hsla = cx.code(text_color).and_then(|c| Some(c.calls().first()?.target)).ok_or(Status::Missing)?;
    let slots: BTreeSet<u32> = cx.functions_using(EDITED).iter().flat_map(gets_id).collect();
    // What draws a message only knows its text as the nth of some functions.
    let is_method = |f: u32| {
        cx.pointers_to(f).iter().any(|&at| {
            let mut tables = slots.iter().filter_map(|slot| at.checked_sub(*slot));
            tables.any(|table| (table..at).step_by(8).all(|m| cx.ptr_at(m).is_some_and(|m| cx.pdata.containing(m).is_some())))
        })
    };
    let found = cx.functions_using(TAG).into_iter().filter_map(|c| {
        let draws = cx.code(goes_on(cx, &c)?)?;
        let color = theme_color(cx, &draws, to_hsla)?;
        is_method(c.begin).then_some((c.begin, color))
    });
    only(found.collect::<BTreeSet<_>>())
}

/// The places in a table of functions of those that get a message's id as
/// their second parameter.
fn gets_id(code: &Code) -> BTreeSet<u32> {
    let kept = |w: &[Instruction]| {
        let s = store(&w[1]).filter(|s| loads_id(&w[0]) && s.on_stack() && s.value == Value::Reg(w[0].op0_register()))?;
        Some((s.base, s.offset))
    };
    let ids: BTreeSet<(Register, i64)> = code.ins.windows(2).filter_map(kept).collect();
    let calls = (0..code.ins.len()).filter(|&i| code.ins[i].flow_control() == FlowControl::IndirectCall);
    let function = |call: usize| {
        let args = code.args(call);
        ids.contains(&last_write(args, Register::RDX).and_then(loads)?).then_some(())?;
        last_write(args, Register::RAX).and_then(loads)
    };
    let functions: BTreeSet<(Register, i64)> = calls.filter_map(function).collect();
    let slot = |(i, ins): (usize, &Instruction)| {
        let s = store(ins).filter(|s| functions.contains(&(s.base, s.offset)))?;
        let Value::Reg(reg) = s.value else { return None };
        let (_, offset) = last_write(&code.ins[..i], reg).and_then(loads)?;
        u32::try_from(offset).ok().filter(|o| o % 8 == 0 && *o < 0x200)
    };
    code.ins.iter().enumerate().filter_map(slot).collect()
}

/// The function that `code` gives a copy of the options, the app, and a
/// pointer to its second parameter.
fn goes_on(cx: &Ctx, code: &Code) -> Option<u32> {
    const OPTIONS_WORDS: u64 = 0x60 / 8;
    let flow = Flow::of(code).filter(|f| f.takes(cx, 9) && code.has_movable_prologue())?;
    let ins = &code.ins;
    let param = |before: usize, reg, offset| last_write(&ins[..before], reg).is_some_and(|i| flow.places.get(&i.ip()) == Some(&(Base::Stack, offset, 8)));
    let copy = ins.iter().position(|i| i.mnemonic() == Mnemonic::Movsq && i.has_rep_prefix())?;
    if !sets(&ins[..copy], Register::RCX, OPTIONS_WORDS) || !param(copy, Register::RSI, 0x40) {
        return None;
    }
    let copied = last_write(&ins[..copy], Register::RDI).filter(|i| i.op1_kind() == OpKind::Register)?.op1_register();
    // Saved before anything else is written there.
    let saved = ins.iter().take_while(|i| !i.is_call_near()).filter_map(store).find(|s| s.value == Value::Reg(Register::RDX))?;
    let call = code.calls().into_iter().find(|c| c.index > copy)?;
    let args = code.args(call.index);
    let first = call.index - args.len();
    let passes = |offset| args.iter().position(|i| store(i).is_some_and(|s| (s.base, s.offset) == (Register::RSP, offset))).map(|i| first + i);
    let (options, app) = (passes(0x40)?, passes(0x48)?);
    let lea = |before: usize, reg| last_write(&ins[..before], reg).filter(|i| i.mnemonic() == Mnemonic::Lea);
    let copy_goes = lea(options, ins[options].op1_register())?.ip() == lea(copy, copied)?.ip();
    let id_goes = lea(call.index, Register::RDX).is_some_and(|i| (i.memory_base(), i.memory_displacement64() as i64) == (saved.base, saved.offset));
    (copy_goes && id_goes && param(app, ins[app].op1_register(), 0x48)).then_some(call.target)
}

/// Where the app has the colour that is used if the options have none: 1 at
/// 40h and the colour at 44h.
fn theme_color(cx: &Ctx, draws: &Code, to_hsla: u32) -> Option<u32> {
    let ins = &draws.ins;
    let of = |i: usize| {
        let (has, takes) = (&ins[i], ins.get(i + 2)?);
        let options = has.memory_base();
        let color = has.mnemonic() == Mnemonic::Cmp
            && (has.memory_displacement64(), has.memory_size().size(), has.try_immediate(1).ok()) == (0x40, 4, Some(1))
            && (takes.mnemonic(), takes.memory_base(), takes.memory_displacement64()) == (Mnemonic::Movups, options, 0x44);
        let (frame, at) = color.then(|| last_write(&ins[..i], options).and_then(loads))??;
        let call = draws.calls().into_iter().find(|c| c.index > i)?;
        let theme = last_write(draws.args(call.index), Register::RDX).filter(|m| m.op1_kind() == OpKind::Register)?.op1_register();
        let theme = last_write(&ins[..i], theme).filter(|l| l.mnemonic() == Mnemonic::Lea)?;
        let app = ins.iter().position(|l| l.ip() == theme.ip()).and_then(|l| last_write(&ins[..l], theme.memory_base()))?;
        // The app is the parameter after the options.
        (loads(app)? == (frame, at + 8)).then_some(())?;
        // mov edx,[rdx+..]; jmp to_hsla
        let leaf: [u8; 11] = cx.bytes(call.target, 11)?.try_into().ok()?;
        let number = |at: usize| u32::from_le_bytes(leaf[at..at + 4].try_into().unwrap());
        let reads = leaf[..2] == [0x8B, 0x92] && leaf[6] == 0xE9 && call.target.wrapping_add(11).wrapping_add(number(7)) == to_hsla;
        reads.then(|| u32::try_from(theme.memory_displacement64()).ok()?.checked_add(number(2)))?
    };
    only((0..ins.len()).filter_map(of).collect::<BTreeSet<_>>()).ok()
}

/// Where the fifth parameter is from rbp, in a function that starts with pushes
/// and then makes room for more than a page: mov eax,N; call; sub rsp,rax;
/// lea rbp,[rsp+F].
fn large_frame(code: &Code) -> Option<i64> {
    let pushes = code.ins.iter().take_while(|i| i.mnemonic() == Mnemonic::Push).count();
    let [size, probe, room, frame] = code.ins.get(pushes..pushes + 4)? else { return None };
    let sized = size.mnemonic() == Mnemonic::Mov && size.op0_register() == Register::EAX && probe.is_call_near();
    let made = room.mnemonic() == Mnemonic::Sub && (room.op0_register(), room.op1_register()) == (Register::RSP, Register::RAX);
    let set = frame.mnemonic() == Mnemonic::Lea && (frame.op0_register(), frame.memory_base(), frame.memory_index()) == (Register::RBP, Register::RSP, Register::None);
    let size = size.try_immediate(1).ok().filter(|_| sized && made && set)?;
    Some(size as i64 + 8 * pushes as i64 + 0x28 - frame.memory_displacement64() as i64)
}

/// Draws a text that a person wrote. Its second parameter is the message's id
/// and the fourth how the text looks: the colour, as `kit.text_color` turns it
/// into one, three sizes and three yes or no. What draws a message has it drawn
/// by way of one or two others, and the last of them gives it both.
fn body(cx: &Ctx, text_color: u32) -> Pick {
    let to_hsla = cx.code(text_color).and_then(|c| Some(c.calls().first()?.target)).ok_or(Status::Missing)?;
    let gets_id = |code: &Code, index: usize| last_write(code.args(index), Register::RDX).is_some_and(loads_id);
    let fits = |code: &Code| {
        let look = [(0, 16), (0x10, 4), (0x14, 4), (0x18, 4), (0x1C, 1), (0x1D, 1), (0x1E, 1)];
        let reads = |base: Register, offset: i64, size: usize| {
            let at = |i: &Instruction| (i.memory_base(), i.memory_index(), i.memory_displacement64() as i64) == (base, Register::None, offset);
            code.ins.iter().any(|i| i.op1_kind() == OpKind::Memory && i.mnemonic() != Mnemonic::Lea && at(i) && i.memory_size().size() == size)
        };
        let Some(first) = large_frame(code) else { return false };
        let kept = code.ins.iter().find(|i| i.op_count() == 2 && i.op1_kind() == OpKind::Register && i.op1_register() == Register::R9);
        let kept = kept.filter(|i| i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register).map(|i| i.op0_register());
        // Of eight parameters the last is the kind of text, a byte.
        let params = reads(Register::RBP, first, 8) && reads(Register::RBP, first + 0x18, 1) && [1, 2, 4, 8].iter().all(|&size| !reads(Register::RBP, first + 0x20, size));
        movable(code) && params && kept.is_some_and(|kept| look.iter().all(|&(at, size)| reads(kept, at, size)))
    };
    let calls = |code: Code| code.calls().into_iter().map(|c| c.target);
    let mut called: BTreeSet<u32> = draw_messages(cx).flat_map(calls).collect();
    let further: Vec<u32> = called.iter().filter_map(|&f| cx.code(f)).flat_map(calls).collect();
    called.extend(further);
    let found = called.into_iter().filter_map(|f| cx.code(f)).filter(|c| c.calls().iter().any(|c| c.target == to_hsla)).flat_map(|c| {
        c.calls().into_iter().filter(|call| gets_id(&c, call.index)).map(|call| call.target).collect::<Vec<_>>()
    });
    let found: BTreeSet<u32> = found.collect();
    only(found.into_iter().filter(|&f| cx.code(f).is_some_and(|c| fits(&c))))
}

/// Like `kit.text_color`, but sets a fill: 0 for a solid colour, the colour,
/// and nothing in the rest.
fn background(cx: &Ctx, text_color: u32) -> Pick {
    let parts = |code: &Code| match code.calls()[..] {
        [convert, set] => Some((convert.target, cx.code(set.target)?)),
        _ => None,
    };
    let (to_hsla, set_text) = cx.code(text_color).and_then(|c| parts(&c)).ok_or(Status::Missing)?;
    let deref = set_text.calls().first().map(|c| c.target);
    let fits = |code: &Code| {
        let Some((convert, set)) = parts(code).filter(|_| takes(cx, code, 2)) else { return false };
        let stores: Vec<_> = set.object_stores().iter().map(Store::constant).collect();
        let Some(&(at, 8, Some(0))) = stores.first() else { return false };
        convert == to_hsla && set.calls().first().map(|c| c.target) == deref && stores[1..] == [8, 0x18, 0x28, 0x38].map(|o| (at + o, 16, None))
    };
    let used: BTreeSet<u32> = cx.functions_using(ERROR_BAR).iter().flat_map(|c| c.calls()).map(|c| c.target).collect();
    only(used.into_iter().filter(|&f| cx.code(f).is_some_and(|c| fits(&c))))
}

/// Where a message has the pointer to its counted text. The length follows,
/// then the id. An edit gives up the old text and puts in both.
fn text(cx: &Ctx, updated: &Code) -> Option<u32> {
    let of = |code: &Code| {
        let drop = code.ins.iter().position(|i| i.has_lock_prefix() && i.mnemonic() == Mnemonic::Dec)?;
        let load = code.ins[..drop].last().filter(|i| i.mnemonic() == Mnemonic::Mov && i.op0_register() == code.ins[drop].memory_base())?;
        let at = load.memory_displacement64() as i64;
        let stores = code.object_stores();
        let replaces = |offset| stores.iter().any(|s| (s.base, s.offset, s.size) == (load.memory_base(), offset, 8) && matches!(s.value, Value::Reg(_)));
        (at + 0x20 == ID && replaces(at) && replaces(at + 8) && takes(cx, code, 2)).then_some(at as u32)
    };
    let called: BTreeSet<u32> = updated.calls().iter().map(|c| c.target).collect();
    only(called.into_iter().filter_map(|f| of(&cx.code(f)?))).ok()
}

/// Copies a text into one of Discord's own: the first thing `kit.id` does,
/// and `kit.attr` needs it too.
fn new_text(cx: &Ctx, out: &Picks) -> Pick {
    let code = |role| out.functions.get(role).copied().unwrap_or(Err(Status::Missing)).and_then(|f| cx.code(f).ok_or(Status::Missing));
    let (id, attr) = (code("kit.id")?, code("kit.attr")?);
    let first = id.calls().first().map(|c| c.target).ok_or(Status::Missing)?;
    let fits = attr.calls().iter().any(|c| c.target == first) && cx.code(first).is_some_and(|c| takes(cx, &c, 3));
    if fits { Ok(first) } else { Err(Status::Missing) }
}

/// Every entry that is made on the stack and then copied into the list: its
/// number, and the instructions that lead up to it.
fn entries(code: &Code) -> Vec<(Store, u32, &[Instruction])> {
    let number = |s: &Store| match s.value {
        Value::Imm(v) if s.size == 8 && s.on_stack() && v < 0x400 => Some(v as u32),
        _ => None,
    };
    let copied = |i: usize| code.ins[i..].iter().take(24).any(|n| sets(std::slice::from_ref(n), Register::R8D, CHANGE));
    let found = code.ins.iter().enumerate().filter_map(|(i, ins)| {
        let s = store(ins)?;
        Some((s, number(&s).filter(|_| copied(i))?, &code.ins[i.saturating_sub(8)..i]))
    });
    found.collect()
}

/// The number for "this message changed": the entry goes on with the channel
/// and a counted message's id.
fn message_changed(updated: &Code) -> Option<u32> {
    let fits = |entry: &Store, before: &[Instruction]| {
        let field = |offset| {
            before.iter().rposition(|i| {
                store(i).is_some_and(|s| s.base == entry.base && s.offset == entry.offset + offset && s.size == 8 && matches!(s.value, Value::Reg(_)))
            })
        };
        let (Some(_), Some(id)) = (field(8), field(0x10)) else { return false };
        last_write(&before[..id], before[id].op1_register()).is_some_and(loads_id)
    };
    let numbers: BTreeSet<u32> = entries(updated).into_iter().filter(|(s, _, before)| fits(s, before)).map(|(_, n, _)| n).collect();
    only(numbers).ok()
}

/// The numbers for "this channel's read state changed", with the channel, and
/// for "badges changed", with a 2 and the channel. The handler of MESSAGE_ACK
/// adds them one after the other.
fn read_changed(acked: &Code) -> Option<(u32, u32)> {
    let entries = entries(acked);
    let holds = |entry: &Store, before: &[Instruction], offset, value: Option<u64>| {
        before.iter().filter_map(store).any(|s| {
            let same = match value {
                Some(v) => s.value == Value::Imm(v),
                None => matches!(s.value, Value::Reg(_)),
            };
            s.base == entry.base && s.offset == entry.offset + offset && s.size == 8 && same
        })
    };
    let badge = |(entry, _, before): &&(Store, u32, &[Instruction])| holds(entry, before, 8, Some(2)) && holds(entry, before, 0x10, None);
    let pairs = entries.iter().filter(badge).map(|(entry, badge, _)| {
        // The one before it, made in the same place.
        let (first, read, before) = entries.iter().rfind(|(e, ..)| e.ip < entry.ip && (e.base, e.offset) == (entry.base, entry.offset))?;
        holds(first, before, 8, None).then_some((*read, *badge))
    });
    only(pairs.collect::<BTreeSet<_>>()).ok()?
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::super::super::kit::tests::image as kit_image;
    use super::{EDITED, ERROR_BAR, REFUSED, TAG};
    use crate::report::Status::{self, Ambiguous, Missing};
    use Op::{Call, Lea};

    const RET: &[u8] = &[0xC3];
    /// push rbx; sub rsp,120h and back
    const ENTER: &[u8] = &[0x53, 0x48, 0x81, 0xEC, 0x20, 1, 0, 0];
    const LEAVE: &[u8] = &[0x48, 0x81, 0xC4, 0x20, 1, 0, 0, 0x5B, 0xC3];

    /// mov [rsp+at],reg for rax and rcx
    fn put(reg: u8, at: u8) -> Op {
        b(&[0x48, 0x89, 0x44 | reg << 3, 0x24, at])
    }
    /// mov qword [rsp+at],value
    fn put_number(at: u8, value: u32) -> Op {
        with32(&[0x48, 0xC7, 0x44, 0x24, at], value, &[])
    }
    /// The entry at [rsp+20h] goes into the list.
    fn push() -> Vec<Op> {
        vec![b(&[0x48, 0x8D, 0x54, 0x24, 0x20]), with32(&[0x41, 0xB8], 0xA8, &[]), Call("copy")]
    }

    const JSON: &[u8] = &[0x49, 0x8B, 0x40, 0x10, 0x49, 0x8B, 0x48, 0x18]; // mov rax,[r8+10h]; mov rcx,[r8+18h]
    const DONE: &[u8] = &[0x48, 0xC7, 0, 0xFE, 0xFF, 0xFF, 0xFF]; // mov qword [rax],-2
    const LOAD_ID: &[u8] = &[0x48, 0x8B, 0x80, 0xF8, 1, 0, 0]; // mov rax,[rax+1F8h]

    fn deleted() -> Vec<Op> {
        vec![
            b(ENTER),
            b(&[0x4C, 0x89, 0x4C, 0x24, 0x40, 0x48, 0x89, 0x4C, 0x24, 0x48, 0x48, 0x89, 0x54, 0x24, 0x50]), // save r9, rcx, rdx
            b(JSON),
            b(&[0x48, 0x89, 0x44, 0x24, 0x58, 0x48, 0x89, 0x4C, 0x24, 0x60]), // save rax and rcx
            Call("hash"),
            Call("forget"),
            Call("remove"),
            Call("copy"),
            b(DONE),
            b(LEAVE),
        ]
    }

    fn updated() -> Vec<Op> {
        let mut ops = vec![
            // eight pushes; mov eax,13F8h; call; sub rsp,rax
            b(&[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0xB8, 0xF8, 0x13, 0, 0]),
            Call("probe_stack"),
            b(&[0x48, 0x29, 0xC4]),
            Call("edit"),
            b(LOAD_ID),
            put(1, 0x28),
            put(0, 0x30),
            put_number(0x20, 0x1C),
        ];
        ops.extend(push());
        ops.push(b(RET));
        ops
    }

    /// mov rax,[rbx+1D8h]; lock dec qword [rax]
    const OLD_TEXT: &[u8] = &[0x48, 0x8B, 0x83, 0xD8, 1, 0, 0, 0xF0, 0x48, 0xFF, 0x08];
    /// mov [rbx+1D8h],rax; mov [rbx+1E0h],rax
    const NEW_TEXT: &[u8] = &[0x48, 0x89, 0x83, 0xD8, 1, 0, 0, 0x48, 0x89, 0x83, 0xE0, 1, 0, 0];

    /// Puts an event's fields into a message.
    fn edit(old: &[u8], new: &[u8]) -> Vec<Op> {
        // push rbx; sub rsp,20h; mov rbx,rcx; cmp qword [rdx+0B0h],-1
        let start = b(&[0x53, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x89, 0xCB, 0x48, 0x83, 0xBA, 0xB0, 0, 0, 0, 0xFF]);
        // another counted field comes later: [rbx+0B8h]
        let later = b(&[0x48, 0x8B, 0x83, 0xB8, 0, 0, 0, 0xF0, 0x48, 0xFF, 0x08]);
        vec![start, b(old), b(new), later, b(&[0x48, 0x83, 0xC4, 0x20, 0x5B, 0xC3])]
    }

    fn acked() -> Vec<Op> {
        let mut ops = vec![b(ENTER), Call("hash"), Call("forget"), put(1, 0x28), put_number(0x20, 0x20)];
        ops.extend(push());
        ops.extend([put_number(0x28, 2), put(0, 0x30), put_number(0x20, 0x4D)]);
        ops.extend(push());
        ops.push(b(LEAVE));
        ops
    }

    /// cmp [rcx+1F8h],rsi; je +0
    const MATCHES: &[u8] = &[0x48, 0x39, 0xB1, 0xF8, 1, 0, 0, 0x74, 0];
    /// Reads the channels: mov rax,[rcx+0BEA0h]; mov rax,[rcx+0BE88h]
    const CHANNELS: &[u8] = &[0x48, 0x8B, 0x81, 0xA0, 0xBE, 0, 0, 0x48, 0x8B, 0x81, 0x88, 0xBE, 0, 0];

    fn loaded() -> Vec<Op> {
        vec![
            b(&[0x56, 0x48, 0x83, 0xEC, 0x40]),                             // push rsi; sub rsp,40h
            b(&[0x48, 0x89, 0x54, 0x24, 0x28, 0x4C, 0x89, 0xC6]),           // mov [rsp+28h],rdx; mov rsi,r8
            b(CHANNELS),
            b(&[0x48, 0x89, 0xC1]), // mov rcx,rax
            b(MATCHES),
            b(MATCHES),
            b(&[0x48, 0x83, 0xC1, 0x10, 0x48, 0x89, 0xC8]), // add rcx,10h; mov rax,rcx
            b(&[0x48, 0x83, 0xC4, 0x40, 0x5E, 0xC3]),
        ]
    }

    fn forget() -> Vec<Op> {
        // sub rsp,28h; reads rdx, r8 and r9
        vec![b(&[0x48, 0x83, 0xEC, 0x28]), b(CHANNELS), b(&[0x4C, 0x89, 0xC0, 0x4C, 0x01, 0xC8, 0x48, 0x01, 0xD0, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90]), b(&[0x48, 0x83, 0xC4, 0x28, 0xC3])]
    }

    /// What the handler and the own deletions end in: cmp [rcx+1F8h],rdx; sete al; ret
    const REMOVE: &[u8] = &[0x48, 0x39, 0x91, 0xF8, 1, 0, 0, 0x0F, 0x94, 0xC0, 0xC3];
    /// mov r10,[rsp+150h], the fifth parameter; mov rbx,[r10]
    const OWN_ID: &[u8] = &[0x4C, 0x8B, 0x94, 0x24, 0x50, 1, 0, 0, 0x49, 0x8B, 0x1A];
    /// mov rcx,rax; mov rdx,rbx
    const PASS_ID: &[u8] = &[0x48, 0x89, 0xC1, 0x48, 0x89, 0xDA];

    fn own() -> Vec<Op> {
        vec![
            b(ENTER),
            b(&[0x48, 0x89, 0x4C, 0x24, 0x40, 0x48, 0x89, 0x54, 0x24, 0x48, 0x4C, 0x89, 0x44, 0x24, 0x50]), // save rcx, rdx, r8
            b(&[0x48, 0x8B, 0x84, 0x24, 0x58, 1, 0, 0, 0x48, 0x89, 0x44, 0x24, 0x58]), // and the sixth parameter
            b(OWN_ID),
            b(&[0x49, 0x8B, 0x11]), // mov rdx,[r9]
            Call("hash"),
            b(PASS_ID),
            Call("remove"),
            b(LEAVE),
        ]
    }

    /// The real one, but for its last call.
    fn row() -> Vec<Op> {
        vec![
            b(&[0x48, 0x83, 0xEC, 0x68, 0x4C, 0x8B, 0x94, 0x24, 0xA8, 0, 0, 0, 0x8A, 0x84, 0x24, 0x98, 0, 0, 0]),
            b(&[0x4C, 0x8D, 0x5C, 0x24, 0x25, 0x45, 0x88, 0x03, 0x4C, 0x8D, 0x44, 0x24, 0x26, 0x45, 0x88, 0x08]),
            b(&[0x4C, 0x8D, 0x4C, 0x24, 0x27, 0x41, 0x88, 0x01, 0x48, 0x8D, 0x44, 0x24, 0x28]),
            b(SAVE_MESSAGE),
            b(&[0x4C, 0x89, 0x58, 0x10, 0x4C, 0x89, 0x40, 0x18, 0x48, 0x8D, 0x8C, 0x24, 0x90, 0, 0, 0, 0x48, 0x89, 0x48, 0x20]),
            b(&[0x4C, 0x89, 0x48, 0x28, 0x48, 0x8D, 0x8C, 0x24, 0xA0, 0, 0, 0, 0x48, 0x89, 0x48, 0x30, 0x4C, 0x89, 0x50, 0x38]),
            b(&[0x31, 0xC9, 0x48, 0x89, 0xC2]), // xor ecx,ecx; mov rdx,rax
            Call("unpack"),
            b(&[0x48, 0x83, 0xC4, 0x68, 0xC3]),
        ]
    }
    const SAVE_MESSAGE: &[u8] = &[0x48, 0x89, 0x08, 0x48, 0x89, 0x50, 8]; // mov [rax],rcx; mov [rax+8],rdx

    fn unpack() -> Vec<Op> {
        // push rsi; sub rsp,20h; mov [rsp],cl; mov rsi,rdx; mov rcx,[rsi]; mov rdx,[rsi+8]
        vec![b(&[0x56, 0x48, 0x83, 0xEC, 0x20, 0x88, 0x0C, 0x24, 0x48, 0x89, 0xD6]), b(UNPACKED), Call("message"), b(&[0x48, 0x83, 0xC4, 0x20, 0x5E, 0xC3])]
    }
    const UNPACKED: &[u8] = &[0x48, 0x8B, 0x0E, 0x48, 0x8B, 0x56, 8];

    /// mov rbx,rdx
    const COPY_ENV: &[u8] = &[0x48, 0x89, 0xD3];
    /// mov r15,[rbx+1B8h]; mov [rbp+40h],r15
    const KEEP_STYLE: &[u8] = &[0x4C, 0x8B, 0xBB, 0xB8, 1, 0, 0, 0x4C, 0x89, 0x7D, 0x40];
    /// mov rax,[rbp+40h]; lea r14,[rax+268h]
    const STYLE_THEME: &[u8] = &[0x48, 0x8B, 0x45, 0x40, 0x4C, 0x8D, 0xB0, 0x68, 2, 0, 0];
    /// lea rcx,[rdi+268h]; mov r8d,0BC0h; mov rdx,rsi
    const COPY_THEME: &[u8] = &[0x48, 0x8D, 0x8F, 0x68, 2, 0, 0, 0x41, 0xB8, 0xC0, 0x0B, 0, 0, 0x48, 0x89, 0xF2];

    /// mov [rbp+20h],rax; mov rdi,[rax+70h]; mov [rbp+28h],rdi
    const KEEP_ID: &[u8] = &[0x48, 0x89, 0x45, 0x20];
    const LOAD_SLOT: &[u8] = &[0x48, 0x8B, 0x78, 0x70, 0x48, 0x89, 0x7D, 0x28];
    /// mov rdx,[rbp+20h]; mov rax,[rbp+28h]; call [rax]
    const CALL_SLOT: &[u8] = &[0x48, 0x8B, 0x55, 0x20, 0x48, 0x8B, 0x45, 0x28, 0xFF, 0x10];

    /// Nine parameters: copies the options, the eighth, and goes on with that.
    fn content(tag: u32) -> Vec<Op> {
        vec![
            b(&[0x55, 0x56, 0x57, 0x41, 0x54, 0x48, 0x81, 0xEC, 0x18, 1, 0, 0]), // push rbp, rsi, rdi, r12; sub rsp,118h
            b(&[0x48, 0x8D, 0xAC, 0x24, 0x80, 0, 0, 0]),                         // lea rbp,[rsp+80h]
            b(&[0x4C, 0x8B, 0xA5, 0, 1, 0, 0]),                                  // mov r12,[rbp+100h], the ninth
            b(SAVE_ID),
            b(&[0x48, 0x89, 0x4D, 0x68, 0x4C, 0x89, 0x45, 0x60, 0x4C, 0x89, 0x4D, 0x58]), // save rcx, r8 and r9
            Lea(Reg::Rdx, tag),
            Call("hash"),
            b(OPTIONS),
            b(&[0xF3, 0x0F, 0x10, 0x85, 0xF0, 0, 0, 0]),                         // movss xmm0,[rbp+0F0h]
            b(&[0x4C, 0x8B, 0x85, 0xE8, 0, 0, 0, 0x4C, 0x8B, 0x8D, 0xE0, 0, 0, 0]), // mov r8,[rbp+0E8h]; mov r9,[rbp+0E0h]
            b(COPY),
            b(&[0x4C, 0x89, 0x64, 0x24, 0x48, 0x48, 0x89, 0x54, 0x24, 0x40]),    // mov [rsp+48h],r12; mov [rsp+40h],rdx
            b(PASS_SAVED_ID),
            Call("draw"),
            b(&[0x48, 0x81, 0xC4, 0x18, 1, 0, 0, 0x41, 0x5C, 0x5F, 0x5E, 0x5D, 0xC3]),
        ]
    }
    const SAVE_ID: &[u8] = &[0x48, 0x89, 0x55, 0x70]; // mov [rbp+70h],rdx
    const PASS_SAVED_ID: &[u8] = &[0x48, 0x8D, 0x55, 0x70]; // lea rdx,[rbp+70h]
    const OPTIONS: &[u8] = &[0x48, 0x8B, 0xB5, 0xF8, 0, 0, 0]; // mov rsi,[rbp+0F8h]
    /// lea rdx,[rbp-20h]; mov ecx,0Ch; mov rdi,rdx; rep movsq
    const COPY: &[u8] = &[0x48, 0x8D, 0x55, 0xE0, 0xB9, 0x0C, 0, 0, 0, 0x48, 0x89, 0xD7, 0xF3, 0x48, 0xA5];

    /// Takes the colour from the options, or else the theme's.
    fn draw() -> Vec<Op> {
        vec![
            b(&[0x55, 0x48, 0x83, 0xEC, 0x20]),
            b(&[0x4C, 0x8B, 0xA5, 8, 0x20, 0, 0]),             // mov r12,[rbp+2008h]
            Call("hash"),
            b(THEME),
            b(&[0x48, 0x8B, 0x85, 0, 0x20, 0, 0]),             // mov rax,[rbp+2000h]
            b(HAS_COLOR),
            b(&[0x75, 4]),                                     // jne +4
            b(COLOR),
            b(&[0x4C, 0x89, 0xF2]),                            // mov rdx,r14
            Call("theme_text"),
            b(&[0x48, 0x83, 0xC4, 0x20, 0x5D, 0xC3]),
        ]
    }
    const THEME: &[u8] = &[0x4D, 0x8D, 0xB4, 0x24, 0x68, 2, 0, 0]; // lea r14,[r12+268h]
    const HAS_COLOR: &[u8] = &[0x83, 0x78, 0x40, 1]; // cmp dword [rax+40h],1
    const COLOR: &[u8] = &[0x0F, 0x10, 0x40, 0x44]; // movups xmm0,[rax+44h]
    const THEME_TEXT: &[u8] = &[0x8B, 0x92, 0xFC, 1, 0, 0]; // mov edx,[rdx+1FCh]

    /// Has the text of a message drawn: mov rcx,rbx; mov rdx,[r13+1F8h]
    fn draw_text() -> Vec<Op> {
        vec![b(ENTER), Call("to_hsla"), b(&[0x48, 0x89, 0xD9]), b(TEXT_ID), Call("body"), b(LEAVE)]
    }
    const TEXT_ID: &[u8] = &[0x49, 0x8B, 0x95, 0xF8, 1, 0, 0];

    fn body() -> Vec<Op> {
        vec![
            // eight pushes; mov eax,1D58h; call; sub rsp,rax; lea rbp,[rsp+80h]
            b(&[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0xB8, 0x58, 0x1D, 0, 0]),
            Call("probe_stack"),
            b(&[0x48, 0x29, 0xC4, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0, 0, 0]),
            b(BODY_FIFTH),
            b(KEEP_LOOK),
            b(LOOK),
            b(SIZES),
            b(BODY_KIND),
            b(RET),
        ]
    }
    const BODY_FIFTH: &[u8] = &[0x4C, 0x8B, 0xBD, 0x40, 0x1D, 0, 0]; // mov r15,[rbp+1D40h]
    const KEEP_LOOK: &[u8] = &[0x4D, 0x89, 0xCE]; // mov r14,r9
    const LOOK: &[u8] = &[0x41, 0x0F, 0x10, 0x06]; // movups xmm0,[r14]
    /// movss xmm0,[r14+10h], +14h and +18h; mov al,[r14+1Ch], +1Dh and +1Eh
    const SIZES: &[u8] = &[
        0xF3, 0x41, 0x0F, 0x10, 0x46, 0x10, 0xF3, 0x41, 0x0F, 0x10, 0x46, 0x14, 0xF3, 0x41, 0x0F, 0x10, 0x46, 0x18, 0x41, 0x8A, 0x46, 0x1C, 0x41, 0x8A, 0x46, 0x1D, 0x41, 0x8A, 0x46, 0x1E,
    ];
    const BODY_KIND: &[u8] = &[0x44, 0x8A, 0x95, 0x58, 0x1D, 0, 0]; // mov r10b,[rbp+1D58h]

    /// A setter: mov rcx,[..]; mov q [rax+off],0; then five stores, as `bg` has.
    fn fill(first: &[u8]) -> Vec<Op> {
        vec![
            b(&[0x56, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x89, 0xD6]), // push rsi; sub rsp,20h; mov rsi,rdx
            Call("deref_mut"),
            b(first),
            b(&[0x0F, 0x10, 0x06]),                                         // movups xmm0,[rsi]
            b(&[0x0F, 0x11, 0x80, 0x68, 1, 0, 0]),                          // movups [rax+168h],xmm0
            b(&[0x0F, 0x57, 0xC0]),                                         // xorps xmm0,xmm0
            b(&[0x0F, 0x11, 0x80, 0x78, 1, 0, 0, 0x0F, 0x11, 0x80, 0x88, 1, 0, 0, 0x0F, 0x11, 0x80, 0x98, 1, 0, 0]),
            b(&[0x48, 0x83, 0xC4, 0x20, 0x5E, 0xC3]),
        ]
    }
    const SOLID: &[u8] = &[0x48, 0xC7, 0x80, 0x60, 1, 0, 0, 0, 0, 0, 0]; // mov qword [rax+160h],0

    fn run(change: impl Fn(&mut Image)) -> Run {
        // The kit's own rule finds `text_color`, with `to_hsla`, `set_color`
        // and `deref_mut` below it.
        let mut i = kit_image();
        for name in ["hash", "copy", "probe_stack"] {
            i.func(name, vec![b(RET)]);
        }
        i.func("deleted", deleted());
        i.func("updated", updated());
        i.func("acked", acked());
        i.func("loaded", loaded());
        i.func("forget", forget());
        i.func("row", row());
        i.func("remove", vec![b(REMOVE)]);
        i.func("own", own());
        let refused = i.string(REFUSED);
        i.func("retry", vec![b(ENTER), Call("hash"), Lea(Reg::Rdx, refused), Call("own"), Call("own"), Call("forget"), b(LEAVE)]);
        i.func("edit", edit(OLD_TEXT, NEW_TEXT));
        // smol_new: a text, a pointer and a length
        i.func("smol_new", vec![b(&[0x48, 0x89, 0x11, 0x4C, 0x89, 0x41, 8, 0xC3])]);
        i.func("unpack", unpack());
        let edited = i.string(EDITED);
        i.func("message", vec![b(ENTER), b(COPY_ENV), b(KEEP_STYLE), b(LOAD_ID), b(KEEP_ID), b(LOAD_SLOT), Call("hash"), Lea(Reg::Rdx, edited), Call("hash"), b(STYLE_THEME), b(CALL_SLOT), Call("draw_parts"), b(LEAVE)]);
        // Where a style has its theme, as names.rs finds it.
        let sent = i.string("MESSAGE_EDITED");
        i.func("style", vec![Lea(Reg::Rax, sent), Call("hash"), b(COPY_THEME), Call("copy"), b(RET)]);
        let tag = i.string(TAG);
        i.func("content", content(tag));
        i.func("draw", draw());
        i.func("draw_parts", vec![b(ENTER), Call("draw_text"), b(LEAVE)]);
        i.func("draw_text", draw_text());
        i.func("body", body());
        i.leaf("theme_text", vec![b(THEME_TEXT), Op::Jmp("to_hsla")]);
        let methods = i.words(&[0; 16]);
        (0..15).for_each(|n| i.point(methods + n * 8, if n == 14 { "content" } else { "hash" }));
        let bar = i.string(ERROR_BAR);
        i.func("bar", vec![b(ENTER), Lea(Reg::Rdx, bar), Call("text_color"), Call("bg"), Call("border"), b(LEAVE)]);
        i.func("bg", vec![b(&[0x48, 0x83, 0xEC, 0x28, 0x48, 0x89, 0x4C, 0x24, 0x20]), Call("to_hsla"), Call("fill"), b(&[0x48, 0x83, 0xC4, 0x28, 0xC3])]);
        i.func("border", vec![b(&[0x48, 0x83, 0xEC, 0x28, 0x48, 0x89, 0x4C, 0x24, 0x20]), Call("to_hsla"), Call("line"), b(&[0x48, 0x83, 0xC4, 0x28, 0xC3])]);
        i.func("fill", fill(SOLID));
        i.func("line", fill(&[0x48, 0xC7, 0x80, 0x60, 1, 0, 0, 1, 0, 0, 0]));
        for _ in 0..2 {
            table(&mut i, &[("MESSAGE_CREATE", "hash"), ("MESSAGE_DELETE", "deleted"), ("MESSAGE_DELETE_BULK", "deleted"), ("MESSAGE_UPDATE", "updated")]);
            table(&mut i, &[("MESSAGE_ACK", "acked")]);
        }
        change(&mut i);
        i.locate()
    }

    fn table(i: &mut Image, rows: &[(&'static str, &'static str)]) {
        let names: Vec<String> = rows.iter().map(|r| r.0.to_owned()).collect();
        let at = i.str_table(24, &names);
        rows.iter().zip(0..).for_each(|(r, n)| i.point(at + n * 24 + 16, r.1));
    }

    const ROLES: [(&str, &str); 10] = [
        ("history.message_delete", "deleted"),
        ("history.message_update", "updated"),
        ("history.own_delete", "own"),
        ("history.find_message", "loaded"),
        ("history.forget_unread", "forget"),
        ("history.row", "row"),
        ("history.content", "content"),
        ("history.body", "body"),
        ("history.bg", "bg"),
        ("history.new_text", "smol_new"),
    ];

    fn status(role: &str, change: impl Fn(&mut Image)) -> Status {
        run(change).status(role)
    }

    #[test]
    fn finds_all() {
        let r = run(|_| {});
        for (role, name) in ROLES {
            r.assert_at(role, name);
        }
        let c = &r.located.constants;
        assert_eq!(["style", "message_changed", "read_changed", "badge_changed", "text", "text_color"].map(|n| c.get(&format!("history.{n}"))), [Some(&0x1B8), Some(&0x1C), Some(&0x20), Some(&0x4D), Some(&0x1D8), Some(&0x464)]);
    }

    #[test]
    fn the_tables_must_agree() {
        let role = "history.message_delete";
        assert_eq!(status(role, |i| table(i, &[("MESSAGE_DELETE", "updated")])), Ambiguous);
        assert_eq!(status(role, |i| table(i, &[("MESSAGE_DELETE_BULK", "updated")])), Ambiguous);
        assert_eq!(status("history.message_update", |i| table(i, &[("MESSAGE_UPDATE", "hash")])), Ambiguous);
        // Other lists of names have no functions behind them.
        assert_eq!(status(role, |i| {
            i.str_table(16, &["MESSAGE_DELETE".into(), "MESSAGE_DELETE_BULK".into()]);
        }), Status::Found);
    }

    #[test]
    fn a_handler_must_work_as_the_plugin_expects() {
        let role = "history.message_delete";
        assert_eq!(status(role, |i| i.replace("deleted", b(JSON), b(&[0x49, 0x8B, 0x40, 0x20, 0x49, 0x8B, 0x48, 0x28]))), Missing);
        assert_eq!(status(role, |i| i.replace("deleted", b(DONE), b(&[0x90]))), Missing);
        let role = "history.message_update";
        assert_eq!(status(role, |i| i.ops("updated").insert(0, Call("hash"))), Missing);
    }

    #[test]
    fn the_numbers_of_changes_must_be_clear() {
        let constants = |change: &dyn Fn(&mut Image)| run(change).located.constants;
        let c = constants(&|i| {
            // The same shape with another number.
            let mut more = updated()[4..7].to_vec();
            more.push(put_number(0x20, 0x1D));
            more.extend(push());
            i.ops("updated").splice(4..4, more);
        });
        assert!(!c.contains_key("history.message_changed"));
        let c = constants(&|i| i.replace("acked", put_number(0x28, 2), put_number(0x28, 3)));
        assert!(!c.contains_key("history.read_changed") && !c.contains_key("history.badge_changed"));
    }

    #[test]
    fn a_message_is_looked_up_by_its_id_in_the_same_channels() {
        let role = "history.find_message";
        assert_eq!(status(role, |i| i.ops("loaded").retain(|o| *o != b(MATCHES))), Missing);
        assert_eq!(status(role, |i| i.replace("loaded", b(CHANNELS), b(&[0x48, 0x8B, 0x81, 0xA0, 0xBF, 0, 0]))), Missing);
        assert_eq!(status(role, |i| i.func("loaded2", loaded())), Ambiguous);
        assert_eq!(status("history.forget_unread", |i| i.remove_call("acked", "forget")), Missing);
    }

    #[test]
    fn an_own_deletion_takes_out_the_message_with_its_fifth_parameters_id() {
        let role = "history.own_delete";
        assert_eq!(status(role, |i| i.remove_call("retry", "own")), Missing);
        assert_eq!(status(role, |i| i.remove_call("deleted", "remove")), Missing);
        assert_eq!(status(role, |i| i.func("remove", vec![b(RET)])), Missing);
        // The channel, or the sixth parameter, in place of the id.
        assert_eq!(status(role, |i| i.replace("own", b(PASS_ID), b(&[0x48, 0x89, 0xC1, 0x49, 0x8B, 0x11]))), Missing);
        assert_eq!(status(role, |i| i.replace("own", b(OWN_ID), b(&[0x4C, 0x8B, 0x94, 0x24, 0x58, 1, 0, 0, 0x49, 0x8B, 0x1A]))), Missing);
        assert_eq!(status(role, |i| {
            i.func("own2", own());
            i.ops("retry").insert(1, Call("own2"));
        }), Ambiguous);
    }

    #[test]
    fn a_row_must_lead_to_what_draws_a_message() {
        let role = "history.row";
        assert_eq!(status(role, |i| i.retarget("unpack", 0, "hash")), Missing);
        assert_eq!(status(role, |i| i.retarget("row", 0, "hash")), Missing);
        assert_eq!(status(role, |i| i.replace("message", b(LOAD_ID), b(&[0x48, 0x8B, 0x80, 0, 2, 0, 0]))), Missing);
        assert_eq!(status(role, |i| i.replace("unpack", b(UNPACKED), b(&[0x48, 0x8B, 0x4E, 8, 0x48, 0x8B, 0x16]))), Missing);
        assert_eq!(status(role, |i| i.replace("row", b(SAVE_MESSAGE), b(&[0x48, 0x89, 0x10, 0x48, 0x89, 0x48, 8]))), Missing);
        assert_eq!(status(role, |i| i.func("row2", row())), Ambiguous);
    }

    #[test]
    fn a_messages_style_comes_with_the_rows_second_parameter() {
        let style = |change: &dyn Fn(&mut Image)| run(change).located.constants.get("history.style").copied();
        assert_eq!(style(&|i| i.replace("message", b(COPY_ENV), b(&[0x48, 0x89, 0xCB]))), None, "from the first one");
        assert_eq!(style(&|i| i.replace("message", b(STYLE_THEME), b(&[0x48, 0x8B, 0x45, 0x48, 0x4C, 0x8D, 0xB0, 0x68, 2, 0, 0]))), None, "from another place");
        assert_eq!(style(&|i| i.replace("message", b(STYLE_THEME), b(&[0x48, 0x8B, 0x45, 0x40, 0x4C, 0x8D, 0xB0, 0x68, 3, 0, 0]))), None, "not the theme");
        // mov [rbp+40h],rax
        assert_eq!(style(&|i| i.ops("message").insert(6, b(&[0x48, 0x89, 0x45, 0x40]))), None, "written twice");
        assert_eq!(style(&|i| i.remove("style")), None, "nobody knows where the theme is");
        assert_eq!(style(&|i| {
            // mov r15,[rbx+1C0h]; mov [rbp+48h],r15 and mov rax,[rbp+48h]; lea r14,[rax+268h]
            i.ops("message").insert(3, b(&[0x4C, 0x8B, 0xBB, 0xC0, 1, 0, 0, 0x4C, 0x89, 0x7D, 0x48]));
            i.ops("message").insert(10, b(&[0x48, 0x8B, 0x45, 0x48, 0x4C, 0x8D, 0xB0, 0x68, 2, 0, 0]));
        }), None, "two of them");
    }

    #[test]
    fn a_text_is_drawn_with_the_message_id_and_a_colour_in_the_options() {
        let role = "history.content";
        let missing = |change: &dyn Fn(&mut Image)| {
            let r = run(change);
            assert_eq!((r.status(role), r.located.constants.get("history.text_color")), (Missing, None));
        };
        missing(&|i| i.replace("draw", b(HAS_COLOR), b(&[0x83, 0x78, 0x48, 1])));
        missing(&|i| i.replace("draw", b(COLOR), b(&[0x0F, 0x10, 0x40, 0x4C])));
        missing(&|i| i.replace("draw", b(THEME), b(&[0x4D, 0x8D, 0xB5, 0x68, 2, 0, 0, 0x90])));
        missing(&|i| i.leaf("theme_text", vec![b(THEME_TEXT), Op::Jmp("hash")]));
        // Other options, or no copy of them.
        missing(&|i| i.replace("content", b(OPTIONS), b(&[0x48, 0x8B, 0xB5, 0xE8, 0, 0, 0])));
        missing(&|i| i.replace("content", b(COPY), b(&COPY[..12])));
        // Something else in the id's place.
        missing(&|i| i.replace("content", b(PASS_SAVED_ID), b(&[0x48, 0x8D, 0x55, 0x68])));
        missing(&|i| i.replace("message", b(KEEP_ID), b(&[0x48, 0x89, 0x45, 0x30])));
        missing(&|i| i.replace("message", b(LOAD_SLOT), b(&[0x48, 0x8B, 0x78, 0x78, 0x48, 0x89, 0x7D, 0x28])));
        missing(&|i| i.retarget_pointers("content", "hash"));
        assert_eq!(status(role, |i| {
            let tag = i.string(TAG);
            i.func("content2", content(tag));
            let methods = i.words(&[0; 16]);
            (0..15).for_each(|n| i.point(methods + n * 8, if n == 14 { "content2" } else { "hash" }));
        }), Ambiguous);
    }

    #[test]
    fn a_written_text_is_drawn_with_the_message_id_and_a_look() {
        let role = "history.body";
        let missing = |change: &dyn Fn(&mut Image)| assert_eq!(status(role, change), Missing);
        // Another id, a colour of another form, or not from what draws a message.
        missing(&|i| i.replace("draw_text", b(TEXT_ID), b(&[0x49, 0x8B, 0x95, 0, 2, 0, 0])));
        missing(&|i| i.retarget("draw_text", 0, "hash"));
        missing(&|i| i.remove_call("message", "draw_parts"));
        // The look is another parameter, or has no such colour or sizes.
        missing(&|i| i.replace("body", b(KEEP_LOOK), b(&[0x4D, 0x89, 0xC6])));
        missing(&|i| i.replace("body", b(LOOK), b(&[0xF3, 0x41, 0x0F, 0x10, 0x06])));
        missing(&|i| i.replace("body", b(SIZES), b(&SIZES[..SIZES.len() - 4])));
        // Other parameters.
        missing(&|i| i.replace("body", b(BODY_FIFTH), b(&[0x4C, 0x8B, 0xBD, 0x38, 0x1D, 0, 0])));
        missing(&|i| i.replace("body", b(BODY_KIND), b(&[0x90])));
        missing(&|i| i.ops("body").insert(3, b(&[0x4C, 0x8B, 0xBD, 0x60, 0x1D, 0, 0])));
        assert_eq!(status(role, |i| {
            i.func("body2", body());
            i.ops("draw_text").splice(4..4, [Call("body2"), b(TEXT_ID)]);
        }), Ambiguous);
    }

    #[test]
    fn a_messages_text_is_what_an_edit_replaces_first() {
        let text = |old: &[u8], new: &[u8]| run(|i| i.func("edit", edit(old, new))).located.constants.get("history.text").copied();
        assert_eq!(text(OLD_TEXT, NEW_TEXT), Some(0x1D8));
        assert_eq!(text(OLD_TEXT, &NEW_TEXT[..7]), None, "no length");
        // The text elsewhere, away from the id.
        let moved = |bytes: &[u8]| bytes.iter().map(|&b| match b { 0xD8 => 0xC8, 0xE0 => 0xD0, b => b }).collect::<Vec<_>>();
        assert_eq!(text(&moved(OLD_TEXT), &moved(NEW_TEXT)), None);
    }

    #[test]
    fn new_text_is_what_the_kit_makes_its_ids_with() {
        let role = "history.new_text";
        assert_eq!(status(role, |i| i.func("smol_new", vec![b(RET)])), Missing);
        assert_eq!(status(role, |i| i.retarget("attr", 2, "other")), Missing);
    }

    #[test]
    fn a_background_is_a_solid_colour() {
        let role = "history.bg";
        assert_eq!(status(role, |i| i.func("fill", fill(&[0x90]))), Missing);
        assert_eq!(status(role, |i| i.func("line", fill(SOLID))), Ambiguous);
        assert_eq!(status(role, |i| i.retarget("bg", 0, "hash")), Missing);
    }
}
