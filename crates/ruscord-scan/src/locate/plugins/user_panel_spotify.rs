//! For the right-click menu of GameActivityToggle's button, "Share Spotify
//! Activity": what listens for a right click on an element, the workspace of a
//! window, where the account's connections are, and what Discord does when its
//! own switch for the same is used.
//!
//! That switch is in a server's privacy settings. What it starts is a future
//! with a name of its own, and from there everything about the connections is
//! read.

use std::collections::BTreeSet;

use iced_x86::{FlowControl, Instruction, Mnemonic, OpKind, Register};

use super::super::code::{copies, last_write, lea_target, sets, store, Call, Code, Value};
use super::super::signature::takes;
use super::super::{only, Ctx, Pick, Picks};
use super::{place, Area, Find, Finish};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

/// The future of Discord's own switch.
const SWITCHED: &str = "discord_desktop_guild_discovery_view::nav::guild_space_sharing::GuildSpaceSharingModal::spotify_rows::{{closure}}::{{closure}}";
/// Only what draws every element has this.
const DISMISS: &str = "{}/dismiss-outside-press";
const WORKSPACE: &str = "discord_desktop_workspace::workspace::Workspace";

pub(super) const AREA: Area = Area {
    roles: &["spotify.slots", "spotify.workspace", "spotify.connections", "spotify.share", "spotify.session_key"],
    strings: &[SWITCHED, DISMISS, WORKSPACE],
    icons: &[],
    find: Find::Callers(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("spotify.slots", 0x4C56D5),
        ("spotify.workspace", 0x8D4B92B),
        ("spotify.connections", 0xCD41AD0),
        ("spotify.share", 0xF60DB54),
        ("spotify.session_key", 0xC943660),
    ],
    leaves: &["spotify.connections", "spotify.session_key"],
    constants: &[
        ("spotify.presses_at", 0x30),
        ("spotify.window_id", 0x3958),
        ("spotify.connections_at", 0xA350),
        ("spotify.connection_size", 0xC8),
        ("spotify.connection_type", 0x30),
        ("spotify.connection_revoked", 0xC1),
        ("spotify.connection_shown", 0xC3),
        ("spotify.choice_size", 0x78),
        ("spotify.choice_state", 0x70),
        ("spotify.session_id_at", 0x30),
        ("spotify.session_key_at", 0x20),
    ],
    hooked: &[],
};

/// "spotify", as Discord compares it: its first and its last four bytes.
const SPOTIFY: [u64; 2] = [u32::from_le_bytes(*b"spot") as u64, u32::from_le_bytes(*b"tify") as u64];
/// Size of an entry in an element's list of presses: a button, and a counted
/// closure with its vtable.
const PRESS: u64 = 0x18;
/// Where the closure of a `Div`'s listener has the button, as a click has it.
const BUTTON: u64 = 0x10;
/// `call` in a closure's vtable, and the poll of a future in its.
const CALL: u32 = 0x28;
const POLL: u32 = 0x18;
/// How long the function is that gives an element's rarely used part.
const SLOTS_SIZE: std::ops::Range<u32> = 0x80..0x300;

struct Spotify {
    /// What boxes the future.
    boxes: Pick,
}

fn find(cx: &Ctx) -> Box<dyn Finish> {
    Box::new(Spotify { boxes: only(cx.functions_using(SWITCHED)).map(|c| c.begin) })
}

impl Finish for Spotify {
    fn callers_of(&self) -> Vec<u32> {
        self.boxes.iter().copied().collect()
    }

    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        let known = |role: &str| out.functions.get(role).and_then(|pick| pick.ok());
        let missing = Err(Status::Missing);
        let slots = known("lists.listener_grow").map_or(missing, |grow| slots(cx, grow));
        let workspace = known("lists.entity_update").map_or(Err(Status::Missing), |update| workspace(cx, update));
        let window = known("media.window_session").and_then(|f| window_id(&cx.code(f)?));
        let boxes = self.boxes.and_then(|b| cx.code(b).ok_or(Status::Missing));
        let polled = boxes.as_ref().map_err(|&s| s).and_then(|b| polled(cx, b));
        let connections = match (&polled, known("channels.lock"), out.constants.get("channels.state")) {
            (Ok(p), Some(lock), Some(&state)) => connections(cx, &p.poll, lock, state),
            _ => Err(Status::Missing),
        };
        let shares = match (&boxes, &polled) {
            (Ok(b), Ok(p)) => share(cx, sites, b.begin, p.size),
            _ => Err(Status::Missing),
        };
        let connection = polled.as_ref().map_err(|&s| s).and_then(|p| connection(cx, &p.poll));

