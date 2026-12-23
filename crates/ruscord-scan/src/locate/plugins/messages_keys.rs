//! Keys and the reply bar (`messages.*`): where Discord shows a pressed key to
//! its own interceptors, which text box has the focus, the message list of a
//! chat, how the pending reply is read and taken back, and how an open edit is
//! dropped.

use std::collections::BTreeSet;

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use memchr::memmem;

use super::super::code::{last_write, lea_target, store, Code, Value};
use super::super::signature::takes;
use super::super::{only, Ctx, Pick, Picks};
use super::messages::TEXT_BOX;
use super::{Area, Find, Finish};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

const STRINGS: &[&str] = &[DROPPED_FILES, REPLY_BAR];

pub(super) const AREA: Area = Area {
    roles: &[
        "messages.keys",
        "messages.pending_reply",
        "messages.clear_reply",
        "messages.cancel_edit",
        "messages.focus_text",
    ],
    strings: STRINGS,
    icons: &[],
    find: Find::Callers(|_| Box::new(AfterMessages)),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("messages.keys", 0xCE80F80),
        ("messages.pending_reply", 0x607473C),
        ("messages.clear_reply", 0x6253CE0),
        ("messages.cancel_edit", 0x619F518),
        ("messages.focus_text", 0xB2DF5A0),
    ],
    leaves: &["messages.focus_text"],
    constants: &[
        ("messages.focus", 0x4348),
        ("messages.key_goes_on", 0x5F8),
        ("messages.key_list", 0x420),
        ("messages.list", 0x2610),
        ("messages.row_id", 0x808),
        ("messages.rows", 0x18),
        ("messages.text_box", 0x1AA8),
        ("messages.text_box_focus", 0x120),
    ],
    hooked: &["messages.keys"],
};

/// A type name that the function for all input of a window uses.
const DROPPED_FILES: &str = "gpui::interactive::ExternalPaths";
/// The id of the bar that shows what a message will reply to.
const REPLY_BAR: &str = "reply-bar-host";

/// Slots of the chat's function table.
const READ_REPLY: u64 = 0x58;
const SET_REPLY: u64 = 0x60;
/// `call_mut` in a boxed closure's vtable.
const CALL_MUT: u32 = 0x20;

/// It builds on what `messages` finds, which comes before it.
struct AfterMessages;

impl Finish for AfterMessages {
    fn callers_of(&self) -> Vec<u32> {
        vec![]
    }

    fn finish(self: Box<Self>, cx: &Ctx, _: &[(u32, u32)], out: &mut Picks) {
        find(cx, out);
    }
}

fn find(cx: &Ctx, out: &mut Picks) {
    let found_messages = out.functions.get("messages.find").copied().unwrap_or(Err(Status::Missing));
    let keys = only(cx.functions_using(DROPPED_FILES).iter().filter_map(|c| Keys::of(cx, c)));
    let bar = only(cx.functions_using(REPLY_BAR)).and_then(|c| Bar::of(cx, &c));
    let list = found_messages.and_then(|f| cx.code(f).and_then(|c| List::of(cx, &c)).ok_or(Status::Missing));
    // The function that sets the reply also moves the focus to the text box.
    let text_box = bar.and_then(|bar| {
        let find = found_messages?;
        only(cx.functions_using(TEXT_BOX).iter().filter(|c| [bar.table, find].iter().all(|t| c.calls().iter().any(|call| call.target == *t))).filter_map(|c| TextBox::of(cx, c)))
    });
    // Both read the same field of the window, or one of them is wrong.
    let focus = match (keys, text_box) {
        (Ok(keys), Ok(text_box)) if keys.focus == text_box.window_focus => Some(keys.focus),
        _ => None,
    };

    let of_chat = |name: &str| out.constants.get(name).copied().ok_or(Status::Missing);
    let cancel = of_chat("messages.chat").and_then(|chat| cancel_edit(cx, chat, of_chat("messages.editing")?));

    let mut put = |name: &'static str, pick: Pick| out.functions.insert(name, pick);
    put("messages.cancel_edit", cancel);
    put("messages.focus_text", focus.ok_or(Status::Missing).and(text_box).map(|t| t.gives_focus));
    put("messages.keys", keys.map(|k| k.interceptors));
    put("messages.pending_reply", bar.map(|b| b.pending));
    put("messages.clear_reply", bar.map(|b| b.clear));
    let constants = [
        ("messages.key_list", keys.ok().map(|k| k.list)),
        ("messages.key_goes_on", keys.ok().map(|k| k.goes_on)),
        ("messages.focus", focus),
        ("messages.text_box", focus.and(text_box.ok()).map(|t| t.at)),
        ("messages.text_box_focus", focus.and(text_box.ok()).map(|t| t.focus)),
        ("messages.list", list.ok().map(|l| l.at)),
        ("messages.rows", list.ok().map(|l| l.rows)),
        ("messages.row_id", list.ok().map(|l| l.row_id)),
    ];
    out.constants.extend(constants.into_iter().filter_map(|(name, v)| Some((name.to_string(), v?))));
}

