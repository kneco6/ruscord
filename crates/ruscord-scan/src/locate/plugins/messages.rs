//! Double-clicks on messages (`messages.*`): the function that finishes each
//! message row, how Discord adds a mouse-down listener to an element, its own
//! "edit" and "reply" actions, and what tells whether they are allowed.

use std::collections::BTreeSet;

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::super::code::{copies, last_write, lea_target, sets, store, Code};
use super::super::signature::{passes, takes};
use super::super::{only, Ctx, Pick, Picks};
use super::{Area, Find, Finish};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

const STRINGS: &[&str] = &[ACTIONS, PENDING, MESSAGE, MESSAGE_LIST, PANE, LIST_MODEL, TEXT_BOX];

pub(super) const AREA: Area = Area {
    roles: &[
        "messages.wrap_row",
        "messages.row_data",
        "messages.pending",
        "messages.pane_clone",
        "messages.pane_drop",
        "messages.interactivity",
        "messages.alloc",
        "messages.grow",
        "messages.hovered",
        "messages.edit",
        "messages.reply",
        "messages.lookup",
        "messages.find",
        "messages.drop_message",
        "messages.window_state",
        "messages.store",
        "messages.lock",
        "messages.unlock",
        "messages.allowed",
    ],
    strings: STRINGS,
    icons: &[],
    find: Find::Callers(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("messages.wrap_row", 0x612A070),
        ("messages.row_data", 0xA0B2E40),
        ("messages.pending", 0xE076910),
        ("messages.pane_clone", 0x60AD864),
        ("messages.pane_drop", 0x2D6ADB0),
        ("messages.interactivity", 0xCFEA780),
        ("messages.alloc", 0x69901C0),
        ("messages.grow", 0x25F640),
        ("messages.hovered", 0xB92D7D0),
        ("messages.edit", 0x5E4DA66),
        ("messages.reply", 0x5E4DBD0),
        ("messages.lookup", 0xB8ED1A0),
        ("messages.find", 0x60707C3),
        ("messages.drop_message", 0x5EB1540),
        ("messages.window_state", 0xA41B46E),
        ("messages.store", 0xA3CBF90),
        ("messages.lock", 0xC845B20),
        ("messages.unlock", 0x40FF),
        ("messages.allowed", 0xEB068E4),
    ],
    leaves: &["messages.row_data", "messages.pending", "messages.pane_drop", "messages.store", "messages.lock"],
    constants: &[
        ("messages.chat", 0x1AC8),
        ("messages.editing", 0x1CB8),
        ("messages.mouse_down", 0x198),
        ("messages.pane", 0x108),
    ],
    hooked: &["messages.wrap_row"],
};

/// The element id of a message's buttons.
const ACTIONS: &str = "message-actions";
/// Key contexts of a row.
const PENDING: &str = "ChatPendingUpload";
const MESSAGE: &str = "ChatMessage";
const MESSAGE_LIST: &str = "ChatMessageList";
/// Type names Discord passes along when it opens one of them.
pub(super) const PANE: &str = "discord_desktop_chat::chat::pane::ChatPaneView";
const LIST_MODEL: &str = "discord_desktop_shared::binding::ListModel<alloc::rcs::arc::Arc<";
pub(super) const TEXT_BOX: &str = "mana_gpui::components::rich_text::state::RichTextState";

/// The parts of a box Ruscord makes like Discord does: a pane and a message id.
const BOX: (u64, u64) = (0x48, 8);
/// Parameters of the row function (out, row, holder, message id, and three
/// more on the stack) and of an action (pane, cx, message id, window).
const ROW_PARAMS: usize = 7;
const ACTION_PARAMS: usize = 4;
/// The numbers of two actions, and the box their click is in.
const REPLY: u64 = 0;
const EDIT: u64 = 1;
const ACTION_BOX: (u64, u64) = (0x18, 8);
/// Slots of a boxed closure's vtable.
const CALL_MUT: u32 = 0x20;
const CALL: u32 = 0x28;
/// A setter like `on_mouse_down` is shorter than this.
const SETTER_MAX: u32 = 0x100;
const LEFT: u64 = 2;
/// Discord moves a copy of a message in two parts: its first word, and this.
const MESSAGE_REST: u64 = 0x2A8;

/// What it finds without knowing who calls what.
struct Start {
    row: Pick<Row>,
    /// The functions with the message actions, and those that look for a message.
    actions: Vec<Code>,
    finds: BTreeSet<u32>,
}

fn find(cx: &Ctx) -> Box<dyn Finish> {
    let row = only(cx.functions_using(PENDING).into_iter().filter(|c| wraps_rows(cx, c))).and_then(|c| Row::of(cx, &c).ok_or(Status::Missing));
    let actions = cx.functions_using(ACTIONS);
    let models: Vec<u32> = cx.functions_using(LIST_MODEL).iter().map(|c| c.begin).collect();
    let finds: BTreeSet<u32> = actions.iter().flat_map(Code::calls).map(|c| c.target).filter(|t| models.contains(t)).collect();
    Box::new(Start { row, actions, finds })
}

impl Finish for Start {
    fn callers_of(&self) -> Vec<u32> {
        self.actions.iter().map(|c| c.begin).chain(self.finds.iter().copied()).chain(self.row.iter().map(|r| r.interactivity)).collect()
    }

    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        let Start { row, actions, finds } = *self;
        finish(cx, sites, out, row, &actions, &finds);
    }
}

