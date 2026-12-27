//! What draws the pictures, videos and GIFs of a message: `details.build`
//! makes the description that `details.attachments` draws, and
//! `details.embed` draws one linked picture or link preview.
//!
//! And what a click needs. `details.press` lets an element send one of the
//! messages of Discord's message list, `details.link` is the one that the name
//! of a file sends, and `details.open` is what Discord does with the address in
//! it. `details.save` is behind "Save Image" in the menu of an opened picture.

use std::collections::{BTreeMap, BTreeSet};

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::super::code::{last_write, lea_target, sets, store, Code, Value};
use super::super::signature::{takes, Base, Flow, Memory};
use super::super::{only, Ctx, Pick, Picks};
use super::{only_using, Area, Find};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

/// On the container of what a message shows, and on its note about a clip.
const CONTAINER: &str = "MessageMediaMosaic.module__visualMediaItemContainer__";
const CLIP_NOTICE: &str = "clip-message-notice";
/// Of a frame that a page gives, of a preview's picture, and of its last line.
const FRAME: &str = "embed-frame";
const IMAGE: &str = "embed-image";
const FOOTER: &str = "embed-footer";
/// How Discord writes one picture down for its developers: its name, and the
/// names of what is in it, in the order in which the code takes them.
const ITEM: &str = "MediaItem kind index forwarded id url cache_key playable width height natural animated animation placeholder obscure alt description clip local gif_favorite component in_place gifv_poster component_role";
/// The same for a file as Discord's server describes it, which is written with
/// one call for each name.
const FILE: &str = "Attachment";
const FILE_NAME: &str = "filename";

/// On the button over a file that is about to be sent.
const EDIT_BUTTON: &str = "mosaic-hover-edit";
/// On a card with a file's name and size.
const FILE_CARD: &str = "attachments:file";
/// What Discord logs when it can't get a fresh address for a file.
const OPENS: &str = "attachment link: URL refresh failed";
/// Rows of the menu of an opened picture. The menu of a message has them too,
/// and one more.
const MENU: [&str; 3] = ["copy-native-link", SAVE, "open-native-link"];
const SAVE: &str = "save-image";
const OTHER_MENU: &str = "search-google";

const STRINGS: &[&str] = &[
    CONTAINER, CLIP_NOTICE, FRAME, IMAGE, FOOTER, ITEM, FILE, FILE_NAME, EDIT_BUTTON, FILE_CARD, OPENS, MENU[0], MENU[1], MENU[2], OTHER_MENU,
];

pub(super) const AREA: Area = Area {
    roles: &["details.build", "details.attachments", "details.embed", "details.press", "details.open", "details.save"],
    strings: STRINGS,
    icons: &[],
    find: Find::Now(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("details.build", 0x7F1EC8B),
        ("details.attachments", 0x7FDD643),
        ("details.embed", 0x7F99456),
        ("details.press", 0xE732913),
        ("details.open", 0x610C990),
        ("details.save", 0x54589EE),
    ],
    leaves: &[],
    constants: &[("details.link", 0xAB), ("details.link_kind", 0x36)],
    hooked: &["details.build", "details.attachments", "details.embed", "details.open"],
};

/// Where the plugin reads in a picture, and what is there. `natural` says if
/// the size is known, and then has the width and the height.
const IN_ITEM: [(&str, i64); 5] = [("id", 0), ("url", 0x20), ("natural", NATURAL), ("obscure", 0x2D1), ("kind", 0x2D2)];
const NATURAL: i64 = 0x2C0;
const ITEM_SIZE: u64 = 0x2D8;
/// In a preview each picture has some more behind it: 3 << 8 bytes in all.
const PREVIEW_ITEM_SHIFT: u64 = 8;

/// Where the plugin reads in a file. The name is a pointer and a length, so the
/// address follows it after 0x10 bytes.
const IN_FILE: [(&str, i64); 5] = [("id", 0x1F0), ("flags", FLAGS), ("filename", 0x1D0), ("url", 0x1E0), ("size", 0x210)];
const FLAGS: i64 = 0x1F8;
const FILE_SIZE: u64 = 0x230;

