//! What it takes to mark everything as read: the ids of all servers, and
//! Discord's own functions that mark servers and direct messages.
//!
//! Direct messages are marked by a message to the notification center. Ruscord
//! gives it a session in place of the center, so the rule must show that this
//! message uses nothing else of it.

use std::ops::Range;

use iced_x86::{FlowControl, Instruction, Mnemonic, OpKind, Register};

use super::super::code::{copies, last_write, lea_target, store, Call, Code};
use super::super::signature::{any_reads, takes};
use super::super::{only, Ctx, Pick, Picks};
use super::{fill, only_using, place, Area, Find};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::disasm::call_sites;
use crate::report::Status;

const ACK_ALL: &str = "nc-ack-all";
const MARK_FOLDER: &str = "mark-folder-read";
const FRIENDS: &str = "title-bar:friends";
/// Each is used by one function that looks a server up by its id.
const OF_A_SERVER: [&str; 3] = ["CONFERENCE", "GUILD_ONBOARDING_HAS_PROMPTS", "ACTIVITY_FEED_ENABLED_BY_USER"];

const STRINGS: &[&str] = &[ACK_ALL, MARK_FOLDER, FRIENDS, OF_A_SERVER[0], OF_A_SERVER[1], OF_A_SERVER[2]];

pub(super) const AREA: Area = Area {
    roles: &ROLES,
    strings: STRINGS,
    icons: &["CircleQuestion", "DoubleCheckmark"],
    find: Find::Now(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("read-state.session_key", 0xC943660),
        ("read-state.store_lock", 0xC845B20),
        ("read-state.store_unlock", 0x40FF),
        ("read-state.mark_servers", 0x79942E2),
        ("read-state.center_update", 0x120906D4),
    ],
    leaves: &["read-state.session_key", "read-state.store_lock"],
    constants: &[
        ("icon.CircleQuestion", 0x7F),
        ("icon.DoubleCheckmark", 0xA3),
        ("read-state.client", 0x20),
        ("read-state.key", 0x30),
        ("read-state.server_size", 0x3C8),
        ("read-state.servers", 0xBDE8),
        ("read-state.servers_count", 0xBE00),
        ("read-state.servers_mask", 0xBDF0),
        ("read-state.store", 0x10),
    ],
    hooked: &[],
};

const ROLES: [&str; 5] = [
    "read-state.session_key",
    "read-state.store_lock",
    "read-state.store_unlock",
    "read-state.mark_servers",
    "read-state.center_update",
];

fn find(cx: &Ctx, out: &mut Picks) {
    let found = find_all(cx);
    if let Ok((_, constants)) = &found {
        out.constants.extend(constants.iter().map(|&(name, value)| (format!("read-state.{name}"), value)));
    }
    fill(out, &ROLES, found.map(|(roles, _)| roles));
}