fn finish(cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks, row: Pick<Row>, actions: &[Code], finds: &BTreeSet<u32>) {
    let listen = row.and_then(|r| agree(short_callers(cx, sites, r.interactivity).iter().filter_map(|c| Listen::of(cx, c, &r))));
    let allowed = only(finds.iter().flat_map(|&f| callers(cx, sites, f)).filter_map(|c| Allowed::of(&c, finds)).filter(|a| a.fits(actions)));
    let editing = allowed.ok().and_then(|a| {
        let slots = callers(cx, sites, a.find).iter().flat_map(|c| edit_slots(cx, c, a.chat)).collect::<BTreeSet<u32>>();
        only(slots).ok()
    });

    let mut put = |name: &'static str, pick: Pick| out.functions.insert(name, pick);
    put("messages.wrap_row", row.map(|r| r.begin));
    put("messages.row_data", row.map(|r| r.row_data));
    put("messages.pending", row.map(|r| r.pending));
    put("messages.pane_clone", row.map(|r| r.pane_clone));
    put("messages.pane_drop", row.map(|r| r.pane_drop));
    put("messages.interactivity", row.map(|r| r.interactivity));
    put("messages.alloc", row.map(|r| r.alloc));
    put("messages.grow", listen.map(|l| l.grow));
    put("messages.hovered", listen.map(|l| l.hovered));
    put("messages.edit", action(cx, actions, finds, sites, EDIT));
    put("messages.reply", action(cx, actions, finds, sites, REPLY));
    put("messages.lookup", allowed.map(|a| a.lookup));
    put("messages.find", allowed.map(|a| a.find));
    put("messages.window_state", allowed.map(|a| a.window_state));
    put("messages.store", allowed.map(|a| a.store));
    put("messages.lock", allowed.map(|a| a.lock));
    put("messages.allowed", allowed.map(|a| a.allowed));
    put("messages.unlock", allowed.map(|a| a.unlock));
    put("messages.drop_message", allowed.map(|a| a.drop_message));

    let chat = allowed.ok().filter(|_| editing.is_some()).map(|a| a.chat);
    let constants = [
        ("messages.pane", row.ok().map(|r| r.pane)),
        ("messages.mouse_down", listen.ok().map(|l| l.list)),
        ("messages.chat", chat),
        ("messages.editing", editing),
    ];
    out.constants.extend(constants.into_iter().filter_map(|(name, v)| Some((name.to_string(), v?))));
}

/// The one value all of them give.
pub(super) fn agree<T: PartialEq>(all: impl Iterator<Item = T>) -> Pick<T> {
    let mut all = all;
    let first = all.next().ok_or(Status::Missing)?;
    if all.all(|other| other == first) { Ok(first) } else { Err(Status::Ambiguous) }
}

/// The functions with a call to `target`.
pub(super) fn callers(cx: &Ctx, sites: &[(u32, u32)], target: u32) -> Vec<Code> {
    let begins: BTreeSet<u32> = cx.real_sites(sites, target).into_iter().filter_map(|at| Some(cx.pdata.containing(at)?.begin)).collect();
    begins.into_iter().filter_map(|b| cx.code(b)).collect()
}

/// The same without long ones: every element setter of Discord is among them.
fn short_callers(cx: &Ctx, sites: &[(u32, u32)], target: u32) -> Vec<Code> {
    let short = |at: u32| cx.pdata.containing(at).filter(|f| f.end - f.begin <= SETTER_MAX);
    let begins: BTreeSet<u32> = sites.iter().filter(|s| s.1 == target).filter_map(|s| Some(short(s.0)?.begin)).collect();
    begins.into_iter().filter_map(|b| cx.code(b)).collect()
}

/// Whether the vtable at `rva` is for a box of this size and alignment.
pub(super) fn is_box(cx: &Ctx, rva: u32, (size, align): (u64, u64)) -> bool {
    cx.bytes(rva, 0x18).is_some_and(|b| b[8..16] == size.to_le_bytes() && b[16..24] == align.to_le_bytes())
}

/// The offset if `ins` is `mnemonic` between a register and `[base+offset]`.
fn field(ins: &Instruction, mnemonic: Mnemonic, base: Register) -> Option<i64> {
    let memory = [ins.op0_kind(), ins.op1_kind()].contains(&OpKind::Memory) && ins.memory_index() == Register::None;
    (ins.mnemonic() == mnemonic && memory && ins.memory_base() == base).then(|| ins.memory_displacement64() as i64)
}

fn adds(ins: &Instruction, reg: Register) -> Option<u32> {
    let constant = (ins.mnemonic() == Mnemonic::Add && ins.op0_register() == reg).then(|| ins.try_immediate(1).ok())??;
    u32::try_from(constant).ok()
}

/// Whether `code` finishes message rows: it names the key contexts of a row,
/// not the list's.
fn wraps_rows(cx: &Ctx, code: &Code) -> bool {
    let names = |text: &str| code.calls().iter().any(|c| cx.passes_str(code.args(c.index), Register::R8, Register::R9, text));
    names(PENDING) && names(MESSAGE) && !names(MESSAGE_LIST)
}

/// What the row function uses.
#[derive(Clone, Copy)]
struct Row {
    begin: u32,
    row_data: u32,
    /// Where the pane is in the row's data.
    pane: u32,
    pane_clone: u32,
    pane_drop: u32,
    pending: u32,
    interactivity: u32,
    alloc: u32,
}

impl Row {
    fn of(cx: &Ctx, code: &Code) -> Option<Row> {
        let calls = code.calls();
        // It clones the pane several times: row_data(row) + pane.
        let mut rows = BTreeSet::new();
        let clones = calls.windows(2).filter_map(|w| {
            let args = code.args(w[1].index);
            let pane = args.iter().find_map(|i| adds(i, Register::RAX)).filter(|_| copies(args, Register::RDX, Register::RAX) && passes(args, 2))?;
            rows.insert(last_write(code.args(w[0].index), Register::RCX)?.op1_register());
            Some((w[0].target, pane, w[1].target))
        });
        let (row_data, pane, pane_clone) = agree(clones).ok()?;

        // Its own two listeners: a box of a pane and the message id.
        let vtables = code.ins.iter().filter_map(lea_target).filter(|&at| is_box(cx, at, BOX));
        let pane_drop = agree(vtables.map(|at| cx.ptr_at(at))).ok()??;
        let boxes = calls.windows(3).filter(|w| {
            let args = code.args(w[2].index);
            sets(args, Register::ECX, BOX.0) && sets(args, Register::EDX, BOX.1)
        });
        let (interactivity, alloc) = agree(boxes.map(|w| (w[0].target, w[2].target))).ok()?;

        let row = Row { begin: code.begin, row_data, pane, pane_clone, pane_drop, pending: pending(cx, code, &rows)?, interactivity, alloc };
        let fits = |rva: u32, count: usize| cx.code(rva).is_some_and(|c| takes(cx, &c, count));
        let ok = code.has_movable_prologue()
            && takes(cx, code, ROW_PARAMS)
            && fits(row_data, 1)
            && fits(interactivity, 1)
            && fits(alloc, 2);
        ok.then_some(row)
    }
}