/// The second parameter of all three.
const GIVEN: Base = Base::Param(1);

fn find(cx: &Ctx, out: &mut Picks) {
    let known = item_is_known(cx);
    let fits = |code: Code, ok: bool| if ok { Ok(code.begin) } else { Err(Status::Missing) };
    let build = only_build(cx).and_then(|code| {
        let ok = known && file_is_known(cx) && builds(cx, &code);
        fits(code, ok)
    });
    let attachments = only_using(cx, &[CONTAINER, CLIP_NOTICE]).and_then(|code| {
        let ok = known && draws(cx, &code);
        fits(code, ok)
    });
    let embed = only(cx.functions_using(FRAME)).and_then(|code| {
        let preview = only_using(cx, &[IMAGE, FOOTER])?;
        let ok = known && previews(&preview) && embeds(cx, &code, preview.begin);
        fits(code, ok)
    });
    let save = save(cx).ok_or(Status::Missing);
    let open = save.and_then(|save| open(cx, save));
    let press = only(cx.functions_using(EDIT_BUTTON)).and_then(|button| press(cx, &button));
    if let (Ok(press), Some((message, kind))) = (press, link(cx)) {
        out.functions.insert("details.press", Ok(press));
        out.constants.insert("details.link".into(), message);
        out.constants.insert("details.link_kind".into(), kind);
    } else {
        out.functions.insert("details.press", press.and(Err(Status::Missing)));
    }
    for (role, pick) in [("details.build", build), ("details.attachments", attachments), ("details.embed", embed), ("details.open", open), ("details.save", save)] {
        out.functions.insert(role, pick);
    }
}

/// Whether a picture is laid out as the plugin reads it, in every place where
/// Discord writes one down.
fn item_is_known(cx: &Ctx) -> bool {
    // One that is written in another way can't be read here.
    let lists: Vec<_> = cx.functions_using(ITEM).iter().map(listed).filter(|places| !places.is_empty()).collect();
    let at = |places: &BTreeMap<i64, i64>, name: &str| {
        // The first name is that of the whole.
        let n = ITEM.split(' ').skip(1).position(|n| n == name)?;
        places.get(&(n as i64)).copied()
    };
    !lists.is_empty() && lists.iter().all(|places| IN_ITEM.iter().all(|&(name, offset)| at(places, name) == Some(offset)))
}

/// The writer makes a list with 16 bytes for each name, which start with the
/// address of what it stands for: here the number of the name, and the place in
/// the item. The item is behind the pointer in rcx.
fn listed(writer: &Code) -> BTreeMap<i64, i64> {
    let mut places: BTreeMap<Register, (Register, i64)> = BTreeMap::from([(Register::RSP, (Register::RSP, 0))]);
    let mut stored = Vec::new();
    for i in writer.ins.iter().take_while(|i| !i.is_call_near()) {
        if let Some(s) = store(i) {
            let Some(&(Register::RSP, frame)) = places.get(&s.base) else { continue };
            if let Value::Reg(reg) = s.value {
                if let Some(&(Register::RCX, offset)) = places.get(&reg) {
                    stored.push((frame + s.offset, offset));
                }
            }
            continue;
        }
        if i.op0_kind() != OpKind::Register || matches!(i.mnemonic(), Mnemonic::Push | Mnemonic::Sub) {
            continue;
        }
        let reg = i.op0_register().full_register();
        let from = |base: Register, offset: i64| places.get(&base).map(|p| (p.0, p.1 + offset));
        let place = match i.mnemonic() {
            Mnemonic::Lea if i.memory_index() == Register::None => from(i.memory_base(), i.memory_displacement64() as i64),
            Mnemonic::Mov if i.op1_kind() == OpKind::Memory && (reg, i.memory_base(), i.memory_displacement64()) == (Register::RCX, Register::RCX, 0) => Some((Register::RCX, 0)),
            Mnemonic::Mov if i.op1_kind() == OpKind::Register => from(i.op1_register(), 0),
            _ => None,
        };
        match place {
            Some(place) => places.insert(reg, place),
            None => places.remove(&reg),
        };
    }
    // The last thing is behind one more pointer, below the list.
    let Some(first) = stored.iter().map(|s| s.0).filter(|at| stored.iter().any(|s| s.0 == at + 0x10)).min() else { return BTreeMap::new() };
    stored.iter().filter(|s| s.0 >= first && (s.0 - first) % 0x10 == 0).map(|&(at, offset)| ((at - first) / 0x10, offset)).collect()
}

