//! The rows of the friends list and of the direct messages, for
//! PlatformIndicators: where each puts a name (`presence.friend_name`,
//! `presence.dm_name`), whose row it is, and how to have every window drawn
//! again (`presence.refresh`). Also what puts the name into a row of the member
//! list (`presence.row_name`).

use std::collections::BTreeSet;

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::super::code::{copies, last_write, lea_target, sets, store, Code, Value};
use super::super::signature::{passes, takes, Base, Flow};
use super::super::{only, Ctx, Pick, Picks};
use super::{fill, only_call, only_using, place, takes_a_jump, Area, Find, Finish};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::disasm::call_sites;
use crate::report::Status::Missing;

const DM_NAME: [&str; 2] = ["dm-name-bounds", "dm-name-box"];
const DM_ROW: [&str; 2] = ["dm-activity", "dm-subtitle"];
/// With its length: the name of a row's element.
const DM_ID: &str = "\u{7}dm row ";
const FRIEND_ROW: [&str; 2] = ["friend-row-name", "friend-avatar"];
const FRIEND_ITEM: &str = "friend-row-item";
const FRIEND_NAME: &str = "friend-username";

const DM: [&str; 2] = ["presence.dm_channel", "presence.dm_person"];
const CHANNELS: &str = "presence.channels";
const FRIEND_USER: &str = "presence.friend_user";

/// Out, the channel, its name, the name's element, a tag, the window, the app.
const DM_PARAMS: usize = 7;
/// Out, the person, the window, the app.
const FRIEND_PARAMS: usize = 4;
/// Out, the line with the name, and what is known about the person.
const NAME_PARAMS: usize = 3;
/// Size of gpui's `Div`.
const DIV_SIZE: u64 = 0x88;
/// gpui's effects: a view changed, and all windows are to be drawn again.
const NOTIFY: u64 = 0;
const REFRESH: u64 = 2;

pub(super) const AREA: Area = Area {
    roles: &[
        "presence.dm_name",
        DM[0],
        DM[1],
        "presence.friend_row",
        "presence.friend_name",
        "presence.friend_buttons",
        "presence.div_min_w_0",
        "presence.refresh",
        "presence.row_name",
    ],
    strings: &[DM_NAME[0], DM_NAME[1], DM_ROW[0], DM_ROW[1], DM_ID, FRIEND_ROW[0], FRIEND_ROW[1], FRIEND_ITEM, FRIEND_NAME],
    icons: &[],
    find: Find::Callers(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("presence.dm_name", 0x11DEA652),
        (DM[0], 0xCC552E0),
        (DM[1], 0xCDD5B20),
        ("presence.friend_row", 0x2A7A951),
        ("presence.friend_name", 0x29E078F),
        ("presence.friend_buttons", 0xB1E5170),
        ("presence.div_min_w_0", 0xDCE4A60),
        ("presence.refresh", 0xB9268B0),
        ("presence.row_name", 0xDDE03EB),
    ],
    leaves: &[],
    constants: &[(CHANNELS, 0x3AF0), (FRIEND_USER, 0x70)],
    hooked: &["presence.dm_name", "presence.friend_row", "presence.friend_name", "presence.friend_buttons", "presence.row_name"],
};

/// What draws a friend's row. Too large to count its parameters; its only
/// caller shows them.
struct Friend(Pick<Code>);

fn find(cx: &Ctx) -> Box<dyn Finish> {
    Box::new(Friend(only_using(cx, &FRIEND_ROW)))
}

impl Finish for Friend {
    fn callers_of(&self) -> Vec<u32> {
        self.0.iter().map(|c| c.begin).collect()
    }

    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        let known = |out: &Picks, role| out.functions.get(role).copied().unwrap_or(Err(Missing));
        let name = dm_name(cx);
        let narrow = known(out, "lists.div").and_then(|div| min_w_0(cx, name.as_ref().map_err(|e| *e)?, div).ok_or(Missing));
        out.functions.insert("presence.dm_name", name.map(|c| c.begin));
        out.functions.insert("presence.div_min_w_0", narrow);