        let mut constants: Vec<(&str, u32)> = Vec::new();
        constants.extend(slots.iter().map(|s| ("spotify.presses_at", s[1])));
        constants.extend(window.map(|at| ("spotify.window_id", at)));
        constants.extend(connections.iter().map(|c| ("spotify.connections_at", c[1])));
        if let Ok([size, kind, revoked, shown]) = connection {
            constants.extend([
                ("spotify.connection_size", size),
                ("spotify.connection_type", kind),
                ("spotify.connection_revoked", revoked),
                ("spotify.connection_shown", shown),
            ]);
        }
        if let Ok(p) = &polled {
            constants.extend([("spotify.choice_size", p.size), ("spotify.choice_state", p.state)]);
        }
        if let Ok([_, _, id, key]) = shares {
            constants.extend([("spotify.session_id_at", id), ("spotify.session_key_at", key)]);
        }
        out.constants.extend(constants.into_iter().map(|(name, value)| (name.into(), value)));
        for (role, pick) in [
            ("spotify.slots", slots.map(|s| s[0])),
            ("spotify.workspace", workspace),
            ("spotify.connections", connections.map(|c| c[0])),
            ("spotify.share", shares.map(|s| s[0])),
            ("spotify.session_key", shares.map(|s| s[1])),
        ] {
            out.functions.insert(role, pick);
        }
    }
}

/// `size` bytes read from `[base+disp]`, where the base is no stack register.
fn read(i: &Instruction, size: usize) -> Option<(Register, u64)> {
    let own = i.op_count() == 2 && i.op1_kind() == OpKind::Memory && i.memory_size().size() == size;
    (own && !matches!(i.memory_base(), Register::RBP | Register::RSP | Register::RIP)).then(|| (i.memory_base(), i.memory_displacement64()))
}

/// What gives an element's rarely used part, and where that has the list of
/// what to do when a button is pressed on the element. An empty list has a
/// room of -1.
fn slots(cx: &Ctx, grow: u32) -> Pick<[u32; 2]> {
    let missing = Status::Missing;
    let draws = only(cx.functions_using(DISMISS))?;
    let calls = draws.calls();
    let targets: BTreeSet<u32> = calls.iter().map(|c| c.target).collect();
    let adds = only(targets.into_iter().filter(|&t| cx.code(t).is_some_and(|c| listens(cx, &c, grow))))?;
    let added = only(calls.iter().filter(|c| c.target == adds))?;
    // It moves the list out, and leaves an empty one.
    let none = |i: &Instruction| store(i).filter(|s| !s.on_stack() && s.offset > 0 && s.size == 8 && s.value == Value::Imm(u64::MAX));
    let taken = draws.ins[..added.index].iter().rposition(|i| none(i).is_some()).ok_or(missing)?;
    let at = none(&draws.ins[taken]).ok_or(missing)?.offset as u64;
    let owns = calls.iter().rfind(|c| c.index < taken).ok_or(missing)?;
    let asked = |i: &Instruction| i.mnemonic() == Mnemonic::Cmp && i.op0_kind() == OpKind::Memory && i.memory_displacement64() == at && i.try_immediate(1).ok() == Some(u64::MAX);
    let (_, slot) = draws.ins[owns.index..taken].iter().find_map(|i| read(i, 8)).ok_or(missing)?;
    if !draws.args(owns.index).iter().any(asked) || !draws.ins[owns.index..taken].iter().any(|i| read(i, 8).is_some_and(|r| r.1 == at)) {
        return Err(missing);
    }

    let fits = |code: &Code| {
        let Some(own) = code.calls().first().copied().filter(|c| c.index < 5) else { return false };
        // First whether there is any such part at all, and then the same as above.
        let whole = cx.code(own.target).is_some_and(|c| c.calls().len() == 1 && ends_in(&c, owns.target));
        let stores = code.object_stores();
        let empty = stores.iter().any(|s| s.offset as u64 == at && s.size == 8);
        let kept = stores.last().is_some_and(|s| (s.offset as u64, s.size, s.value) == (slot, 8, Value::Reg(Register::RAX)));
        let looks = code.ins.get(own.index + 2).and_then(|i| read(i, 8)).is_some_and(|r| r.1 == slot);
        whole && empty && kept && looks && last_write(code.args(own.index), Register::RCX).is_none()
    };
    let small = cx.pdata.iter().filter(|f| SLOTS_SIZE.contains(&(f.end - f.begin)) && early_call(cx, f.begin));
    let slots = only(small.filter_map(|f| cx.code(f.begin)).filter(fits))?;
    Ok([slots.begin, at as u32])
}

/// Whether there may be a call in the first few bytes, to not decode all.
fn early_call(cx: &Ctx, rva: u32) -> bool {
    cx.bytes(rva, 0x10).is_some_and(|b| b.contains(&0xE8))
}

fn ends_in(code: &Code, target: u32) -> bool {
    (0..code.ins.len()).filter_map(|i| code.tail_jump(i)).all(|t| t == target) && code.tail_jump(code.ins.len() - 1).is_some()
}

