//! The bar with buttons at the right of a message under the pointer
//! (`messages.bar_*`): how Discord makes a button and puts it there, what runs
//! for a click, and where the bar keeps whether one may reply. Also where a
//! message has its author.

use std::collections::BTreeSet;

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::super::code::{copies, last_write, lea_target, sets, stacks, store, Code, Value};
use super::super::signature::{passes, takes};
use super::super::{only, Ctx, Picks};
use super::messages::{agree, callers, is_box, PANE};
use super::{Area, Find, Finish};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

/// The element id of a button's tooltip.
const TOOLTIP: &str = "bar-text-{}-{}";
/// The names of two buttons' texts and ids.
const ADD_REACTION: &str = "ADD_REACTION";
const REPLY: &str = "hover-bar-reply";
/// The name Discord counts a drawn bar under.
const BAR: &str = "MessageHoverBar";

const ROLES: [&str; 4] = ["messages.bar_button", "messages.bar_add", "messages.bar_react", "messages.bar_press"];

/// Draws the whole bar.
const DRAW: &str = "messages.bar";
/// Where the bar's model says whether to show each button, in their order.
const SHOWS: [&str; 8] = [
    "messages.bar_shows_react",
    "messages.bar_shows_edit",
    "messages.bar_shows_reply",
    "messages.bar_shows_forward",
    "messages.bar_shows_new_thread",
    "messages.bar_shows_thread",
    "messages.bar_shows_delete",
    "messages.bar_shows_more",
];

pub(super) const AREA: Area = Area {
    roles: &["messages.bar_button", "messages.bar_add", "messages.bar_react", "messages.bar_press", DRAW],
    strings: &[TOOLTIP, ADD_REACTION, REPLY, BAR, PANE],
    icons: &["At"],
    find: Find::Callers(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("messages.bar_button", 0x7E998EB),
        ("messages.bar_add", 0xA0055AD),
        ("messages.bar_react", 0x7E659AA),
        ("messages.bar_press", 0x657ACD0),
        (DRAW, 0x7DD6D1F),
    ],
    leaves: &[],
    constants: &[
        ("icon.At", 38),
        ("messages.author", 0x1D0),
        ("messages.author_id", 0x38),
        ("messages.bar_reply", 0x67),
        ("messages.bar_message", 0x58),
        ("messages.bar_shows_quick", 0x31),
        ("messages.bar_shows_react", 0x64),
        ("messages.bar_shows_edit", 0x65),
        ("messages.bar_shows_reply", 0x66),
        ("messages.bar_shows_forward", 0x69),
        ("messages.bar_shows_new_thread", 0x32),
        ("messages.bar_shows_thread", 0x33),
        ("messages.bar_shows_delete", 0x34),
        ("messages.bar_shows_more", 0x35),
    ],
    hooked: &["messages.bar_react", "messages.bar_press", DRAW],
};

/// Context, name and its length, icon, text, action, danger, whether it can be
/// clicked.
const BUTTON_PARAMS: usize = 8;
/// Parent, whether to show the button, the context.
const ONE_BUTTON_PARAMS: usize = 3;
/// Chat, action, message id, place, window, app.
const PRESS_PARAMS: usize = 6;
/// Ruscord's buttons use these numbers of Discord's actions, so each must be one.
const ACTIONS: std::ops::RangeInclusive<u64> = 2..=7;
/// The tag of a text that is shared, and so must be counted.
const SHARED_TEXT: u64 = 0x19;
/// What one may do with a message: the byte for replying.
const MAY_REPLY: u64 = 4;
const MESSAGE: u64 = 0x2B0;
/// A boxed closure of three references, and `call_mut` in its vtable.
const CLOSURE: (u64, u64) = (0x18, 8);
const CALL_MUT: u32 = 0x20;

struct Start {
    button: Result<Code, Status>,
    react: Result<Code, Status>,
    reply: Result<Code, Status>,
}

fn find(cx: &Ctx) -> Box<dyn Finish> {
    let button = only(cx.functions_using(TOOLTIP).into_iter().filter(|c| makes_button(cx, c)));
    let one = |text: &str| {
        let at = button.as_ref().map_err(|e| *e)?.begin;
        only(cx.functions_using(text).into_iter().filter(|c| calls(c, at)))
    };
    let (react, reply) = (one(ADD_REACTION), one(REPLY));
    Box::new(Start { button, react, reply })
}