/// `(register, base, offset)` if `ins` loads a register from `[base+offset]`.
fn load(ins: &Instruction) -> Option<(Register, Register, u64)> {
    let plain = ins.mnemonic() == Mnemonic::Mov && ins.op0_kind() == OpKind::Register && ins.op1_kind() == OpKind::Memory && ins.memory_index() == Register::None;
    plain.then(|| (ins.op0_register(), ins.memory_base(), ins.memory_displacement64()))
}

/// `(register, base, offset)` if `ins` is `lea register,[base+offset]`.
fn address(ins: &Instruction) -> Option<(Register, Register, u64)> {
    let plain = ins.mnemonic() == Mnemonic::Lea && !ins.is_ip_rel_memory_operand() && ins.memory_index() == Register::None;
    plain.then(|| (ins.op0_register(), ins.memory_base(), ins.memory_displacement64()))
}

fn field(offset: u64) -> Option<u32> {
    u32::try_from(offset).ok()
}

/// The halves of an id are loaded from `[base+offset]` and right behind it:
/// where, for each such pair in `ins`.
fn ids(ins: &[Instruction]) -> impl Iterator<Item = (Register, u64)> + '_ {
    let halves = |i: &Instruction| load(i).filter(|(reg, ..)| reg.is_gpr32());
    ins.iter().enumerate().filter_map(move |(n, i)| {
        let (_, base, at) = halves(i)?;
        ins[n + 1..].iter().take(8).filter_map(halves).any(|(_, b, next)| (b, next) == (base, at + 4)).then_some((base, at))
    })
}

/// How a window shows a key to the interceptors.
#[derive(Clone, Copy)]
struct Keys {
    interceptors: u32,
    /// In the app: their list, and whether the key goes on after them.
    list: u32,
    goes_on: u32,
    /// In the window: the id of what has the focus.
    focus: u32,
}

impl Keys {
    fn of(cx: &Ctx, code: &Code) -> Option<Keys> {
        only(code.calls().iter().filter_map(|c| {
            let args = code.args(c.index);
            let (list, app, window) = shown(args)?;
            // Whether the key goes on is asked right after, of the same app.
            let after = &code.ins[c.index + 1..];
            let asked = after.iter().take(12).position(|i| {
                (i.mnemonic(), i.op0_kind(), i.memory_base(), i.memory_size().size(), i.try_immediate(1).ok()) == (Mnemonic::Cmp, OpKind::Memory, app, 1, Some(0))
            })?;
            let goes_on = after[asked].memory_displacement64();
            let starts = code.ins[..c.index].iter().filter_map(store).any(|s| s.base == app && s.constant() == (goes_on as i64, 1, Some(1)));

            // Then it compares the focus with the one of keys that wait for more.
            let next = &after[asked + 1..];
            let kept = next.iter().take(4).filter_map(load).find(|&(_, base, at)| (base, at) == window)?.0;
            let focus = ids(&next[..next.len().min(50)]).find(|(base, _)| *base == kept)?.1;
            let ok = starts && cx.code(c.target).is_some_and(|k| k.has_movable_prologue() && takes(cx, &k, 2));
            ok.then_some(Keys { interceptors: c.target, list: field(list)?, goes_on: field(goes_on)?, focus: field(focus)? })
        }))
        .ok()
    }
}