/// Whether `code` gives a `Div` a listener for a button, which hands on what
/// it gets: the click, the window and the app.
fn listens(cx: &Ctx, code: &Code, grow: u32) -> bool {
    let calls = code.calls();
    let grows = calls.iter().any(|c| c.target == grow);
    let boxes = calls.iter().any(|c| sets(code.args(c.index), Register::RCX, PRESS));
    let vtable = code.ins.iter().filter_map(lea_target).next();
    let listener = vtable.filter(|_| grows && boxes).and_then(|v| cx.code(cx.ptr_at(v + CALL)?));
    let Some(listener) = listener else { return false };
    let of = |reg: Register| listener.ins.iter().any(|i| i.memory_base() == reg && i.memory_displacement64() == BUTTON && i.memory_size().size() == 1);
    let hands_on = listener.ins.iter().rposition(|i| i.flow_control() == FlowControl::IndirectBranch);
    hands_on.is_some_and(|end| {
        let args = &listener.ins[..end];
        let last = args.iter().rposition(|i| i.flow_control() != FlowControl::Next).map_or(0, |i| i + 1);
        let given = [Register::R8, Register::R9].iter().all(|&r| last_write(&args[last..], r).is_some_and(|i| i.op1_kind() == OpKind::Register));
        of(Register::RCX) && of(Register::RDX) && given && args[last..].iter().any(|i| read(i, 8).is_some_and(|r| r.1 == CALL as u64))
    })
}

/// Gives the workspace of a window, by the window's number, or nothing. What
/// Discord puts off until later finds it so.
fn workspace(cx: &Ctx, update: u32) -> Pick {
    let texts = cx.refs.strings(WORKSPACE);
    let users = cx.refs.refs.iter().filter(|(_, to)| texts.contains(to)).filter_map(|&(at, _)| cx.pdata.containing(at));
    let begins: BTreeSet<u32> = users.filter(|f| f.end - f.begin < 0x200).map(|f| f.begin).collect();
    let asks = |code: Code| {
        let [first, then, ..] = code.calls()[..] else { return None };
        let args = code.args(first.index);
        let half = |reg: Register, at: u64| last_write(args, reg).and_then(|i| read(i, 4)).is_some_and(|r| r.1 == at);
        let app = last_write(args, Register::R9).is_some_and(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Register);
        let out = last_write(args, Register::RCX).is_some_and(|i| i.op1_kind() == OpKind::Register);
        let none = code.ins.get(first.index + 1).is_some_and(|i| {
            i.mnemonic() == Mnemonic::Cmp && i.op0_kind() == OpKind::Memory && i.memory_size().size() == 4 && i.memory_displacement64() == 0 && i.try_immediate(1).ok() == Some(0)
        });
        (half(Register::RDX, 0) && half(Register::R8, 4) && app && out && none && then.target == update).then_some(first.target)
    };
    only(begins.into_iter().filter_map(|b| cx.code(b)).filter_map(asks).collect::<BTreeSet<_>>())
}

/// Where a window has its number: what finds its session reads that first.
fn window_id(session: &Code) -> Option<u32> {
    let mut halves = session.ins.iter().take_while(|i| i.flow_control() == FlowControl::Next).filter_map(|i| read(i, 4)).filter(|r| r.0 == Register::RCX);
    let (first, second) = (halves.next()?.1, halves.next()?.1);
    (second == first + 4 && first % 8 == 0 && first > 0x100).then(|| u32::try_from(first).ok())?
}

/// The future: its size, where it has its state, and what runs it.
struct Polled {
    size: u32,
    state: u32,
    poll: Code,
}

/// It starts with the state 0, right behind the client, and has what was
/// chosen behind that.
fn polled(cx: &Ctx, boxes: &Code) -> Pick<Polled> {
    let missing = Status::Missing;
    let size = |c: &Call| last_write(boxes.args(c.index), Register::RCX).filter(|_| sets(boxes.args(c.index), Register::RDX, 8))?.try_immediate(1).ok();
    let size = u32::try_from(only(boxes.calls().iter().filter_map(size).collect::<BTreeSet<_>>())?).map_err(|_| missing)?;
    let vtable = |t: u32| {
        let word = |n: u32| cx.bytes(t + n * 8, 8).and_then(|w| Some(u64::from_le_bytes(w.try_into().ok()?)));
        ([word(1), word(2)] == [Some(size as u64), Some(8)]).then(|| cx.code(cx.ptr_at(t + POLL)?))?
    };
    let poll = only(boxes.ins.iter().filter_map(lea_target).filter_map(vtable))?;
    let state = poll.ins.iter().find_map(|i| read(i, 1).filter(|r| i.mnemonic() == Mnemonic::Movzx && r.0 == Register::RDX)).ok_or(missing)?.1;
    let jump = poll.ins.iter().position(|i| i.flow_control() == FlowControl::IndirectBranch).ok_or(missing)?;
    // The first entry of the table for the state is right behind the jump.
    let table = poll.ins[..jump].iter().rev().find_map(lea_target).ok_or(missing)?;
    let entry = cx.bytes(table, 4).map(|w| i32::from_le_bytes(w.try_into().unwrap())).ok_or(missing)?;
    let begin = poll.ins.get(jump + 1).ok_or(missing)?.ip();
    let first: Vec<_> = poll.ins[jump + 1..].iter().take_while(|i| i.flow_control() == FlowControl::Next).collect();
    let client = first.iter().any(|i| i.mnemonic() == Mnemonic::Lea && i.memory_displacement64() == state - 8);
    let chosen = first.iter().any(|i| read(i, 1).is_some_and(|r| r.1 == state + 1));
    let fits = table.checked_add_signed(entry).map(u64::from) == Some(begin) && client && chosen && state + 1 < size as u64;
    fits.then_some(Polled { size, state: state as u32, poll }).ok_or(missing)
}