        let person = person(cx, out);
        fill(out, &DM, person.map(|p| p.0));
        out.constants.extend(person.ok().map(|p| (CHANNELS.to_string(), p.1)));

        let row = self.0.and_then(|c| {
            let fits = takes_a_jump(&c) && only_call(cx, sites, c.begin, FRIEND_PARAMS).is_ok();
            if fits { Ok(c) } else { Err(Missing) }
        });
        let user = row.as_ref().ok().and_then(|row| friend_user(row, cx.refs.strings(FRIEND_ITEM)));
        out.constants.extend(user.map(|at| (FRIEND_USER.to_string(), at)));
        out.functions.insert("presence.friend_name", row.as_ref().map_err(|e| *e).and_then(|r| friend_name(cx, r)));
        out.functions.insert("presence.friend_buttons", row.as_ref().map_err(|e| *e).and_then(|r| friend_buttons(cx, r)));
        out.functions.insert("presence.friend_row", row.map(|c| c.begin));

        let refresh = known(out, "app.notify").and_then(|n| refresh(cx, &cx.code(n).ok_or(Missing)?));
        out.functions.insert("presence.refresh", refresh);

        let name = known(out, "presence.row").and_then(|row| row_name(cx, &cx.code(row).ok_or(Missing)?));
        out.functions.insert("presence.row_name", name);
    }
}

/// In a member's row: what puts the name into the line that it gets, and
/// returns the line, which goes on to the next. In its second parameter are the
/// text for when the name is too long, which can be missing, the name, and what
/// comes with it.
fn row_name(cx: &Ctx, row: &Code) -> Pick {
    const NAME: i64 = 0x18;
    const READS: [(i64, i64); 4] = [(0, 1), (0, 0x10), (0x10, 8), (NAME, 8)];
    let calls = row.calls();
    let names = calls.iter().enumerate().filter(|(n, call)| {
        let goes_on = calls.get(n + 1).is_some_and(|next| copies(row.args(next.index), Register::RCX, Register::RAX));
        goes_on && passes(row.args(call.index), 2)
    });
    // The name is an element, and goes on as it is.
    let adds_name = |code: &Code| {
        let named = |i: &Instruction| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Memory && is_field(i) && i.memory_displacement64() == NAME as u64;
        code.calls().iter().any(|c| last_write(code.args(c.index), Register::RDX).is_some_and(named))
    };
    let fits = |code: &Code| {
        let reads = Flow::of(code).map(|flow| flow.reads).unwrap_or_default();
        code.has_movable_prologue() && adds_name(code) && READS.iter().all(|&(at, size)| reads.contains(&(Base::Param(1), at, size))) && takes(cx, code, 2)
    };
    let targets: BTreeSet<u32> = names.map(|(_, call)| call.target).collect();
    only(targets.into_iter().filter_map(|t| cx.code(t)).filter(fits).map(|c| c.begin))
}

/// Whether `i` reaches into something that is not the stack.
fn is_field(i: &Instruction) -> bool {
    !matches!(i.memory_base(), Register::RSP | Register::RBP | Register::RIP | Register::None)
}

/// What makes the name in a row of the direct messages, together with the
/// server tag behind it.
fn dm_name(cx: &Ctx) -> Pick<Code> {
    let (name, row) = (only_using(cx, &DM_NAME)?, only_using(cx, &DM_ROW)?);
    let calls: Vec<_> = row.calls().into_iter().filter(|c| c.target == name.begin).collect();
    let fits = matches!(calls[..], [c] if passes(row.args(c.index), DM_PARAMS));
    if fits && name.has_movable_prologue() { Ok(name) } else { Err(Missing) }
}