/// If `args` show a key to a list of functions: where the app keeps the list,
/// the register with the app, and the stack slot with the window. What is
/// shown is a key, the modifiers at +30h, and the window and the app at +68h.
fn shown(args: &[Instruction]) -> Option<(u64, Register, (Register, u64))> {
    let slot = |reg: Register| last_write(args, reg).and_then(address).filter(|a| a.1 == Register::RBP);
    let (_, _, key) = slot(Register::RDX)?;
    let (_, _, held) = slot(Register::RCX)?;
    let stored = |at: u64, size: usize| args.iter().filter_map(store).find(|s| (s.base, s.offset as u64, s.size) == (Register::RBP, at, size)).map(|s| (s.ip, s.value));
    let whole = [(0x30, 4), (0x34, 1), (0x60, 1), (0x61, 1)].iter().all(|&(at, size)| stored(key.wrapping_add(at), size).is_some());
    let (_, Value::Reg(app)) = stored(key.wrapping_add(0x70), 8)? else { return None };
    let source = |(ip, value): (u64, Value)| {
        let Value::Reg(reg) = value else { return None };
        let before = args.iter().take_while(|i| i.ip() < ip).filter_map(load).filter(|l| l.0 == reg);
        before.last().map(|(_, base, at)| (base, at))
    };
    let window = source(stored(key.wrapping_add(0x68), 8)?).filter(|w| w.0 == Register::RBP)?;
    let (from, list) = source(stored(held, 8)?)?;
    (whole && from == app).then_some((list, app, window))
}

/// The function that drops an open edit: `fn(pane, cx)`. First of all it takes
/// the edit out of the chat's state: the message's id, right before the text
/// box, and then the text box, of which it leaves nothing.
fn cancel_edit(cx: &Ctx, chat: u32, editing: u32) -> Pick {
    let message = editing.checked_sub(8).ok_or(Status::Missing)?;
    let text = cx.pe.section(".text").ok_or(Status::Missing)?;
    let nothing: Vec<u8> = [editing.to_le_bytes(), [0; 4]].concat();
    let at = memmem::find_iter(cx.pe.section_bytes(text), &nothing).map(|at| text.rva + at as u32);
    let functions: BTreeSet<u32> = at.filter_map(|at| Some(cx.pdata.containing(at)?.begin)).collect();
    let is_ours = |code: &Code| {
        let first_call = code.calls().first().map_or(code.ins.len(), |c| c.index);
        let start = &code.ins[..first_call];
        let loads: Vec<_> = start.iter().filter_map(|i| Some((i.ip(), load(i)?))).collect();
        let Some(state) = loads.iter().find(|(_, l)| (l.1, l.2) == (Register::RCX, chat as u64)).map(|(_, l)| l.0) else { return false };
        let taken = |at: u32, before: u64| loads.iter().any(|(ip, l)| *ip < before && (l.1, l.2) == (state, at as u64));
        start.iter().filter_map(store).any(|s| {
            s.base == state && s.constant() == (editing as i64, 4, Some(0)) && taken(message, s.ip) && taken(editing, s.ip)
        }) && takes(cx, code, 2)
    };
    only(functions.into_iter().filter_map(|f| cx.code(f)).filter(is_ours).map(|c| c.begin))
}

/// What the reply bar uses.
#[derive(Clone, Copy)]
struct Bar {
    pending: u32,
    clear: u32,
    /// Copies the chat's function table.
    table: u32,
}

impl Bar {
    fn of(cx: &Ctx, code: &Code) -> Pick<Bar> {
        // It first reads the reply. Without one it shows nothing.
        let pending = code.calls().first().and_then(|c| cx.code(c.target)).ok_or(Status::Missing)?;
        let table = only(pending.calls())?.target;
        if !takes(cx, &pending, 3) || !uses_slot(&pending, table, READ_REPLY) {
            return Err(Status::Missing);
        }
        let named: BTreeSet<u32> = code.ins.iter().filter_map(lea_target).collect();
        let clears = named.into_iter().filter_map(|at| cx.code(at)).filter(|c| {
            let nothing = c.ins.iter().filter_map(store).any(|s| s.on_stack() && (s.size, s.value) == (8, Value::Imm(u64::MAX)));
            nothing && uses_slot(c, table, SET_REPLY) && takes(cx, c, 2)
        });
        Ok(Bar { pending: pending.begin, clear: only(clears)?.begin, table })
    }
}

/// Whether `code` gets the function table and calls the function in `slot`.
fn uses_slot(code: &Code, table: u32, slot: u64) -> bool {
    code.calls().iter().filter(|c| c.target == table).any(|c| {
        let copy = code.args(c.index).iter().filter_map(address).filter(|a| a.1 == Register::RSP).last();
        let mut after = code.ins[c.index + 1..].iter().take(4).filter_map(load);
        copy.is_some_and(|(_, _, at)| after.any(|l| l == (Register::RAX, Register::RSP, at + slot)))
    })
}