/// What gives the account's connections, if they are there, from a place in
/// the state, and that place.
fn connections(cx: &Ctx, poll: &Code, lock: u32, state: u32) -> Pick<[u32; 2]> {
    let locks: Vec<u64> = cx.code(lock).ok_or(Status::Missing)?.ins.iter().filter_map(|i| read(i, 8)).map(|r| r.1).filter(|&d| d != 0).collect();
    // lea r8,[the place's vtable]; mov r9d,1; jmp <copies>
    let copies_out = |c: &Call| {
        let leaf = cx.code(c.target).filter(|l| l.ins.len() == 3 && cx.pdata.containing(l.begin).is_none())?;
        let place = cx.code(cx.ptr_at(lea_target(&leaf.ins[0])? + 0x10)?).filter(|p| p.ins.len() == 2)?;
        let lea = place.ins[0];
        let at = (lea.mnemonic() == Mnemonic::Lea && lea.memory_base() == Register::RCX && lea.op0_register() == Register::RAX).then(|| lea.memory_displacement64())?;
        let copies = cx.code(leaf.tail_jump(2)?)?;
        let calls = copies.calls();
        let asks = copies.ins.iter().position(|i| i.flow_control() == FlowControl::IndirectCall)?;
        let get = calls.iter().find(|c| c.index > asks)?;
        let locked = locks.iter().all(|&l| copies.ins[..asks].iter().any(|i| read(i, 8).is_some_and(|r| r.1 == l)));
        let from = last_write(copies.args(asks), Register::RCX).filter(|i| i.mnemonic() == Mnemonic::Lea)?.memory_displacement64();
        let given = self::copies(copies.args(get.index), Register::RCX, Register::RAX);
        let looks = cx.code(get.target).filter(|l| cx.pdata.containing(l.begin).is_none() && l.ins.iter().all(|i| store(i).is_none()))?;
        let own = looks.ins.first().is_some_and(|i| i.memory_base() == Register::RCX);
        (locked && !locks.is_empty() && from == state as u64 && given && own).then_some([looks.begin, u32::try_from(at).ok()?])
    };
    only(poll.calls().iter().filter_map(copies_out).collect::<BTreeSet<_>>())
}

/// The size of a connection, and where it has its type, whether it was
/// revoked, and whether its activity is shown. The future looks at a copy of
/// each on the stack.
fn connection(cx: &Ctx, poll: &Code) -> Pick<[u32; 4]> {
    let missing = Status::Missing;
    let compares = |code: &Code| SPOTIFY.iter().all(|&part| code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.try_immediate(1).ok() == Some(part)));
    let targets: BTreeSet<u32> = poll.calls().iter().map(|c| c.target).collect();
    let code = only(targets.into_iter().filter_map(|t| cx.code(t)).filter(compares))?;
    let index = |i: &Instruction| code.index_of(i.ip() as u32);
    let on_stack = |i: &Instruction, size: usize| i.memory_base() == Register::RBP && i.memory_size().size() == size;
    let known = |size: usize, value: u64| {
        move |i: &&Instruction| i.mnemonic() == Mnemonic::Cmp && i.op0_kind() == OpKind::Memory && on_stack(i, size) && i.try_immediate(1).ok() == Some(value)
    };
    let length = only(code.ins.iter().filter(known(8, "spotify".len() as u64)))?;
    let from = index(length).ok_or(missing)?;
    let revoked = code.ins[from..].iter().find(known(1, 0)).ok_or(missing)?;
    let to = index(revoked).ok_or(missing)?;
    let shown = code.ins[to..].windows(2).find(|w| {
        let loads = w[0].mnemonic() == Mnemonic::Mov && w[0].op1_kind() == OpKind::Memory && on_stack(&w[0], 1);
        loads && w[1].mnemonic() == Mnemonic::Cmp && w[1].op0_register() == w[0].op0_register() && w[1].op1_kind() == OpKind::Memory
    });
    let shown = shown.ok_or(missing)?[0];

    let copied = code.calls().into_iter().rfind(|c| c.index < from).ok_or(missing)?;
    let args = code.args(copied.index);
    let size = last_write(args, Register::R8).and_then(|i| i.try_immediate(1).ok()).ok_or(missing)?;
    let to = last_write(args, Register::RCX).filter(|i| i.op1_kind() == OpKind::Register).ok_or(missing)?.op1_register();
    let (_, base) = place(&code.ins[..copied.index], to).ok_or(missing)?;
    let at = |i: &Instruction| i.memory_displacement64().checked_sub(base).filter(|&at| at < size);
    let found = (|| Some([size, at(length)?.checked_sub(0x10)?, at(revoked)?, at(&shown)?].map(|v| v as u32)))();
    found.ok_or(missing)
}