/// The setting that lets a `Div` get narrower than what is in it: the first
/// one of the name's own, and the tag has it too.
fn min_w_0(cx: &Ctx, name: &Code, div: u32) -> Option<u32> {
    let calls: Vec<u32> = name.calls().iter().map(|c| c.target).collect();
    let divs: Vec<usize> = calls.iter().enumerate().filter(|c| *c.1 == div).map(|c| c.0).collect();
    let [_, name, tag] = divs[..] else { return None };
    let set = *calls.get(name + 1)?;
    // An option of a length: there is one, in pixels.
    let store = cx.code(set)?.object_stores().first().map(|s| (s.size, s.value));
    (store == Some((8, Value::Imm(1))) && calls[tag..].contains(&set)).then_some(set)
}

/// How to find a channel in the state, and whom it is with if it is with one
/// person; and where the state has the channels. From what works out a row:
/// under the lock it calls one function, which begins with just that.
fn person(cx: &Ctx, out: &Picks) -> Pick<([u32; 2], u32)> {
    let role = |name| out.functions.get(name).and_then(|p| p.ok());
    let (Some(lock), Some(unlock), Some(user)) = (role("channels.lock"), role("channels.unlock"), role("names.user")) else { return Err(Missing) };
    let locked = |code: Code| match code.calls()[..] {
        [a, b, c] if (a.target, c.target) == (lock, unlock) => Some(b.target),
        _ => None,
    };
    let rows = cx.functions_using(DM_ID);
    let under: BTreeSet<u32> = rows.iter().flat_map(Code::calls).filter_map(|c| locked(cx.code(c.target)?)).collect();
    only(under.into_iter().filter_map(|f| asks(&cx.code(f)?, user)).collect::<BTreeSet<_>>())
}

/// `lea rcx,[state+channels]; call channel; mov rcx,<that>; call person;
/// cmp rax,1`, and then it looks up the user.
fn asks(code: &Code, user: u32) -> Option<([u32; 2], u32)> {
    let [channel, person, then, ..] = code.calls()[..] else { return None };
    let table = last_write(code.args(channel.index), Register::RCX).filter(|i| i.mnemonic() == Mnemonic::Lea && is_field(i))?;
    let between = code.args(person.index);
    let kept = between.iter().find(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Register && i.op1_register() == Register::RAX)?;
    let is_one = |i: &Instruction| i.mnemonic() == Mnemonic::Cmp && i.op0_register() == Register::RAX && i.try_immediate(1).ok() == Some(1);
    let fits = copies(between, Register::RCX, kept.op0_register())
        && code.ins[person.index + 1..].iter().take(3).any(is_one)
        && then.target == user
        && passes(code.args(channel.index), 2)
        && passes(between, 1);
    fits.then(|| Some(([channel.target, person.target], table.memory_displacement64().try_into().ok()?)))?
}

/// Discord puts an id for the row together from one of `items` and the user,
/// `mov r9,[slot]`, which it took out of the person before: `mov reg,
/// [person+user]; mov [slot],reg`.
fn friend_user(row: &Code, items: &[u32]) -> Option<u32> {
    let is_slot = |i: &Instruction| i.mnemonic() == Mnemonic::Mov && i.memory_base() == Register::RBP && i.memory_index() == Register::None;
    let item = row.ins.iter().position(|i| lea_target(i).is_some_and(|at| items.contains(&at)))?;
    let slot = last_write(&row.ins[..item], Register::R9).filter(|i| is_slot(i))?.memory_displacement64();
    let kept = row.ins.iter().position(|i| is_slot(i) && i.op0_kind() == OpKind::Memory && i.memory_displacement64() == slot)?;
    let load = last_write(&row.ins[..kept], row.ins[kept].op1_register())?;
    let fits = load.mnemonic() == Mnemonic::Mov && load.op1_kind() == OpKind::Memory && load.memory_size().size() == 8 && is_field(load);
    fits.then(|| load.memory_displacement64().try_into().ok())?
}