/// The messages of a chat.
#[derive(Clone, Copy)]
struct List {
    /// In the pane: the id of the list.
    at: u32,
    /// In the list: a pointer to pointers to rows, and then their number.
    rows: u32,
    row_id: u32,
}

impl List {
    /// `code` looks for a message by its id.
    fn of(cx: &Ctx, code: &Code) -> Option<List> {
        // cmp [row+at],id
        let (at, compare) = only(code.ins.iter().enumerate().filter(|(_, i)| {
            i.mnemonic() == Mnemonic::Cmp && i.op0_kind() == OpKind::Memory && i.op1_kind() == OpKind::Register && i.memory_size().size() == 8
        }))
        .ok()?;
        let row = &code.ins[at.checked_sub(1)?];
        let steps = row.mnemonic() == Mnemonic::Mov
            && row.op0_register() == compare.memory_base()
            && row.memory_base() == Register::RAX
            && row.memory_index() != Register::None
            && row.memory_index_scale() == 1
            && row.memory_displacement64() == 0;
        // Eight bytes for each row, and the number is checked first.
        let rows = *code.calls().iter().rfind(|c| c.index < at)?;
        let between = &code.ins[rows.index + 1..at];
        let eight = between.iter().any(|i| i.mnemonic() == Mnemonic::Shl && i.op0_register() == Register::RDX && i.try_immediate(1).ok() == Some(3));
        let checked = between.iter().any(|i| i.mnemonic() == Mnemonic::Test && i.op0_register() == Register::RDX);
        let lookup = code.calls().first()?.index;
        let halves: BTreeSet<u64> = ids_apart(&code.ins[..lookup]);
        let list = only(halves).ok()?;
        let rows = both(&cx.code(rows.target)?)?;
        (steps && eight && checked).then_some(List { at: field(list)?, rows: field(rows)?, row_id: field(compare.memory_displacement64())? })
    }
}

/// If `code` only returns two values that are next to each other: where.
fn both(code: &Code) -> Option<u64> {
    let [first, second, end] = &code.ins[..] else { return None };
    let at = load(first).filter(|l| (l.0, l.1) == (Register::RAX, Register::RCX))?.2;
    let ok = load(second) == Some((Register::RDX, Register::RCX, at + 8)) && end.mnemonic() == Mnemonic::Ret;
    ok.then_some(at)
}

/// Like `ids`, but the pane may be in two registers.
fn ids_apart(ins: &[Instruction]) -> BTreeSet<u64> {
    let halves: BTreeSet<u64> = ins.iter().filter_map(load).filter(|l| l.0.is_gpr32()).map(|l| l.2).collect();
    halves.iter().copied().filter(|at| halves.contains(&(at + 4))).collect()
}

#[derive(Clone, Copy)]
pub(super) struct TextBox {
    /// In the pane: the id of the text box's state.
    pub at: u32,
    /// In that state: its focus id.
    focus: u32,
    /// In the window: the id of what has the focus.
    window_focus: u32,
    /// `fn(state, window, app)`.
    gives_focus: u32,
}

impl TextBox {
    /// `code` opens the text box in a pane to give it the focus.
    pub fn of(cx: &Ctx, code: &Code) -> Option<TextBox> {
        let opened = code.ins.iter().filter_map(address).map(|a| (a.1, a.2)).collect::<BTreeSet<_>>();
        let at = only(ids(&code.ins).filter(|id| opened.contains(id)).map(|id| id.1).collect::<BTreeSet<_>>()).ok()?;
        let closures = code.ins.iter().filter_map(lea_target).filter_map(|v| cx.ptr_at(v.checked_add(CALL_MUT)?)).filter_map(|c| cx.code(c));
        let focuses: BTreeSet<(u32, (u32, u32))> = closures.flat_map(|c| c.calls().into_iter().filter_map(|call| Some((call.target, gives_focus(cx, call.target)?))).collect::<Vec<_>>()).collect();
        let (gives_focus, (focus, window_focus)) = only(focuses).ok()?;
        Some(TextBox { at: field(at)?, focus, window_focus, gives_focus })
    }
}