/// Whether a file is laid out as the plugin reads it.
fn file_is_known(cx: &Ctx) -> bool {
    // Others use the two words for something else.
    let names_it = |code: &Code| code.calls().iter().any(|c| cx.passes_str(code.args(c.index), Register::R8, Register::R9, FILE));
    let writers: Vec<_> = cx.functions_using(FILE_NAME).into_iter().filter(names_it).map(|w| fields(cx, &w)).filter(|f| f.len() == IN_FILE.len()).collect();
    !writers.is_empty() && writers.iter().all(|places| IN_FILE.iter().all(|(name, offset)| places.get(name) == Some(offset)))
}

/// Where a file has what the plugin reads, as `writer` writes it down.
fn fields(cx: &Ctx, writer: &Code) -> BTreeMap<&'static str, i64> {
    let mut places = BTreeMap::new();
    for call in writer.calls() {
        let args = writer.args(call.index);
        let named = IN_FILE.iter().find(|(name, _)| cx.passes_str(args, Register::RDX, Register::R8, name));
        if let (Some((name, _)), Some(offset)) = (named, written(args)) {
            if places.insert(*name, offset).is_some_and(|before| before != offset) {
                return BTreeMap::new();
            }
        }
    }
    places
}

/// The place that r9 points at, or that a pointer on the stack does, which r9
/// points at.
fn written(args: &[Instruction]) -> Option<i64> {
    let lea = |reg: Register| last_write(args, reg).filter(|i| i.mnemonic() == Mnemonic::Lea && i.memory_index() == Register::None);
    let offset = |i: &Instruction| i.memory_displacement64() as i64;
    let direct = lea(Register::R9)?;
    if direct.memory_base() != Register::RSP {
        return Some(offset(direct));
    }
    let pointer = args.iter().filter_map(store).rfind(|s| s.base == Register::RSP && s.offset == offset(direct))?;
    let Value::Reg(reg) = pointer.value else { return None };
    lea(reg).filter(|i| i.memory_base() != Register::RSP).map(offset)
}

/// How wide what a message shows can be, 550, as the end of
/// `mov dword [reg+98h],550.0`. Two functions write it: the one that is wanted,
/// and one that makes an empty description itself.
const WIDTH: [u8; 8] = [0x98, 0, 0, 0, 0, 0x80, 0x09, 0x44];
const WIDTH_AT: i64 = 0x98;
const WIDTH_IS: u64 = 0x4409_8000;

fn only_build(cx: &Ctx) -> Pick<Code> {
    let text = cx.pe.section(".text").ok_or(Status::Missing)?;
    let hits = memchr::memmem::find_iter(cx.pe.section_bytes(text), &WIDTH).map(|off| text.rva + off as u32);
    let begins: BTreeSet<u32> = hits.filter_map(|at| Some(cx.pdata.containing(at)?.begin)).collect();
    let steps = |code: &Code, size: u64| code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Imul && i.op_count() == 3 && i.try_immediate(2).ok() == Some(size));
    let writes = |code: &Code| code.object_stores().iter().any(|s| s.constant() == (WIDTH_AT, 4, Some(WIDTH_IS)));
    only(begins.into_iter().filter_map(|b| cx.code(b)).filter(|c| writes(c) && steps(c, ITEM_SIZE) && steps(c, FILE_SIZE)))
}

/// Whether it gets the files and the pictures where the hook reads them.
fn builds(cx: &Ctx, code: &Code) -> bool {
    let Some(flow) = Flow::of(code) else { return false };
    let given = [0x10, 0x18, 0x20, 0x28].iter().all(|&offset| flow.reads.contains(&(GIVEN, offset, 8)));
    // It looks at the first bit of each file's flags.
    let flags = code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Test && i.op0_kind() == OpKind::Memory && i.memory_displacement64() as i64 == FLAGS && i.memory_size().size() == 1);
    code.has_movable_prologue() && flow.takes(cx, 4) && given && flags
}