/// What adds the name that is unique to the line with the shown one. It moves
/// that line, a `Div`, out of its second parameter.
fn friend_name(cx: &Ctx, row: &Code) -> Pick {
    let name = only_using(cx, &[FRIEND_NAME])?;
    let calls: Vec<_> = row.calls().into_iter().filter(|c| c.target == name.begin).collect();
    let on_stack = |args: &[Instruction]| [Register::RCX, Register::RDX].iter().all(|&reg| place(args, reg).is_some());
    let called = matches!(calls[..], [c] if on_stack(row.args(c.index)) && passes(row.args(c.index), NAME_PARAMS));
    let moves = name.calls().first().is_some_and(|c| sets(name.args(c.index), Register::R8, DIV_SIZE));
    if called && moves && name.has_movable_prologue() { Ok(name.begin) } else { Err(Missing) }
}

/// What adds a list of elements to a `Div`, which it moves out of its second
/// parameter. The row uses it once, for the buttons at its end.
fn friend_buttons(cx: &Ctx, row: &Code) -> Pick {
    /// An element is 0x20 long, and the list's length is its third word.
    const ELEMENT: u64 = 5;
    const LENGTH: u64 = 0x10;
    let calls = row.calls();
    let on_stack = |args: &[Instruction]| [Register::RCX, Register::RDX, Register::R8].iter().all(|&reg| place(args, reg).is_some());
    let once = calls.iter().filter(|c| calls.iter().filter(|o| o.target == c.target).count() == 1 && on_stack(row.args(c.index)));
    let fits = |code: &Code| {
        let length = |i: &Instruction| i.mnemonic() == Mnemonic::Mov && i.op0_register() == Register::R8 && i.memory_base() == Register::R8 && i.memory_displacement64() == LENGTH;
        let sized = |i: &Instruction| i.mnemonic() == Mnemonic::Shl && i.op0_register() == Register::R8 && i.try_immediate(1).ok() == Some(ELEMENT);
        let adds = code.ins.windows(2).any(|w| length(&w[0]) && sized(&w[1]));
        let moves = code.calls().iter().any(|c| sets(code.args(c.index), Register::R8, DIV_SIZE));
        adds && moves && code.has_movable_prologue() && takes(cx, code, 3)
    };
    only(once.filter_map(|c| cx.code(c.target)).filter(fits).map(|c| c.begin))
}

/// The kind of what a function adds to the app's list of effects, two bytes,
/// and what makes room in that list. The list's length is behind its start.
fn effect(code: &Code) -> Option<(u64, u32)> {
    const LENGTH: u64 = 0x18;
    code.calls().into_iter().find_map(|call| {
        let args = code.args(call.index);
        let list = last_write(args, Register::RCX).filter(|i| i.mnemonic() == Mnemonic::Lea && is_field(i))?.memory_displacement64();
        let length = args.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Memory && i.memory_displacement64() == list + LENGTH);
        let kind = args.iter().filter_map(store).find(|s| s.on_stack() && s.size == 2)?;
        match kind.value {
            Value::Imm(kind) if length => Some((kind, call.target)),
            _ => None,
        }
    })
}