impl Finish for Start {
    fn callers_of(&self) -> Vec<u32> {
        [&self.button, &self.react].into_iter().flatten().map(|c| c.begin).collect()
    }

    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        let role = |name: &str| out.functions.get(name).copied().unwrap_or(Err(Status::Missing));
        let (allowed, find, drop) = (role("messages.allowed"), role("messages.find"), role("messages.drop_message"));
        let drawn = self.drawn(cx, sites);
        out.functions.insert(DRAW, drawn.as_ref().map(|d| d.0).map_err(|e| *e));
        out.constants.extend(drawn.into_iter().flat_map(|d| d.1));
        let bar = self.bar(cx, sites, allowed);
        let author = find.and_then(|f| agree(callers(cx, sites, f).iter().flat_map(|c| authors(c, drop.ok()))));
        super::fill(out, &ROLES, bar.map(|b| b.0));
        let constants = [
            ("messages.bar_reply", bar.ok().map(|b| b.1)),
            ("messages.author", author.ok().map(|a| a.0)),
            ("messages.author_id", author.ok().map(|a| a.1)),
        ];
        out.constants.extend(constants.into_iter().filter_map(|(name, v)| Some((name.to_string(), v?))));
    }
}

impl Start {
    /// What draws the bar, and where its model has the message's id and what
    /// to show.
    fn drawn(&self, cx: &Ctx, sites: &[(u32, u32)]) -> Result<(u32, Vec<(String, u32)>), Status> {
        let get = |c: &Result<Code, Status>| c.as_ref().map(|c| c.begin).map_err(|e| *e);
        let (button, react, reply) = (get(&self.button)?, get(&self.react)?, get(&self.reply)?);
        let bar = only(callers(cx, sites, react).into_iter().filter(|c| calls(c, reply)))?;
        let at = hideable(cx, &bar, [button, react, reply]).ok_or(Status::Missing)?;
        Ok((bar.begin, at.into_iter().map(|(name, at)| (name.to_string(), at)).collect()))
    }

    fn bar(self, cx: &Ctx, sites: &[(u32, u32)], allowed: Result<u32, Status>) -> Result<([u32; 4], u32), Status> {
        let (button, react, reply) = (self.button?, self.react?, self.reply?);
        let numbers: BTreeSet<u64> = callers(cx, sites, button.begin).iter().flat_map(|c| actions(c, button.begin)).collect();
        if !ACTIONS.into_iter().all(|n| numbers.contains(&n)) {
            return Err(Status::Missing);
        }
        let add = adds_button(cx, &react, button.begin).ok_or(Status::Missing)?;
        let bar = only(callers(cx, sites, react.begin).into_iter().filter(|c| calls(c, reply.begin)))?;
        let shown = shows(&bar, react.begin, reply.begin).ok_or(Status::Missing)?;
        let allowed = allowed?;
        let model = only(cx.functions_using(BAR).into_iter().filter(|c| calls(c, allowed)))?;
        let may = may_reply(&model, allowed, shown).ok_or(Status::Missing)?;
        let press = only(cx.functions_using(PANE).into_iter().filter(|c| is_press(cx, c)))?;
        Ok(([button.begin, add, react.begin, press.begin], may))
    }
}

fn calls(code: &Code, target: u32) -> bool {
    code.calls().iter().any(|c| c.target == target)
}

/// `[base+offset]` and its size, if `ins` reads or compares memory there.
fn memory(ins: &Instruction) -> Option<(Register, u64, usize)> {
    let has = [ins.op0_kind(), ins.op1_kind()].contains(&OpKind::Memory) && ins.memory_index() == Register::None;
    has.then(|| (ins.memory_base(), ins.memory_displacement64(), ins.memory_size().size()))
}

/// `mov reg,[base+offset]`: the register, and the place.
fn load(ins: &Instruction) -> Option<(Register, (Register, u64, usize))> {
    (ins.mnemonic() == Mnemonic::Mov && ins.op1_kind() == OpKind::Memory).then(|| Some((ins.op0_register(), memory(ins)?)))?
}

/// `fn(context, name, length, icon, text, action, danger, enabled)`: the third
/// word of the context points to the message's id, the fourth to the action
/// that is open.
fn makes_button(cx: &Ctx, code: &Code) -> bool {
    let through = |offset: u64, size: usize| {
        code.ins.iter().enumerate().any(|(at, ins)| {
            let Some((pointer, (_, _, 8))) = load(ins).filter(|l| l.1 .1 == offset && l.1 .0 != Register::RBP) else { return false };
            let rest = &code.ins[at + 1..];
            let kept = rest.iter().position(|i| last_write(std::slice::from_ref(i), pointer).is_some()).map_or(rest, |end| &rest[..=end]);
            kept.iter().any(|i| memory(i) == Some((pointer, 0, size)))
        })
    };
    let counted = code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Cmp && memory(i).is_some_and(|m| (m.1, m.2) == (0, 1)) && i.try_immediate(1).ok() == Some(SHARED_TEXT));
    takes(cx, code, BUTTON_PARAMS) && counted && through(0x10, 8) && through(0x18, 1)
}