/// Runs the future in a session: out, the session's number and key, the app,
/// the future, and where in the code. Also what makes a session's key, and
/// where a session has the number and what the key is made from.
fn share(cx: &Ctx, sites: &[(u32, u32)], boxes: u32, size: u32) -> Pick<[u32; 4]> {
    let missing = Status::Missing;
    let (code, _) = cx.only_caller(sites, boxes).ok_or(missing)?;
    let whole = code.ins.windows(8).any(|w| sets(w, Register::RCX, size as u64 / 8) && w.last().is_some_and(|i| i.mnemonic() == Mnemonic::Movsq));
    let looks = cx.code(code.calls().first().ok_or(missing)?.target).ok_or(missing)?;
    let key = *looks.calls().last().ok_or(missing)?;
    let args = looks.args(key.index);
    let of = last_write(args, Register::RCX).filter(|i| i.mnemonic() == Mnemonic::Lea && i.memory_base() == Register::RAX).ok_or(missing)?.memory_displacement64();
    let id = args.iter().find(|i| i.mnemonic() == Mnemonic::Xor).and_then(|i| read(i, 8)).filter(|r| r.0 == Register::RAX).ok_or(missing)?.1;
    let fits = whole && takes(cx, &code, 6) && takes(cx, &looks, 3) && [of, id].iter().all(|&at| at < 0x100);
    fits.then_some([code.begin, key.target, id as u32, of as u32]).ok_or(missing)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::super::super::fixture::{b, size, Image, Op, Reg};
    use super::*;
    use crate::disasm::call_sites;
    use crate::xref::StringRefs;
    use Op::{Call, Jmp, Lea};

    const RET: &[u8] = &[0xC3];
    const ENTER: &[u8] = &[0x53, 0x56, 0x48, 0x83, 0xEC, 0x58]; // push rbx; push rsi; sub rsp,58h
    const LEAVE: &[u8] = &[0x48, 0x83, 0xC4, 0x58, 0x5E, 0x5B, 0xC3];

    const HAS_LIST: &[u8] = &[0x48, 0x83, 0x78, 0x30, 0xFF]; // cmp qword [rax+30h],-1
    const RARE: &[u8] = &[0x48, 0x8B, 0x80, 0x88, 2, 0, 0]; // mov rax,[rax+288h]
    const LIST: &[u8] = &[0x48, 0x8B, 0x70, 0x30]; // mov rsi,[rax+30h]
    const TAKEN: &[u8] = &[0x48, 0xC7, 0x40, 0x30, 0xFF, 0xFF, 0xFF, 0xFF]; // mov qword [rax+30h],-1
    const LOCAL: &[u8] = &[0x48, 0xC7, 1, 0xFF, 0xFF, 0xFF, 0xFF]; // mov qword [rcx],-1
    const A_PRESS: &[u8] = &[0xB9, 0x18, 0, 0, 0]; // mov ecx,18h
    const SAME_BUTTON: &[u8] = &[0x8A, 0x42, 0x10, 0x3A, 0x41, 0x10]; // mov al,[rdx+10h]; cmp al,[rcx+10h]
    const ITS_CALL: &[u8] = &[0x48, 0x8B, 0x43, 8, 0x48, 0x8B, 0x40, 0x28]; // mov rax,[rbx+8]; mov rax,[rax+28h]
    const HANDS_ON: &[u8] = &[0x49, 0x89, 0xF8, 0x49, 0x89, 0xF1]; // mov r8,rdi; mov r9,rsi
    const JUMP: &[u8] = &[0xFF, 0xE0]; // jmp rax
    const KEEP: &[u8] = &[0x48, 0x89, 0xC6]; // mov rsi,rax
    const NONE: &[u8] = &[0x48, 0x89, 0x48, 0x30]; // mov [rax+30h],rcx
    const NOTHING: &[u8] = &[0x90; 0x80];
    const PUT: &[u8] = &[0x48, 0x89, 0x86, 0x88, 2, 0, 0]; // mov [rsi+288h],rax

    // mov edx,[rcx]; mov r8d,[rcx+4]; mov r9,rsi; mov rcx,rbx
    const NUMBER: &[u8] = &[0x8B, 0x11, 0x44, 0x8B, 0x41, 4, 0x49, 0x89, 0xF1, 0x48, 0x89, 0xD9];
    const IS_NONE: &[u8] = &[0x83, 0x3B, 0]; // cmp dword [rbx],0
    const WINDOW: &[u8] = &[0x8B, 0xA9, 0x58, 0x39, 0, 0]; // mov ebp,[rcx+3958h]
    const ITS_REST: &[u8] = &[0x44, 0x8B, 0xB9, 0x5C, 0x39, 0, 0]; // mov r15d,[rcx+395Ch]

    const A_BOX: &[u8] = &[0xB9, 0x78, 0, 0, 0, 0xBA, 8, 0, 0, 0]; // mov ecx,78h; mov edx,8
    const STATE: &[u8] = &[0x49, 0x89, 0xD0, 0x0F, 0xB6, 0x42, 0x70]; // mov r8,rdx; movzx eax,byte [rdx+70h]
    // movsxd rax,[rcx+rax*4]; add rax,rcx; jmp rax
    const SWITCH: &[u8] = &[0x48, 0x63, 4, 0x81, 0x48, 1, 0xC8, 0xFF, 0xE0];
    const CLIENT: &[u8] = &[0x49, 0x8D, 0x78, 0x68]; // lea rdi,[r8+68h]
    const CHOSEN: &[u8] = &[0x41, 0x8A, 0x40, 0x71]; // mov al,[r8+71h]
    const ONCE: &[u8] = &[0x41, 0xB9, 1, 0, 0, 0]; // mov r9d,1
    const PLACE: &[u8] = &[0x48, 0x8D, 0x81, 0x50, 0xA3, 0, 0, 0xC3]; // lea rax,[rcx+0A350h]; ret
    const LOCKED: &[u8] = &[0x48, 0x8B, 2, 0x48, 0x8B, 0x90, 0xE8, 7, 0, 0]; // mov rax,[rdx]; mov rdx,[rax+7E8h]
    const IN_STATE: &[u8] = &[0x48, 0x8D, 0x4F, 0x10]; // lea rcx,[rdi+10h]
    const ASK: &[u8] = &[0xFF, 0xD0]; // call rax
    const GIVE: &[u8] = &[0x48, 0x89, 0xC1]; // mov rcx,rax
    const LOOKS: &[u8] = &[0x48, 0x83, 0xB9, 0x80, 0, 0, 0, 0, 0x48, 0x8B, 0x81, 0xD0, 0, 0, 0]; // cmp qword [rcx+80h],0; mov rax,[rcx+0D0h]

    // lea r15,[rbp+78h]; mov r8d,0C8h; mov rcx,r15
    const COPY: &[u8] = &[0x4C, 0x8D, 0x7D, 0x78, 0x41, 0xB8, 0xC8, 0, 0, 0, 0x4C, 0x89, 0xF9];
    const LENGTH: &[u8] = &[0x48, 0x83, 0xBD, 0xB8, 0, 0, 0, 7]; // cmp qword [rbp+0B8h],7
    const SPOT: &[u8] = &[0xBA, b's', b'p', b'o', b't']; // mov edx,"spot"
    const IFY: &[u8] = &[0xBA, b't', b'i', b'f', b'y'];
    const REVOKED: &[u8] = &[0x80, 0xBD, 0x39, 1, 0, 0, 0]; // cmp byte [rbp+139h],0
    const SHOWN: &[u8] = &[0x8A, 0x85, 0x3B, 1, 0, 0, 0x3A, 7]; // mov al,[rbp+13Bh]; cmp al,[rdi]

    // mov rbx,rcx; mov rcx,rdx; mov rdx,r8; mov r8,r9
    const SESSION: &[u8] = &[0x48, 0x89, 0xCB, 0x48, 0x89, 0xD1, 0x4C, 0x89, 0xC2, 0x4D, 0x89, 0xC8];
    // mov ecx,0Fh; mov rsi,[rsp+90h]; lea rdi,[rsp+20h]; rep movsq
    const FUTURE: &[u8] = &[0xB9, 0xF, 0, 0, 0, 0x48, 0x8B, 0xB4, 0x24, 0x90, 0, 0, 0, 0x48, 0x8D, 0x7C, 0x24, 0x20, 0xF3, 0x48, 0xA5];
    const WHERE: &[u8] = &[0x48, 0x8B, 0x84, 0x24, 0x98, 0, 0, 0, 0x48, 0x89, 3]; // mov rax,[rsp+98h]; mov [rbx],rax
    const FIND: &[u8] = &[0x48, 0x89, 0xCE, 0x48, 0x89, 0xD3, 0x49, 0x8B, 8]; // mov rsi,rcx; mov rbx,rdx; mov rcx,[r8]
    const IS_IT: &[u8] = &[0x48, 0x8D, 0x48, 0x20, 0x48, 0x33, 0x70, 0x30]; // lea rcx,[rax+20h]; xor rsi,[rax+30h]
    const KEY: &[u8] = &[0x48, 0x31, 0xD8]; // xor rax,rbx

    fn image() -> Image {
        let mut i = Image::default();
        for name in ["other", "alloc", "grow", "own", "update", "locks", "of_window"] {
            i.func(name, vec![b(RET)]);
        }
        let dismiss = i.string(DISMISS);
        i.func(
            "draws",
            vec![
                b(ENTER), Lea(Reg::Rax, dismiss), Call("other"), b(HAS_LIST), Call("own"), b(RARE), b(LIST), b(TAKEN), Call("other"), b(LOCAL),
                Call("adds"), b(LEAVE),
            ],
        );
        let listener = i.box_vtable(PRESS, 8, &[(0x20, "listener"), (0x28, "listener")]);
        i.func("adds", vec![b(ENTER), b(A_PRESS), Call("alloc"), Call("grow"), Lea(Reg::Rdx, listener), b(LEAVE)]);
        i.func("listener", vec![b(SAME_BUTTON), Call("other"), b(ITS_CALL), b(HANDS_ON), b(JUMP)]);
        i.func("slots", vec![b(&[0x56]), Call("whole"), b(KEEP), b(RARE), Call("alloc"), b(NONE), b(NOTHING), b(PUT), b(&[0x5E, 0xC3])]);
        i.func("whole", vec![b(&[0x56]), Call("other"), b(&[0x5E]), Jmp("own")]);

        let text = i.string(WORKSPACE);
        i.func("later", vec![b(ENTER), b(NUMBER), Call("of_window"), b(IS_NONE), Lea(Reg::R8, text), Call("update"), b(LEAVE)]);
        i.func("window", vec![b(WINDOW), b(ITS_REST), b(RET)]);

        let name = i.string(SWITCHED);
        let future = i.box_vtable(0x78, 8, &[(0, "other"), (POLL, "poll")]);
        i.func("boxes", vec![b(ENTER), b(A_BOX), Call("alloc"), Lea(Reg::Rax, future), Lea(Reg::Rax, name), b(LEAVE)]);
        let begin = size(&[b(STATE), Lea(Reg::Rcx, 0), b(SWITCH)]);
        let states = i.jump_table(&[("poll", begin)]);
        i.func("poll", vec![b(STATE), Lea(Reg::Rcx, states), b(SWITCH), b(CLIENT), b(CHOSEN), Call("copies_out"), Call("filter"), b(RET)]);
        let place = i.vtable(&[(0x10, "place")]);
        i.leaf("copies_out", vec![Lea(Reg::R8, place), b(ONCE), Jmp("copies")]);
        i.leaf("place", vec![b(PLACE)]);
        i.func("copies", vec![b(LOCKED), Call("locks"), b(IN_STATE), b(ASK), b(GIVE), Call("looks"), Call("other"), b(RET)]);
        i.leaf("lock", vec![b(LOCKED), Jmp("locks")]);
        i.leaf("looks", vec![b(LOOKS), b(RET)]);
        i.func("filter", vec![b(COPY), Call("other"), b(LENGTH), b(SPOT), b(IFY), b(REVOKED), b(SHOWN), b(RET)]);

        i.func("share", vec![b(ENTER), b(SESSION), Call("session"), b(FUTURE), b(WHERE), Call("boxes"), b(LEAVE)]);
        i.func("session", vec![b(ENTER), b(FIND), Call("other"), b(IS_IT), Call("key"), b(KEY), b(LEAVE)]);
        i.leaf("key", vec![b(&[0x48, 0x8B, 1]), b(RET)]);
        i
    }

    /// The five roles and the constants, or what is missing.
    fn found(change: impl Fn(&mut Image)) -> Vec<&'static str> {
        let mut i = image();
        change(&mut i);
        i.ask(|cx, at: &HashMap<&'static str, u32>| {
            let refs = StringRefs::collect(cx.pe, &AREA.strings.iter().copied().collect());
            let cx = &Ctx { refs: &refs, ..*cx };
            let mut out = Picks::default();
            for (role, name) in [("lists.listener_grow", "grow"), ("lists.entity_update", "update"), ("media.window_session", "window"), ("channels.lock", "lock")] {
                out.functions.insert(role, Ok(at[name]));
            }
            out.constants.insert("channels.state".into(), 0x10);
            let area = find(cx);
            let sites = call_sites(cx.pe, &area.callers_of());
            area.finish(cx, &sites, &mut out);

            let functions = AREA.roles.iter().zip(["slots", "of_window", "looks", "share", "key"]);
            let functions = functions.filter(|(role, name)| out.functions[*role] != Ok(at[*name])).map(|(role, _)| *role);
            let constants = EXPECTED.constants.iter().filter(|(name, value)| out.constants.get(*name) != Some(value)).map(|c| c.0);
            functions.chain(constants).collect()
        })
    }

    #[test]
    fn finds_everything_as_it_is() {
        assert_eq!(found(|_| {}), Vec::<&str>::new());
    }

    #[test]
    fn what_is_not_as_known_is_not_found() {
        type Change = (&'static str, &'static [&'static str], fn(&mut Image));
        const PRESSES: &[&str] = &["spotify.slots", "spotify.presses_at"];
        const CONNECTIONS: &[&str] = &["spotify.connections", "spotify.connections_at"];
        const CONNECTION: &[&str] = &["spotify.connection_size", "spotify.connection_type", "spotify.connection_revoked", "spotify.connection_shown"];
        const SHARE: &[&str] = &["spotify.share", "spotify.session_key", "spotify.session_id_at", "spotify.session_key_at"];
        let changes: [Change; 27] = [
            ("the list is not looked at", PRESSES, |i| i.replace("draws", b(HAS_LIST), b(&[0x48, 0x83, 0x78, 0x38, 0xFF]))),
            ("the list is not taken", PRESSES, |i| i.replace("draws", b(TAKEN), b(&[0x90; 8]))),
            ("another list is taken", PRESSES, |i| i.replace("draws", b(LIST), b(&[0x48, 0x8B, 0x70, 0x38]))),
            ("a press of another size", PRESSES, |i| i.replace("adds", b(A_PRESS), b(&[0xB9, 0x28, 0, 0, 0]))),
            ("any button", PRESSES, |i| i.replace("listener", b(SAME_BUTTON), b(&SAME_BUTTON[..3]))),
            ("no window and app", PRESSES, |i| i.replace("listener", b(HANDS_ON), b(&HANDS_ON[..3]))),
            ("another place of the part", PRESSES, |i| i.replace("slots", b(PUT), b(&[0x48, 0x89, 0x86, 0x98, 2, 0, 0]))),
            ("the list is not empty at first", PRESSES, |i| i.replace("slots", b(NONE), b(&[0x90; 4]))),
            ("not the element's own part", PRESSES, |i| i.func("whole", vec![b(&[0x56]), Call("other"), b(&[0x5E]), Jmp("alloc")])),
            ("only half of the window's number", &["spotify.workspace"], |i| i.replace("later", b(NUMBER), b(&[0x8B, 0x11, 0x49, 0x89, 0xF1, 0x48, 0x89, 0xD9]))),
            ("always a workspace", &["spotify.workspace"], |i| i.replace("later", b(IS_NONE), b(&[0x90; 3]))),
            ("no update of it", &["spotify.workspace"], |i| i.retarget("later", 1, "other")),
            ("two that are far apart", &["spotify.window_id"], |i| i.replace("window", b(ITS_REST), b(&[0x44, 0x8B, 0xB9, 0x6C, 0x39, 0, 0]))),
            ("another lock", CONNECTIONS, |i| i.replace("lock", b(LOCKED), b(&[0x48, 0x8B, 2, 0x48, 0x8B, 0x90, 0xF0, 7, 0, 0]))),
            ("another state", CONNECTIONS, |i| i.replace("copies", b(IN_STATE), b(&[0x48, 0x8D, 0x4F, 0x18]))),
            ("something else is looked at", CONNECTIONS, |i| i.replace("copies", b(GIVE), b(&[0x48, 0x89, 0xF1]))),
            ("the look changes something", CONNECTIONS, |i| i.ops("looks").insert(1, b(&[0x48, 0x89, 0x41, 8]))),
            ("another service", CONNECTION, |i| i.replace("filter", b(SPOT), b(IFY))),
            ("another length", CONNECTION, |i| i.replace("filter", b(LENGTH), b(&[0x48, 0x83, 0xBD, 0xB8, 0, 0, 0, 6]))),
            ("revoked ones too", CONNECTION, |i| i.replace("filter", b(REVOKED), b(&[0x90; 7]))),
            ("shown or not", CONNECTION, |i| i.replace("filter", b(SHOWN), b(&SHOWN[..6]))),
            ("behind the connection", CONNECTION, |i| i.replace("filter", b(REVOKED), b(&[0x80, 0xBD, 0x79, 1, 0, 0, 0]))),
            ("four parameters", SHARE, |i| i.replace("share", b(WHERE), b(&[0x90; 11]))),
            ("half of the future", SHARE, |i| i.ops("share").iter_mut().for_each(|o| if *o == b(FUTURE) { *o = b(&[&[0xB9, 8][..], &FUTURE[2..]].concat()) })),
            ("another session", SHARE, |i| i.replace("session", b(IS_IT), b(&[0x48, 0x8D, 0x48, 0x20, 0x48, 0x33, 0x73, 0x30]))),
            ("two that start it", SHARE, |i| i.func("second", vec![Call("boxes"), b(RET)])),
            ("another name", &["spotify.choice_size"], |i| i.func("boxes", vec![b(RET)])),
        ];
        for (what, missing, change) in changes {
            let found = found(change);
            assert!(missing.iter().all(|m| found.contains(m)), "{what}: only {found:?} are missing");
            // The rest does not depend on it.
            assert!(what == "another name" || found == missing, "{what}: {found:?} are missing");
        }
    }

    #[test]
    fn the_future_begins_as_known() {
        let changes: [fn(&mut Image); 4] = [
            |i| i.replace("poll", b(CLIENT), b(&[0x49, 0x8D, 0x78, 0x60])),
            |i| i.replace("poll", b(CHOSEN), b(&[0x41, 0x8A, 0x40, 0x72])),
            |i| i.replace("boxes", b(A_BOX), b(&[0xB9, 0x80, 0, 0, 0, 0xBA, 8, 0, 0, 0])),
            |i| i.ops("poll").insert(1, b(&[0x90])),
        ];
        for (n, change) in changes.into_iter().enumerate() {
            let found = found(change);
            for name in ["spotify.choice_size", "spotify.choice_state", "spotify.share", "spotify.connections"] {
                assert!(found.contains(&name), "{n}: {name} is found");
            }
        }
    }
}