/// The function whose answer for the row, held in one of `rows`, decides on the context of a message
/// that is still being sent.
fn pending(cx: &Ctx, code: &Code, rows: &BTreeSet<Register>) -> Option<u32> {
    let context = code.calls().into_iter().find(|c| cx.passes_str(code.args(c.index), Register::R8, Register::R9, PENDING))?;
    let test = code.ins[..context.index].iter().rposition(|i| i.mnemonic() == Mnemonic::Test)?;
    let (tested, branch) = (&code.ins[test], &code.ins[test + 1]);
    let whole = tested.op0_register() == tested.op1_register() && branch.mnemonic() == Mnemonic::Je;
    let kept = last_write(&code.ins[..test], tested.op0_register())?;
    let from_call = kept.mnemonic() == Mnemonic::Mov && kept.op1_register() == Register::RAX;
    let call = code.calls().into_iter().rfind(|c| code.ins[c.index].ip() < kept.ip())?;
    let args = code.args(call.index);
    let about_row = passes(args, 1) && rows.iter().any(|&row| copies(args, Register::RCX, row));
    (whole && from_call && about_row).then_some(call.target)
}

/// Where and how Discord adds a mouse-down listener.
#[derive(Clone, Copy, PartialEq)]
struct Listen {
    /// The list in an element's interactivity: capacity, pointer, length.
    list: u32,
    grow: u32,
    hovered: u32,
}

impl Listen {
    /// `code` if it is `on_mouse_down(Left, ..)`: it puts a box with only the
    /// button in the list.
    fn of(cx: &Ctx, code: &Code, row: &Row) -> Option<Listen> {
        let calls = code.calls();
        let boxed = calls.iter().position(|c| {
            let args = code.args(c.index);
            c.target == row.alloc && sets(args, Register::ECX, 1) && sets(args, Register::EDX, 1)
        })?;
        let grow = calls.get(boxed + 1)?;
        let args = code.args(grow.index);
        let left = args.iter().filter_map(store).any(|s| (s.base, s.constant()) == (Register::RAX, (0, 1, Some(LEFT))));

        let cmp = args.iter().find(|i| i.mnemonic() == Mnemonic::Cmp && i.op1_kind() == OpKind::Memory)?;
        let (base, list) = (cmp.memory_base(), cmp.memory_displacement64() as i64);
        let len = Some(list + 0x10);
        let after = &code.ins[grow.index + 1..];
        let ok = left
            && args.iter().any(|i| i.op0_register() == cmp.op0_register() && field(i, Mnemonic::Mov, base) == len)
            && args.iter().any(|i| adds(i, Register::RCX).map(i64::from) == Some(list))
            && after.iter().any(|i| i.op0_kind() == OpKind::Register && field(i, Mnemonic::Mov, base) == Some(list + 8))
            && after.iter().any(|i| i.mnemonic() == Mnemonic::Shl && i.try_immediate(1).ok() == Some(4))
            && after.iter().any(|i| i.op0_kind() == OpKind::Memory && field(i, Mnemonic::Mov, base) == len);

        let vtable = after.iter().find_map(lea_target).filter(|&at| is_box(cx, at, (1, 1)))?;
        let hovered = clicked(&cx.code(cx.ptr_at(vtable + CALL)?)?)?;
        let fits = |rva: u32, count: usize| cx.code(rva).is_some_and(|c| takes(cx, &c, count));
        (ok && fits(grow.target, 1) && fits(hovered, 2)).then_some(Listen { list: u32::try_from(list).ok()?, grow: grow.target, hovered })
    }
}

/// If `code` runs for a mouse button that goes down on an element, in the
/// bubble phase: the function it asks whether the pointer is over it.
fn clicked(code: &Code) -> Option<u32> {
    let hovered = *code.calls().first()?;
    let args = code.args(hovered.index);
    let bubble = args.windows(2).any(|w| w[0].mnemonic() == Mnemonic::Test && w[0].op0_register() == Register::R8L && w[1].mnemonic() == Mnemonic::Jne);
    let button = args.iter().any(|i| i.op1_kind() == OpKind::Memory && (i.memory_base(), i.memory_displacement64(), i.memory_size().size()) == (Register::RDX, 0x10, 1));
    (bubble && button && copies(args, Register::RCX, Register::R9)).then_some(hovered.target)
}

/// Discord's own click handler for the action with this number: the function
/// that hands over a closure that ends in it.
fn action(cx: &Ctx, actions: &[Code], finds: &BTreeSet<u32>, sites: &[(u32, u32)], number: u64) -> Pick {
    let does = |code: &Code, target: u32| {
        code.calls().iter().filter(|c| c.target == target).any(|c| {
            let args = code.args(c.index);
            last_write(args, Register::EDX).is_some_and(|i| constant(i) == Some(number)) && asks_for_shift(args)
        })
    };
    // Other functions use the same id, but do not look for a message.
    let closures = actions.iter().filter(|a| a.calls().iter().any(|c| finds.contains(&c.target))).flat_map(|a| callers(cx, sites, a.begin).into_iter().filter(|c| does(c, a.begin)).collect::<Vec<_>>());
    // Some callers with this number are not closures, so they have no vtable.
    let vtables = closures.flat_map(|c| cx.pointers_to(c.begin)).filter_map(|at| at.checked_sub(CALL_MUT)).filter(|&at| is_box(cx, at, ACTION_BOX));
    let vtable = only(vtables)?;
    let handler = only(cx.functions_using(PANE).into_iter().filter(|c| c.ins.iter().filter_map(lea_target).any(|t| t == vtable)))?;
    let passes_pane = handler.calls().iter().any(|c| cx.passes_str(handler.args(c.index), Register::R8, Register::R9, PANE));
    if passes_pane && takes(cx, &handler, ACTION_PARAMS) { Ok(handler.begin) } else { Err(Status::Missing) }
}

/// Whether the fourth argument is bit 16 of a value: "shift is held". There is
/// another way to reply, which gets the answer from somewhere else.
fn asks_for_shift(args: &[Instruction]) -> bool {
    let bit = |mnemonic: Mnemonic, value: u64| args.iter().any(|i| i.mnemonic() == mnemonic && i.op0_register() == Register::R9D && i.try_immediate(1).ok() == Some(value));
    bit(Mnemonic::Shr, 16) && bit(Mnemonic::And, 1)
}