/// The numbers of the actions that `code` makes buttons for.
fn actions(code: &Code, button: u32) -> BTreeSet<u64> {
    let made = code.calls().into_iter().filter(|c| c.target == button);
    made.flat_map(|c| ACTIONS.filter(move |&n| stacks(code.args(c.index), Some(0x28), 1, n))).collect()
}

/// If `code` adds one button to a bar, `fn(parent, &show, &&context)`: what puts
/// a button in its parent.
fn adds_button(cx: &Ctx, code: &Code, button: u32) -> Option<u32> {
    let calls = code.calls();
    let made = calls.iter().find(|c| c.target == button)?;
    let args = code.args(made.index);
    let context = last_write(args, Register::RCX).and_then(load).filter(|l| (l.1 .1, l.1 .2) == (0, 8))?.1 .0;
    let add = calls.last()?;
    let last = code.args(add.index);
    let parent = last_write(last, Register::RCX).filter(|i| i.op1_kind() == OpKind::Register)?.op1_register();
    let before = &code.ins[..made.index];
    let ok = code.has_movable_prologue()
        && takes(cx, code, ONE_BUTTON_PARAMS)
        && asks(code)
        && passes(args, BUTTON_PARAMS)
        && copies(before, context, Register::R8)
        && copies(before, parent, Register::RCX)
        && copies(last, Register::RDX, Register::RAX)
        && cx.code(add.target).is_some_and(|c| takes(cx, &c, 2));
    ok.then_some(add.target)
}

/// Where the bar's model says whether to show "Reply". The model must also be
/// the first word of the context, which has four.
fn shows(bar: &Code, react: u32, reply: u32) -> Option<u32> {
    let calls = bar.calls();
    let at = |target: u32| calls.iter().find(|c| c.target == target).map(|c| c.index);
    if at(react)? > at(reply)? {
        return None;
    }
    let (_, (model, offset, _)) = bar.args(at(reply)?).iter().filter_map(load).find(|l| l.1 .2 == 1)?;
    let stores: Vec<_> = bar.ins[..at(react)?].iter().filter_map(store).collect();
    let first = stores.iter().find(|s| (s.offset, s.value) == (0, Value::Reg(model)))?;
    let has = |offset: i64| stores.iter().any(|s| (s.base, s.offset, s.size) == (first.base, offset, 8));
    (has(8) && has(0x10) && has(0x18)).then(|| u32::try_from(offset).ok())?
}

/// Whether `code` adds a button only if the byte its second parameter points to
/// is 1.
fn asks(code: &Code) -> bool {
    code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Cmp && memory(i) == Some((Register::RDX, 0, 1)) && i.try_immediate(1).ok() == Some(1))
}

