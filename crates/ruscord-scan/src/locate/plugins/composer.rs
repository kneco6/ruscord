//! The message box: what sends it, what changes its text, and how Discord
//! runs something on the next frame.
//!
//! The way starts at the task that sends a text message, which Discord names,
//! and goes up through its only callers to the function that Enter runs.

use std::collections::BTreeSet;

use iced_x86::{FlowControl, Instruction, Mnemonic, OpKind, Register};

use super::super::code::{copies, last_write, lea_target, stacks, store, Code, Store, Value};
use super::super::signature::{any_reads, passes, takes, Flow};
use super::super::{only, Ctx, Pick, Picks};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use super::{only_using, Area, Find};
use crate::disasm::call_sites_where;
use crate::report::Status::Missing;

const SEND: &str = "<discord_desktop_chat::chat::pane::ChatPaneView as discord_desktop_chat::chat::pane_submit::PaneSubmit>::chat_send_text::{{closure}}";
const BOX: &str = "mana_gpui::components::rich_text::state::RichTextState";
const PASTE_PLAIN: &str = "PASTE_AS_PLAIN_TEXT";
const CUT: &str = "CUT";
const FRAMES: &str = "(running next-frame callbacks for window ";

const CLOSE_TO_LIMIT: &str = "CHARACTER_COUNT_CLOSE_TO_LIMIT";
const AT_LIMIT: &str = "CHARACTER_COUNT_AT_LIMIT";
const OVER_LIMIT: &str = "CHARACTER_COUNT_OVER_LIMIT";
const COUNTER_HOST: &str = "char-count-host";

const STRINGS: &[&str] = &[SEND, BOX, PASTE_PLAIN, FRAMES, CLOSE_TO_LIMIT, AT_LIMIT, OVER_LIMIT, COUNTER_HOST];

pub(super) const AREA: Area = Area {
    roles: &[
        "composer.submit",
        "composer.too_long",
        "composer.send_task",
        "composer.send_poll",
        "composer.replace",
        "composer.entity",
        "composer.update",
        "composer.next_frame",
        "composer.counter",
        "composer.counter_text",
    ],
    strings: STRINGS,
    icons: &[],
    find: Find::Now(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("composer.submit", 0x61408DE),
        ("composer.too_long", 0x6076024),
        ("composer.send_task", 0x5F3BD2A),
        ("composer.send_poll", 0x601CDD0),
        ("composer.replace", 0xB2E0160),
        ("composer.entity", 0xB8ED1A0),
        ("composer.update", 0xB927DA0),
        ("composer.next_frame", 0x26029FE),
        ("composer.counter", 0x617EB49),
        ("composer.counter_text", 0x11F62272),
    ],
    leaves: &[],
    constants: &[
        ("composer.box", 0x1AA8),
        ("composer.callbacks", 0x3AB8),
        ("composer.channel", 8),
        ("composer.entities", 0x28),
        ("composer.nonce", 0x80),
        ("composer.selection", 0x1C0),
        ("composer.task_channel", 0x88),
        ("composer.text", 0x38),
    ],
    hooked: &[
        "composer.submit",
        "composer.too_long",
        "composer.send_task",
        "composer.send_poll",
        "composer.counter",
        "composer.counter_text",
    ],
};

/// Discord's code for one screen is close together. Callers are looked up only
/// for functions this near to the send task.
const NEAR: u32 = 0x80_0000;
/// From the send task up to the function that Enter runs.
const LEVELS: usize = 4;
/// `Poll::Pending` of the send task.
const PENDING: u64 = 0xFFFF_FFFE;
/// No struct here is this large.
const MAX_OFFSET: u32 = 0x1_0000;

/// `(insn, target)` of calls and jumps.
type Sites = [(u32, u32)];

fn find(cx: &Ctx, out: &mut Picks) {
    let boxed = only(cx.functions_using(SEND));
    let (splice, selection) = splice(cx).map_or_else(|e| (Err(e), None), |(s, at)| (Ok(s), Some(at)));
    let frames = only(cx.functions_using(FRAMES));
    let wakes = frames.as_ref().map(|f| wakes(cx, f)).unwrap_or_default();

    let near = boxed.as_ref().map_or(0..0, |b| b.begin.saturating_sub(NEAR)..b.begin.saturating_add(NEAR));
    let says = says_what_is_left(cx);
    let hosts: BTreeSet<u32> = cx.functions_using(COUNTER_HOST).iter().map(|c| c.begin).collect();
    let sites = call_sites_where(cx.pe, |t| near.contains(&t) || splice == Ok(t) || wakes.contains(&t) || hosts.contains(&t));

    let task = boxed.and_then(|b| task(cx, &sites, &b).ok_or(Missing));
    let submit = task.as_ref().map_err(|e| *e).and_then(|t| submit(cx, &sites, t.sender).ok_or(Missing));
    let next_frame = next_frame(cx, &sites, &wakes);
    let counter = submit.as_ref().map_err(|e| *e).and_then(|s| says.and(counter(cx, &sites, &hosts, s)));

    let mut constant = |name: &str, value: u32| {
        out.constants.insert(format!("composer.{name}"), value);
    };
    if let Ok(t) = &task {
        constant("nonce", t.nonce);
        constant("task_channel", t.channel);
    }
    if let Ok(s) = &submit {
        constant("entities", s.entities);
        constant("box", s.text_box);
        constant("channel", s.channel);
        constant("text", s.text);
    }
    if let Some(selection) = selection {
        constant("selection", selection);
    }
    if let Ok((_, callbacks)) = next_frame {
        constant("callbacks", callbacks);
    }
    let mut role = |name, pick: Pick| {
        out.functions.insert(name, pick);
    };
    role("composer.send_task", task.as_ref().map(|t| t.spawn).map_err(|e| *e));
    role("composer.send_poll", task.as_ref().map(|t| t.poll).map_err(|e| *e));
    role("composer.submit", submit.as_ref().map(|s| s.begin).map_err(|e| *e));
    role("composer.too_long", submit.as_ref().map(|s| s.too_long).map_err(|e| *e));
    role("composer.entity", submit.as_ref().map(|s| s.get_entity).map_err(|e| *e));
    role("composer.update", update(cx));
    role("composer.replace", splice.and_then(|s| replace(cx, &sites, s)));
    role("composer.next_frame", next_frame.map(|(begin, _)| begin));
    role("composer.counter", counter);
    role("composer.counter_text", says);
}