/// Whether the hook can read the description as this does: pictures and how
/// many, files and how many, and two flags.
fn draws(cx: &Ctx, code: &Code) -> bool {
    let Some(flow) = Flow::of(code) else { return false };
    let expected: [Memory; 6] = [(GIVEN, 0x8, 8), (GIVEN, 0x10, 8), (GIVEN, 0x20, 8), (GIVEN, 0x28, 8), (GIVEN, 0x9F, 1), (GIVEN, 0xA1, 1)];
    let reads = expected.iter().all(|e| flow.places.values().any(|p| p == e));
    let changes = flow.writes.iter().flatten().any(|w| w.0 == GIVEN);
    // The size of the only picture, if it is known.
    let sized = [(Mnemonic::Test, NATURAL, 1), (Mnemonic::Mov, NATURAL + 4, 4), (Mnemonic::Mov, NATURAL + 8, 4)];
    let sized = sized.iter().all(|&(mnemonic, offset, size)| {
        code.ins.iter().any(|i| i.mnemonic() == mnemonic && i.memory_displacement64() as i64 == offset && i.memory_size().size() == size)
    });
    code.has_movable_prologue() && flow.takes(cx, 3) && reads && !changes && sized
}

/// Whether a preview has its picture first, 2 if there is none, and further
/// down a list of pictures.
fn previews(code: &Code) -> bool {
    let Some(flow) = Flow::of(code) else { return false };
    let is = |mnemonic: Mnemonic, place: Memory, value: Option<u64>| {
        code.ins.iter().any(|i| i.mnemonic() == mnemonic && flow.places.get(&i.ip()) == Some(&place) && value.is_none_or(|v| i.try_immediate(1).ok() == Some(v)))
    };
    let shift = code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Shl && i.try_immediate(1).ok() == Some(PREVIEW_ITEM_SHIFT));
    let triple = code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Lea && i.memory_index() == i.memory_base() && i.memory_index_scale() == 2);
    is(Mnemonic::Cmp, (GIVEN, 0, 4), Some(2)) && is(Mnemonic::Cmp, (GIVEN, 0x770, 8), Some(0)) && is(Mnemonic::Mov, (GIVEN, 0x768, 8), None) && shift && triple
}

/// Whether it takes a kind, a byte, and a pointer, with a picture for kind 1,
/// and what `preview` draws for kind 0.
fn embeds(cx: &Ctx, code: &Code, preview: u32) -> bool {
    let Some(flow) = Flow::of(code) else { return false };
    let has = |place: Memory| flow.places.values().any(|p| *p == place);
    let one = code.ins.iter().take(30).any(|i| i.mnemonic() == Mnemonic::Cmp && i.op0_register() == Register::EAX && i.try_immediate(1).ok() == Some(1));
    let gives = code.calls().iter().any(|c| c.target == preview);
    code.has_movable_prologue() && takes(cx, code, 4) && has((GIVEN, 0, 1)) && has((GIVEN, 8, 8)) && one && gives
}

/// A message of the message list, and the counted box that Discord puts it in.
const MESSAGE_SIZE: u64 = 0x88;
const BOX_SIZE: u64 = 0x98;
/// Offset of a click's message in an element, with its vtable behind it.
const CLICK: [i64; 2] = [0x90, 0x98];

/// What gives an element its message for a click: of what the button calls, the
/// one that puts a message in a box.
fn press(cx: &Ctx, button: &Code) -> Pick {
    let targets: BTreeSet<u32> = button.calls().iter().map(|c| c.target).collect();
    let boxes = |code: &Code| {
        let calls = code.calls();
        // First of all it copies what the second parameter points at.
        let copies = calls.first().is_some_and(|c| {
            let args = code.args(c.index);
            sets(args, Register::R8, MESSAGE_SIZE) && last_write(args, Register::RDX).is_none()
        });
        let allocates = calls.iter().any(|c| sets(code.args(c.index), Register::RCX, BOX_SIZE) && sets(code.args(c.index), Register::RDX, 8));
        let stores = |offset: i64| code.ins.iter().filter_map(store).any(|s| s.offset == offset && s.size == 8 && !s.on_stack() && matches!(s.value, Value::Reg(_)));
        let vtable = code.ins.iter().filter_map(lea_target).any(|v| cx.bytes(v, 24).is_some_and(|b| b[8..16] == MESSAGE_SIZE.to_le_bytes() && b[16..] == 8u64.to_le_bytes()));
        copies && allocates && CLICK.iter().all(|&offset| stores(offset)) && vtable
    };
    only(targets.into_iter().filter_map(|t| cx.code(t)).filter(boxes)).map(|c| c.begin)
}