type Constants = [(&'static str, u32); 7];

/// All of it or nothing: a part would mark only a part as read.
fn find_all(cx: &Ctx) -> Pick<([u32; 5], Constants)> {
    let center = only_using(cx, &[ACK_ALL])?;
    let friends = only_using(cx, &[FRIENDS])?;
    let menu = only_using(cx, &[MARK_FOLDER])?;
    let (stage, map) = server_map(cx)?;
    let lists: Vec<Locked> = locked(&center).collect();

    // Callers of the lists that the center reads, and of the one that asks
    // for a server. This reads all of `.text`.
    let mut wanted: Vec<u32> = lists.iter().map(|l| l.reader).collect();
    wanted.push(stage);
    let sites = call_sites(cx.pe, &wanted);

    let mut updates = Vec::new();
    for list in &lists {
        let sites = cx.real_sites(&sites, list.reader);
        let begins: std::collections::BTreeSet<u32> = sites.iter().filter_map(|&at| Some(cx.pdata.containing(at)?.begin)).collect();
        updates.extend(begins.into_iter().filter_map(|begin| Some((begin, ack(cx, &cx.code(begin)?, list)?))));
    }
    let (update, ack) = only(updates)?;

    let session_ok = friends.calls().iter().any(|c| c.target == ack.client_of);
    let asks = cx.real_sites(&sites, stage).into_iter().any(|at| {
        let Some(code) = cx.pdata.containing(at).and_then(|f| cx.code(f.begin)) else { return false };
        let same = |l: Locked| (l.reader, l.lock, l.store) == (stage, ack.list.lock, ack.list.store) && l.param == Register::RCX;
        let found = locked(&code).any(same);
        found
    });
    let mark = mark_servers(cx, &menu, ack.executor).ok_or(Status::Missing)?;
    if !session_ok || !asks {
        return Err(Status::Missing);
    }
    let constants = [
        ("client", ack.client),
        ("key", ack.key),
        ("store", ack.list.store),
        ("servers", map.control),
        ("servers_mask", map.control + 8),
        ("servers_count", map.control + 0x18),
        ("server_size", map.entry),
    ];
    Ok(([ack.key_part, ack.list.lock, ack.unlock, mark, update], constants))
}

/// A read of the store: `lock(&guard, client)`, then the reader gets
/// `*guard + store`.
#[derive(Clone, Copy)]
struct Locked {
    lock: u32,
    reader: u32,
    store: u32,
    /// The parameter that is the store.
    param: Register,
    guard: (Register, u64),
}

/// Every pair of calls in `code` that looks like that.
fn locked(code: &Code) -> impl Iterator<Item = Locked> + '_ {
    let calls = code.calls();
    (1..calls.len()).filter_map(move |n| {
        let (lock, reader) = (calls[n - 1], calls[n]);
        let guard = place(code.args(lock.index), Register::RCX)?;
        let args = code.args(reader.index);
        let param = [Register::RCX, Register::RDX].into_iter().find_map(|reg| Some((reg, behind_guard(args, reg, guard)?)));
        let (param, store) = param?;
        Some(Locked { lock: lock.target, reader: reader.target, store, param, guard })
    })
}

/// N in `mov reg,[guard]; add reg,N`.
fn behind_guard(args: &[Instruction], reg: Register, guard: (Register, u64)) -> Option<u32> {
    let add = args.iter().rposition(|i| i.op0_kind() == OpKind::Register && i.op0_register() == reg)?;
    let load = last_write(&args[..add], reg)?;
    let loads = load.mnemonic() == Mnemonic::Mov
        && load.op1_kind() == OpKind::Memory
        && load.memory_size().size() == 8
        && (load.memory_base(), load.memory_displacement64()) == guard;
    (loads && args[add].mnemonic() == Mnemonic::Add).then(|| args[add].try_immediate(1).ok()?.try_into().ok())?
}

/// What message 1 of the notification center does.
struct Ack {
    list: Locked,
    unlock: u32,
    /// The function for a session's client, and where that is.
    client_of: u32,
    client: u32,
    /// Where the first half of its key is, and the function for the second.
    key: u32,
    key_part: u32,
    /// The function that finds where the client runs its work.
    executor: u32,
}

/// Whether message 1 of `update(this, message, cx)` marks what `list` gives.
fn ack(cx: &Ctx, update: &Code, list: &Locked) -> Option<Ack> {
    let (block, this, context) = message_one(cx, update)?;
    let ins = &update.ins[block.clone()];
    let calls: Vec<Call> = update.calls().into_iter().filter(|c| block.contains(&c.index)).collect();
    let [client, lock, reader, unlock, key, executor, ..] = calls[..] else { return None };

    let here = locked(update).find(|l| l.reader == reader.target)?;
    let list_ok = here.param == Register::RDX && (here.lock, here.store) == (list.lock, list.store) && lock.target == list.lock;
    let unlock_ok = freed(update.args(unlock.index)) == Some(here.guard) && takes(cx, &cx.code(unlock.target)?, 1);

    // As long as they hold what the caller gave: the view goes only to the two
    // getters, the context is only read at 0, the message not at all.
    let of_view = |c: &Call| copies(update.args(c.index), Register::RCX, this);
    let view_ok = reads_before_write(ins, this)?.len() == 2 && of_view(&client) && of_view(&key);
    let context_ok = matches!(reads_before_write(ins, context)?[..], [i] if {
        i.mnemonic() == Mnemonic::Mov && (i.memory_base(), i.memory_displacement64()) == (context, 0) && i.op0_register() == context
    });
    let message_ok = reads_before_write(ins, Register::RDX)?.is_empty();

    let client_at = client_getter(&cx.code(client.target)?)?;
    let (key_at, key_client, key_part) = key_getter(&cx.code(key.target)?)?;
    let ok = list_ok && unlock_ok && view_ok && context_ok && message_ok && key_client == client_at;
    ok.then_some(Ack {
        list: here,
        unlock: unlock.target,
        client_of: client.target,
        client: client_at,
        key: key_at,
        key_part,
        executor: executor.target,
    })
}

/// The instructions for message 1, up to the jump to the function's end, and
/// the registers that hold the view and the context.
fn message_one(cx: &Ctx, code: &Code) -> Option<(Range<usize>, Register, Register)> {
    let jump = code.ins.iter().position(|i| i.flow_control() != FlowControl::Next)?;
    let [load_number, load_table, load_entry, add, go] = code.ins.get(jump.checked_sub(4)?..=jump)? else { return None };
    let (table, target) = (load_table.op0_register(), go.op0_register());
    let fits = go.flow_control() == FlowControl::IndirectBranch
        && go.op0_kind() == OpKind::Register
        && (add.mnemonic(), add.op0_register(), add.op1_register()) == (Mnemonic::Add, target, table)
        && load_entry.mnemonic() == Mnemonic::Movsxd
        && (load_entry.op0_register(), load_entry.memory_base(), load_entry.memory_index()) == (target, table, target)
        && (load_entry.memory_index_scale(), load_entry.memory_displacement64()) == (4, 0)
        && (load_number.mnemonic(), load_number.op0_register().full_register()) == (Mnemonic::Movzx, target)
        && (load_number.memory_base(), load_number.memory_displacement64(), load_number.memory_size().size()) == (Register::RDX, 0, 1);

    let at = lea_target(load_table)?;
    let entry = i32::from_le_bytes(cx.bytes(at.checked_add(4)?, 4)?.try_into().ok()?);
    let start = code.index_of(at.checked_add_signed(entry)?)?;
    let end = start + code.ins[start..].iter().position(|i| i.flow_control() == FlowControl::UnconditionalBranch)?;
    let exit = code.index_of(u32::try_from(code.ins[end].near_branch64()).ok()?)?;
    let leaves = code.ins[exit..].iter().find(|i| i.flow_control() != FlowControl::Next)?.flow_control() == FlowControl::Return;

    let kept = |param: Register| {
        let mut copies = code.ins[..jump].iter().filter(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Register && i.op1_register() == param);
        let to = copies.next()?.op0_register();
        let kept = [Register::RBX, Register::RSI, Register::RDI, Register::R12, Register::R13, Register::R14, Register::R15].contains(&to);
        (kept && copies.next().is_none()).then_some(to)
    };
    (fits && leaves).then_some((start..end, kept(Register::RCX)?, kept(Register::R8)?))
}

/// The instructions that use what `reg` holds at the start of `ins`. `None` if
/// a branch could go around the write that ends this.
fn reads_before_write(ins: &[Instruction], reg: Register) -> Option<Vec<&Instruction>> {
    let mut reads = Vec::new();
    for i in ins {
        if any_reads(std::slice::from_ref(i), reg) {
            reads.push(i);
        }
        if last_write(std::slice::from_ref(i), reg).is_some() || i.flow_control() == FlowControl::Call && reg == Register::RDX {
            return Some(reads);
        }
    }
    None
}

/// The stack address in rcx, also when another register held it first.
fn freed(args: &[Instruction]) -> Option<(Register, u64)> {
    let copy = last_write(args, Register::RCX)?;
    match copy.op1_kind() {
        OpKind::Register => place(args, copy.op1_register()),
        _ => place(args, Register::RCX),
    }
}

/// N in `lea rax,[rcx+N]; ret`.
fn client_getter(code: &Code) -> Option<u32> {
    let [lea, ret] = code.ins[..] else { return None };
    let fits = (lea.mnemonic(), lea.op0_register()) == (Mnemonic::Lea, Register::RAX)
        && (lea.memory_base(), lea.memory_index()) == (Register::RCX, Register::None)
        && ret.flow_control() == FlowControl::Return;
    fits.then(|| lea.memory_displacement64().try_into().ok())?
}

/// The offsets of the key and the client, and what is asked for the rest:
/// `(rax, rdx) = ([rcx+key], part(rcx + client))`.
fn key_getter(code: &Code) -> Option<(u32, u32, u32)> {
    let [push, sub, load, add, call, second, first, free, pop, ret] = code.ins[..] else { return None };
    let kept = load.op0_register();
    let is = |i: Instruction, mnemonic, to| i.mnemonic() == mnemonic && i.op0_register() == to;
    let fits = is(push, Mnemonic::Push, kept)
        && is(sub, Mnemonic::Sub, Register::RSP)
        && is(load, Mnemonic::Mov, kept)
        && (load.memory_base(), load.memory_index(), load.memory_size().size()) == (Register::RCX, Register::None, 8)
        && is(add, Mnemonic::Add, Register::RCX)
        && call.is_call_near()
        && (is(second, Mnemonic::Mov, Register::RDX) && second.op1_register() == Register::RAX)
        && (is(first, Mnemonic::Mov, Register::RAX) && first.op1_register() == kept)
        && is(free, Mnemonic::Add, Register::RSP)
        && is(pop, Mnemonic::Pop, kept)
        && ret.flow_control() == FlowControl::Return;
    let offsets = (load.memory_displacement64().try_into().ok()?, add.try_immediate(1).ok()?.try_into().ok()?);
    fits.then_some((offsets.0, offsets.1, call.near_branch64().try_into().ok()?))
}

/// What "Mark Folder As Read" calls. The menu's items are made by `menu`;
/// the function right before it runs them, and compares their names 16 bytes
/// at a time.
fn mark_servers(cx: &Ctx, menu: &Code, executor: u32) -> Option<u32> {
    let clicked = (1..=16).find_map(|gap| cx.pdata.containing(menu.begin.checked_sub(gap)?))?;
    let code = cx.code(clicked.begin)?;
    let names = cx.refs.strings(MARK_FOLDER);
    let compares = |i: &Instruction| {
        i.mnemonic() == Mnemonic::Pcmpeqb
            && i.is_ip_rel_memory_operand()
            && u32::try_from(i.ip_rel_memory_address()).is_ok_and(|at| names.contains(&at))
    };
    let compared = only((0..code.ins.len()).filter(|&i| compares(&code.ins[i]))).ok()?;
    let call = code.calls().into_iter().find(|c| c.index > compared)?;

    // The first three parameters stay; the ids, their number and the app are
    // put in. If the name is another one, a jump skips the call.
    let between = &code.ins[compared..call.index];
    let slots: Vec<i64> = between.iter().filter_map(store).filter(|s| s.base == Register::RSP && s.size == 8).map(|s| s.offset).collect();
    let untouched = [Register::RCX, Register::RDX, Register::R8].iter().all(|&reg| last_write(between, reg).is_none());
    let ids = last_write(between, Register::R9).is_some_and(|i| i.op1_kind() == OpKind::Memory && i.memory_size().size() == 8);
    let mut branches = between.iter().filter(|i| i.flow_control() != FlowControl::Next);
    let skips = branches.next().is_some_and(|i| i.mnemonic() == Mnemonic::Jne && i.near_branch64() > code.ins[call.index].ip());
    let once = branches.next().is_none();

    let mark = cx.code(call.target)?;
    let mark_ok = takes(cx, &mark, 6) && mark.calls().iter().any(|c| c.target == executor);
    let args_ok = untouched && ids && (slots == [0x20, 0x28] || slots == [0x28, 0x20]);
    (args_ok && skips && once && mark_ok).then_some(call.target)
}

/// A hash map (SwissTable) of servers, by offset in the store: the pointer to
/// its control bytes, then the mask, the room left, the count and the hasher.
/// Entries of `entry` bytes, which start with the id, lie before the control
/// bytes.
#[derive(Clone, Copy, PartialEq, Debug)]
struct ServerMap {
    control: u32,
    entry: u32,
}

/// The first of `OF_A_SERVER`'s functions, and the map all of them read.
fn server_map(cx: &Ctx) -> Pick<(u32, ServerMap)> {
    let lookup = |text| only(cx.functions_using(text).iter().filter_map(|c| Some((c.begin, map_in(c)?))));
    let [first, second, third] = OF_A_SERVER.map(lookup);
    let (first, second, third) = (first?, second?, third?);
    if first.1 != second.1 || first.1 != third.1 {
        return Err(Status::Missing);
    }
    Ok(first)
}

/// The map `code` looks something up in: `cmp [store+count],0`, a hash with
/// what is at `count+8`, and `control - (i + 1) * entry`.
fn map_in(code: &Code) -> Option<ServerMap> {
    let field = |i: &Instruction| u32::try_from(i.memory_displacement64()).ok();
    let is_count = |i: &&Instruction| {
        i.mnemonic() == Mnemonic::Cmp && i.op0_kind() == OpKind::Memory && i.memory_size().size() == 8 && i.try_immediate(1).ok() == Some(0)
    };
    let loads = |at: u32| {
        code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Memory && i.memory_size().size() == 8 && field(i) == Some(at))
    };
    let maps = code.ins.iter().filter(is_count).filter_map(field).filter(|&count| {
        count > 0x18 && [count - 0x18, count - 0x10, count + 8].into_iter().all(loads)
    });
    let control = only(maps).ok()? - 0x18;

    // The key is at the start of the entry: that is what is compared.
    let back = |entry: &u64| {
        code.calls().iter().any(|c| {
            let last = last_write(code.args(c.index), Register::RDX);
            last.is_some_and(|i| i.mnemonic() == Mnemonic::Add && i.try_immediate(1).ok() == Some(entry.wrapping_neg()))
        })
    };
    let sizes = code.ins.iter().filter(|i| i.mnemonic() == Mnemonic::Imul && i.op_count() == 3).filter_map(|i| i.try_immediate(2).ok());
    let entry = u32::try_from(only(sizes.filter(back)).ok()?).ok()?;
    Some(ServerMap { control, entry })
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, size, with32, Image, Op, Reg, Run};
    use super::*;
    use crate::report::Status::{Ambiguous, Missing};
    use Op::{Call, Lea};

    const FOUND: [(&str, &str); 5] = [
        ("read-state.session_key", "key_part"),
        ("read-state.store_lock", "lock"),
        ("read-state.store_unlock", "unlock"),
        ("read-state.mark_servers", "mark_servers"),
        ("read-state.center_update", "update"),
    ];
    const CONSTANTS: [(&str, u32); 7] = [
        ("read-state.client", 0x20),
        ("read-state.key", 0x30),
        ("read-state.server_size", 0x3C8),
        ("read-state.servers", 0xBDE8),
        ("read-state.servers_count", 0xBE00),
        ("read-state.servers_mask", 0xBDF0),
        ("read-state.store", 0x10),
    ];
    const RET: &[u8] = &[0xC3];

    /// lea rcx / rdx,[rbp+at]; mov rcx / rdx,[rbp+at]
    fn rcx(at: u32) -> Op {
        with32(&[0x48, 0x8D, 0x8D], at, &[])
    }
    fn rdx(at: u32) -> Op {
        with32(&[0x48, 0x8D, 0x95], at, &[])
    }
    fn load_rcx(at: u32) -> Op {
        with32(&[0x48, 0x8B, 0x8D], at, &[])
    }
    fn load_rdx(at: u32) -> Op {
        with32(&[0x48, 0x8B, 0x95], at, &[])
    }
    const ADD_RCX: &[u8] = &[0x48, 0x83, 0xC1, 0x10];
    const ADD_RDX: &[u8] = &[0x48, 0x83, 0xC2, 0x10];

    /// Looks up a server in the map at `map` and uses `text`.
    fn lookup(map: u32, entry: u32, text: u32) -> Vec<Op> {
        vec![
            b(&[0x57, 0x48, 0x89, 0xCF]),                 // push rdi; mov rdi,rcx
            with32(&[0x48, 0x83, 0xBF], map + 0x18, &[0]), // cmp qword [rdi+count],0
            with32(&[0x48, 0x8B, 0x8F], map + 0x20, &[]), // mov rcx,[rdi+hasher]
            Call("hash"),
            with32(&[0x4C, 0x8B, 0xB7], map, &[]),       // mov r14,[rdi+control]
            with32(&[0x48, 0x8B, 0x9F], map + 8, &[]),   // mov rbx,[rdi+mask]
            with32(&[0x4C, 0x69, 0xE8], entry, &[]),     // imul r13,rax,entry
            b(&[0x4B, 0x8D, 0x14, 0x2E]),                // lea rdx,[r14+r13]
            with32(&[0x48, 0x81, 0xC2], entry.wrapping_neg(), &[]), // add rdx,-entry
            Call("same_id"),
            Lea(Reg::R8, text),
            with32(&[0x48, 0x69, 0xCA], 0xF0, &[]), // imul rcx,rdx,0F0h: another list
            b(&[0x5F, 0xC3]),
        ]
    }

    /// Message 1 of the notification center.
    fn ack_direct_messages() -> Vec<Op> {
        vec![
            b(&[0x48, 0x89, 0xF9]), // mov rcx,rdi
            Call("client"),
            b(&[0x48, 0x8B, 0x00, 0xF0, 0x48, 0xFF, 0x00, 0x7E, 0]), // mov rax,[rax]; lock inc [rax]; jle +0
            rdx(0xD60),
            b(&[0x48, 0x89, 0x02]), // mov [rdx],rax
            rcx(0x650),
            Call("lock"),
            load_rdx(0x650),
            b(ADD_RDX),
            rcx(0xCD8),
            Call("unread"),
            b(&[0x4C, 0x8D, 0xB5, 0x50, 6, 0, 0, 0x4C, 0x89, 0xF1]), // lea r14,[rbp+650h]; mov rcx,r14
            Call("unlock"),
            b(&[0x48, 0x89, 0xF9]),
            Call("key"),
            b(&[0x48, 0x89, 0xC7, 0x48, 0x89, 0xD3]), // mov rdi,rax; mov rbx,rdx
            rcx(0xD60),
            Call("executor"),
            b(&[0x48, 0x8B, 0x36]), // mov rsi,[rsi]
            b(&[0x48, 0x89, 0xFA, 0x49, 0x89, 0xD8, 0x49, 0x89, 0xF1]), // rdx=rdi; r8=rbx; r9=rsi
            Call("spawn"),
            b(&[0xEB, 0]), // jmp +0, to the exit
        ]
    }

    fn update(i: &mut Image, block: Vec<Op>) {
        let start = vec![
            b(&[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28]), // pushes; sub rsp,28h
            b(&[0x4C, 0x89, 0xC6, 0x48, 0x89, 0xCF]), // mov rsi,r8; mov rdi,rcx
            b(&[0x0F, 0xB6, 0x02]),                   // movzx eax,byte [rdx]
        ];
        let jump = b(&[0x48, 0x63, 0x04, 0x81, 0x48, 0x01, 0xC8, 0xFF, 0xE0]); // movsxd; add; jmp rax
        let first = size(&start) + 7 + jump.size();
        let zero = b(&[0x48, 0x89, 0xF9, 0x90]); // mov rcx,rdi; nop
        let one = first + zero.size() + 5;
        let table = i.jump_table(&[("update", first), ("update", one)]);
        let mut code = start;
        code.extend([Lea(Reg::Rcx, table), jump, zero, Call("other")]);
        code.extend(block);
        code.push(b(&[0x48, 0x83, 0xC4, 0x28, 0x5F, 0x5E, 0xC3]));
        i.func("update", code);
    }

    /// What runs the menu; the function that makes its items comes right after it.
    fn menu(compare: u32) -> Vec<Op> {
        vec![
            b(&[0x48, 0x83, 0xEC, 0x38, 0xF3, 0x41, 0x0F, 0x6F, 0x02]), // sub rsp,38h; movdqu xmm0,[r10]
            // pcmpeqb xmm0,[rip -> compare]; this function is the first, at 0x1000
            with32(&[0x66, 0x0F, 0x74, 0x05], compare.wrapping_sub(0x1000 + 9 + 8), &[]),
            b(&[0x66, 0x44, 0x0F, 0xD7, 0xC8, 0x41, 0x81, 0xF9, 0xFF, 0xFF, 0, 0, 0x75, 0x19]), // pmovmskb r9d; cmp; jne
            b(&[0x4C, 0x8B, 0x54, 0x24, 0x78, 0x4C, 0x8B, 0x4C, 0x24, 0x70]), // r10=[rsp+78h]; r9=[rsp+70h]
            b(&[0x48, 0x89, 0x44, 0x24, 0x28, 0x4C, 0x89, 0x54, 0x24, 0x20]), // [rsp+28h]=rax; [rsp+20h]=r10
            Call("mark_servers"),
            b(&[0x48, 0x83, 0xC4, 0x38, 0xC3]),
        ]
    }

    /// Four registers and [rsp+28h], [rsp+30h].
    fn mark_servers() -> Vec<Op> {
        vec![
            b(&[0x48, 0x8B, 0x01, 0x48, 0x89, 0xD0, 0x4C, 0x89, 0xC0, 0x4C, 0x89, 0xC8]),
            b(&[0x48, 0x8B, 0x44, 0x24, 0x28, 0x48, 0x8B, 0x44, 0x24, 0x30, 0x48, 0x83, 0xEC, 0x28]),
            Call("executor"),
            b(&[0x48, 0x83, 0xC4, 0x28, 0xC3]),
        ]
    }

    fn image() -> Image {
        let mut i = Image::default();
        let [ack_all, folder, friends] = [ACK_ALL, MARK_FOLDER, FRIENDS].map(|s| i.string(s));
        for name in ["hash", "same_id", "other", "unread", "unlock", "executor", "spawn", "key_part", "real_lock"] {
            i.func(name, vec![b(&[0x48, 0x8B, 0x01, 0xC3])]); // mov rax,[rcx]
        }
        i.leaf("client", vec![b(&[0x48, 0x8D, 0x41, 0x20, 0xC3])]); // lea rax,[rcx+20h]; ret
        i.func(
            "key",
            vec![
                b(&[0x56, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x8B, 0x71, 0x30, 0x48, 0x83, 0xC1, 0x20]), // rsi=[rcx+30h]; rcx+=20h
                Call("key_part"),
                b(&[0x48, 0x89, 0xC2, 0x48, 0x89, 0xF0, 0x48, 0x83, 0xC4, 0x20, 0x5E, 0xC3]), // rdx=rax; rax=rsi
            ],
        );
        i.leaf("lock", vec![b(&[0x48, 0x8B, 0x02]), Op::Jmp("real_lock")]);
        i.func("friends", vec![Lea(Reg::Rdx, friends), Call("client"), b(RET)]);
        i.func(
            "center",
            vec![
                Lea(Reg::Rdx, ack_all),
                rcx(0x1FF0), rdx(0x40D8), Call("lock"),
                load_rdx(0x1FF0), b(ADD_RDX), rcx(0xB90), Call("unread"),
                rcx(0x1FF0), Call("unlock"),
                b(RET),
            ],
        );
        update(&mut i, ack_direct_messages());
        i.func("a_menu", menu(folder));
        i.func("a_menu_items", vec![Lea(Reg::Rdx, folder), b(RET)]);
        i.func("mark_servers", mark_servers());
        for (name, text) in ["stage", "onboarding", "activity"].into_iter().zip(OF_A_SERVER) {
            let text = i.string(text);
            i.func(name, lookup(0xBDE8, 0x3C8, text));
        }
        i.func("asks", vec![rcx(0x760), rdx(0x11D0), Call("lock"), load_rcx(0x760), b(ADD_RCX), Call("stage"), b(RET)]);
        i
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    fn assert_missing(what: &str, change: impl Fn(&mut Image)) {
        let r = run(change);
        for (role, _) in FOUND {
            assert_eq!(r.status(role), Missing, "{what}: {role}");
        }
        assert!(r.located.constants.is_empty(), "{what}: {:?}", r.located.constants);
    }

    fn with_block(i: &mut Image, change: impl Fn(&mut Vec<Op>)) {
        let mut block = ack_direct_messages();
        change(&mut block);
        update(i, block);
    }

    #[test]
    fn finds_everything_for_marking_as_read() {
        let r = run(|_| {});
        for (role, name) in FOUND {
            r.assert_at(role, name);
        }
        let constants: Vec<_> = r.located.constants.iter().map(|(name, v)| (name.as_str(), *v)).collect();
        assert_eq!(constants, CONSTANTS);
    }

    #[test]
    fn message_one_does_only_the_known_steps() {
        assert_missing("another list", |i| with_block(i, |c| c[10] = Call("other")));
        assert_missing("another lock", |i| with_block(i, |c| c[6] = Call("other")));
        assert_missing("another lock's store", |i| with_block(i, |c| c[7] = load_rdx(0x658)));
        assert_missing("unlocks something else", |i| with_block(i, |c| c[11] = rcx(0x658)));
        assert_missing("not the executor", |i| with_block(i, |c| c[17] = Call("other")));
        assert_missing("another key", |i| with_block(i, |c| c[14] = Call("other")));
        assert_missing("goes on", |i| with_block(i, |c| *c.last_mut().unwrap() = b(&[0x90, 0x90])));
    }

    #[test]
    fn the_view_is_used_only_as_a_session() {
        assert_missing("a field", |i| with_block(i, |c| c.insert(2, b(&[0x48, 0x8B, 0x57, 0x40])))); // mov rdx,[rdi+40h]
        assert_missing("given away", |i| with_block(i, |c| c.insert(15, b(&[0x48, 0x89, 0xF9])))); // a third time
        assert_missing("the context", |i| with_block(i, |c| c[18] = b(&[0x48, 0x8B, 0x76, 8]))); // mov rsi,[rsi+8]
        assert_missing("the message", |i| with_block(i, |c| c.insert(0, b(&[0x48, 0x8B, 0x42, 8])))); // mov rax,[rdx+8]
        assert_missing("not a session", |i| i.remove_call("friends", "client"));
        assert_missing("another client", |i| i.leaf("client", vec![b(&[0x48, 0x8D, 0x41, 0x28, 0xC3])]));
    }

    #[test]
    fn marking_servers_is_the_folder_menus_action() {
        let other = |i: &mut Image| {
            let at = i.string("mute-folder-read");
            i.func("a_menu", menu(at));
        };
        assert_missing("another action", other);
        assert_missing("five parameters", |i| i.ops("mark_servers")[1] = b(&[0x48, 0x8B, 0x44, 0x24, 0x28, 0x48, 0x83, 0xEC, 0x28]));
        assert_missing("runs differently", |i| i.retarget("mark_servers", 0, "other"));
        let twice = run(|i| {
            let code = i.ops("a_menu_items").clone();
            i.func("c_menu", code);
        });
        assert_eq!(twice.status("read-state.mark_servers"), Ambiguous);
    }

    #[test]
    fn three_functions_must_agree_on_the_server_map() {
        let change = |name: &'static str, map: u32, entry: u32| {
            move |i: &mut Image| {
                let Some(&Lea(_, text)) = i.ops(name).iter().find(|o| matches!(o, Lea(..))) else { panic!() };
                i.func(name, lookup(map, entry, text));
            }
        };
        assert_missing("another place", change("activity", 0xBE18, 0x3C8));
        assert_missing("another size", change("onboarding", 0xBDE8, 0x3D0));
        assert_missing("one is gone", |i| i.remove("activity"));
        // Others may use the text for something else.
        let more = run(|i| {
            let Some(&Lea(_, text)) = i.ops("activity").iter().find(|o| matches!(o, Lea(..))) else { panic!() };
            i.func("another", vec![Lea(Reg::Rdx, text), b(RET)]);
        });
        more.assert_at("read-state.mark_servers", "mark_servers");
    }

    #[test]
    fn the_map_must_be_in_the_store_behind_the_lock() {
        assert_missing("not asked under the lock", |i| i.retarget("asks", 0, "other"));
        assert_missing("elsewhere in it", |i| i.replace("asks", b(ADD_RCX), b(&[0x48, 0x83, 0xC1, 0x18])));
        assert_missing("another guard", |i| i.replace("asks", load_rcx(0x760), load_rcx(0x768)));
    }
}