/// A read of `[base+offset]` into a register; not from the stack.
struct Load {
    base: Register,
    offset: u32,
    size: usize,
}

fn load(ins: &Instruction) -> Option<Load> {
    let from_memory = ins.mnemonic() == Mnemonic::Mov && ins.op0_kind() == OpKind::Register && ins.op1_kind() == OpKind::Memory;
    let (base, offset) = (ins.memory_base(), ins.memory_displacement64());
    let plain = ins.memory_index() == Register::None && !matches!(base, Register::None | Register::RIP | Register::RSP | Register::RBP);
    (from_memory && plain && offset < MAX_OFFSET as u64).then(|| Load { base, offset: offset as u32, size: ins.memory_size().size() })
}

/// The stack slot that `ins` reads.
fn stack_load(ins: &Instruction) -> Option<(Register, i64)> {
    let on_stack = ins.mnemonic() == Mnemonic::Mov && ins.op1_kind() == OpKind::Memory && matches!(ins.memory_base(), Register::RSP | Register::RBP);
    on_stack.then(|| (ins.memory_base(), ins.memory_displacement64() as i64))
}

/// The register that parameter `param` is copied to first.
fn copied(code: &Code, param: Register) -> Option<Register> {
    let start = code.ins.iter().position(|i| i.flow_control() != FlowControl::Next)?;
    let is_copy = |i: &&Instruction| i.op0_kind() == OpKind::Register && copies(std::slice::from_ref(*i), i.op0_register(), param);
    code.ins[..start].iter().find(is_copy).map(|i| i.op0_register())
}

/// The same, if that register keeps it for the whole function.
fn kept(code: &Code, param: Register) -> Option<Register> {
    let keeper = copied(code, param)?;
    let writes = |i: &&Instruction| i.mnemonic() != Mnemonic::Pop && last_write(std::slice::from_ref(*i), keeper).is_some();
    (code.ins.iter().filter(writes).count() == 1).then_some(keeper)
}

fn is_function(cx: &Ctx, rva: u32) -> bool {
    cx.pdata.containing(rva).is_some_and(|f| f.begin == rva)
}

/// The function with the only call to `target`, and the call's index in it.
/// Tiny functions that only jump there, which `.pdata` leaves out, do not count.
fn caller(cx: &Ctx, sites: &Sites, target: u32) -> Option<(Code, usize)> {
    let real = cx.real_sites(sites, target);
    let site = only(real.into_iter().filter(|&at| cx.pdata.containing(at).is_some())).ok()?;
    let code = cx.code(cx.pdata.containing(site)?.begin)?;
    let index = code.index_of(site)?;
    Some((code, index))
}

struct Task {
    /// Starts the task; its third parameter is the task's state.
    spawn: u32,
    poll: u32,
    /// What calls `spawn`.
    sender: u32,
    /// Where the state has the message's nonce and channel.
    nonce: u32,
    channel: u32,
}

fn task(cx: &Ctx, sites: &Sites, boxed: &Code) -> Option<Task> {
    // It moves the state into a box and returns that with its vtable.
    let vtables = boxed.ins.iter().filter_map(lea_target).filter_map(|t| cx.ptr_at(t.checked_add(0x18)?));
    let poll = cx.code(only(vtables.filter(|&f| is_function(cx, f))).ok()?)?;
    let (spawn, _) = caller(cx, sites, boxed.begin)?;
    let (sender, call) = caller(cx, sites, spawn.begin)?;
    let hookable = |c: &Code| c.has_movable_prologue();
    if !hookable(&spawn) || !takes(cx, &spawn, 4) || !hookable(&poll) {
        return None;
    }

    let args = sender.args(call);
    let start = call - args.len();
    let home = sender.ins[..start].iter().take_while(|i| i.flow_control() == FlowControl::Next).filter_map(store).find(|s| s.on_stack() && s.value == Value::Reg(Register::RDX))?;
    let fields = || args.iter().enumerate().filter_map(|(n, i)| Some((n, store(i)?))).filter(|(_, s)| s.base == Register::R8 && s.size == 8);
    // The nonce is what a call without use of another result returned.
    let is_nonce = |&(n, s): &(usize, Store)| {
        let Value::Reg(reg) = s.value else { return false };
        let made = sender.ins[..start].iter().rposition(|i| last_write(std::slice::from_ref(i), reg).is_some());
        last_write(&args[..n], reg).is_none() && made.is_some_and(|m| {
            let before = sender.ins[..m].iter().rev().find(|i| i.mnemonic() != Mnemonic::Nop);
            copies(&sender.ins[m..m + 1], reg, Register::RAX) && before.is_some_and(|i| i.is_call_near())
        })
    };
    let is_channel = |&(n, s): &(usize, Store)| {
        let Value::Reg(reg) = s.value else { return false };
        last_write(&args[..n], reg).and_then(stack_load) == Some((home.base, home.offset))
    };
    let field = |found: Pick<(usize, Store)>| u32::try_from(found.ok()?.1.offset).ok().filter(|o| *o < MAX_OFFSET);
    let nonce = field(only(fields().filter(is_nonce)))?;
    let channel = field(only(fields().filter(is_channel)))?;

    // The task reads both at the same places, and says "pending" the known way.
    let (result, state) = (kept(&poll, Register::RCX)?, copied(&poll, Register::RDX)?);
    let reads = |at: u32| poll.ins.iter().filter_map(load).any(|l| l.base == state && l.offset == at && l.size == 8);
    let pending = poll.object_stores().iter().any(|s| s.base == result && s.offset == 0 && s.size == 4 && s.value == Value::Imm(PENDING));
    (reads(nonce) && reads(channel) && pending).then_some(Task { spawn: spawn.begin, poll: poll.begin, sender: sender.begin, nonce, channel })
}