/// The message that a file's card sends for a click on the name: its number,
/// the number of what is in it, which has the top bit set, and the address, a
/// text that starts right behind that.
fn link(cx: &Ctx) -> Option<(u32, u32)> {
    let card = only(cx.functions_using(FILE_CARD)).ok()?;
    let mut found = BTreeSet::new();
    for code in card.calls().iter().filter_map(|c| cx.code(c.target)) {
        for (n, i) in code.ins.iter().enumerate() {
            let kind = i.try_immediate(1).ok().filter(|v| i.mnemonic() == Mnemonic::Mov && v >> 32 == 0x8000_0000).map(|v| v as u32);
            let Some(kind) = kind else { continue };
            let next = &code.ins[n + 1..code.ins.len().min(n + 3)];
            let [inner, outer] = next else { continue };
            let (Some(inner), Some(outer)) = (store(inner), store(outer)) else { continue };
            // The text was written right before.
            let before: Vec<_> = code.ins[n.saturating_sub(6)..n].iter().filter_map(store).filter(|s| s.base == inner.base).map(|s| (s.offset, s.size)).collect();
            let text = before.contains(&(0x10, 16)) && before.contains(&(0x20, 8));
            let (0, 8, Some(message)) = outer.constant() else { continue };
            if text && inner.offset == 8 && inner.base == outer.base && inner.value == Value::Reg(i.op0_register()) {
                found.insert((u32::try_from(message).ok()?, kind));
            }
        }
    }
    only(found).ok()
}

/// "Save Image" in the menu of an opened picture leads to one function with the
/// address, the window, the app, and the file name with Discord's client.
fn save(cx: &Ctx) -> Option<u32> {
    let has = |code: &Code, text: &str| cx.functions_using(text).iter().any(|c| c.begin == code.begin);
    let menu = only(cx.functions_using(SAVE).into_iter().filter(|c| MENU.iter().all(|t| has(c, t)) && !has(c, OTHER_MENU))).ok()?;
    let calls = menu.calls();
    let row = calls.iter().position(|c| cx.passes_str(menu.args(c.index), Register::R8, Register::R9, SAVE))?.checked_sub(1)?;
    let row = cx.code(calls[row].target)?;
    let vtable = row.ins.iter().filter_map(lea_target).last()?;
    let click = cx.code(cx.ptr_at(vtable + 0x18)?)?;
    let handler = cx.code(click.calls().first()?.target)?;
    let last = handler.ins.iter().enumerate().filter_map(|(n, _)| handler.tail_jump(n)).last()?;
    let named = cx.code(last)?;
    let first = |code: &Code| code.calls().iter().take(2).map(|c| c.target).collect::<Vec<u32>>();
    let way = first(&handler);
    let saves = |code: &Code| {
        let given = kept(code, Register::R9);
        first(code) == way && takes(cx, code, 4) && given == [(0, 16), (0x10, 16)].into() && kept(code, Register::RCX) == TEXT.into()
    };
    let targets: BTreeSet<u32> = named.calls().iter().map(|c| c.target).collect();
    only(targets.into_iter().filter_map(|t| cx.code(t)).filter(saves)).ok().map(|c| c.begin)
}