/// The value `ins` gives its register, if that is a constant.
fn constant(ins: &Instruction) -> Option<u64> {
    match ins.mnemonic() {
        Mnemonic::Mov => ins.try_immediate(1).ok(),
        Mnemonic::Xor if ins.op1_kind() == OpKind::Register && ins.op0_register() == ins.op1_register() => Some(0),
        _ => None,
    }
}

/// The function that reads what the person may do with a message, step by step.
#[derive(Clone, Copy)]
struct Allowed {
    lookup: u32,
    find: u32,
    window_state: u32,
    store: u32,
    lock: u32,
    allowed: u32,
    unlock: u32,
    drop_message: u32,
    /// Where a pane keeps the state of its chat.
    chat: u32,
}

impl Allowed {
    fn of(code: &Code, finds: &BTreeSet<u32>) -> Option<Allowed> {
        let calls = code.calls();
        let first = calls.iter().position(|c| finds.contains(&c.target))?;
        let [find, copy, window_state, store, lock, allowed, unlock, drop_message] = calls.get(first..first + 8)?.try_into().ok()?;
        let lookup = *calls.first()?;

        // lookup(app + 28h, id): both halves of the pane's id.
        let args = code.args(lookup.index);
        let map = last_write(args, Register::RCX)?;
        let half = |reg: Register, offset: u64| last_write(args, reg).is_some_and(|i| (i.memory_base(), i.memory_displacement64()) == (Register::R8, offset));
        let by_id = map.mnemonic() == Mnemonic::Lea && map.memory_displacement64() == 0x28 && half(Register::EDX, 0) && half(Register::R8D, 4);

        let handed_on = copies(code.args(store.index), Register::RCX, Register::RAX) && copies(code.args(lock.index), Register::RDX, Register::RAX);
        let view = last_write(code.args(allowed.index), Register::RDX).and_then(|i| adds(i, Register::RDX)) == Some(0x10);

        // The answers are 17h bytes: the first alone, then 16, and the last 8.
        let flags = last_write(code.args(allowed.index), Register::RCX).filter(|i| i.mnemonic() == Mnemonic::Lea && i.memory_base() == Register::RBP)?;
        let answers = &code.ins[allowed.index + 1..drop_message.index];
        let reads = |offset: u64, size: usize| {
            let at = flags.memory_displacement64().wrapping_add(offset);
            answers.iter().any(|i| i.op1_kind() == OpKind::Memory && (i.memory_base(), i.memory_displacement64(), i.memory_size().size()) == (Register::RBP, at, size))
        };

        // It borrows the chat's state right after it has loaded it.
        let chat = code.ins[lookup.index..find.index].windows(2).filter_map(|w| {
            let borrows = field(&w[1], Mnemonic::Mov, w[0].op0_register()) == Some(0x10);
            let loads = w[0].mnemonic() == Mnemonic::Mov && w[0].op0_register().is_gpr64() && w[0].op1_kind() == OpKind::Memory;
            (loads && borrows).then(|| u32::try_from(w[0].memory_displacement64()).ok())?
        });
        let chat = only(chat).ok()?;
        let message = sets(code.args(copy.index), Register::R8D, MESSAGE_REST);
        let ok = by_id && message && handed_on && view && reads(1, 16) && reads(0xF, 8) && !finds.contains(&lookup.target);
        ok.then_some(Allowed {
            lookup: lookup.target,
            find: find.target,
            window_state: window_state.target,
            store: store.target,
            lock: lock.target,
            allowed: allowed.target,
            unlock: unlock.target,
            drop_message: drop_message.target,
            chat,
        })
    }

    /// The function behind the message actions reads the same state and the
    /// same messages, so it must share the steps for that.
    fn fits(&self, actions: &[Code]) -> bool {
        let steps = [self.lookup, self.find, self.window_state, self.store, self.lock, self.allowed, self.unlock, self.drop_message];
        let distinct = steps.iter().collect::<BTreeSet<_>>().len() == steps.len();
        let shares = |code: &Code| [self.find, self.lock, self.unlock, self.drop_message].iter().all(|s| code.calls().iter().any(|c| c.target == *s));
        distinct && actions.iter().any(shares)
    }
}