struct Submit {
    begin: u32,
    too_long: u32,
    /// Finds an entity by its id.
    get_entity: u32,
    /// The app's entities, in the app.
    entities: u32,
    /// The box's entity and the channel, in the chat pane.
    text_box: u32,
    channel: u32,
    /// The text's pointer, in the box; its length follows.
    text: u32,
}

fn submit(cx: &Ctx, sites: &Sites, sender: u32) -> Option<Submit> {
    let mut at = sender;
    for _ in 0..LEVELS {
        let (caller, _) = caller(cx, sites, at)?;
        if let Some(found) = read_submit(cx, sites, &caller) {
            return Some(found);
        }
        at = caller.begin;
    }
    None
}

fn read_submit(cx: &Ctx, sites: &Sites, code: &Code) -> Option<Submit> {
    let (pane, context) = (kept(code, Register::RCX)?, kept(code, Register::R9)?);
    let calls = code.calls();
    let reads = calls.iter().filter_map(|call| {
        let args = code.args(call.index);
        let half = |reg| last_write(args, reg).and_then(load).filter(|l| l.base == pane && l.size == 4);
        let (low, high) = (half(Register::RDX)?, half(Register::R8)?);
        let add = last_write(args, Register::RCX).filter(|i| i.mnemonic() == Mnemonic::Add)?;
        let app = args.iter().filter(|i| i.ip() < add.ip()).copied().collect::<Vec<_>>();
        let app = last_write(&app, Register::RCX).and_then(load)?;
        let entities = u32::try_from(add.try_immediate(1).ok()?).ok()?;
        let ok = high.offset == low.offset + 4 && (app.base, app.offset, app.size) == (context, 0, 8);
        ok.then_some((call.target, entities, low.offset, text(&code.ins[call.index + 1..])?))
    });
    let (get_entity, entities, text_box, text) = only(reads).ok()?;
    let ids = code.ins.iter().filter_map(load).filter(|l| l.base == pane && l.size == 8).map(|l| l.offset);
    let channel = only(ids.collect::<BTreeSet<_>>()).ok()?;

    let alerts = calls.iter().filter(|c| gets_result(code.args(c.index), pane, context)).map(|c| c.target);
    let too_long = cx.code(only(alerts).ok()?)?;
    let ends_elsewhere = too_long.ins.iter().any(|i| i.flow_control() == FlowControl::IndirectBranch);
    let mine = |target| caller(cx, sites, target).is_some_and(|(c, _)| c.begin == code.begin);

    let (caller, call) = caller(cx, sites, code.begin)?;
    let ok = code.has_movable_prologue()
        && passes(caller.args(call), 4)
        && too_long.has_movable_prologue()
        && ends_elsewhere
        && mine(too_long.begin)
        && takes(cx, &cx.code(get_entity)?, 3);
    ok.then_some(Submit { begin: code.begin, too_long: too_long.begin, get_entity, entities, text_box, channel, text })
}

/// Where the entity just returned in rax has its text: the first two words
/// that are read from it, side by side.
fn text(after: &[Instruction]) -> Option<u32> {
    let copy = after.iter().position(|i| i.op0_kind() == OpKind::Register && copies(std::slice::from_ref(i), i.op0_register(), Register::RAX))?;
    let entity = after[copy].op0_register();
    let mut words = after[copy + 1..].iter().filter_map(load).filter(|l| l.base == entity && l.size == 8);
    let (ptr, len) = (words.next()?, words.next()?);
    (len.offset == ptr.offset + 8).then_some(ptr.offset)
}

/// Whether a call gets the pane, a copy of a 24-byte result, and the context.
fn gets_result(args: &[Instruction], pane: Register, context: Register) -> bool {
    let copied = |offset, size| args.iter().filter_map(store).any(|s| (s.base, s.offset, s.size) == (Register::RDX, offset, size));
    let local = last_write(args, Register::RDX).is_some_and(|i| i.mnemonic() == Mnemonic::Lea && matches!(i.memory_base(), Register::RBP | Register::RSP));
    copies(args, Register::RCX, pane) && copies(args, Register::R8, context) && local && copied(0, 16) && copied(0x10, 8)
}

/// Runs a closure on an entity. The box's callers pass its type's name.
fn update(cx: &Ctx) -> Pick {
    let users = cx.functions_using(BOX);
    let targets: BTreeSet<u32> = users
        .iter()
        .flat_map(|code| {
            let named = |index| {
                let args = code.args(index);
                let on_stack = |at| args.iter().filter_map(store).any(|s| (s.base, s.offset, s.size) == (Register::RSP, at, 8) && matches!(s.value, Value::Reg(_)));
                cx.passes_str(args, Register::R8, Register::R9, BOX) && on_stack(0x20) && on_stack(0x28)
            };
            code.calls().into_iter().filter(move |c| named(c.index)).map(|c| c.target).collect::<Vec<_>>()
        })
        .collect();
    let target = only(targets)?;
    cx.code(target).filter(|c| takes(cx, c, 6)).map(|_| target).ok_or(Missing)
}

/// What changes the box's text, from the "Cut" entry of its menu, and where
/// the box has the start of the selection; its end follows.
fn splice(cx: &Ctx) -> Pick<(u32, u32)> {
    let menu = only(cx.functions_using(PASTE_PLAIN))?;
    let label = only(menu.calls().into_iter().filter(|c| cx.passes_str(menu.args(c.index), Register::RDX, Register::R8, CUT)))?;
    let cut = menu.ins[label.index..].iter().filter_map(lea_target).next().filter(|t| is_function(cx, *t));
    let cut = cut.and_then(|t| cx.code(t)).ok_or(Missing)?;
    // It ends with that call.
    let last = cut.calls().pop().ok_or(Missing)?;
    let calls_after = cut.ins[last.index + 1..].iter().any(|i| i.flow_control() != FlowControl::Next && i.flow_control() != FlowControl::Return);
    let args = cut.args(last.index);
    let state = copied(&cut, Register::RCX).ok_or(Missing)?;
    let bound = |reg| last_write(args, reg).and_then(load).filter(|l| l.base == state && l.size == 8).map(|l| l.offset).ok_or(Missing);
    let (start, end) = (bound(Register::RDX)?, bound(Register::R8)?);
    if calls_after || end != start + 8 { Err(Missing) } else { Ok((last.target, start)) }
}