/// What opens the address of a file: it starts a task that may log `OPENS`, and
/// gets the address as a text, the window and the app. It finds Discord's
/// client the way that `save` does.
fn open(cx: &Ctx, save: u32) -> Pick {
    let way = cx.code(save).and_then(|c| Some(c.calls().first()?.target));
    let tasks: BTreeSet<u32> = cx.functions_using(OPENS).iter().flat_map(|c| cx.pointers_to(c.begin)).filter_map(|at| at.checked_sub(0x18)).collect();
    let text = cx.pe.section(".text").ok_or(Status::Missing)?;
    // `lea r9,[vtable]`: the task's is the fourth parameter.
    const LEA: [u8; 3] = [0x4C, 0x8D, 0x0D];
    let bytes = cx.pe.section_bytes(text);
    let hits = memchr::memmem::find_iter(bytes, &LEA).filter_map(|off| {
        let end = text.rva + off as u32 + 7;
        let to = i32::from_le_bytes(bytes.get(off + 3..off + 7)?.try_into().ok()?);
        tasks.contains(&end.wrapping_add_signed(to)).then_some(end - 7)
    });
    let begins: BTreeSet<u32> = hits.filter_map(|at| Some(cx.pdata.containing(at)?.begin)).collect();
    let opens = |code: &Code| {
        code.has_movable_prologue() && code.calls().first().map(|c| c.target) == way && takes(cx, code, 3) && kept(code, Register::RCX) == TEXT.into()
    };
    only(begins.into_iter().filter_map(|b| cx.code(b)).filter(opens)).map(|c| c.begin)
}

/// How a text of 0x18 bytes is read, offset and size.
const TEXT: [(i64, usize); 2] = [(0, 16), (0x10, 8)];