/// The function of the app alone that does nothing but ask for all windows.
fn refresh(cx: &Ctx, notify: &Code) -> Pick {
    let (_, grow) = effect(notify).filter(|e| e.0 == NOTIFY).ok_or(Missing)?;
    let sites = call_sites(cx.pe, &[grow]);
    let users: BTreeSet<u32> = sites.iter().filter_map(|&(at, _)| Some(cx.pdata.containing(at)?.begin)).collect();
    let fits = |c: &Code| c.calls().len() == 1 && effect(c) == Some((REFRESH, grow)) && takes(cx, c, 1);
    only(users.into_iter().filter_map(|f| cx.code(f)).filter(fits).map(|c| c.begin))
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, Image, Op, Reg};
    use super::*;
    use crate::xref::StringRefs;
    use Op::{Call, Lea};

    const RET: &[u8] = &[0xC3];
    /// Room for a hook.
    const NOPS: &[u8] = &[0x90; 32];
    /// Sets rcx, rdx, r8 and r9, then the fifth to seventh parameter.
    const FOUR: &[u8] = &[0x48, 0x89, 0xD9, 0x48, 0x89, 0xF2, 0x4D, 0x89, 0xE0, 0x45, 0x31, 0xC9];
    const THREE_MORE: &[u8] = &[0x48, 0x89, 0x44, 0x24, 0x20, 0x48, 0x89, 0x44, 0x24, 0x28, 0x48, 0x89, 0x44, 0x24, 0x30];
    /// cmp byte [rdx],0FFh; mov rax,[rdx+10h]; movups xmm0,[rdx]; mov rax,[rdx+18h]
    const NAME: &[u8] = &[0x80, 0x3A, 0xFF, 0x48, 0x8B, 0x42, 0x10, 0x0F, 0x10, 0x02, 0x48, 0x8B, 0x42, 0x18];
    /// mov rdx,[rdx+18h]
    const ADD: &[u8] = &[0x48, 0x8B, 0x52, 0x18];
    /// mov rcx,rax; lea rdx,[rbp+30h]
    const ON: &[u8] = &[0x48, 0x89, 0xC1, 0x48, 0x8D, 0x55, 0x30];
    /// lea rdx,[rbp+10h]
    const ID: &[u8] = &[0x48, 0x8D, 0x55, 0x10];
    /// mov qword [rax+F0h],1
    const NARROW: &[u8] = &[0x48, 0xC7, 0x80, 0xF0, 0, 0, 0, 1, 0, 0, 0];
    /// mov rbx,rcx; lea rcx,[rdx+3AF0h]
    const TABLE: &[u8] = &[0x48, 0x89, 0xCB, 0x48, 0x8D, 0x8A, 0xF0, 0x3A, 0, 0];
    /// mov r12,rax; mov rcx,r12
    const KEEP: &[u8] = &[0x49, 0x89, 0xC4, 0x4C, 0x89, 0xE1];
    /// cmp rax,1
    const IS_ONE: &[u8] = &[0x48, 0x83, 0xF8, 1];
    /// mov rax,[r14+70h]; mov [rbp+10h],rax
    const WHOSE: &[u8] = &[0x49, 0x8B, 0x46, 0x70, 0x48, 0x89, 0x45, 0x10];
    /// mov r9,[rbp+10h]
    const OF_USER: &[u8] = &[0x4C, 0x8B, 0x4D, 0x10];
    /// lea rcx,[rbp+20h]; lea rdx,[rbp+30h]; lea r8,[rbp+40h]
    const PLACES: &[u8] = &[0x48, 0x8D, 0x4D, 0x20, 0x48, 0x8D, 0x55, 0x30, 0x4C, 0x8D, 0x45, 0x40];
    /// The same from rbp+50h on.
    const OTHERS: &[u8] = &[0x48, 0x8D, 0x4D, 0x50, 0x48, 0x8D, 0x55, 0x60, 0x4C, 0x8D, 0x45, 0x70];
    /// mov r8d,88h
    const DIV: &[u8] = &[0x41, 0xB8, 0x88, 0, 0, 0];

    /// mov rsi,rcx; mov word [rbp-40h],kind; mov rcx,[rcx+120h];
    /// mov rax,[rsi+138h]; lea rcx,[rsi+120h]
    fn push(kind: u8) -> Op {
        b(&[
            0x48, 0x89, 0xCE, 0x66, 0xC7, 0x45, 0xC0, kind, 0, 0x48, 0x8B, 0x89, 0x20, 1, 0, 0, 0x48, 0x8B, 0x86, 0x38, 1, 0, 0, 0x48, 0x8D, 0x8E, 0x20, 1, 0, 0,
        ])
    }

    /// mov r8,[r8+10h]; shl r8,5
    const LENGTH: &[u8] = &[0x4D, 0x8B, 0x40, 0x10];
    const SIZED: &[u8] = &[0x49, 0xC1, 0xE0, 5];

    fn image() -> Image {
        let mut i = Image::default();
        let [bounds, name_box, activity, subtitle, id] = [DM_NAME[0], DM_NAME[1], DM_ROW[0], DM_ROW[1], DM_ID].map(|s| i.string(s));
        let [name, avatar, item, unique] = [FRIEND_ROW[0], FRIEND_ROW[1], FRIEND_ITEM, FRIEND_NAME].map(|s| i.string(s));
        for other in ["other", "lock", "unlock", "div", "grow"] {
            i.func(other, vec![b(RET)]);
        }
        i.func("narrow", vec![b(NARROW), b(RET)]);
        i.func("dm_name", vec![b(NOPS), Lea(Reg::Rax, bounds), Call("div"), Lea(Reg::Rax, name_box), Call("other"), Call("div"), Call("narrow"), Call("div"), Call("other"), Call("narrow"), b(RET)]);
        i.func("dm_row", vec![Lea(Reg::Rax, activity), Lea(Reg::Rax, subtitle), Call("other"), b(FOUR), b(THREE_MORE), Call("dm_name"), b(RET)]);

        i.func("dm", vec![Lea(Reg::Rax, id), Call("other"), Call("locked"), Call("locked2"), b(RET)]);
        i.func("locked", vec![Call("lock"), Call("model"), Call("unlock"), b(RET)]);
        i.func("locked2", vec![Call("lock"), Call("other"), Call("unlock"), b(RET)]);
        i.func("model", vec![b(TABLE), b(ID), Call("channel"), b(KEEP), Call("person"), b(IS_ONE), Call("user"), b(RET)]);
        i.func("channel", vec![b(RET)]);
        i.func("person", vec![b(RET)]);
        i.func("user", vec![b(RET)]);

        i.func("friend", vec![b(NOPS), b(WHOSE), b(OF_USER), Lea(Reg::Rax, item), Lea(Reg::Rax, name), Lea(Reg::Rax, avatar), Call("other"), b(PLACES), Call("friend_name"), b(OTHERS), Call("friend_buttons"), b(RET)]);
        i.func("friend_buttons", vec![b(NOPS), b(&[0x48, 0x89, 0xCE, 0x48, 0x89, 0xD7]), b(LENGTH), b(SIZED), Call("other"), b(DIV), Call("other"), b(RET)]);
        i.func("friends", vec![Call("other"), b(FOUR), Call("friend"), b(RET)]);
        i.func("friend_name", vec![b(NOPS), b(DIV), Call("other"), Lea(Reg::Rax, unique), b(RET)]);

        i.func("notify", vec![Call("other"), push(0), Call("grow"), b(RET)]);
        i.func("refresh", vec![push(2), Call("grow"), b(RET)]);
        i.func("globals", vec![push(3), Call("grow"), b(RET)]);

        i.func("row", vec![Call("other"), b(ON), Call("row_name"), b(ON), Call("crown"), b(ON), Call("other"), b(RET)]);
        i.func("row_name", vec![b(NAME), b(NOPS), b(&[0x48, 0x8B, 0x01]), b(ADD), Call("child"), b(RET)]);
        i.func("crown", vec![b(NAME), b(NOPS), b(&[0x48, 0x8B, 0x01]), Call("child"), b(RET)]);
        i.func("child", vec![b(RET)]);
        i
    }

    /// What this area finds if the ones before it did, by name.
    fn found(change: impl Fn(&mut Image)) -> (Vec<(&'static str, Option<&'static str>)>, Vec<(String, u32)>) {
        let mut i = image();
        change(&mut i);
        i.ask(|cx, rvas| {
            let refs = StringRefs::collect(cx.pe, &AREA.strings.iter().copied().collect());
            let cx = &Ctx { refs: &refs, ..*cx };
            let mut out = Picks::default();
            for (role, name) in [("lists.div", "div"), ("channels.lock", "lock"), ("channels.unlock", "unlock"), ("names.user", "user"), ("app.notify", "notify"), ("presence.row", "row")] {
                out.functions.insert(role, Ok(rvas[name]));
            }
            let mine = find(cx);
            let sites = call_sites(cx.pe, &mine.callers_of());
            mine.finish(cx, &sites, &mut out);
            let name = |at: u32| *rvas.iter().find(|r| *r.1 == at).unwrap().0;
            (AREA.roles.iter().map(|r| (*r, out.functions[r].ok().map(name))).collect(), out.constants.into_iter().collect())
        })
    }

    #[test]
    fn finds_both_rows() {
        let (functions, constants) = found(|_| ());
        let names = ["dm_name", "channel", "person", "friend", "friend_name", "friend_buttons", "narrow", "refresh", "row_name"];
        assert_eq!(functions, AREA.roles.iter().copied().zip(names.map(Some)).collect::<Vec<_>>());
        assert_eq!(constants, [(CHANNELS.to_string(), 0x3AF0), (FRIEND_USER.to_string(), 0x70)]);
    }

    #[test]
    fn code_that_looks_different_is_not_used() {
        type Change = (&'static str, &'static str, fn(&mut Image));
        let changes: [Change; 20] = [
            ("presence.row_name", "without the name", |i| i.replace("row_name", b(ADD), b(&[0x48, 0x8B, 0x52, 0x20]))),
            ("presence.row_name", "what it returns is not used", |i| i.func("row", vec![Call("other"), b(ON), Call("row_name"), b(&ON[3..]), Call("crown"), b(RET)])),
            ("presence.row_name", "no room for a hook", |i| i.replace("row_name", b(NOPS), Call("other"))),
            ("presence.dm_name", "a parameter less", |i| i.replace("dm_row", b(THREE_MORE), b(&THREE_MORE[..10]))),
            ("presence.dm_name", "no room for a hook", |i| i.replace("dm_name", b(NOPS), b(&[]))),
            ("presence.div_min_w_0", "sets something else", |i| i.replace("narrow", b(NARROW), b(&[&NARROW[..7], &[2, 0, 0, 0]].concat()))),
            ("presence.div_min_w_0", "the tag has another", |i| i.retarget("dm_name", 6, "other")),
            ("presence.dm_channel", "without the lock", |i| i.retarget("locked", 0, "other")),
            ("presence.dm_channel", "a parameter less", |i| i.replace("model", b(ID), b(&[]))),
            ("presence.dm_person", "a parameter more", |i| i.replace("model", b(KEEP), b(&[KEEP, &[0x4C, 0x89, 0xE2]].concat()))),
            ("presence.dm_person", "not one person", |i| i.replace("model", b(IS_ONE), b(&[0x48, 0x83, 0xF8, 2]))),
            ("presence.dm_person", "no user", |i| i.retarget("model", 2, "other")),
            ("presence.friend_row", "a parameter less", |i| i.replace("friends", b(FOUR), b(&FOUR[..9]))),
            ("presence.friend_name", "another size", |i| i.replace("friend_name", b(DIV), b(&[0x41, 0xB8, 0x80, 0, 0, 0]))),
            ("presence.friend_name", "a parameter less", |i| i.replace("friend", b(PLACES), b(&PLACES[..8]))),
            ("presence.friend_buttons", "twice", |i| i.ops("friend").extend([b(OTHERS), Call("friend_buttons")])),
            ("presence.friend_buttons", "elements of another size", |i| i.replace("friend_buttons", b(SIZED), b(&[0x49, 0xC1, 0xE0, 4]))),
            ("presence.friend_buttons", "another list", |i| i.replace("friend_buttons", b(LENGTH), b(&[0x4D, 0x8B, 0x40, 0x08]))),
            ("presence.refresh", "another kind", |i| i.replace("refresh", push(2), push(1))),
            ("presence.refresh", "two", |i| i.func("refresh2", vec![push(2), Call("grow"), b(RET)])),
        ];
        for (role, what, change) in changes {
            let (functions, _) = found(change);
            assert!(functions.contains(&(role, None)), "{role}: {what}: {functions:?}");
        }
        let (_, constants) = found(|i| i.replace("friend", b(OF_USER), b(&[0x4C, 0x8B, 0x4D, 0x18])));
        assert!(!constants.iter().any(|c| c.0 == FRIEND_USER), "of somebody else");
    }
}