/// The wrapper that replaces a range of the box's text: it only adds two
/// flags to its own parameters.
fn replace(cx: &Ctx, sites: &Sites, splice: u32) -> Pick {
    let callers: BTreeSet<u32> = cx.real_sites(sites, splice).into_iter().filter_map(|at| Some(cx.pdata.containing(at)?.begin)).collect();
    let is_wrapper = |code: &Code| {
        let [call] = code.calls()[..] else { return false };
        let before = &code.ins[..call.index];
        let straight = code.ins.iter().filter(|i| i.flow_control() != FlowControl::Next).count() == 2;
        let untouched = [Register::RCX, Register::RDX, Register::R8, Register::R9].iter().all(|&r| last_write(before, r).is_none());
        straight && untouched && stacks(before, Some(0x28), 1, 2) && stacks(before, Some(0x30), 1, 0) && takes(cx, code, 6)
    };
    only(callers.into_iter().filter_map(|b| cx.code(b)).filter(is_wrapper)).map(|c| c.begin)
}

/// Small functions that the frame handler calls more than once: one of them
/// asks for a new frame.
fn wakes(cx: &Ctx, frames: &Code) -> BTreeSet<u32> {
    let calls = frames.calls();
    let often = |t: u32| calls.iter().filter(|c| c.target == t).count() > 1;
    calls.iter().map(|c| c.target).filter(|&t| often(t) && cx.code(t).is_some_and(|c| c.ins.len() < 0x40)).collect()
}

/// A function that takes only a window and adds a callback of its own for the
/// next frame. There are several, all alike: any will do, if they agree on
/// where the window has the list.
fn next_frame(cx: &Ctx, sites: &Sites, wakes: &BTreeSet<u32>) -> Pick<(u32, u32)> {
    const JMP: u8 = 0xE9;
    let jumps = sites.iter().filter(|(at, to)| wakes.contains(to) && cx.bytes(*at, 1) == Some(&[JMP]));
    let begins: BTreeSet<u32> = jumps.filter_map(|&(at, _)| Some(cx.pdata.containing(at)?)).filter(|f| f.end - f.begin < 0x180).map(|f| f.begin).collect();
    let found: Vec<(u32, u32)> = begins.into_iter().filter_map(|b| Some((b, callbacks(cx, &cx.code(b)?, wakes)?))).collect();
    only(found.iter().map(|(_, at)| *at).collect::<BTreeSet<_>>())?;
    Ok(found[0])
}

/// Where the window has its list, if `code` adds one callback to it: checks
/// that nobody uses the list, grows it if it is full, adds a pointer and a
/// vtable, and wakes the window up.
fn callbacks(cx: &Ctx, code: &Code, wakes: &BTreeSet<u32>) -> Option<u32> {
    let window = kept_until_jump(code)?;
    let jump = (0..code.ins.len()).filter_map(|n| Some((n, code.tail_jump(n)?))).find(|(_, t)| wakes.contains(t))?.0;
    let end = code.args(jump);
    let lists = code.ins.iter().enumerate().filter_map(|(n, i)| Some((n, load(i)?))).filter(|(n, l)| {
        let list = code.ins[*n].op0_register();
        let check = code.ins.get(n + 1);
        l.base == window && l.size == 8 && check.is_some_and(|c| c.mnemonic() == Mnemonic::Cmp && c.memory_base() == list && c.memory_displacement64() == 0x10 && c.try_immediate(1).ok() == Some(0))
    });
    let (_, list) = only(lists).ok()?;
    let touches = |offset: u64, mnemonic: Mnemonic| code.ins.iter().any(|i| i.mnemonic() == mnemonic && i.memory_displacement64() == offset && i.memory_size().size() == 8 && !matches!(i.memory_base(), Register::RSP | Register::RBP | Register::RIP | Register::None));
    let writes = code.object_stores();
    let borrow = writes.iter().any(|s| s.offset == 0x10 && s.size == 8 && s.value == Value::Imm(u64::MAX)) && touches(0x10, Mnemonic::Inc);
    let push = touches(0x18, Mnemonic::Cmp) && touches(0x20, Mnemonic::Mov) && writes.iter().any(|s| s.offset == 0x28 && s.size == 8);
    let closure = only(code.ins.iter().filter_map(lea_target).filter(|&t| is_plain_closure(cx, t))).is_ok();
    let ok = takes(cx, code, 1) && borrow && push && closure && any_reads(end, window) && copies(end, Register::RCX, window);
    ok.then_some(list.offset)
}

/// Like `kept`, but the window may move on by a constant before the last jump.
fn kept_until_jump(code: &Code) -> Option<Register> {
    let copy = code.ins.iter().take(12).find(|i| i.op0_kind() == OpKind::Register && copies(std::slice::from_ref(i), i.op0_register(), Register::RCX))?;
    let window = copy.op0_register();
    let writes = code.ins.iter().filter(|i| last_write(std::slice::from_ref(*i), window).is_some());
    writes.filter(|i| i.mnemonic() != Mnemonic::Pop).all(|i| i.ip() == copy.ip() || i.mnemonic() == Mnemonic::Add).then_some(window)
}

/// The vtable of a boxed closure that needs no clean-up: no drop function, a
/// few plain bytes, and the code to call.
fn is_plain_closure(cx: &Ctx, vtable: u32) -> bool {
    let word = |at: u32| Some(u64::from_le_bytes(cx.bytes(vtable.checked_add(at)?, 8)?.try_into().ok()?));
    word(0) == Some(0)
        && word(8).is_some_and(|size| (1..=16).contains(&size))
        && word(0x10).is_some_and(|align| matches!(align, 1 | 2 | 4 | 8))
        && cx.ptr_at(vtable + 0x18).is_some_and(|f| is_function(cx, f))
}