/// `fn(model, style, flag)` draws the bar. All that decides whether a button is
/// there is a byte of the model each, and one for the emojis before them. The
/// model also has the message's id, to which the context has a pointer.
fn hideable(cx: &Ctx, bar: &Code, [button, react, reply]: [u32; 3]) -> Option<Vec<(&'static str, u32)>> {
    let calls_in_bar = bar.calls();
    let makes = |target: u32| cx.code(target).is_some_and(|c| calls(&c, button) && asks(&c));
    let buttons: Vec<_> = calls_in_bar.iter().filter(|c| makes(c.target)).collect();
    if buttons.len() != SHOWS.len() || (buttons[0].target, buttons[2].target) != (react, reply) {
        return None;
    }
    let shown = |index: usize| bar.args(index).iter().filter_map(load).map(|l| l.1).find(|l| l.2 == 1);
    let (model, ..) = shown(buttons[0].index)?;
    let bytes = buttons.iter().map(|c| shown(c.index).filter(|l| l.0 == model).map(|l| l.1)).collect::<Option<Vec<_>>>()?;

    let before = &bar.ins[..buttons[0].index];
    let tested = |at: usize, reg: Register| {
        let test = before[at + 1..].iter().position(|i| i.mnemonic() == Mnemonic::Test && (i.op0_register(), i.op1_register()) == (reg, reg));
        test.is_some_and(|n| last_write(&before[at + 1..at + 1 + n], reg).is_none())
    };
    let quick = only(before.iter().enumerate().filter_map(|(at, i)| load(i).filter(|l| (l.1 .0, l.1 .2) == (model, 1) && tested(at, l.0))).map(|l| l.1 .1)).ok()?;

    let stores: Vec<_> = before.iter().enumerate().filter_map(|(at, i)| Some((at, store(i)?))).collect();
    let context = stores.iter().find(|(_, s)| (s.offset, s.value) == (0, Value::Reg(model)))?.1.base;
    let (at, pointer) = stores.iter().find_map(|(at, s)| match s.value {
        Value::Reg(r) if (s.base, s.offset, s.size) == (context, 0x10, 8) => Some((*at, r)),
        _ => None,
    })?;
    let (base, offset) = points_to(bar, at, pointer)?;
    let (at, id) = only(stores.iter().filter_map(|(at, s)| match s.value {
        Value::Reg(r) if (s.base, s.offset, s.size) == (base, offset as i64, 8) => Some((*at, r)),
        _ => None,
    }))
    .ok()?;
    let (_, (from, message, 8)) = last_write(&before[..at], id).and_then(load)? else { return None };

    // It is the first parameter, taken before anything else goes in there, and
    // nothing changes it but the end of a path that leaves.
    let start = before.iter().position(|i| last_write(std::slice::from_ref(i), Register::RCX).is_some()).unwrap_or(before.len());
    let kept = copies(&before[..start], model, Register::RCX) && only(before.iter().filter(|i| i.mnemonic() != Mnemonic::Pop && last_write(std::slice::from_ref(*i), model).is_some()).map(|i| i.ip())).is_ok();
    let ok = bar.has_movable_prologue() && takes(cx, bar, 3) && kept && [model, Register::RCX].contains(&from);
    let names = ["messages.bar_message", "messages.bar_shows_quick"].into_iter().chain(SHOWS);
    let all = names.zip([message, quick].into_iter().chain(bytes));
    all.map(|(name, at)| Some((name, u32::try_from(at).ok()?))).collect::<Option<Vec<_>>>().filter(|_| ok)
}

/// Where on the stack a register points before the instruction at `at`.
fn points_to(code: &Code, at: usize, reg: Register) -> Option<(Register, u64)> {
    let write = code.ins[..at].iter().rposition(|i| last_write(std::slice::from_ref(i), reg).is_some())?;
    let ins = &code.ins[write];
    match (ins.mnemonic(), ins.op1_kind()) {
        (Mnemonic::Lea, _) => Some((ins.memory_base(), ins.memory_displacement64())),
        (Mnemonic::Mov, OpKind::Register) => points_to(code, write, ins.op1_register()),
        _ => None,
    }
}

/// Where the bar's model keeps whether one may reply, as `allowed` said.
/// `shown` is less than that: it leaves out one's own messages.
fn may_reply(model: &Code, allowed: u32, shown: u32) -> Option<u32> {
    let call = model.calls().into_iter().find(|c| c.target == allowed)?.index;
    let answers = points_to(model, call, Register::RCX)?;
    let after = || model.ins.iter().enumerate().skip(call + 1);
    let is = |at: usize, reg: Register| points_to(model, at, reg) == Some(answers);
    let read = after().find_map(|(at, i)| load(i).filter(|l| (l.1 .1, l.1 .2) == (MAY_REPLY, 1) && is(at, l.1 .0)).map(|l| (at, l.0)))?;
    let wide = after().find(|(at, i)| *at > read.0 && i.mnemonic() == Mnemonic::Movzx && i.op1_register() == read.1)?;
    let unchanged = |from: usize, to: usize, reg: Register| last_write(&model.ins[from + 1..to], reg).is_none();
    let answer = wide.1.op0_register();
    let stored = |s: &super::super::code::Store| matches!(s.value, Value::Reg(r) if r.full_register() == answer.full_register()) && s.size == 1;
    let (at, put) = after().filter(|(at, _)| *at > wide.0).filter_map(|(at, i)| Some((at, store(i)?))).find(|(_, s)| stored(s))?;
    let beside = after().filter_map(|(_, i)| store(i)).any(|s| (s.base, s.offset, s.size) == (put.base, shown as i64, 1));
    (beside && unchanged(read.0, wide.0, read.1) && unchanged(wide.0, at, answer)).then(|| u32::try_from(put.offset).ok())?
}