/// If `code` opens a text box in a message: where the chat's state keeps the
/// text box, which is 0 when there is none.
fn edit_slots(cx: &Ctx, code: &Code, chat: u32) -> Vec<u32> {
    let text_box = code.calls().iter().any(|c| cx.passes_str(code.args(c.index), Register::R8, Register::R9, TEXT_BOX));
    let mut found = Vec::new();
    for (at, borrow) in code.ins.iter().enumerate().filter(|_| text_box) {
        // mov qword [state+10h],-1: borrowed for a change.
        let Some(s) = store(borrow).filter(|s| s.constant() == (0x10, 8, Some(u64::MAX))) else { continue };
        let from_chat = last_write(&code.ins[..at], s.base).is_some_and(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Memory && i.memory_displacement64() == chat as u64);
        let next = &code.ins[at + 1..code.ins.len().min(at + 3)];
        let [slot, check] = next else { continue };
        let slot_at = (slot.mnemonic() == Mnemonic::Lea && slot.memory_base() == s.base).then(|| slot.memory_displacement64());
        let box_at = (check.mnemonic() == Mnemonic::Cmp && check.memory_base() == s.base && check.memory_size().size() == 4 && check.try_immediate(1).ok() == Some(0))
            .then(|| check.memory_displacement64());
        if let (true, Some(slot), Some(at)) = (from_chat, slot_at, box_at) {
            // The message's id comes first.
            found.extend(u32::try_from(at).ok().filter(|_| at == slot + 8));
        }
    }
    found
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::super::fixture::{b, size, with32, Image, Op, Reg, Run};
    use super::*;
    use Status::{Ambiguous, Found, Missing};
    use Op::{Call, Jmp, Lea};

    const ROW: &[&str] = &["messages.wrap_row", "messages.row_data", "messages.pending", "messages.pane_clone", "messages.pane_drop", "messages.interactivity", "messages.alloc"];
    const LISTEN: &[&str] = &["messages.grow", "messages.hovered"];
    const ACT: &[&str] = &["messages.edit", "messages.reply"];
    const ALLOWED: &[&str] = &["messages.lookup", "messages.find", "messages.drop_message", "messages.window_state", "messages.store", "messages.lock", "messages.unlock", "messages.allowed"];

    const RET: &[u8] = &[0xC3];
    const ROW_ARG: &[u8] = &[0x4C, 0x89, 0xF1]; // mov rcx,r14
    const OUT_ARG: &[u8] = &[0x48, 0x8D, 0x4D, 0xD0]; // lea rcx,[rbp-30h]
    const LAST_PARAM: &[u8] = &[0x48, 0x8B, 0x85, 0x90, 0, 0, 0]; // mov rax,[rbp+90h]
    const TEST_PENDING: &[u8] = &[0x4D, 0x85, 0xED]; // test r13,r13

    fn pane(offset: u32) -> Op {
        with32(&[0x48, 0x05], offset, &[]) // add rax,offset
    }

    fn clone_pane(offset: u32) -> Vec<Op> {
        vec![b(ROW_ARG), Call("row_data"), pane(offset), b(OUT_ARG), b(&[0x48, 0x89, 0xC2]), Call("pane_clone")]
    }

    fn context(name: u32, len: usize) -> Vec<Op> {
        // mov r9d,len; mov rdx,rsi
        vec![Lea(Reg::R8, name), b(OUT_ARG), with32(&[0x41, 0xB9], len as u32, &[]), b(&[0x48, 0x89, 0xF2]), Call("context")]
    }

    fn own_listener(vtable: u32) -> Vec<Op> {
        vec![
            b(OUT_ARG),
            Call("interactivity"),
            b(&[0x48, 0x89, 0xC7]), // mov rdi,rax
            Call("nothing"),
            with32(&[0xB9], 0x48, &[]),
            with32(&[0xBA], 8, &[]),
            Call("alloc"),
            Lea(Reg::Rax, vtable),
            b(&[0x48, 0x89, 0x47, 8]), // mov [rdi+8],rax
        ]
    }

    /// rbp is entry-58h, so the stack parameters are at [rbp+80h] to [rbp+90h].
    fn wrap_row(i: &mut Image) -> Vec<Op> {
        let (pending, message) = (i.string(PENDING), i.string(MESSAGE));
        let vtables = [(); 2].map(|_| i.box_vtable(0x48, 8, &[(0, "pane_drop"), (0x28, "other")]));
        let skip = context(message, MESSAGE.len());
        let mut sending = context(pending, PENDING.len());
        sending.push(b(&[0xEB, size(&skip) as u8])); // jmp behind the other
        [
            // push rbp, r15, r14, r13, r12, rsi, rdi, rbx; sub rsp,98h; lea rbp,[rsp+80h]
            vec![b(&[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0x98, 0, 0, 0, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0, 0, 0])],
            // mov r15,r9; mov r14,r8; mov rsi,rdx; mov r12,rcx
            vec![b(&[0x4D, 0x89, 0xCF, 0x4D, 0x89, 0xC6, 0x48, 0x89, 0xD6, 0x49, 0x89, 0xCC])],
            [&[b(&[0x4C, 0x89, 0xC1])], &clone_pane(0x108)[1..]].concat(), // mov rcx,r8
            clone_pane(0x108),
            vec![b(ROW_ARG), Call("pending"), b(&[0x49, 0x89, 0xC5]), Call("nothing")], // mov r13,rax
            vec![b(TEST_PENDING), b(&[0x74, size(&sending) as u8])],
            sending,
            skip,
            own_listener(vtables[0]),
            own_listener(vtables[1]),
            vec![b(&[0x48, 0x8B, 0x85, 0x80, 0, 0, 0, 0x48, 0x8B, 0x85, 0x88, 0, 0, 0]), b(LAST_PARAM)],
            // mov rax,r12; add rsp,98h; pop them all; ret
            vec![b(&[0x4C, 0x89, 0xE0, 0x48, 0x81, 0xC4, 0x98, 0, 0, 0, 0x5B, 0x5F, 0x5E, 0x41, 0x5C, 0x41, 0x5D, 0x41, 0x5E, 0x41, 0x5F, 0x5D, 0xC3])],
        ]
        .concat()
    }

    const LEFT: &[u8] = &[0xC6, 0x00, 2]; // mov byte [rax],2

    /// Discord's `on_mouse_down(Left, stop)`, with the list at `at`.
    fn push(vtable: u32, at: u32) -> Vec<Op> {
        vec![
            // push rbp, rsi, rdi, rbx; sub rsp,38h; lea rbp,[rsp+30h]; mov rsi,rcx; mov [rbp-10h],rdx; mov rcx,rdx
            b(&[0x55, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x38, 0x48, 0x8D, 0x6C, 0x24, 0x30, 0x48, 0x89, 0xCE, 0x48, 0x89, 0x55, 0xF0, 0x48, 0x89, 0xD1]),
            Call("interactivity"),
            b(&[0x48, 0x89, 0xC7]), // mov rdi,rax
            Call("nothing"),
            with32(&[0xB9], 1, &[]),
            with32(&[0xBA], 1, &[]),
            Call("alloc"),
            b(&[0x48, 0x89, 0x45, 0xF8]), // mov [rbp-8],rax
            b(LEFT),
            with32(&[0x48, 0x8B, 0x9F], at + 0x10, &[]), // mov rbx,[rdi+len]
            with32(&[0x48, 0x3B, 0x9F], at, &[]),        // cmp rbx,[rdi+cap]
            b(&[0x75, 15, 0x48, 0x89, 0xF9]),            // jne; mov rcx,rdi
            with32(&[0x48, 0x81, 0xC1], at, &[]),        // add rcx,cap
            Call("grow"),
            with32(&[0x48, 0x8B, 0x87], at + 8, &[]),                              // mov rax,[rdi+ptr]
            b(&[0x48, 0x89, 0xD9]),                                                // mov rcx,rbx
            b(SIXTEEN),
            b(&[0x48, 0x8B, 0x55, 0xF8, 0x48, 0x89, 0x14, 0x08]), // mov rdx,[rbp-8]; mov [rax+rcx],rdx
            Lea(Reg::Rdx, vtable),
            b(&[0x48, 0x89, 0x54, 0x08, 8]), // mov [rax+rcx+8],rdx
            b(&[0x48, 0xFF, 0xC3]),
            with32(&[0x48, 0x89, 0x9F], at + 0x10, &[]),
            b(&[0x48, 0x89, 0xF0, 0x48, 0x83, 0xC4, 0x38, 0x5B, 0x5F, 0x5E, 0x5D, 0xC3]),
        ]
    }
    const SIXTEEN: &[u8] = &[0x48, 0xC1, 0xE1, 4]; // shl rcx,4

    const BUBBLE: &[u8] = &[0x45, 0x84, 0xC0, 0x75, 25]; // test r8b,r8b; jne
    const BUTTON: &[u8] = &[0x0F, 0xB6, 0x42, 0x10, 0x3A, 0x01, 0x75, 17]; // movzx eax,byte [rdx+10h]; cmp al,[rcx]; jne

    fn on_down() -> Vec<Op> {
        vec![
            b(&[0x48, 0x83, 0xEC, 0x28]),
            b(BUBBLE),
            b(BUTTON),
            b(&[0x48, 0x8B, 0x54, 0x24, 0x50, 0x4C, 0x89, 0xC9]), // mov rdx,[rsp+50h]; mov rcx,r9
            Call("hovered"),
            b(&[0x88, 0x44, 0x24, 0x20]), // mov [rsp+20h],al
            b(&[0x48, 0x83, 0xC4, 0x28, 0xC3]),
        ]
    }

    /// A menu click: weak pane, cx, message id, window.
    fn action(i: &mut Image, does: &'static str) -> Vec<Op> {
        let (vtable, pane) = (i.box_vtable(0x18, 8, &[(0x20, does)]), i.string(PANE));
        vec![
            b(&[0x48, 0x89, 0xCE, 0x48, 0x89, 0xD7, 0x4C, 0x89, 0xC3, 0x4D, 0x89, 0xCC]), // keep all four
            Lea(Reg::Rax, vtable),
            Lea(Reg::R8, pane),
            with32(&[0x41, 0xB9], PANE.len() as u32, &[]),
            Call("update"),
            b(RET),
        ]
    }

    const EDIT: &[u8] = &[0xB2, 1]; // mov dl,1
    const REPLY: &[u8] = &[0x31, 0xD2]; // xor edx,edx
    /// mov r9d,[r12+43C8h]; shr r9d,10h; and r9d,1
    const SHIFT: &[u8] = &[0x45, 0x8B, 0x8C, 0x24, 0xC8, 0x43, 0, 0, 0x41, 0xC1, 0xE9, 0x10, 0x41, 0x83, 0xE1, 1];
    const COPY: &[u8] = &[0x41, 0xB8, 0xA8, 2, 0, 0]; // mov r8d,2A8h
    const PANE_ID: &[u8] = &[0x48, 0x8D, 0x4B, 0x28, 0x41, 0x8B, 0x10, 0x45, 0x8B, 0x40, 4]; // lea rcx,[rbx+28h]; mov edx,[r8]; mov r8d,[r8+4]
    const VIEW: &[u8] = &[0x48, 0x8B, 0x55, 0xD0, 0x48, 0x83, 0xC2, 0x10]; // mov rdx,[rbp-30h]; add rdx,10h
    const FLAGS: &[u8] = &[0xF3, 0x0F, 0x6F, 0x45, 0xB1, 0x48, 0x8B, 0x45, 0xBF]; // movdqu xmm0,[rbp-4Fh]; mov rax,[rbp-41h]

    /// Reads what is allowed for the message under the pointer.
    fn allowed(chat: u32) -> Vec<Op> {
        vec![
            b(&[0x55, 0x48, 0x81, 0xEC, 0x80, 0, 0, 0, 0x48, 0x8D, 0x6C, 0x24, 0x70]), // push rbp; sub rsp,80h; lea rbp,[rsp+70h]
            b(&[0x48, 0x8B, 0x1A]),                                                   // mov rbx,[rdx]
            b(PANE_ID),
            Call("lookup"),
            b(&[0x48, 0x89, 0xC7]),                 // mov rdi,rax
            with32(&[0x48, 0x8B, 0x97], chat, &[]), // mov rdx,[rdi+chat]
            b(&[0x48, 0x8B, 0x42, 0x10]),           // mov rax,[rdx+10h]
            b(&[0x48, 0x89, 0xFA]),
            Call("find"),
            b(COPY),
            Call("memcpy"),
            Call("window_state"),
            b(&[0x48, 0x89, 0xC1]), // mov rcx,rax
            Call("store"),
            b(&[0x48, 0x89, 0xC2]), // mov rdx,rax
            Call("lock"),
            b(VIEW),
            b(&[0x48, 0x8D, 0x4D, 0xB0]), // lea rcx,[rbp-50h]
            Call("allowed"),
            Call("unlock"),
            b(FLAGS),
            Call("drop_message"),
            b(&[0x48, 0x81, 0xC4, 0x80, 0, 0, 0, 0x5D, 0xC3]),
        ]
    }

    /// Opens the text box in a message.
    fn start_edit(i: &mut Image, chat: u32, slot: u32) -> Vec<Op> {
        let text_box = i.string(TEXT_BOX);
        vec![
            b(&[0x49, 0x89, 0xCF]), // mov r15,rcx
            Call("find"),
            Lea(Reg::R8, text_box),
            with32(&[0x41, 0xB9], TEXT_BOX.len() as u32, &[]),
            Call("update"),
            with32(&[0x4D, 0x8B, 0x87], chat, &[]),               // mov r8,[r15+chat]
            b(&[0x49, 0xC7, 0x40, 0x10, 0xFF, 0xFF, 0xFF, 0xFF]), // mov qword [r8+10h],-1
            with32(&[0x4D, 0x8D, 0x88], slot, &[]),               // lea r9,[r8+slot]
            with32(&[0x41, 0x83, 0xB8], slot + 8, &[0]),          // cmp dword [r8+slot+8],0
            b(RET),
        ]
    }

    pub fn image() -> Image {
        let mut i = Image::default();
        for name in ["nothing", "context", "update", "memcpy", "other", "pin"] {
            i.func(name, vec![b(RET)]);
        }
        for name in ["pane_drop", "interactivity", "grow", "unlock", "drop_message", "store", "pending"] {
            i.leaf(name, vec![b(&[0x48, 0x8B, 0x01, 0xC3])]); // mov rax,[rcx]
        }
        i.leaf("row_data", vec![b(&[0x48, 0x8B, 0x01, 0x48, 0x83, 0xC0, 0x10, 0xC3])]);
        for name in ["pane_clone", "alloc", "hovered", "window_state"] {
            i.func(name, vec![b(&[0x48, 0x8D, 0x04, 0x11, 0xC3])]); // lea rax,[rcx+rdx]
        }
        for name in ["lock", "allowed", "lookup"] {
            i.func(name, vec![b(&[0x48, 0x8D, 0x04, 0x11, 0x4C, 0x01, 0xC0, 0xC3])]); // add rax,r8
        }
        let model = i.string(LIST_MODEL);
        // lea rax,[rcx+rdx]; add rax,r8; add rax,r9
        i.func("find", vec![b(&[0x48, 0x8D, 0x04, 0x11, 0x4C, 0x01, 0xC0, 0x4C, 0x01, 0xC8]), Lea(Reg::Rax, model), b(RET)]);

        let row = wrap_row(&mut i);
        i.func("wrap_row", row);
        i.func("on_down", on_down());
        let vtable = i.box_vtable(1, 1, &[(0x28, "on_down")]);
        i.func("push", push(vtable, 0x198));

        let actions = i.string(ACTIONS);
        i.func("actions", vec![Call("find"), Call("lock"), Call("unlock"), Call("drop_message"), Lea(Reg::Rax, actions), b(RET)]);
        i.func("does_edit", vec![b(SHIFT), b(EDIT), Call("actions"), b(RET)]);
        i.func("does_reply", vec![b(SHIFT), b(REPLY), Call("actions"), b(RET)]);
        i.func("does_pin", vec![b(SHIFT), b(&[0xB2, 10]), Call("actions"), b(RET)]);
        for (name, does) in [("edit", "does_edit"), ("reply", "does_reply"), ("pin_it", "does_pin")] {
            let code = action(&mut i, does);
            i.func(name, code);
        }
        i.func("perms", allowed(0x1AC8));
        let start = start_edit(&mut i, 0x1AC8, 0x1CB0);
        i.func("start_edit", start);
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

    /// The whole family is refused, the rest is still found.
    fn assert_refused(what: &str, roles: &[&str], change: impl FnOnce(&mut Image)) {
        let r = run(change);
        assert_eq!(all(&r, roles), vec![Missing; roles.len()], "{what}");
    }

    #[test]
    fn finds_them_all() {
        let r = run(|_| {});
        for role in [ROW, LISTEN, ACT, ALLOWED].concat() {
            let name = role.strip_prefix("messages.").unwrap();
            r.assert_at(role, name);
        }
        let constants: Vec<_> = r.located.constants.iter().map(|(n, v)| (n.as_str(), *v)).collect();
        assert_eq!(constants, [("messages.chat", 0x1AC8), ("messages.editing", 0x1CB8), ("messages.mouse_down", 0x198), ("messages.pane", 0x108)]);
    }

    #[test]
    fn row_needs_both_contexts_and_not_the_list() {
        for text in [PENDING, MESSAGE] {
            assert_refused(text, ROW, |i| i.ops("wrap_row").retain(|o| *o != with32(&[0x41, 0xB9], text.len() as u32, &[])));
        }
        assert_refused("the function that binds the keys", ROW, |i| {
            let list = i.string(MESSAGE_LIST);
            i.ops("wrap_row").splice(2..2, context(list, MESSAGE_LIST.len()));
        });
        let r = run(|i| {
            let copy = i.ops("wrap_row").clone();
            i.func("wrap_row2", copy);
        });
        assert_eq!(all(&r, ROW), vec![Ambiguous; ROW.len()]);
        assert_eq!(all(&r, ACT), [Found; 2], "the rest does not need the row");
    }

    #[test]
    fn row_must_be_hookable_with_seven_parameters() {
        assert_refused("six", ROW, |i| i.ops("wrap_row").retain(|o| *o != b(LAST_PARAM)));
        assert_refused("a relative load first", ROW, |i| {
            let at = i.string("text");
            i.ops("wrap_row").insert(0, Lea(Reg::Rax, at));
        });
    }

    #[test]
    fn row_clones_agree_on_the_pane() {
        assert_refused("two offsets", ROW, |i| *i.ops("wrap_row").iter_mut().find(|o| **o == pane(0x108)).unwrap() = pane(0x110));
        assert_refused("two functions", ROW, |i| {
            let first = i.ops("wrap_row").iter().position(|o| *o == Call("pane_clone")).unwrap();
            i.ops("wrap_row")[first] = Call("hovered");
        });
        assert_refused("another holder", ROW, |i| i.leaf("row_data", vec![b(&[0x48, 0x8D, 0x04, 0x11, 0xC3])]));
    }

    #[test]
    fn row_frees_the_pane_with_one_function() {
        assert_refused("two of them", ROW, |i| {
            let other = i.box_vtable(0x48, 8, &[(0, "grow"), (0x28, "other")]);
            i.ops("wrap_row").splice(2..2, own_listener(other));
        });
        assert_refused("none", ROW, |i| i.ops("wrap_row").retain(|o| !matches!(o, Lea(Reg::Rax, _))));
    }

    #[test]
    fn row_asks_whether_the_message_is_still_being_sent() {
        assert_refused("not asked", ROW, |i| i.replace("wrap_row", b(TEST_PENDING), b(&[0x4D, 0x85, 0xE4]))); // test r12,r12
        assert_refused("about something else", ROW, |i| {
            let call = i.ops("wrap_row").iter().position(|o| *o == Call("pending")).unwrap();
            i.ops("wrap_row")[call - 1] = b(&[0x4C, 0x89, 0xE1]); // mov rcx,r12
        });
    }

    fn assert_no_listener(what: &str, change: impl FnOnce(&mut Image)) {
        let r = run(change);
        assert_eq!(all(&r, LISTEN), [Missing; 2], "{what}");
        assert!(!r.located.constants.contains_key("messages.mouse_down"), "{what}");
    }

    #[test]
    fn listener_list_is_where_discord_pushes_to() {
        assert_no_listener("another button", |i| i.replace("push", b(LEFT), b(&[0xC6, 0x00, 3])));
        assert_no_listener("bigger entries", |i| i.replace("push", b(SIXTEEN), b(&[0x48, 0xC1, 0xE1, 5])));
        assert_no_listener("the length elsewhere", |i| i.replace("push", with32(&[0x48, 0x8B, 0x9F], 0x1A8, &[]), with32(&[0x48, 0x8B, 0x9F], 0x1B0, &[])));
        assert_no_listener("the pointer elsewhere", |i| i.replace("push", with32(&[0x48, 0x8B, 0x87], 0x1A0, &[]), with32(&[0x48, 0x8B, 0x87], 0x1B0, &[])));
        assert_no_listener("grows another list", |i| i.replace("push", with32(&[0x48, 0x81, 0xC1], 0x198, &[]), with32(&[0x48, 0x81, 0xC1], 0x1B0, &[])));
        assert_no_listener("no such function", |i| i.remove("push"));
    }

    #[test]
    fn listener_is_one_for_clicks_on_the_element() {
        // Clicks outside an element come first, in the capture phase.
        assert_no_listener("capture", |i| i.replace("on_down", b(BUBBLE), b(&[0x45, 0x84, 0xC0, 0x74, 25])));
        assert_no_listener("no button", |i| i.replace("on_down", b(BUTTON), b(&[0x0F, 0xB6, 0x42, 0x18, 0x3A, 0x01, 0x75, 17])));
    }

    #[test]
    fn functions_that_push_must_agree() {
        let again = |at: u32| {
            run(move |i| {
                let vtable = i.box_vtable(1, 1, &[(0x28, "on_down")]);
                i.func("push2", push(vtable, at));
            })
        };
        assert_eq!(all(&again(0x198), LISTEN), [Found; 2]);
        assert_eq!(all(&again(0x1B0), LISTEN), [Ambiguous; 2]);
    }

    #[test]
    fn actions_are_told_apart_by_their_number() {
        let r = run(|i| i.replace("does_edit", b(EDIT), b(&[0xB2, 2])));
        assert_eq!(all(&r, ACT), [Missing, Found]);
        let r = run(|i| i.replace("does_pin", b(&[0xB2, 10]), b(REPLY)));
        assert_eq!(all(&r, ACT), [Found, Ambiguous]);
        let r = run(|i| {
            let copy = i.ops("edit").clone();
            i.func("edit2", copy);
        });
        assert_eq!(all(&r, ACT), [Ambiguous, Found]);
        let r = run(|i| {
            i.func("does_reply2", vec![b(REPLY), Call("actions"), b(RET)]);
            let code = action(i, "does_reply2");
            i.func("reply2", code);
        });
        assert_eq!(all(&r, ACT), [Found; 2], "the other way to reply");
        // Another function with the id, that takes something else.
        let r = run(|i| {
            let actions = i.string(ACTIONS);
            i.func("other_actions", vec![Lea(Reg::Rax, actions), b(RET)]);
            i.func("caller", vec![b(REPLY), Call("other_actions"), b(RET)]);
        });
        assert_eq!(all(&r, ACT), [Found; 2]);
    }

    #[test]
    fn actions_need_their_four_parameters() {
        // mov rsi,rcx; mov rdi,rdx; mov rbx,r8: no window
        let r = run(|i| i.ops("edit")[0] = b(&[0x48, 0x89, 0xCE, 0x48, 0x89, 0xD7, 0x4C, 0x89, 0xC3]));
        assert_eq!(all(&r, ACT), [Missing, Found]);
    }

    #[test]
    fn permissions_come_from_one_chain() {
        assert_refused("another order", ALLOWED, |i| {
            let at = i.ops("perms").iter().position(|o| *o == Call("lock")).unwrap();
            i.ops("perms")[at] = Call("unlock");
        });
        assert_refused("bigger messages", ALLOWED, |i| i.replace("perms", b(COPY), b(&[0x41, 0xB8, 0xB0, 2, 0, 0])));
        assert_refused("other flags", ALLOWED, |i| i.replace("perms", b(FLAGS), b(&[0xF3, 0x0F, 0x6F, 0x45, 0xB1, 0x48, 0x8B, 0x45, 0xC0])));
        assert_refused("another view", ALLOWED, |i| i.replace("perms", b(VIEW), b(&[0x48, 0x8B, 0x55, 0xD0, 0x48, 0x83, 0xC2, 0x18])));
        assert_refused("another map of panes", ALLOWED, |i| i.ops("perms")[2] = b(&[0x48, 0x8D, 0x4B, 0x30, 0x41, 0x8B, 0x10, 0x45, 0x8B, 0x40, 4]));
        let r = run(|i| {
            let copy = i.ops("perms").clone();
            i.func("perms2", copy);
        });
        assert_eq!(all(&r, ALLOWED), vec![Ambiguous; ALLOWED.len()]);
    }

    #[test]
    fn the_open_edit_is_where_both_functions_look() {
        let editing = |r: &Run| (r.located.constants.get("messages.chat").copied(), r.located.constants.get("messages.editing").copied());
        assert_eq!(editing(&run(|_| {})), (Some(0x1AC8), Some(0x1CB8)));
        let r = run(|i| i.func("perms", allowed(0x1AD0)));
        assert_eq!(editing(&r), (None, None), "two places");
        let r = run(|i| i.ops("start_edit").retain(|o| *o != with32(&[0x41, 0x83, 0xB8], 0x1CB8, &[0])));
        assert_eq!(editing(&r), (None, None), "not checked");
        let r = run(|i| {
            let start = start_edit(i, 0x1AC8, 0x1D00);
            i.func("start_edit2", start);
        });
        assert_eq!(editing(&r), (None, None), "two slots");
        // An unrelated jump to it changes nothing.
        let r = run(|i| i.func("thunk", vec![Jmp("start_edit")]));
        assert_eq!(editing(&r), (Some(0x1AC8), Some(0x1CB8)));
    }
}