/// Writes what a character counter says: `(out, how many are left) -> out`.
/// It tells none and fewer than none apart right at its start.
fn says_what_is_left(cx: &Ctx) -> Pick {
    let code = only_using(cx, &[CLOSE_TO_LIMIT, AT_LIMIT, OVER_LIMIT])?;
    let test = code.ins.iter().position(|i| i.flow_control() != FlowControl::Next).ok_or(Missing)?;
    let text_at = |jump: &Instruction, text: &str| {
        let from = u32::try_from(jump.near_branch64()).ok().and_then(|to| code.index_of(to));
        let block = from.map_or(&[][..], |n| &code.ins[n..]);
        let block = block.iter().take_while(|i| i.flow_control() == FlowControl::Next);
        block.filter_map(lea_target).any(|t| cx.refs.strings(text).contains(&t))
    };
    let ok = test > 0
        && matches!(&code.ins[test - 1..], [t, at, over, ..] if {
            (t.mnemonic(), t.op0_register(), t.op1_register()) == (Mnemonic::Test, Register::RDX, Register::RDX)
                && (at.mnemonic(), over.mnemonic()) == (Mnemonic::Je, Mnemonic::Jle)
                && text_at(at, AT_LIMIT)
                && text_at(over, OVER_LIMIT)
        });
    let returns_out = copied(&code, Register::RCX).is_some_and(|out| code.ins.iter().any(|i| copies(std::slice::from_ref(i), Register::RAX, out)));
    // It turns the number into a float in xmm0, which counts as a read of it.
    let params = Flow::of(&code).and_then(|f| f.params(cx)).ok_or(Missing)?;
    let two = params.registers == [true, true, false, false] && params.stack.is_empty();
    (ok && returns_out && movable(&code) && two).then_some(code.begin).ok_or(Missing)
}

/// Whether a hook can move what it overwrites. That is less than the recorded
/// bytes, in which this function already branches.
fn movable(code: &Code) -> bool {
    const JUMP: u64 = 14;
    let start = code.begin as u64;
    let mut moved = code.ins.iter().take_while(|i| i.ip() < start + JUMP);
    moved.all(|i| i.flow_control() == FlowControl::Next && !i.is_ip_rel_memory_operand()) && !code.jumps_into(&(start..start + JUMP))
}