/// `fn(chat, action, message id, place, window, app)`: goes to the chat's pane
/// and does what the button's number says.
fn is_press(cx: &Ctx, code: &Code) -> bool {
    let keeps = |reg: Register| code.ins.iter().filter_map(store).any(|s| s.value == Value::Reg(reg));
    let place = code.ins.iter().any(|i| memory(i) == Some((Register::R9, 0, 16)));
    let vtables = code.ins.iter().filter_map(lea_target).filter(|&at| is_box(cx, at, CLOSURE));
    let runs = |at: u32| cx.code(cx.ptr_at(at.checked_add(CALL_MUT)?)?);
    let by_number = |c: &Code| c.calls().iter().filter_map(|c| cx.code(c.target)).any(|c| chooses(&c));
    keeps(Register::DL) && keeps(Register::R8) && place && code.has_movable_prologue() && takes(cx, code, PRESS_PARAMS) && vtables.filter_map(runs).any(|c| by_number(&c))
}

/// Whether a function first jumps to one of many places by its first
/// parameter, which is one byte.
fn chooses(code: &Code) -> bool {
    let start = &code.ins[..code.ins.len().min(8)];
    let byte = start.iter().position(|i| i.mnemonic() == Mnemonic::Movzx && i.op1_register() == Register::CL);
    let jump = start.iter().position(|i| i.mnemonic() == Mnemonic::Jmp && i.op0_kind() == OpKind::Register);
    matches!((byte, jump), (Some(b), Some(j)) if b < j)
}