/// If the function at `rva` is only `window.focus(&state.focus)`: where the
/// focus is in the state and in the window.
pub(super) fn gives_focus(cx: &Ctx, rva: u32) -> Option<(u32, u32)> {
    let code = cx.code(rva)?;
    let [window, focus, first, _] = &code.ins[..] else { return None };
    let moves = |i: &Instruction, to: Register, from: Register| i.mnemonic() == Mnemonic::Mov && (i.op0_register(), i.op1_register()) == (to, from);
    let (_, _, at) = address(focus).filter(|a| (a.0, a.1) == (Register::RDX, Register::RCX))?;
    let ok = moves(window, Register::RAX, Register::RDX) && moves(first, Register::RCX, Register::RAX);
    let set = cx.code(code.tail_jump(3).filter(|_| ok)?)?;
    let (_, now) = ids(&set.ins).find(|id| id.0 == Register::RCX)?;
    Some((field(at)?, field(now)?))
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::super::messages::tests::image as messages;
    use super::*;
    use Op::{Call, Jmp, Lea, LeaFn};
    use Status::{Ambiguous, Found, Missing};

    const RET: &[u8] = &[0xC3];
    const NOPS: &[u8] = &[0x90; 32]; // longer than what a hook moves
    const KEYS: &[&str] = &["messages.keys"];
    const REPLY: &[&str] = &["messages.pending_reply", "messages.clear_reply"];

    /// An instruction on `[rbp+at]`.
    fn frame(op: &[u8], at: u32) -> Op {
        with32(op, at, &[])
    }

    /// cmp byte [r13+at],0
    fn goes_on(at: u32) -> Op {
        with32(&[0x41, 0x80, 0xBD], at, &[0])
    }

    fn list(at: u32) -> Op {
        with32(&[0x49, 0x8B, 0x8D], at, &[]) // mov rcx,[r13+at]
    }

    const APP: u32 = 0x340;

    /// Shows a key to the interceptors.
    fn dispatch(name: u32) -> Vec<Op> {
        vec![
            with32(&[0x41, 0xC6, 0x85], 0x5F8, &[1]), // mov byte [r13+5F8h],1
            Call("nothing"),
            list(0x420),
            frame(&[0x48, 0x89, 0x8D], 0x560),
            frame(&[0x89, 0x85], 0x300),       // modifiers
            frame(&[0x88, 0x85], 0x304),
            frame(&[0x40, 0x88, 0xBD], 0x330), // two flags
            frame(&[0x88, 0x9D], 0x331),
            frame(&[0x48, 0x8B, 0x85], 0x968), // the window
            frame(&[0x48, 0x89, 0x85], 0x338),
            frame(&[0x4C, 0x89, 0xAD], APP),
            frame(&[0x48, 0x8D, 0x8D], 0x560),
            frame(&[0x48, 0x8D, 0x95], 0x2D0),
            Call("keys"),
            goes_on(0x5F8),
            frame(&[0x48, 0x8B, 0xBD], 0x968), // mov rdi,window
            with32(&[0x8B, 0x8F], 0x4348, &[]),
            with32(&[0x8B, 0x87], 0x434C, &[]),
            Lea(Reg::Rax, name),
            b(RET),
        ]
    }

    /// Copies the function table to `[rsp+at]` and calls what is in `slot`.
    fn through_table(at: u8, slot: u32) -> Vec<Op> {
        vec![
            b(&[0x4C, 0x8D, 0x74, 0x24, at, 0x4C, 0x89, 0xF1]), // lea r14,[rsp+at]; mov rcx,r14
            Call("table"),
            with32(&[0x48, 0x8B, 0x84, 0x24], at as u32 + slot, &[]), // mov rax,[rsp+at+slot]
        ]
    }

    const NOTHING: &[u8] = &[0x48, 0xC7, 0x44, 0x24, 0x20, 0xFF, 0xFF, 0xFF, 0xFF]; // mov qword [rsp+20h],-1

    fn clear() -> Vec<Op> {
        // sub rsp,198h; mov rbx,rcx; mov rdi,[rdx]
        let start = vec![b(&[0x48, 0x81, 0xEC, 0x98, 1, 0, 0, 0x48, 0x89, 0xCB, 0x48, 0x8B, 0x3A]), b(NOTHING)];
        [start, through_table(0x58, 0x60), vec![b(&[0x48, 0x81, 0xC4, 0x98, 1, 0, 0, 0xC3])]].concat()
    }

    const EIGHT: &[u8] = &[0x48, 0xC1, 0xE2, 3]; // shl rdx,3
    const NEXT_ROW: &[u8] = &[0x4C, 0x8B, 0x04, 0x08]; // mov r8,[rax+rcx]
    const ANY: &[u8] = &[0x48, 0x85, 0xD2]; // test rdx,rdx

    fn second_half(at: u32) -> Op {
        with32(&[0x44, 0x8B, 0x80], at, &[]) // mov r8d,[rax+at]
    }

    fn text_box(at: u32) -> Op {
        with32(&[0x48, 0x8D, 0x96], at, &[]) // lea rdx,[rsi+at]
    }

    const TAKES_ID: &[u8] = &[0x48, 0x8B, 0x82, 0xB0, 0x1C, 0, 0]; // mov rax,[rdx+1CB0h]
    const TAKES_TEXT: &[u8] = &[0x8B, 0x9A, 0xB8, 0x1C, 0, 0]; // mov ebx,[rdx+1CB8h]
    const LEAVES_NOTHING: &[u8] = &[0xC7, 0x82, 0xB8, 0x1C, 0, 0, 0, 0, 0, 0]; // mov dword [rdx+1CB8h],0

    fn cancel() -> Vec<Op> {
        vec![
            b(&[0x48, 0x89, 0xD6]),                          // mov rsi,rdx
            with32(&[0x48, 0x8B, 0x91], 0x1AC8, &[]),        // mov rdx,[rcx+1AC8h]
            b(TAKES_ID),
            b(TAKES_TEXT),
            b(LEAVES_NOTHING),
            Call("nothing"),
            b(&[0x48, 0x89, 0xF1]), // mov rcx,rsi
            Call("nothing"),
            b(RET),
        ]
    }

    pub fn image() -> Image {
        let mut i = messages();
        i.func("cancel_edit", cancel());
        // Saving also ends the edit, but looks at it first.
        i.func("save", [vec![Call("nothing")], cancel()].concat());
        i.func("keys", vec![b(&[0x48, 0x8B, 0x01, 0x48, 0x03, 0x02]), b(NOPS), b(RET)]); // mov rax,[rcx]; add rax,[rdx]
        let name = i.string(DROPPED_FILES);
        i.func("dispatch", dispatch(name));

        i.func("table", vec![b(&[0x48, 0x8D, 0x04, 0x11, 0xC3])]);
        // sub rsp,168h; mov rdi,r8; mov rbx,rdx; mov rsi,rcx
        let start = vec![b(&[0x48, 0x81, 0xEC, 0x68, 1, 0, 0, 0x4C, 0x89, 0xC7, 0x48, 0x89, 0xD3, 0x48, 0x89, 0xCE])];
        // mov rax,rdi; mov rax,rbx; mov rax,rsi: read, so they count
        let end = vec![b(&[0x48, 0x89, 0xF8, 0x48, 0x89, 0xD8, 0x48, 0x89, 0xF0, 0x48, 0x81, 0xC4, 0x68, 1, 0, 0, 0xC3])];
        i.func("pending_reply", [start, through_table(0x28, 0x58), end].concat());
        i.func("clear_reply", clear());
        let bar = i.string(REPLY_BAR);
        i.func("bar", vec![Call("pending_reply"), LeaFn(Reg::Rax, "other"), LeaFn(Reg::Rax, "clear_reply"), Lea(Reg::Rdx, bar), Call("context"), b(RET)]);

        i.leaf("rows", vec![b(&[0x48, 0x8B, 0x41, 0x18, 0x48, 0x8B, 0x51, 0x20, 0xC3])]);
        let mut find = vec![
            b(&[0x48, 0x89, 0xD0]),             // mov rax,rdx
            with32(&[0x8B, 0x92], 0x2610, &[]), // mov edx,[rdx+2610h]
            b(&[0x4C, 0x89, 0xC7, 0x49, 0x83, 0xC1, 0x28]), // mov rdi,r8; add r9,28h
            second_half(0x2614),
            Call("lookup"),
            b(&[0x48, 0x89, 0xC1]),
            Call("rows"),
            b(ANY),
            b(EIGHT),
            b(&[0x31, 0xC9]), // xor ecx,ecx
            b(NEXT_ROW),
            with32(&[0x49, 0x39, 0xB8], 0x808, &[]), // cmp [r8+808h],rdi
        ];
        find.append(i.ops("find"));
        *i.ops("find") = find;

        // mov ebx,[rcx+4348h]; mov ebp,[rcx+434Ch]
        i.func("focus", vec![with32(&[0x8B, 0x99], 0x4348, &[]), with32(&[0x8B, 0xA9], 0x434C, &[]), b(RET)]);
        i.leaf("focus_text", vec![b(&[0x48, 0x89, 0xD0]), with32(&[0x48, 0x8D, 0x91], 0x120, &[]), b(&[0x48, 0x89, 0xC1]), Jmp("focus")]);
        i.func("focus_it", vec![Call("nothing"), Call("focus_text"), b(RET)]);
        let vtable = i.box_vtable(0x18, 8, &[(0x20, "focus_it")]);
        let name = i.string(TEXT_BOX);
        i.func(
            "set_reply",
            vec![
                Call("find"),
                Call("table"),
                text_box(0x1AA8),
                Lea(Reg::Rcx, vtable),
                Lea(Reg::R8, name),
                Call("update"),
                with32(&[0x8B, 0x96], 0x1AA8, &[]),       // mov edx,[rsi+1AA8h]
                with32(&[0x44, 0x8B, 0x86], 0x1AAC, &[]), // mov r8d,[rsi+1AACh]
                b(RET),
            ],
        );
        i
    }

    fn run(change: impl FnOnce(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    fn all(r: &Run, roles: &[&str]) -> Vec<Status> {
        roles.iter().map(|role| r.status(role)).collect()
    }

    /// These are refused, and so are the constants.
    fn assert_refused(what: &str, roles: &[&str], constants: &[&str], change: impl FnOnce(&mut Image)) {
        let r = run(change);
        assert_eq!(all(&r, roles), vec![Missing; roles.len()], "{what}");
        for c in constants {
            assert!(!r.located.constants.contains_key(*c), "{what}: {c}");
        }
    }

    const KEY_PLACES: &[&str] = &["messages.key_list", "messages.key_goes_on", "messages.focus"];
    const TEXT_PLACES: &[&str] = &["messages.text_box", "messages.text_box_focus", "messages.focus"];
    const EDIT: &str = "messages.cancel_edit";
    const FOCUS_TEXT: &str = "messages.focus_text";
    const LIST_PLACES: &[&str] = &["messages.list", "messages.rows", "messages.row_id"];

    #[test]
    fn finds_them_all() {
        let r = run(|_| {});
        for role in [KEYS, REPLY, &[EDIT, FOCUS_TEXT]].concat() {
            r.assert_at(role, role.strip_prefix("messages.").unwrap());
        }
        for (name, at) in [
            ("messages.key_list", 0x420),
            ("messages.key_goes_on", 0x5F8),
            ("messages.focus", 0x4348),
            ("messages.text_box", 0x1AA8),
            ("messages.text_box_focus", 0x120),
            ("messages.list", 0x2610),
            ("messages.rows", 0x18),
            ("messages.row_id", 0x808),
        ] {
            assert_eq!(r.located.constants.get(name), Some(&at), "{name}");
        }
    }

    #[test]
    fn a_key_is_shown_with_its_window_and_app() {
        let refused = |what: &str, change: &dyn Fn(&mut Image)| assert_refused(what, KEYS, KEY_PLACES, change);
        refused("the app elsewhere", &|i| i.replace("dispatch", frame(&[0x4C, 0x89, 0xAD], APP), frame(&[0x4C, 0x89, 0xAD], APP + 8)));
        refused("the window elsewhere", &|i| i.replace("dispatch", frame(&[0x48, 0x89, 0x85], 0x338), frame(&[0x48, 0x89, 0x85], 0x348)));
        refused("the modifiers elsewhere", &|i| i.replace("dispatch", frame(&[0x88, 0x85], 0x304), frame(&[0x88, 0x85], 0x308)));
        refused("the list of something else", &|i| i.replace("dispatch", list(0x420), with32(&[0x48, 0x8B, 0x8F], 0x420, &[])));
        refused("not asked whether it goes on", &|i| i.replace("dispatch", goes_on(0x5F8), b(&[0x90])));
        refused("asked about something else", &|i| i.replace("dispatch", goes_on(0x5F8), goes_on(0x5F0)));
        refused("not hookable", &|i| i.ops("keys").insert(0, Lea(Reg::Rax, 0x10_0000)));
        refused("three parameters", &|i| i.ops("keys").insert(0, b(&[0x4C, 0x89, 0xC0])));
    }

    #[test]
    fn two_ways_to_show_a_key_are_ambiguous() {
        let r = run(|i| {
            let copy = i.ops("dispatch").clone();
            i.func("dispatch2", copy);
        });
        assert_eq!(all(&r, KEYS), [Ambiguous]);
        assert_eq!(all(&r, REPLY), [Found; 2]);
    }

    #[test]
    fn reply_functions_use_the_right_slots() {
        let refused = |what: &str, change: &dyn Fn(&mut Image)| assert_refused(what, REPLY, TEXT_PLACES, change);
        refused("reads through another", &|i| i.replace("pending_reply", with32(&[0x48, 0x8B, 0x84, 0x24], 0x80, &[]), with32(&[0x48, 0x8B, 0x84, 0x24], 0x88, &[])));
        refused("clears through another", &|i| i.replace("clear_reply", with32(&[0x48, 0x8B, 0x84, 0x24], 0xB8, &[]), with32(&[0x48, 0x8B, 0x84, 0x24], 0xB0, &[])));
        refused("sets something", &|i| i.replace("clear_reply", b(NOTHING), b(&[0x90])));
        refused("the bar does not clear", &|i| i.replace("bar", LeaFn(Reg::Rax, "clear_reply"), b(&[0x90])));
        let r = run(|i| {
            i.func("clear2", clear());
            i.ops("bar").insert(1, LeaFn(Reg::Rax, "clear2"));
        });
        assert_eq!(all(&r, REPLY), [Ambiguous; 2]);
    }

    #[test]
    fn an_edit_is_dropped_whole_and_first() {
        let refused = |what: &str, change: &dyn Fn(&mut Image)| assert_refused(what, &[EDIT], &[], change);
        refused("does not take the id", &|i| i.replace("cancel_edit", b(TAKES_ID), b(&[0x90])));
        refused("does not take the text box", &|i| i.replace("cancel_edit", b(TAKES_TEXT), b(&[0x90])));
        refused("leaves something", &|i| i.replace("cancel_edit", b(LEAVES_NOTHING), b(&[0xC7, 0x82, 0xB8, 0x1C, 0, 0, 1, 0, 0, 0])));
        refused("calls something first", &|i| i.ops("cancel_edit").insert(0, Call("nothing")));
        refused("three parameters", &|i| i.ops("cancel_edit").insert(0, b(&[0x4C, 0x89, 0xC0]))); // mov rax,r8
        let r = run(|i| i.func("cancel2", cancel()));
        assert_eq!(r.status(EDIT), Ambiguous);
    }

    #[test]
    fn rows_are_pointers_with_an_id() {
        let refused = |what: &str, change: &dyn Fn(&mut Image)| assert_refused(what, &[], LIST_PLACES, change);
        refused("other sizes", &|i| i.replace("find", b(EIGHT), b(&[0x48, 0xC1, 0xE2, 4])));
        refused("no check for an empty list", &|i| i.replace("find", b(ANY), b(&[0x48, 0x85, 0xC0])));
        refused("rows in place", &|i| i.replace("find", b(NEXT_ROW), b(&[0x4C, 0x8D, 0x04, 0x08])));
        refused("their number elsewhere", &|i| *i.ops("rows") = vec![b(&[0x48, 0x8B, 0x41, 0x18, 0x48, 0x8B, 0x51, 0x28, 0xC3])]);
        refused("half an id", &|i| i.replace("find", second_half(0x2614), second_half(0x2618)));
    }

    #[test]
    fn the_text_box_is_the_one_that_gets_the_focus() {
        let refused = |what: &str, change: &dyn Fn(&mut Image)| assert_refused(what, &[FOCUS_TEXT], TEXT_PLACES, change);
        refused("another id", &|i| i.replace("set_reply", text_box(0x1AA8), text_box(0x1AB8)));
        refused("does not look for the message", &|i| i.remove_call("set_reply", "find"));
        refused("does something else to it", &|i| i.replace("focus_it", Call("focus_text"), Call("other")));
        refused("the window's focus elsewhere", &|i| *i.ops("focus") = vec![with32(&[0x8B, 0x99], 0x4350, &[]), with32(&[0x8B, 0xA9], 0x4354, &[]), b(RET)]);
    }
}