/// What is read behind a pointer that comes in `param` and is kept on the stack
/// before the first call: offset and size.
fn kept(code: &Code, param: Register) -> BTreeSet<(i64, usize)> {
    let before = code.calls().first().map_or(0, |c| c.index);
    let spill = |i: &Instruction| store(i).filter(|s| s.on_stack() && s.size == 8 && s.value == Value::Reg(param));
    let Some(place) = code.ins[..before].iter().find_map(spill) else { return BTreeSet::new() };
    let mut holds: Option<Register> = None;
    let mut read = BTreeSet::new();
    for i in &code.ins[before..] {
        if let Some(reg) = holds {
            if i.op1_kind() == OpKind::Memory && i.memory_base() == reg && i.memory_index() == Register::None {
                read.insert((i.memory_displacement64() as i64, i.memory_size().size()));
            }
        }
        let loads = i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Memory && i.memory_base() == place.base && i.memory_displacement64() as i64 == place.offset;
        if loads {
            holds = Some(i.op0_register());
        } else if i.is_call_near() || i.is_call_near_indirect() || (i.op0_kind() == OpKind::Register && holds.is_some_and(|h| i.op0_register().full_register() == h)) {
            holds = None;
        }
    }
    read
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::*;
    use Op::{Call, Jmp, Lea};
    use Status::{Ambiguous, Found, Missing};

    /// push rbp; sub rsp,100h; lea rbp,[rsp+80h]
    const START: [u8; 16] = [0x55, 0x48, 0x81, 0xEC, 0, 1, 0, 0, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0, 0, 0];
    /// add rsp,100h; pop rbp; ret
    const END: [u8; 9] = [0x48, 0x81, 0xC4, 0, 1, 0, 0, 0x5D, 0xC3];
    /// movups xmm0,[r8]; mov rax,[r8+10h]
    const READ_TEXT: [u8; 8] = [0x41, 0x0F, 0x10, 0x00, 0x49, 0x8B, 0x40, 0x10];
    /// mov r8,[rbp-10h]
    const TAKE_TEXT: [u8; 4] = [0x4C, 0x8B, 0x45, 0xF0];
    /// mov [rbp-18h],r9
    const KEEP_NAME: [u8; 4] = [0x4C, 0x89, 0x4D, 0xE8];
    /// mov [r8+20h],rax; movups [r8+10h],xmm0
    const CARD_TEXT: [u8; 9] = [0x49, 0x89, 0x40, 0x20, 0x41, 0x0F, 0x11, 0x40, 0x10];
    const MESSAGE: u32 = 0xAB;

    fn press_fn(vtable: u32) -> Vec<Op> {
        vec![
            b(&START),
            with32(&[0x41, 0xB8], 0x88, &[]), // mov r8d,88h
            Call("copy"),
            with32(&[0xB9], 0x98, &[]), // mov ecx,98h
            with32(&[0xBA], 8, &[]),    // mov edx,8
            Call("alloc"),
            Lea(Reg::Rdx, vtable),
            with32(&[0x48, 0x89, 0x81], 0x90, &[]), // mov [rcx+90h],rax
            with32(&[0x48, 0x89, 0x91], 0x98, &[]), // mov [rcx+98h],rdx
            b(&END),
        ]
    }

    fn card() -> Vec<Op> {
        vec![
            b(&START),
            b(&CARD_TEXT),
            b(&[0x48, 0xB8, 0x36, 0, 0, 0, 0, 0, 0, 0x80]), // mov rax,8000000000000036h
            b(&[0x49, 0x89, 0x40, 0x08]),                   // mov [r8+8],rax
            with32(&[0x49, 0xC7, 0x00], MESSAGE, &[]),      // mov qword [r8],0ABh
            Call("other"),
            b(&END),
        ]
    }

    /// Finds the client: the window and the app are the second and third.
    fn client() -> Vec<Op> {
        vec![
            b(&[0x48, 0x89, 0xD1, 0x4C, 0x89, 0xC2]), // mov rcx,rdx; mov rdx,r8
            Call("session"),
            b(&[0x48, 0x89, 0xC1]), // mov rcx,rax
            Call("client"),
        ]
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = Image::default();
        for leaf in ["copy", "alloc", "other", "client"] {
            i.leaf(leaf, vec![b(&[0xC3])]);
        }
        i.func("session", vec![b(&[0x48, 0x8B, 0x01, 0x48, 0x03, 0x02, 0xC3])]); // mov rax,[rcx]; add rax,[rdx]
        let edit = i.string(EDIT_BUTTON);
        let vtable = i.box_vtable(0x88, 8, &[(0, "other")]);
        i.func("press", press_fn(vtable));
        i.func("button", vec![b(&START), Lea(Reg::Rdx, edit), Call("press"), Call("other"), b(&END)]);
        let file = i.string(FILE_CARD);
        i.func("card", card());
        i.func("cards", vec![b(&START), Lea(Reg::R9, file), Call("card"), b(&END)]);

        let mut save = vec![b(&START), b(&[0x48, 0x89, 0x4D, 0xF0]), b(&KEEP_NAME)]; // mov [rbp-10h],rcx
        save.extend(client());
        save.extend([
            b(&TAKE_TEXT),
            b(&READ_TEXT),
            b(&[0x48, 0x8B, 0x4D, 0xE8, 0x0F, 0x10, 0x01, 0x0F, 0x10, 0x49, 0x10]), // mov rcx,[rbp-18h]; movups xmm0,[rcx]; movups xmm1,[rcx+10h]
            b(&END),
        ]);
        i.func("save", save);
        i.func("named", vec![b(&START), Call("other"), Call("save"), b(&END)]);
        let mut handler = vec![b(&[0x48, 0x83, 0xEC, 0x28])];
        handler.extend(client());
        handler.extend([b(&[0x48, 0x83, 0xC4, 0x28]), Jmp("named")]);
        i.func("handler", handler);
        i.func("click", vec![b(&[0x48, 0x83, 0xEC, 0x28]), Call("handler"), b(&[0x48, 0x83, 0xC4, 0x28, 0xC3])]);
        let click = i.box_vtable(8, 8, &[(0x18, "click")]);
        i.func("row", vec![b(&START), Call("other"), Lea(Reg::Rax, click), b(&END)]);
        let [copy, saves, open_link, search] = [MENU[0], MENU[1], MENU[2], OTHER_MENU].map(|t| i.string(t));
        let menu = |more: Vec<Op>| {
            let mut ops = vec![b(&START), Lea(Reg::Rax, copy), Lea(Reg::Rax, open_link)];
            ops.extend(more);
            ops.extend([Call("row"), Lea(Reg::R8, saves), with32(&[0x41, 0xB9], 10, &[]), Call("other"), b(&END)]);
            ops
        };
        i.func("menu", menu(vec![]));
        i.func("message_menu", menu(vec![Lea(Reg::Rax, search)]));

        let failed = i.string(OPENS);
        i.func("poll", vec![b(&START), Lea(Reg::Rdx, failed), Call("other"), b(&END)]);
        let task = i.box_vtable(0x280, 8, &[(0x18, "poll")]);
        let mut open = vec![b(&START), b(&[0x90; 12]), b(&[0x48, 0x89, 0x4D, 0xF0])];
        open.extend(client());
        open.extend([b(&TAKE_TEXT), b(&READ_TEXT), Lea(Reg::R9, task), Call("other"), b(&END)]);
        i.func("open", open);
        change(&mut i);
        i.locate()
    }

    const CLICKS: [&str; 3] = ["details.press", "details.open", "details.save"];

    fn statuses(change: impl Fn(&mut Image)) -> [Status; 3] {
        let r = run(change);
        CLICKS.map(|role| r.status(role))
    }

    #[test]
    fn finds_what_a_click_needs() {
        let r = run(|_| {});
        for (role, name) in CLICKS.iter().zip(["press", "open", "save"]) {
            r.assert_at(role, name);
        }
    }

    #[test]
    fn a_message_is_put_in_a_counted_box() {
        let edit = |old: Op, new: Op| statuses(|i| i.replace("press", old.clone(), new.clone()))[0];
        assert_eq!(edit(with32(&[0x41, 0xB8], 0x88, &[]), with32(&[0x41, 0xB8], 0x80, &[])), Missing);
        assert_eq!(edit(with32(&[0xB9], 0x98, &[]), with32(&[0xB9], 0xA0, &[])), Missing);
        assert_eq!(edit(with32(&[0x48, 0x89, 0x81], 0x90, &[]), with32(&[0x48, 0x89, 0x81], 0xA0, &[])), Missing);
        let two = statuses(|i| {
            let same = i.ops("press").clone();
            i.func("press2", same);
            i.ops("button").insert(2, Call("press2"));
        });
        assert_eq!(two, [Ambiguous, Found, Found]);
    }

    #[test]
    fn the_message_has_its_text_behind_its_kind() {
        assert_eq!(statuses(|i| i.replace("card", b(&CARD_TEXT), b(&[0x90])))[0], Missing);
        assert_eq!(statuses(|i| i.replace("card", b(&[0x49, 0x89, 0x40, 0x08]), b(&[0x49, 0x89, 0x40, 0x18])))[0], Missing);
        // Two messages of that shape: which one opens the file is not known.
        let two = statuses(|i| {
            let mut again = card();
            again[4] = with32(&[0x49, 0xC7, 0x00], 0xAC, &[]);
            i.func("card2", again);
            i.ops("cards").insert(2, Call("card2"));
        });
        assert_eq!(two[0], Missing);
    }

    #[test]
    fn opening_and_saving_take_a_text() {
        for name in ["open", "save"] {
            let r = run(|i| i.replace(name, b(&READ_TEXT), b(&[0x49, 0x8B, 0x40, 0x10])));
            assert_eq!(r.status(if name == "open" { "details.open" } else { "details.save" }), Missing);
        }
        // Without the file name, or with another way to the client.
        assert_eq!(statuses(|i| i.replace("save", b(&KEEP_NAME), b(&[0x90]))), [Found, Missing, Missing]);
        assert_eq!(statuses(|i| i.retarget("open", 0, "other")), [Found, Missing, Found]);
    }

    #[test]
    fn opening_belongs_to_the_task_that_logs_the_failure() {
        assert_eq!(statuses(|i| i.retarget_pointers("poll", "click")), [Found, Missing, Found]);
        // It is hooked, so its start must be movable.
        let relative = statuses(|i| {
            let at = i.string("text");
            i.ops("open").insert(0, Lea(Reg::Rax, at));
        });
        assert_eq!(relative, [Found, Missing, Found]);
    }

    #[test]
    fn the_rest_is_missing_without_its_texts() {
        let r = run(|_| {});
        for role in ["details.build", "details.attachments", "details.embed"] {
            assert_eq!(r.status(role), Missing);
        }
    }
}