/// Discord copies a message, reads its author's id and frees the copy: where
/// the message has its author, and where that has the id.
fn authors(code: &Code, drop: Option<u32>) -> Vec<(u32, u32)> {
    let calls = code.calls();
    let read = calls.windows(2).filter(|w| Some(w[1].target) == drop && sets(code.args(w[0].index), Register::R8D, MESSAGE)).filter_map(|w| {
        let loads: Vec<_> = code.ins[w[0].index + 1..w[1].index].iter().filter_map(load).collect();
        let [(author, (copy, at, 8)), (_, (from, id_at, 8))] = loads[..] else { return None };
        let same = from == author && copies(code.args(w[1].index), Register::RCX, copy);
        same.then(|| Some((u32::try_from(at).ok()?, u32::try_from(id_at).ok()?)))?
    });
    read.collect()
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg};
    use super::super::messages::tests::image as messages;
    use super::*;
    use Op::{Call, Lea};
    use Status::{Ambiguous, Found, Missing};

    const RET: &[u8] = &[0xC3];
    const BY_ID: &[u8] = &[0x48, 0x8B, 0x78, 0x10, 0x48, 0x8B, 0x07]; // mov rdi,[rax+10h]; mov rax,[rdi]
    const OPEN: &[u8] = &[0x48, 0x8B, 0x48, 0x18, 0x3A, 0x11]; // mov rcx,[rax+18h]; cmp dl,[rcx]
    const COUNTED: &[u8] = &[0x80, 0x38, 0x19]; // cmp byte [rax],19h
    const ASKED: &[u8] = &[0x80, 0x3A, 0x01]; // cmp byte [rdx],1
    const CONTEXT: &[u8] = &[0x48, 0x8B, 0x0F]; // mov rcx,[rdi]
    const MODEL: &[u8] = &[0x48, 0x89, 0x30]; // mov [rax],rsi
    const SAVE_REPLY: &[u8] = &[0x88, 0x46, 0x67]; // mov [rsi+67h],al
    const MAY: &[u8] = &[0x8A, 0x5A, 0x04]; // mov bl,[rdx+4]
    const KEEP_ACTION: &[u8] = &[0x88, 0x54, 0x24, 0x30]; // mov [rsp+30h],dl
    const BY_NUMBER: &[u8] = &[0x0F, 0xB6, 0xC9]; // movzx ecx,cl
    const READ_AUTHOR: &[u8] = &[0x48, 0x8B, 0x83, 0xD0, 1, 0, 0, 0x4C, 0x8B, 0x78, 0x38]; // mov rax,[rbx+1D0h]; mov r15,[rax+38h]
    const FREE_COPY: &[u8] = &[0x48, 0x89, 0xD9]; // mov rcx,rbx

    /// Makes one button, with action `n`, if the second parameter says so.
    fn one_button(text: u32, n: u8) -> Vec<Op> {
        vec![
            b(&[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x60]), // push rsi, rdi, rbx; sub rsp,60h
            b(&[0x90; 25]),                                 // room for a hook
            b(&[0x48, 0x89, 0xCE]),       // mov rsi,rcx
            b(ASKED),
            b(&[0x4C, 0x89, 0xC7]),       // mov rdi,r8
            Lea(Reg::Rax, text),
            Call("nothing"),
            b(CONTEXT),
            Lea(Reg::Rdx, text),
            // mov [rsp+38h],al; mov [rsp+20h],rbx; mov byte [rsp+30h],0; mov byte [rsp+28h],n; mov r8d,5; mov r9d,16h
            b(&[0x88, 0x44, 0x24, 0x38, 0x48, 0x89, 0x5C, 0x24, 0x20, 0xC6, 0x44, 0x24, 0x30, 0, 0xC6, 0x44, 0x24, 0x28, n]),
            b(&[0x41, 0xB8, 5, 0, 0, 0, 0x41, 0xB9, 0x16, 0, 0, 0]),
            Call("bar_button"),
            b(&[0x48, 0x89, 0xF1, 0x48, 0x89, 0xC2]), // mov rcx,rsi; mov rdx,rax
            Call("bar_add"),
            b(&[0x48, 0x83, 0xC4, 0x60, 0x5B, 0x5F, 0x5E, 0xC3]),
        ]
    }

    // push rsi, rdi, rbx; sub rsp,108h; mov ebx,r8d; mov r14,rdx; mov rsi,rcx
    const BAR_START: &[u8] = &[0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 8, 1, 0, 0, 0x44, 0x89, 0xC3, 0x49, 0x89, 0xD6, 0x48, 0x89, 0xCE];
    const BAR_ID: &[u8] = &[0x48, 0x8B, 0x79, 0x58, 0x48, 0x89, 0x7D, 0x28, 0x4C, 0x8D, 0x6D, 0x28]; // mov rdi,[rcx+58h]; mov [rbp+28h],rdi; lea r13,[rbp+28h]
    const QUICK: &[u8] = &[0x8A, 0x4E, 0x31, 0x84, 0xC9]; // mov cl,[rsi+31h]; test cl,cl
    const BAR_END: &[u8] = &[0x48, 0x81, 0xC4, 8, 1, 0, 0, 0x5B, 0x5F, 0x5E, 0xC3];

    /// Before a call to one of those: show it if the model's byte at `at` is 1.
    fn show(at: u8) -> Op {
        b(&[0x8A, 0x4E, at, 0x88, 0x0A]) // mov cl,[rsi+at]; mov [rdx],cl
    }

    fn image() -> Image {
        let mut i = messages();
        let [tooltip, react, reply, bar, pane] = [TOOLTIP, ADD_REACTION, REPLY, BAR, PANE].map(|t| i.string(t));
        i.func(
            "bar_button",
            vec![
                b(&[0x48, 0x83, 0xEC, 0x48, 0x48, 0x8B, 0x01, 0x48, 0x03, 0x02, 0x4C, 0x01, 0xC0, 0x4C, 0x01, 0xC8]), // uses all four
                b(&[0x48, 0x8B, 0x44, 0x24, 0x70, 0x8A, 0x54, 0x24, 0x78]),                                         // the 5th and 6th
                b(&[0x8A, 0x9C, 0x24, 0x80, 0, 0, 0, 0x8A, 0x9C, 0x24, 0x88, 0, 0, 0]),                             // the last two
                b(COUNTED),
                b(BY_ID),
                b(OPEN),
                Lea(Reg::Rax, tooltip),
                b(&[0x48, 0x83, 0xC4, 0x48, 0xC3]),
            ],
        );
        i.func("bar_add", vec![b(&[0x48, 0x8D, 0x04, 0x11, 0xC3])]);
        i.func("bar_react", one_button(react, 0));
        i.func("bar_reply", one_button(reply, 2));
        let other = i.string("other");
        for (name, n) in [("bar_3", 3), ("bar_4", 4), ("bar_5", 5), ("bar_6", 6), ("bar_7", 7)] {
            i.func(name, one_button(other, n));
        }
        // mov [rax+8],r14; mov [rax+10h],r13; mov [rax+18h],rcx
        let rest = b(&[0x4C, 0x89, 0x70, 8, 0x4C, 0x89, 0x68, 0x10, 0x48, 0x89, 0x48, 0x18]);
        let mut ops = vec![b(BAR_START), b(BAR_ID), b(MODEL), rest, b(QUICK), Call("nothing")];
        let buttons = [(0x64, "bar_react"), (0x65, "bar_3"), (0x66, "bar_reply"), (0x69, "bar_4"), (0x32, "bar_5"), (0x33, "bar_5"), (0x34, "bar_7"), (0x35, "bar_7")];
        ops.extend(buttons.into_iter().flat_map(|(at, name)| [show(at), Call(name)]));
        ops.push(b(BAR_END));
        i.func("bar", ops);
        i.func(
            "model",
            vec![
                Lea(Reg::R8, bar),
                b(&[0x4C, 0x8D, 0x6D, 0x09, 0x4C, 0x89, 0xE9]), // lea r13,[rbp+9]; mov rcx,r13
                Call("allowed"),
                b(&[0x48, 0x8D, 0x55, 0x09]), // lea rdx,[rbp+9]
                b(MAY),
                Call("nothing"),
                b(&[0x0F, 0xB6, 0xC3, 0x89, 0xC1, 0x88, 0x4E, 0x66]), // movzx eax,bl; mov ecx,eax; mov [rsi+66h],cl
                b(SAVE_REPLY),
                b(RET),
            ],
        );

        let table = i.string("table");
        // movsxd rcx,[r9+rcx*4]; add rcx,r9; jmp rcx
        i.func("by_number", vec![b(BY_NUMBER), Lea(Reg::R9, table), b(&[0x49, 0x63, 0x0C, 0x89, 0x4C, 0x01, 0xC9, 0xFF, 0xE1])]);
        i.func("pressed", vec![Call("by_number"), b(RET)]);
        let pressed = i.box_vtable(0x18, 8, &[(0x20, "pressed")]);
        i.func(
            "bar_press",
            vec![
                b(&[0x56, 0x57, 0x48, 0x81, 0xEC, 0x88, 0, 0, 0]), // push rsi, rdi; sub rsp,88h
                b(&[0x48, 0x89, 0x4C, 0x24, 0x48]),                                              // mov [rsp+48h],rcx
                b(KEEP_ACTION),
                b(&[0x4C, 0x89, 0x44, 0x24, 0x38, 0x41, 0x0F, 0x10, 0x01]), // mov [rsp+38h],r8; movups xmm0,[r9]
                b(&[0x48, 0x8B, 0xB4, 0x24, 0xC0, 0, 0, 0]),                // mov rsi,[rsp+0C0h]
                b(&[0x48, 0x8B, 0xBC, 0x24, 0xC8, 0, 0, 0]),                // mov rdi,[rsp+0C8h]
                Lea(Reg::Rax, pressed),
                Lea(Reg::R8, pane),
                Call("update"),
                b(&[0x48, 0x81, 0xC4, 0x88, 0, 0, 0, 0x5F, 0x5E, 0xC3]),
            ],
        );
        // mov r8d,2B0h
        let read = vec![Call("find"), with32(&[0x41, 0xB8], 0x2B0, &[]), Call("memcpy"), b(READ_AUTHOR), b(FREE_COPY), Call("drop_message"), b(RET)];
        i.func("reply_to", read);
        i
    }

    fn statuses(change: impl FnOnce(&mut Image)) -> [Status; 4] {
        let mut i = image();
        change(&mut i);
        let r = i.locate();
        ROLES.map(|role| r.status(role))
    }

    fn constants(change: impl FnOnce(&mut Image)) -> [Option<u32>; 3] {
        let mut i = image();
        change(&mut i);
        let r = i.locate();
        ["messages.author", "messages.author_id", "messages.bar_reply"].map(|c| r.located.constants.get(c).copied())
    }

    #[test]
    fn finds_them_all() {
        let r = image().locate();
        for role in ROLES {
            r.assert_at(role, role.strip_prefix("messages.").unwrap());
        }
        assert_eq!(constants(|_| ()), [Some(0x1D0), Some(0x38), Some(0x67)]);
    }

    #[test]
    fn anything_else_is_refused() {
        type Change = fn(&mut Image);
        let changes: &[(&str, Change)] = &[
            ("the id elsewhere in the context", |i| i.replace("bar_button", b(BY_ID), b(&[0x48, 0x8B, 0x78, 0x20, 0x48, 0x8B, 0x07]))),
            ("the open action elsewhere", |i| i.replace("bar_button", b(OPEN), b(&[0x48, 0x8B, 0x48, 0x20, 0x3A, 0x11]))),
            ("the id is in the context itself", |i| i.replace("bar_button", b(BY_ID), b(&[0x48, 0x8B, 0x78, 0x10, 0x31, 0xFF, 0x48, 0x8B, 0x07]))),
            ("shared texts look different", |i| i.replace("bar_button", b(COUNTED), b(&[0x80, 0x38, 0x1A]))),
            ("a parameter more", |i| i.ops("bar_button").insert(1, b(&[0x8A, 0x9C, 0x24, 0x90, 0, 0, 0]))),
            ("always shown", |i| i.replace("bar_react", b(ASKED), b(&[0x90; 3]))),
            ("another context", |i| i.replace("bar_react", b(CONTEXT), b(&[0x48, 0x8B, 0x4F, 8]))),
            ("a relative load first", |i| {
                let at = i.string("text");
                i.ops("bar_react").insert(0, Lea(Reg::Rax, at));
            }),
            ("an action is gone", |i| i.remove("bar_6")),
            ("reply comes first", |i| *i.ops("bar") = vec![show(0x66), Call("bar_reply"), show(0x64), Call("bar_react"), b(RET)]),
            ("the model is not in the context", |i| i.replace("bar", b(MODEL), b(&[0x48, 0x89, 0x38]))),
            ("nothing says who may reply", |i| i.replace("model", b(MAY), b(&[0x8A, 0x5A, 0x05]))),
            ("something else is saved", |i| i.replace("model", b(SAVE_REPLY), b(&[0x31, 0xC0, 0x88, 0x46, 0x67]))),
            ("a click without the action", |i| i.replace("bar_press", b(KEEP_ACTION), b(&[0x88, 0x5C, 0x24, 0x30]))),
            ("a click that does one thing", |i| i.replace("by_number", b(BY_NUMBER), b(&[0x0F, 0xB6, 0xCA]))),
        ];
        let wrong: Vec<_> = changes.iter().filter(|(_, change)| statuses(change) != [Missing; 4]).map(|c| c.0).collect();
        assert_eq!(wrong, [""; 0]);
    }

    #[test]
    fn the_whole_bar_can_leave_out_every_button() {
        let shows = |change: &dyn Fn(&mut Image)| {
            let mut i = image();
            change(&mut i);
            let r = i.locate();
            let names = ["messages.bar_message", "messages.bar_shows_quick"].into_iter().chain(SHOWS);
            (r.status(DRAW), names.filter_map(|n| r.located.constants.get(n).copied()).collect::<Vec<_>>())
        };
        assert_eq!(shows(&|_| ()), (Found, vec![0x58, 0x31, 0x64, 0x65, 0x66, 0x69, 0x32, 0x33, 0x34, 0x35]));
        image().locate().assert_at(DRAW, "bar");
        let changes: &[(&str, &dyn Fn(&mut Image))] = &[
            ("a button more", &|i| i.ops("bar").splice(6..6, [show(0x36), Call("bar_7")]).for_each(drop)),
            ("a button less", &|i| i.ops("bar").truncate(20)),
            ("another model", &|i| i.replace("bar", show(0x69), b(&[0x8A, 0x4F, 0x69, 0x88, 0x0A]))),
            ("emojis that are always there", &|i| i.replace("bar", b(QUICK), b(&[0x8A, 0x4E, 0x31, 0x90, 0x90]))),
            ("another id", &|i| i.replace("bar", b(BAR_ID), b(&[0x48, 0x89, 0xD7, 0x90, 0x48, 0x89, 0x7D, 0x28, 0x4C, 0x8D, 0x6D, 0x28]))),
            ("the model is not a parameter", &|i| i.replace("bar", b(BAR_START), b(&[&BAR_START[..BAR_START.len() - 1], &[0xD6]].concat()))),
        ];
        for (what, change) in changes {
            assert_eq!(shows(change), (Missing, vec![]), "{what}");
        }
    }

    #[test]
    fn two_of_them_are_too_many() {
        for (name, copy) in [("bar_button", "bar_button_2"), ("bar_react", "bar_react_2"), ("bar", "bar_two"), ("model", "model_2"), ("bar_press", "bar_press_2")] {
            let found = statuses(|i| {
                let ops = i.ops(name).clone();
                i.func(copy, ops);
            });
            assert_eq!(found, [Ambiguous; 4], "{name}");
        }
    }

    #[test]
    fn the_author_is_where_discord_reads_it_from_a_copy() {
        let author = |change: fn(&mut Image)| constants(change)[..2].to_vec();
        assert_eq!(author(|i| i.replace("reply_to", with32(&[0x41, 0xB8], 0x2B0, &[]), with32(&[0x41, 0xB8], 0x2A0, &[]))), [None; 2], "no message");
        assert_eq!(author(|i| i.replace("reply_to", b(FREE_COPY), b(&[0x48, 0x89, 0xF1]))), [None; 2], "another copy");
        assert_eq!(author(|i| i.replace("reply_to", Call("drop_message"), Call("other"))), [None; 2], "not freed");
        let two = |i: &mut Image| {
            let mut ops = i.ops("reply_to").clone();
            ops[3] = b(&[0x48, 0x8B, 0x83, 0xD8, 1, 0, 0, 0x4C, 0x8B, 0x78, 0x38]);
            i.func("reply_to_2", ops);
        };
        assert_eq!(author(two), [None; 2], "two places");
        assert_eq!(statuses(two), [Found; 4], "the rest does not need it");
    }
}