/// Draws the counter of the message box: `(out, pane, channel, context)`. Of
/// all that draw a counter, it is the one that asks for the pane's box.
fn counter(cx: &Ctx, sites: &Sites, hosts: &BTreeSet<u32>, submit: &Submit) -> Pick {
    let calls = hosts.iter().flat_map(|&h| cx.real_sites(sites, h));
    let begins: BTreeSet<u32> = calls.filter_map(|at| Some(cx.pdata.containing(at)?.begin)).collect();
    let of_our_box = |code: &Code| {
        let (Some(pane), Some(context)) = (copied(code, Register::RDX), copied(code, Register::R9)) else { return false };
        code.calls().iter().filter(|c| c.target == submit.get_entity).any(|c| {
            let args = code.args(c.index);
            let read = |reg| last_write(args, reg).and_then(load).map(|l| (l.base, l.offset, l.size));
            let app = args.iter().filter_map(load).any(|l| (l.base, l.offset, l.size) == (context, 0, 8));
            app && read(Register::RDX) == Some((pane, submit.text_box, 4)) && read(Register::R8) == Some((pane, submit.text_box + 4, 4))
        })
    };
    let code = only(begins.into_iter().filter_map(|b| cx.code(b)).filter(of_our_box))?;
    (code.has_movable_prologue() && takes(cx, &code, 4)).then_some(code.begin).ok_or(Missing)
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::*;
    use crate::report::Status::{Ambiguous, Found};
    use Op::{Call, Jmp, Lea};

    const ROLES: [(&str, &str); 10] = [
        ("composer.submit", "submit"),
        ("composer.too_long", "too_long"),
        ("composer.send_task", "spawn"),
        ("composer.send_poll", "poll"),
        ("composer.replace", "replace"),
        ("composer.entity", "get"),
        ("composer.update", "update"),
        ("composer.next_frame", "push"),
        ("composer.counter", "counter"),
        ("composer.counter_text", "says"),
    ];

    /// The first function in the image, so that its address is known.
    const CUT_FN: u32 = 0x1000;
    const RET: &[u8] = &[0xC3];
    /// Room for a hook.
    const PAD: &[u8] = &[0x90; 32];
    const NONCE: &[u8] = &[0x4D, 0x89, 0xA0, 0x80, 0, 0, 0]; // mov [r8+80h],r12
    const CHANNEL: &[u8] = &[0x49, 0x89, 0x80, 0x88, 0, 0, 0]; // mov [r8+88h],rax
    const PENDING_OUT: &[u8] = &[0xC7, 0x03, 0xFE, 0xFF, 0xFF, 0xFF]; // mov dword [rbx],-2
    const BOX_HIGH: &[u8] = &[0x45, 0x8B, 0x87, 0xAC, 0x1A, 0, 0]; // mov r8d,[r15+1AACh]
    const TEXT_LEN: &[u8] = &[0x4D, 0x8B, 0x6D, 0x40]; // mov r13,[r13+40h]
    const LIST: &[u8] = &[0x48, 0x8B, 0x9E, 0xB8, 0x3A, 0, 0]; // mov rbx,[rsi+3AB8h]
    const SELECTION_END: &[u8] = &[0x4C, 0x8B, 0x86, 0xC8, 1, 0, 0]; // mov r8,[rsi+1C8h]
    const FLAG: &[u8] = &[0xC6, 0x44, 0x24, 0x28, 2]; // mov byte [rsp+28h],2

    const COUNTERS_BOX: &[u8] = &[0x41, 0x8B, 0x97, 0xA8, 0x1A, 0, 0]; // mov edx,[r15+1AA8h]
    const OVER: &[u8] = &[0x7E, 0x19]; // jle fewer

    /// The counter's texts, for none left, fewer than none, and some.
    fn says(some: u32, none: u32, fewer: u32) -> Vec<Op> {
        vec![
            b(&[0x48, 0x89, 0xCE]), // mov rsi,rcx
            b(&PAD[..14]),
            b(&[0x48, 0x85, 0xD2, 0x74, 0x10]), // test rdx,rdx; je none
            b(OVER),
            Lea(Reg::Rax, some),
            b(&[0xF2, 0x48, 0x0F, 0x2A, 0xC2]), // cvtsi2sd xmm0,rdx
            b(RET),
            b(&[0x90]),
            Lea(Reg::Rax, none),
            b(&[0xEB, 0x09]), // jmp end
            b(&[0x90; 2]),
            Lea(Reg::Rax, fewer),
            b(&[0x48, 0x89, 0xF0, 0xC3]), // end: mov rax,rsi; ret
        ]
    }

    fn image() -> Image {
        let mut i = Image::default();
        let limits = [CLOSE_TO_LIMIT, AT_LIMIT, OVER_LIMIT].map(|t| i.string(t));
        let [send, text_box, paste, cut, frames] = [SEND, BOX, PASTE_PLAIN, CUT, FRAMES].map(|t| i.string(t));
        let task = i.vtable(&[(0x18, "poll")]);
        let closure = i.words(&[0, 4, 2, Image::pointer(CUT_FN)]);
        let named = i.vtable(&[(0, "other")]);
        for name in ["other", "drop"] {
            i.func(name, vec![b(&[0x48, 0x8B, 0x01, 0xC3])]); // mov rax,[rcx]
        }
        // The task and what starts it.
        i.func("poll", vec![
            b(&[0x48, 0x89, 0xCB, 0x49, 0x89, 0xD4, 0x4C, 0x89, 0xC6]), // mov rbx,rcx; mov r12,rdx; mov rsi,r8
            b(PAD),
            b(&[0x49, 0x8B, 0x94, 0x24, 0x80, 0, 0, 0]), // mov rdx,[r12+80h]
            b(&[0x49, 0x8B, 0xBC, 0x24, 0x88, 0, 0, 0]), // mov rdi,[r12+88h]
            b(PENDING_OUT),
            b(RET),
        ]);
        i.func("boxed", vec![Lea(Reg::Rax, task), b(&[0x48, 0x89, 0x46, 0x08]), Lea(Reg::Rax, send), b(RET)]);
        i.func("spawn", vec![
            b(&[0x4C, 0x89, 0xCE, 0x4C, 0x89, 0xC7, 0x48, 0x89, 0xCB, 0x48, 0x8B, 0x02]), // rsi=r9; rdi=r8; rbx=rcx; rax=[rdx]
            b(PAD),
            Call("boxed"),
            b(RET),
        ]);
        i.func("nonce", vec![b(&[0x31, 0xC0, 0xC3])]);
        i.func("sender", vec![
            b(&[0x48, 0x89, 0x55, 0x10]), // mov [rbp+10h],rdx
            Call("nonce"),
            b(&[0x90, 0x49, 0x89, 0xC4]), // nop; mov r12,rax
            Call("other"),
            b(&[0x4C, 0x8D, 0x45, 0x20]), // lea r8,[rbp+20h]
            b(NONCE),
            b(&[0x48, 0x8B, 0x45, 0x18, 0x49, 0x89, 0x40, 0x70]), // rax=[rbp+18h]; [r8+70h]=rax
            b(&[0x48, 0x8B, 0x45, 0x10]),                         // mov rax,[rbp+10h]
            b(CHANNEL),
            Call("spawn"),
            b(RET),
        ]);
        i.func("mid1", vec![Call("sender"), b(RET)]);
        i.func("mid2", vec![Call("mid1"), b(RET)]);
        i.func("submit", vec![
            b(&[0x4C, 0x89, 0xCB, 0x4D, 0x89, 0xC4, 0x89, 0xD6, 0x49, 0x89, 0xCF]), // rbx=r9; r12=r8; esi=edx; r15=rcx
            b(PAD),
            b(&[0x4D, 0x8B, 0x77, 0x08]),       // mov r14,[r15+8]
            b(&[0x48, 0x8B, 0x0B]),             // mov rcx,[rbx]
            b(&[0x48, 0x83, 0xC1, 0x28]),       // add rcx,28h
            b(&[0x41, 0x8B, 0x97, 0xA8, 0x1A, 0, 0]), // mov edx,[r15+1AA8h]
            b(BOX_HIGH),
            Call("get"),
            b(&[0x49, 0x89, 0xC5, 0x4D, 0x8B, 0x75, 0x38]), // mov r13,rax; mov r14,[r13+38h]
            b(TEXT_LEN),
            Call("other"),
            b(&[0x48, 0x8B, 0x41, 0x10, 0x48, 0x8D, 0x55, 0xE0]), // mov rax,[rcx+10h]; lea rdx,[rbp-20h]
            b(&[0x48, 0x89, 0x42, 0x10, 0x0F, 0x10, 0x01, 0x0F, 0x29, 0x02]), // [rdx+10h]=rax; xmm0=[rcx]; [rdx]=xmm0
            b(&[0x4C, 0x89, 0xF9, 0x49, 0x89, 0xD8]), // mov rcx,r15; mov r8,rbx
            Call("too_long"),
            Call("mid2"),
            b(RET),
        ]);
        i.func("enter", vec![b(&[0x48, 0x89, 0xF1, 0x31, 0xD2, 0x49, 0x89, 0xF8, 0x49, 0x89, 0xD9]), Call("submit"), b(RET)]); // rcx=rsi; edx=0; r8=rdi; r9=rbx
        i.leaf("force", vec![Jmp("submit")]);
        i.func("too_long", vec![b(PAD), b(&[0xFF, 0xE0])]); // jmp rax
        i.func("get", vec![b(&[0x48, 0x8B, 0x01, 0x89, 0xD0, 0x44, 0x89, 0xC0, 0xC3])]); // rax=[rcx]; eax=edx; eax=r8d
        // Changing the box.
        i.func("update", vec![
            b(&[0x48, 0x8B, 0x01, 0x48, 0x8B, 0x02, 0x4C, 0x89, 0xC0, 0x4C, 0x89, 0xC8]), // read rcx, rdx, r8, r9
            b(&[0x48, 0x8B, 0x44, 0x24, 0x28, 0x48, 0x8B, 0x44, 0x24, 0x30, 0xC3]),       // and [rsp+28h], [rsp+30h]
        ]);
        i.func("user", vec![
            Lea(Reg::Rax, named),
            b(&[0x48, 0x89, 0x44, 0x24, 0x28, 0x48, 0x89, 0x5C, 0x24, 0x20]), // [rsp+28h]=rax; [rsp+20h]=rbx
            Lea(Reg::R8, text_box),
            with32(&[0x41, 0xB9], BOX.len() as u32, &[]), // mov r9d,len
            b(&[0x48, 0x89, 0xF1]),
            Call("update"),
            // A panic with the name, but without a closure.
            Lea(Reg::R8, text_box),
            with32(&[0x41, 0xB9], BOX.len() as u32, &[]),
            Call("other"),
            b(RET),
        ]);
        i.func("menu", vec![
            Lea(Reg::Rdx, cut),
            with32(&[0x41, 0xB8], 3, &[]), // mov r8d,3
            Call("other"),
            Lea(Reg::Rax, CUT_FN),
            Call("other"),
            Lea(Reg::Rdx, paste),
            Call("other"),
            b(RET),
        ]);
        i.func("aa_cut", vec![
            b(&[0x48, 0x89, 0xCE]), // mov rsi,rcx
            Call("other"),
            b(&[0x48, 0x8B, 0x96, 0xC0, 1, 0, 0]), // mov rdx,[rsi+1C0h]
            b(SELECTION_END),
            Call("splice"),
            b(RET),
        ]);
        i.func("splice", vec![b(RET)]);
        i.func("replace", vec![
            b(&[0x48, 0x83, 0xEC, 0x48]),                                                                         // sub rsp,48h
            b(&[0x48, 0x8B, 0x44, 0x24, 0x70, 0x4C, 0x8B, 0x54, 0x24, 0x78]),                                     // rax=[rsp+70h]; r10=[rsp+78h]
            b(&[0x4C, 0x89, 0x54, 0x24, 0x38, 0x48, 0x89, 0x44, 0x24, 0x20, 0xC6, 0x44, 0x24, 0x30, 0]),           // [rsp+38h]=r10; [rsp+20h]=rax; b[rsp+30h]=0
            b(FLAG),
            Call("splice"),
            b(&[0x90, 0x48, 0x83, 0xC4, 0x48, 0xC3]),
        ]);
        i.func("splice", vec![b(&[0x48, 0x8B, 0x01, 0x48, 0x89, 0xD0, 0x4C, 0x89, 0xC0, 0x4C, 0x89, 0xC8, 0xC3])]);
        // The next frame.
        i.func("frames", vec![Lea(Reg::Rdx, frames), Call("wake"), Call("wake"), Call("drop"), b(RET)]);
        i.func("wake", vec![b(&[0x48, 0x8B, 0x01, 0xC3])]);
        i.func("push", push(closure));
        // The counter, and that of another box.
        i.func("says", says(limits[0], limits[1], limits[2]));
        let host = i.string(COUNTER_HOST);
        for name in ["host", "host2"] {
            i.func(name, vec![Lea(Reg::Rcx, host), Call("says"), b(RET)]);
        }
        for (name, text_box) in [("counter", COUNTERS_BOX), ("counter2", &[0x41, 0x8B, 0x97, 0xB8, 0x1A, 0, 0])] {
            i.func(name, vec![
                b(&[0x4D, 0x89, 0xCE, 0x4C, 0x89, 0xC6, 0x49, 0x89, 0xD7, 0x49, 0x89, 0xCC]), // r14=r9; rsi=r8; r15=rdx; r12=rcx
                b(PAD),
                b(&[0x49, 0x8B, 0x0E, 0x48, 0x83, 0xC1, 0x28]), // mov rcx,[r14]; add rcx,28h
                b(text_box),
                b(BOX_HIGH),
                Call("get"),
                b(&[0x4C, 0x89, 0xE1]), // mov rcx,r12
                Call("host"),
                b(RET),
            ]);
        }
        i
    }

    /// Adds a closure with this vtable to the window's list.
    fn push(vtable: u32) -> Vec<Op> {
        vec![
            b(&[0x56, 0x53, 0x48, 0x83, 0xEC, 0x28, 0x48, 0x89, 0xCE]), // push rsi; push rbx; sub rsp,28h; mov rsi,rcx
            b(LIST),
            b(&[0x48, 0x83, 0x7B, 0x10, 0, 0x75, 0]),                   // cmp qword [rbx+10h],0; jne
            b(&[0x48, 0xC7, 0x43, 0x10, 0xFF, 0xFF, 0xFF, 0xFF]),       // mov qword [rbx+10h],-1
            b(&[0x48, 0x8B, 0x7B, 0x28, 0x48, 0x3B, 0x7B, 0x18]),       // mov rdi,[rbx+28h]; cmp rdi,[rbx+18h]
            b(&[0x48, 0x8B, 0x43, 0x20]),                               // mov rax,[rbx+20h]
            Lea(Reg::Rdx, vtable),
            b(&[0x48, 0x89, 0x54, 0x08, 0x08]),                         // mov [rax+rcx+8],rdx
            b(&[0x48, 0x89, 0x7B, 0x28, 0x48, 0xFF, 0x43, 0x10]),       // mov [rbx+28h],rdi; inc qword [rbx+10h]
            Call("other"),
            with32(&[0x48, 0x81, 0xC6], 0x3980, &[]),                   // add rsi,3980h
            b(&[0x48, 0x89, 0xF1, 0x48, 0x83, 0xC4, 0x28, 0x5B, 0x5E]), // mov rcx,rsi; add rsp,28h; pop rbx; pop rsi
            Jmp("wake"),
        ]
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    /// `missing` are not found after the change, and all others still are.
    fn assert_lost(what: &str, missing: &[&str], change: impl Fn(&mut Image)) {
        let r = run(change);
        for (role, _) in ROLES {
            assert_eq!(r.status(role) != Found, missing.contains(&role), "{what}: {role} {:?}", r.status(role));
        }
    }

    // The counter is known by the box that `submit` reads.
    const SENDING: &[&str] = &["composer.submit", "composer.too_long", "composer.entity", "composer.send_task", "composer.send_poll", "composer.counter"];
    const SUBMIT: &[&str] = &["composer.submit", "composer.too_long", "composer.entity", "composer.counter"];

    #[test]
    fn finds_everything() {
        let r = run(|_| {});
        for (role, name) in ROLES {
            r.assert_at(role, name);
        }
        let constants: Vec<_> = r.located.constants.iter().filter(|(k, _)| k.starts_with("composer.")).map(|(k, v)| (&k[9..], *v)).collect();
        assert_eq!(constants, [("box", 0x1AA8), ("callbacks", 0x3AB8), ("channel", 8), ("entities", 0x28), ("nonce", 0x80), ("selection", 0x1C0), ("task_channel", 0x88), ("text", 0x38)]);
    }

    #[test]
    fn the_task_must_keep_nonce_and_channel_where_it_reads_them() {
        assert_lost("another nonce place", SENDING, |i| i.replace("sender", b(NONCE), b(&[0x4D, 0x89, 0x60, 0x60])));
        assert_lost("no channel", SENDING, |i| i.replace("sender", b(CHANNEL), b(&[0x90])));
        assert_lost("another result", SENDING, |i| i.replace("poll", b(PENDING_OUT), b(&[0xC7, 0x03, 0xFF, 0xFF, 0xFF, 0xFF])));
        assert_lost("started from two places", SENDING, |i| i.func("sender2", vec![Call("spawn"), b(RET)]));
        assert_lost("not hookable", SENDING, |i| i.ops("spawn").insert(0, b(RET)));
    }

    #[test]
    fn submit_must_look_as_known() {
        assert_lost("not one id", SUBMIT, |i| i.replace("submit", b(BOX_HIGH), b(&[0x45, 0x8B, 0x87, 0xB0, 0x1A, 0, 0])));
        assert_lost("text without length", SUBMIT, |i| i.replace("submit", b(TEXT_LEN), b(&[0x4D, 0x8B, 0x6D, 0x48])));
        assert_lost("two possible channels", SUBMIT, |i| i.ops("submit").insert(2, b(&[0x4D, 0x8B, 0x77, 0x10])));
        assert_lost("no alert", SUBMIT, |i| i.remove_call("submit", "too_long"));
        assert_lost("the alert is shared", SUBMIT, |i| i.func("another", vec![Call("too_long"), b(RET)]));
        assert_lost("two callers", SUBMIT, |i| i.func("enter2", vec![Call("submit"), b(RET)]));
        assert_lost("too far up", SUBMIT, |i| {
            i.retarget("mid2", 0, "mid3");
            i.func("mid3", vec![Call("mid4"), b(RET)]);
            i.func("mid4", vec![Call("mid1"), b(RET)]);
        });
    }

    #[test]
    fn the_counter_is_that_of_our_box() {
        const BOTH: &[&str] = &["composer.counter", "composer.counter_text"];
        assert_lost("another box", &["composer.counter"], |i| i.replace("counter", b(COUNTERS_BOX), b(&[0x41, 0x8B, 0x97, 0xB0, 0x1A, 0, 0])));
        assert_lost("shows nothing", &["composer.counter"], |i| i.remove_call("counter", "host"));
        assert_lost("not hookable", &["composer.counter"], |i| i.ops("counter").insert(0, b(RET)));
        assert_lost("none and fewer are not told apart", BOTH, |i| i.replace("says", b(OVER), b(&[0x7F, 0x19])));
        assert_lost("fewer than none says something else", BOTH, |i| i.replace("says", b(OVER), b(&[0x7E, 0x0E])));
        let r = run(|i| {
            let again = i.ops("counter").clone();
            i.func("counter3", again);
        });
        assert_eq!(r.status("composer.counter"), Ambiguous);
    }

    #[test]
    fn replace_only_passes_its_parameters_on() {
        assert_lost("another flag", &["composer.replace"], |i| i.replace("replace", b(FLAG), b(&[0xC6, 0x44, 0x24, 0x28, 1])));
        assert_lost("changes one", &["composer.replace"], |i| i.ops("replace").insert(1, b(&[0x31, 0xD2])));
        assert_lost("cuts no selection", &["composer.replace"], |i| i.replace("aa_cut", b(SELECTION_END), b(&[0x4C, 0x8B, 0x86, 0xD0, 1, 0, 0])));
        let r = run(|i| {
            let again = i.ops("replace").clone();
            i.func("replace2", again);
        });
        assert_eq!(r.status("composer.replace"), Ambiguous);
    }

    #[test]
    fn update_is_one_function_for_all() {
        let r = run(|i| {
            let (mut again, update) = (i.ops("user").clone(), i.ops("update").clone());
            again.iter_mut().filter(|o| **o == Call("update")).for_each(|o| *o = Call("update2"));
            i.func("user2", again);
            i.func("update2", update);
        });
        assert_eq!(r.status("composer.update"), Ambiguous);
    }

    #[test]
    fn next_frame_adds_exactly_one_plain_closure() {
        const ROLE: &[&str] = &["composer.next_frame"];
        assert_lost("no check", ROLE, |i| drop(i.ops("push").remove(2)));
        assert_lost("not in use", ROLE, |i| drop(i.ops("push").remove(3)));
        assert_lost("no wake-up", ROLE, |i| i.replace("push", Jmp("wake"), Jmp("other")));
        assert_lost("something to drop", ROLE, |i| {
            let vtable = i.vtable(&[(0, "drop"), (0x18, "other")]);
            i.func("push", push(vtable));
        });
        // Several alike are fine, unless they disagree about the place.
        let second = |i: &mut Image| {
            let again = i.ops("push").clone();
            i.func("push2", again);
        };
        run(second).assert_at("composer.next_frame", "push");
        let r = run(|i| {
            second(i);
            i.replace("push2", b(LIST), b(&[0x48, 0x8B, 0x9E, 0xC0, 0x3A, 0, 0]));
        });
        assert_eq!(r.status("composer.next_frame"), Ambiguous);
    }
}
