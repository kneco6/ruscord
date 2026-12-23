//! What Discord knows: how to reach and lock it, who is signed in, and where
//! servers, roles and members are in it.
//!
//! Two starting points: the check whether to offer moderators' tools, whose
//! callers show how to reach the state, and the function that adds up a
//! member's permissions, whose callers show how servers are looked up. The
//! names of fields come from the code that writes them out as JSON.

use std::collections::BTreeSet;

use iced_x86::{FlowControl, Instruction, Mnemonic, OpKind, Register};

use super::super::code::{copies, last_write, lea_target, store, Code, Value};
use super::super::signature::{takes, Base, Flow};
use super::super::{only, Ctx, Pick, Picks};
use super::{Area, Find, Finish};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

const STRINGS: &[&str] = &["owner_id", "mentionable"];

pub(super) const AREA: Area = Area {
    roles: &["channels.workspace", "channels.lock", "channels.unlock"],
    strings: STRINGS,
    icons: &[],
    find: Find::Callers(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[("channels.workspace", 0x8B19C47), ("channels.lock", 0xC845B20), ("channels.unlock", 0x40FF)],
    leaves: &["channels.lock"],
    constants: &[
        ("channels.account_id", 0x3898),
        ("channels.account_tag", 0x3870),
        ("channels.client", 0x20),
        ("channels.guild_boost_level", 0x203),
        ("channels.guild_boosts", 0x190),
        ("channels.guild_id", 0x380),
        ("channels.guild_locale", 0x158),
        ("channels.guild_members", 0x298),
        ("channels.guild_name", 0x1A0),
        ("channels.guild_owner", 0x1C0),
        ("channels.guild_roles", 0x2E8),
        ("channels.guild_size", 0x3C8),
        ("channels.guild_vanity", 0x170),
        ("channels.guild_verification", 0x207),
        ("channels.guilds", 0xBDE8),
        ("channels.member_id", 0xE8),
        ("channels.member_roles", 0x38),
        ("channels.member_size", 0xF0),
        ("channels.role_name", 0x18),
        ("channels.role_permissions", 0x30),
        ("channels.role_size", 0x98),
        ("channels.state", 0x10),
    ],
    hooked: &[],
};

/// `mov rcx,1001800002Eh`: the rights that make somebody a moderator.
const MODERATOR: &[u8] = &[0x48, 0xB9, 0x2E, 0, 0, 0x18, 0, 1, 0, 0];
const WORKSPACE: &str = "discord_desktop_workspace::workspace::Workspace";
/// What an owner or administrator may do, and what everybody may where a
/// server has no @everyone role: only the sum of permissions uses both.
const EVERYTHING: u64 = 0x3F_7FFF_FFFF_FFFF;
const DEFAULT: u64 = 0x6_1CF9_8637_CE41;
/// Tables and their entries start with the id, 8 bytes, then the value.
pub(super) const KEY: i64 = 8;

struct Channels {
    /// The check for moderators, and what it calls to get the person's rights.
    check: Pick<(u32, u32)>,
    /// What adds up permissions, and the size of a role and where its bits are.
    sum: Pick<(u32, (i64, i64))>,
}

fn find(cx: &Ctx) -> Box<dyn Finish> {
    let check = |code: Code| check(cx, &code).map(|mine| (code.begin, mine)).ok_or(Status::Missing);
    let sum = |code: Code| Ok((code.begin, role_bits(&code).ok_or(Status::Missing)?));
    Box::new(Channels { check: functions_with(cx, MODERATOR).and_then(check), sum: functions_with(cx, &DEFAULT.to_le_bytes()).and_then(sum) })
}

impl Finish for Channels {
    fn callers_of(&self) -> Vec<u32> {
        self.check.iter().map(|c| c.0).chain(self.sum.iter().map(|s| s.0)).collect()
    }

    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        // Every function that calls `target`, and the address of the call.
        let callers = |target: u32| {
            let sites = cx.real_sites(sites, target).into_iter();
            sites.filter_map(|at| Some((cx.code(cx.pdata.containing(at)?.begin)?, u64::from(at)))).collect::<Vec<_>>()
        };
        let account = self.check.and_then(|(_, mine)| account(cx, mine).ok_or(Status::Missing));
        let access = self.check.and_then(|(check, _)| {
            let found: BTreeSet<Access> = callers(check).iter().filter_map(|(code, at)| access(cx, code, *at)).collect();
            only(found)
        });
        let part = |f: fn(&Access) -> u32| access.as_ref().map(f).map_err(|&status| status);
        out.functions.insert("channels.workspace", part(|a| a.workspace));
        out.functions.insert("channels.lock", part(|a| a.lock));
        out.functions.insert("channels.unlock", part(|a| a.unlock));

        let data = self.sum.and_then(|(sum, role)| data(cx, &callers(sum), role));
        let access = access.map(|a| vec![("client", a.client), ("state", a.state)]);
        for (name, offset) in [access, account, data].into_iter().flatten().flatten() {
            out.constants.insert(format!("channels.{name}"), offset);
        }
    }
}

/// The function that holds `bytes`, and for `DEFAULT` also `EVERYTHING`.
fn functions_with(cx: &Ctx, bytes: &[u8]) -> Pick<Code> {
    let text = cx.pe.section(".text").ok_or(Status::Missing)?;
    let hits = memchr::memmem::find_iter(cx.pe.section_bytes(text), bytes);
    let begins: BTreeSet<u32> = hits.filter_map(|off| Some(cx.pdata.containing(text.rva + off as u32)?.begin)).collect();
    let holds = |c: &Code, value: u64| c.ins.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.try_immediate(1).ok() == Some(value));
    let fits = |c: &Code| if bytes == MODERATOR { check(cx, c).is_some() } else { holds(c, DEFAULT) && holds(c, EVERYTHING) };
    only(begins.into_iter().filter_map(|b| cx.code(b)).filter(fits))
}

type Offsets = Vec<(&'static str, u32)>;

pub(super) fn offset(value: i64) -> Option<u32> {
    value.try_into().ok().filter(|&v: &u32| v < 0x10_0000)
}

fn straight(ins: &[Instruction]) -> bool {
    ins.iter().all(|i| i.flow_control() == FlowControl::Next)
}

/// The function that `code` asks for the rights of the person at the screen,
/// if all it does is to compare them with a moderator's.
fn check(cx: &Ctx, code: &Code) -> Option<u32> {
    let [mine] = code.calls()[..] else { return None };
    let after = &code.ins[mine.index + 1..];
    let shape = [Mnemonic::Mov, Mnemonic::Test, Mnemonic::Setne, Mnemonic::Add, Mnemonic::Ret];
    let same = after.iter().map(Instruction::mnemonic).eq(shape) && mine.index == 1;
    (same && takes(cx, code, 2)).then_some(mine.target)
}

/// Who is signed in: a tag that is 2 for nobody, and the id of the account.
fn account(cx: &Ctx, mine: u32) -> Option<Offsets> {
    let code = cx.code(mine)?;
    let flow = Flow::of(&code)?;
    let mut reads = flow.reads.iter().filter(|r| r.0 == Base::Param(0)).map(|&(_, at, size)| (size, at)).collect::<Vec<_>>();
    reads.sort();
    let [(4, tag), (8, id)] = reads[..] else { return None };
    let at = code.ins.iter().position(|i| flow.places.get(&i.ip()) == Some(&(Base::Param(0), tag, 4)))?;
    let [compare, branch, zero, leave] = code.ins.get(at..at + 4)? else { return None };
    let nobody = compare.mnemonic() == Mnemonic::Cmp
        && compare.try_immediate(1).ok() == Some(2)
        && branch.mnemonic() == Mnemonic::Jne
        && (zero.mnemonic(), zero.op0_register(), zero.op1_register()) == (Mnemonic::Xor, Register::EAX, Register::EAX)
        && leave.mnemonic() == Mnemonic::Jmp;
    let load = code.ins.iter().position(|i| flow.places.get(&i.ip()) == Some(&(Base::Param(0), id, 8)))?;
    let behind = code.ins[load].mnemonic() == Mnemonic::Mov && code.ins[load].ip() == branch.near_branch64();
    (nobody && behind).then_some(vec![("account_tag", offset(tag)?), ("account_id", offset(id)?)])
}

/// How a function with a view context gets at the state.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Access {
    /// From a view context to the window's workspace.
    workspace: u32,
    /// Where the workspace holds the client.
    client: u32,
    lock: u32,
    /// Where the state starts behind the lock.
    state: u32,
    unlock: u32,
}

/// Reads the steps off `code`, which calls the check at `at`:
/// workspace(context), client(it), lock(guard, it, place), check, unlock(guard).
fn access(cx: &Ctx, code: &Code, at: u64) -> Option<Access> {
    let calls = code.calls();
    let check = calls.iter().position(|c| code.ins[c.index].ip() == at)?;
    let [workspace, client, lock, check, unlock] = calls.get(check.checked_sub(3)?..check + 2)? else { return None };
    let between = |a: usize, b: usize| Some(&code.ins[a + 1..b]).filter(|ins| straight(ins));
    let to_client = between(workspace.index, client.index)?;
    let to_lock = between(client.index, lock.index)?;
    let to_check = between(lock.index, check.index)?;
    let to_unlock = between(check.index, unlock.index)?;

    let names_it = |i: &Instruction| lea_target(i).is_some_and(|at| cx.bytes(at, WORKSPACE.len()) == Some(WORKSPACE.as_bytes()));
    let is_workspace = cx.code(workspace.target)?.ins.iter().any(names_it) && copies(to_client, Register::RCX, Register::RAX);
    let client = match &cx.code(client.target)?.ins[..] {
        [lea, ret] if lea.mnemonic() == Mnemonic::Lea && ret.mnemonic() == Mnemonic::Ret => {
            let of_rcx = lea.op0_register() == Register::RAX && lea.memory_base() == Register::RCX && lea.memory_index() == Register::None;
            of_rcx.then(|| offset(lea.memory_displacement64() as i64))??
        }
        _ => return None,
    };

    // The guard is on the stack, at an address that one register keeps.
    let guard = last_write(to_lock, Register::RCX).filter(|i| i.op1_kind() == OpKind::Register)?.op1_register();
    let locks = copies(to_lock, Register::RDX, Register::RAX) && last_write(to_lock, Register::R8).and_then(lea_target).is_some();
    let [load, add] = to_check.iter().filter(|i| i.op0_kind() == OpKind::Register && i.op0_register() == Register::RCX).collect::<Vec<_>>()[..] else {
        return None;
    };
    let loads = load.mnemonic() == Mnemonic::Mov
        && (load.memory_base(), load.memory_index(), load.memory_displacement64()) == (guard, Register::None, 0);
    let state = Some(add).filter(|i| i.mnemonic() == Mnemonic::Add)?.try_immediate(1).ok()?;
    let releases = copies(to_unlock, Register::RCX, guard) && is_unlock(cx, unlock.target);
    let fits = is_workspace && locks && is_lock(cx, lock.target) && loads && releases;
    fits.then_some(Access { workspace: workspace.target, client, lock: lock.target, state: offset(state as i64)?, unlock: unlock.target })
}

/// Goes from the client to its lock, and on to what locks it.
fn is_lock(cx: &Ctx, target: u32) -> bool {
    let Some(code) = cx.code(target) else { return false };
    let shape = [Mnemonic::Mov, Mnemonic::Mov, Mnemonic::Add, Mnemonic::Jmp];
    let from = |n: usize, base: Register| code.ins[n].memory_base() == base;
    code.ins.iter().map(Instruction::mnemonic).eq(shape) && from(0, Register::RDX) && from(1, Register::RAX)
}

/// Takes one reader, 10h, off the lock.
fn is_unlock(cx: &Ctx, target: u32) -> bool {
    let Some(code) = cx.code(target) else { return false };
    let Some(at) = code.ins.iter().position(|i| i.mnemonic() == Mnemonic::Xadd && i.has_lock_prefix()) else { return false };
    let by = code.ins[at].op1_register();
    last_write(&code.ins[..at], by).is_some_and(|i| i.mnemonic() == Mnemonic::Mov && i.try_immediate(1).ok() == Some(-0x10i64 as u64))
        && takes(cx, &code, 1)
}

/// The one constant that `code` multiplies with: the size of an entry.
fn entry_size(code: &Code) -> Option<i64> {
    let factors: BTreeSet<u64> = code.ins.iter().filter(|i| i.mnemonic() == Mnemonic::Imul).filter_map(|i| i.try_immediate(2).ok()).collect();
    only(factors).ok()?.try_into().ok()
}

fn adds(code: &Code, value: i64) -> bool {
    code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Add && i.try_immediate(1).ok() == Some(value as u64))
}

/// The size of a role and where its permissions are.
fn role_bits(sum: &Code) -> Option<(i64, i64)> {
    let size = entry_size(sum)?;
    let from_end = |i: &&Instruction| matches!(i.mnemonic(), Mnemonic::Mov | Mnemonic::Or) && (i.memory_displacement64() as i64) < 0;
    let bits: BTreeSet<i64> = sum.ins.iter().filter(from_end).filter(|i| i.memory_size().size() == 8).map(|i| i.memory_displacement64() as i64).collect();
    let bits = size + only(bits).ok()?;
    (adds(sum, -size) && (KEY..size).contains(&bits)).then_some((size, bits))
}

/// Offsets in the value of a server, and of an entry in its members.
#[derive(PartialEq, Eq, PartialOrd, Ord, Clone)]
struct Member {
    guild: i64,
    /// Where a server's other two pointers or ids are: its roles and its owner.
    rest: BTreeSet<i64>,
    members: i64,
    size: i64,
    id: i64,
    roles: i64,
}

fn data(cx: &Ctx, callers: &[(Code, u64)], (role_size, role_bits): (i64, i64)) -> Pick<Offsets> {
    // Whoever adds up permissions first puts together what is needed for it.
    let mut found = BTreeSet::new();
    let mut tables = BTreeSet::new();
    for (code, at) in callers {
        let calls = code.calls();
        let Some(sum) = calls.iter().position(|c| code.ins[c.index].ip() == *at) else { continue };
        let Some(before) = sum.checked_sub(1).map(|n| calls[n]) else { continue };
        let between = &code.ins[before.index + 1..calls[sum].index];
        let kept = |ins: &[Instruction]| last_write(ins, Register::RCX).filter(|i| i.op1_kind() == OpKind::Register).map(Instruction::op1_register);
        let same = kept(code.args(before.index)).is_some() && kept(code.args(before.index)) == kept(between);
        let Some(member) = member(cx, before.target).filter(|_| straight(between) && same) else { continue };
        found.insert(member);
        tables.extend(table(code));
    }
    let (member, (guilds, size)) = (only(found)?, only(tables)?);

    let guild = only(cx.functions_using("owner_id").iter().filter_map(|c| guild_fields(cx, c)).collect::<BTreeSet<_>>())?;
    let role = only(cx.functions_using("mentionable").iter().filter_map(|c| role_fields(cx, c)).collect::<BTreeSet<_>>())?;
    let [name, owner, locale, boost_level, vanity, verification, boosts] = guild;
    let [role_name, bits] = role;
    let mut roles = member.rest.iter().copied().filter(|&at| at != owner);
    let (Some(roles), None) = (roles.next(), roles.next()) else { return Err(Status::Missing) };
    if !member.rest.contains(&owner) || bits + KEY != role_bits {
        return Err(Status::Missing);
    }
    [
        ("guilds", guilds),
        ("guild_size", size),
        ("guild_id", KEY + member.guild),
        ("guild_name", KEY + name),
        ("guild_owner", KEY + owner),
        ("guild_locale", KEY + locale),
        ("guild_vanity", KEY + vanity),
        ("guild_verification", KEY + verification),
        ("guild_boosts", KEY + boosts),
        ("guild_boost_level", KEY + boost_level),
        ("guild_roles", KEY + roles),
        ("guild_members", KEY + member.members),
        ("role_size", role_size),
        ("role_name", KEY + role_name),
        ("role_permissions", role_bits),
        ("member_size", member.size),
        ("member_id", member.id),
        ("member_roles", member.roles),
    ]
    .into_iter()
    .map(|(name, at)| Some((name, offset(at)?)))
    .collect::<Option<_>>()
    .ok_or(Status::Missing)
}

/// Reads the offsets off the function that puts together what the sum needs:
/// `fn(out, state, server, member's id, now)`.
fn member(cx: &Ctx, target: u32) -> Option<Member> {
    const OUT: Base = Base::Param(0);
    const GUILD: Base = Base::Param(2);
    let code = cx.code(target)?;
    let flow = Flow::of(&code)?;
    let reads: BTreeSet<i64> = flow.reads.iter().filter(|r| r.0 == GUILD && r.2 == 8).map(|r| r.1).collect();

    // The members: a list and its length, right behind what the search gets.
    let handed: BTreeSet<(u32, i64)> = flow.hands_out(cx, GUILD).into_iter().filter(|p| p.1 == 0).filter_map(|(to, _, at)| Some((to?, at))).collect();
    let (search, map) = only(handed).ok()?;
    let (members, count) = (map + 8, map + 16);
    let size = entry_size(&code)?;
    let in_entry = |i: &&Instruction| i.memory_index() != Register::None && i.memory_size().size() == 8 && i.mnemonic() == Mnemonic::Mov;
    let ids: Vec<i64> = code.ins.iter().filter(in_entry).map(|i| i.memory_displacement64() as i64).collect::<BTreeSet<_>>().into_iter().collect();
    let [roles, roles_count] = ids[..] else { return None };

    let search = cx.code(search)?;
    let compares = |i: &&Instruction| i.mnemonic() == Mnemonic::Cmp && i.memory_index() != Register::None && i.memory_size().size() == 8;
    let id = only(search.ins.iter().filter(compares).map(|i| i.memory_displacement64() as i64)).ok()?;
    let fits = entry_size(&search)? == size && roles_count == roles + 8 && roles_count + 8 <= size && id + 8 <= size;

    // The sum gets the server's id at 28h and the inside of an Arc, its roles, at 10h.
    let stored = |at: i64| {
        let put = code.ins.iter().filter(|i| flow.places.get(&i.ip()) == Some(&(OUT, at, 8))).filter_map(store);
        only(put.filter_map(|s| if let Value::Reg(reg) = s.value { Some((s.ip, reg)) } else { None })).ok()
    };
    let (_, reg) = stored(0x28)?;
    let loads = |i: &&Instruction| i.mnemonic() == Mnemonic::Mov && i.op0_register() == reg;
    let guild = only(code.ins.iter().filter(loads).filter_map(|i| flow.places.get(&i.ip())).filter(|p| p.0 == GUILD).map(|p| p.1)).ok()?;
    let (ip, reg) = stored(0x10)?;
    let before = &code.ins[..code.ins.iter().position(|i| i.ip() == ip)?];
    let inside = last_write(before, reg).is_some_and(|i| i.mnemonic() == Mnemonic::Add && i.try_immediate(1).ok() == Some(0x10));

    let rest: BTreeSet<i64> = reads.iter().copied().filter(|at| ![guild, members, count].contains(at)).collect();
    let known = [members, count].iter().all(|at| reads.contains(at));
    (fits && inside && known && rest.len() == 2).then_some(Member { guild, rest, members, size, id, roles })
}

/// Where the state has the servers, and the size of an entry, from a function
/// that gets the state and looks one up.
fn table(code: &Code) -> Option<(i64, i64)> {
    let flow = Flow::of(code)?;
    let size = entry_size(code)?;
    let of = |n: usize| flow.reads.iter().filter(move |r| r.0 == Base::Param(n) && r.2 == 8).map(|r| r.1).collect::<Vec<_>>();
    // Its fields: the table, its mask, room left, count, and the hasher.
    let start = only((0..4).filter_map(|n| match of(n)[..] {
        [table, mask, count, hasher] if (mask, count, hasher) == (table + 8, table + 0x18, table + 0x20) => Some(table),
        _ => None,
    }));
    (adds(code, -size) && adds(code, KEY - size)).then_some((start.ok()?, size))
}

/// How a field is written out, which tells what it is.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    /// `Arc<str>`: a pointer 10h before the text, and its length.
    Text,
    /// `Option<String>`: the first word is -1 for none.
    MaybeText,
    /// `Option<u32>`: 1, then the number.
    MaybeNumber,
    Byte,
    /// Four bytes.
    Number,
    Word,
}

impl Kind {
    fn of(cx: &Ctx, writer: u32) -> Option<Kind> {
        let code = cx.code(writer)?;
        let flow = Flow::of(&code)?;
        let value = Base::Param(3);
        let reads: Vec<(i64, i64)> = flow.reads.iter().filter(|r| r.0 == value).map(|r| (r.1, r.2)).collect();
        let first_is = |size: i64, wanted: u64| {
            let at_start = |i: &&Instruction| flow.places.get(&i.ip()) == Some(&(value, 0, size)) && i.mnemonic() == Mnemonic::Cmp;
            code.ins.iter().filter(at_start).any(|i| i.try_immediate(1).ok() == Some(wanted))
        };
        match reads[..] {
            [(0, 8), (8, 8)] if adds(&code, 0x10) => Some(Kind::Text),
            [(0, 8), (8, 8), (0x10, 8)] if first_is(8, u64::MAX) => Some(Kind::MaybeText),
            [(0, 4), (4, 4)] if first_is(4, 1) => Some(Kind::MaybeNumber),
            [(0, 1)] => Some(Kind::Byte),
            [(0, 4)] => Some(Kind::Number),
            [(0, 8)] => Some(Kind::Word),
            _ => None,
        }
    }
}

/// Where `code` finds the field that it writes out as `name`.
pub(super) fn field(cx: &Ctx, code: &Code, name: &str, kind: Kind) -> Option<i64> {
    let (at, writer) = written(cx, code, name)?;
    (Kind::of(cx, writer) == Some(kind)).then_some(at)
}

/// The same with what writes it, of any kind.
pub(super) fn written(cx: &Ctx, code: &Code, name: &str) -> Option<(i64, u32)> {
    let written = code.calls().into_iter().filter_map(|call| {
        let args = code.args(call.index);
        let value = last_write(args, Register::R9).filter(|i| i.mnemonic() == Mnemonic::Lea && i.memory_index() == Register::None)?;
        let named = cx.passes_str(args, Register::RDX, Register::R8, name) && !value.is_ip_rel_memory_operand();
        named.then_some((value.memory_displacement64() as i64, call.target))
    });
    only(written).ok()
}

fn guild_fields(cx: &Ctx, code: &Code) -> Option<[i64; 7]> {
    let field = |name, kind| field(cx, code, name, kind);
    Some([
        field("name", Kind::Text)?,
        field("owner_id", Kind::Word)?,
        field("preferred_locale", Kind::MaybeText)?,
        field("premium_tier", Kind::Byte)?,
        field("vanity_url_code", Kind::MaybeText)?,
        field("verification_level", Kind::Byte)?,
        field("premium_subscription_count", Kind::MaybeNumber)?,
    ])
}

fn role_fields(cx: &Ctx, code: &Code) -> Option<[i64; 2]> {
    let field = |name, kind| field(cx, code, name, kind);
    field("hoist", Kind::Byte)?;
    Some([field("name", Kind::Text)?, field("permissions", Kind::Word)?])
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use crate::report::Status::{Ambiguous, Found, Missing};
    use Op::{Call, Jmp, Lea};

    const ROLES: [&str; 3] = ["channels.workspace", "channels.lock", "channels.unlock"];
    const RET: &[u8] = &[0xC3];

    // The check: mov rcx,1001800002Eh; test rax,rcx; setne al; add rsp,28h; ret
    const CHECK: &[u8] = &[0x48, 0xB9, 0x2E, 0, 0, 0x18, 0, 1, 0, 0, 0x48, 0x85, 0xC8, 0x0F, 0x95, 0xC0, 0x48, 0x83, 0xC4, 0x28, 0xC3];
    const SIGNED_OUT: &[u8] = &[0x83, 0xB9, 0x70, 0x38, 0, 0, 2]; // cmp dword [rcx+3870h],2
    const NOBODY: &[u8] = &[0x75, 4, 0x31, 0xC0, 0xEB, 0x12]; // jne +4; xor eax,eax; jmp to the end
    const ACCOUNT: &[u8] = &[0x48, 0x8B, 0xB1, 0x98, 0x38, 0, 0]; // mov rsi,[rcx+3898h]

    const RCX_RAX: &[u8] = &[0x48, 0x89, 0xC1]; // mov rcx,rax
    const GUARD: &[u8] = &[0x4C, 0x8D, 0x64, 0x24, 0x20, 0x4C, 0x89, 0xE1, 0x48, 0x89, 0xC2]; // lea r12,[rsp+20h]; mov rcx,r12; mov rdx,rax
    const STATE: &[u8] = &[0x49, 0x8B, 0x0C, 0x24, 0x48, 0x83, 0xC1, 0x10]; // mov rcx,[r12]; add rcx,10h
    const RELEASE: &[u8] = &[0x89, 0xC6, 0x4C, 0x89, 0xE1]; // mov esi,eax; mov rcx,r12
    const CLIENT: &[u8] = &[0x48, 0x8D, 0x41, 0x20, 0xC3]; // lea rax,[rcx+20h]; ret
    const LOCK: &[u8] = &[0x48, 0x8B, 2, 0x48, 0x8B, 0x90, 0xE8, 7, 0, 0, 0x48, 0x83, 0xC2, 0x10]; // mov rax,[rdx]; mov rdx,[rax+7E8h]; add rdx,10h
    const UNLOCK: &[u8] = &[0x48, 0x8B, 9, 0x48, 0xC7, 0xC0, 0xF0, 0xFF, 0xFF, 0xFF, 0xF0, 0x48, 0x0F, 0xC1, 1, 0xC3]; // mov rcx,[rcx]; mov rax,-10h; lock xadd [rcx],rax

    // The permissions of a member. rcx: what the next function put together.
    const EVERYTHING: &[u8] = &[0x48, 0xB8, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F, 0x3F, 0, 0xC3]; // mov rax,3F7FFFFFFFFFFFh; ret
    const DEFAULT: &[u8] = &[0x49, 0xBE, 0x41, 0xCE, 0x37, 0x86, 0xF9, 0x1C, 6, 0]; // mov r14,61CF98637CE41h
    // imul r13,rcx,98h; lea rdx,[r15+r13]; add rdx,-98h
    const ROLE: &[u8] = &[0x4C, 0x69, 0xE9, 0x98, 0, 0, 0, 0x4B, 0x8D, 0x14, 0x2F, 0x48, 0x81, 0xC2, 0x68, 0xFF, 0xFF, 0xFF];
    const OR_BITS: &[u8] = &[0x4D, 0x0B, 0x75, 0x98]; // or r14,[r13-68h]

    // What is put together: rsi = out, r13 = the server.
    const ID: &[u8] = &[0x49, 0x8B, 0x98, 0x78, 3, 0, 0]; // mov rbx,[r8+378h]
    const OWNER: &[u8] = &[0x4D, 0x8B, 0x95, 0xB8, 1, 0, 0]; // mov r10,[r13+1B8h]
    const MEMBERS: &[u8] = &[0x49, 0x8D, 0x8D, 0x88, 2, 0, 0]; // lea rcx,[r13+288h]
    const ENTRIES: &[u8] = &[0x49, 0x8B, 0x85, 0x98, 2, 0, 0, 0x49, 0x8B, 0x85, 0x90, 2, 0, 0]; // mov rax,[r13+298h]; mov rax,[r13+290h]
    const ENTRY: &[u8] = &[0x48, 0x69, 0xCA, 0xF0, 0, 0, 0]; // imul rcx,rdx,0F0h
    const ROLE_IDS: &[u8] = &[0x48, 0x8B, 0x54, 8, 0x38, 0x48, 0x8B, 0x44, 8, 0x40]; // mov rdx,[rax+rcx+38h]; mov rax,[rax+rcx+40h]
    const OUT: &[u8] = &[0x48, 0x89, 0x5E, 0x28, 0x49, 0x83, 0xC6, 0x10, 0x4C, 0x89, 0x76, 0x10]; // mov [rsi+28h],rbx; add r14,10h; mov [rsi+10h],r14
    // imul r14,rcx,0F0h; cmp r10,[rdi+r14+0E8h]; sete al; ret
    const FIND_MEMBER: &[u8] = &[0x4C, 0x69, 0xF1, 0xF0, 0, 0, 0, 0x4E, 0x3B, 0x94, 0x37, 0xE8, 0, 0, 0, 0x0F, 0x94, 0xC0, 0xC3];

    // Who looks up the server: r15 = the state.
    const COUNT: &[u8] = &[0x48, 0x83, 0xBA, 0, 0xBE, 0, 0, 0]; // cmp qword [rdx+0BE00h],0
    const TABLE: &[u8] = &[0x4D, 0x8B, 0xA7, 0xE8, 0xBD, 0, 0, 0x49, 0x8B, 0x97, 0xF0, 0xBD, 0, 0]; // mov r12,[r15+0BDE8h]; mov rdx,[r15+0BDF0h]
    // imul rbx,rcx,3C8h; lea rdx,[r12+rbx]; add rdx,-3C8h
    const RECORD: &[u8] = &[0x48, 0x69, 0xD9, 0xC8, 3, 0, 0, 0x49, 0x8D, 0x14, 0x1C, 0x48, 0x81, 0xC2, 0x38, 0xFC, 0xFF, 0xFF];
    const VALUE: &[u8] = &[0x49, 1, 0xDC, 0x49, 0x81, 0xC4, 0x40, 0xFC, 0xFF, 0xFF]; // add r12,rbx; add r12,-3C0h
    const RCX_R13: &[u8] = &[0x4C, 0x89, 0xE9]; // mov rcx,r13

    /// One field written out: lea r9,[rbx+offset]; rdx and r8 = its name.
    fn field(i: &mut Image, name: &str, offset: u32, writer: &'static str) -> Vec<Op> {
        let text = i.string(name);
        vec![
            with32(&[0x4C, 0x8D, 0x8B], offset, &[]),
            Lea(Reg::Rdx, text),
            b(&[0x48, 0x8D, 0x4C, 0x24, 0x20]),                 // lea rcx,[rsp+20h]
            with32(&[0x41, 0xB8], name.len() as u32, &[]), // mov r8d,length
            Call(writer),
        ]
    }

    pub fn json(i: &mut Image, fields: &[(&str, u32, &'static str)]) -> Vec<Op> {
        let mut ops = vec![b(&[0x53, 0x56, 0x48, 0x83, 0xEC, 0x38, 0x48, 0x89, 0xCB])]; // push rbx; push rsi; sub rsp,38h; mov rbx,rcx
        ops.extend(fields.iter().flat_map(|&(name, offset, writer)| field(i, name, offset, writer)));
        ops.push(b(&[0x48, 0x83, 0xC4, 0x38, 0x5E, 0x5B, 0xC3]));
        ops
    }

    const GUILD: [(&str, u32, &str); 7] = [
        ("name", 0x198, "text"),
        ("owner_id", 0x1B8, "number64"),
        ("preferred_locale", 0x150, "maybe_text"),
        ("premium_tier", 0x1FB, "number8"),
        ("vanity_url_code", 0x168, "maybe_text"),
        ("verification_level", 0x1FF, "number8"),
        ("premium_subscription_count", 0x188, "maybe_number"),
    ];
    const ROLE_FIELDS: [(&str, u32, &str); 4] =
        [("name", 0x10, "text"), ("hoist", 0x8C, "number8"), ("permissions", 0x28, "number64"), ("mentionable", 0x8E, "number8")];

    pub fn image() -> Image {
        let mut i = Image::default();
        let workspace = i.string("discord_desktop_workspace::workspace::Workspacestd::time");
        let place = i.string("a place in the source");
        i.func("other", vec![b(RET)]);

        i.func("check", vec![b(&[0x48, 0x83, 0xEC, 0x28]), Call("mine"), b(CHECK)]);
        let end = b(&[0x48, 0x83, 0xC4, 0x28, 0x5F, 0x5E, 0xC3]);
        i.func("mine", vec![b(&[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28]), b(SIGNED_OUT), b(NOBODY), b(ACCOUNT), b(&[0x48, 0x89, 0xD7, 0x49, 0x89, 0xF0]), Call("other"), end]);
        i.func("workspace", vec![b(&[0x48, 0x83, 0xEC, 0x28]), Lea(Reg::Rcx, workspace), Call("other"), b(&[0x48, 0x83, 0xC4, 0x28, 0xC3])]);
        i.leaf("client", vec![b(CLIENT)]);
        i.leaf("lock", vec![b(LOCK), Jmp("lock_inside")]);
        i.func("lock_inside", vec![b(RET)]);
        i.func("unlock", vec![b(UNLOCK)]);
        i.func("reader", reader(place));

        i.func(
            "permissions",
            vec![
                // cmp dword [rcx],1; jne; mov rax,[rcx+30h]; cmp [rcx+8],rax; jne
                b(&[0x83, 0x39, 1, 0x75, 0x15, 0x48, 0x8B, 0x41, 0x30, 0x48, 0x39, 0x41, 8, 0x75, 0x0B]),
                b(EVERYTHING),
                b(&[0x48, 0x8B, 0x59, 0x10, 0x48, 0x8B, 0x41, 0x28]), // mov rbx,[rcx+10h]; mov rax,[rcx+28h]
                b(DEFAULT),
                b(&[0x4C, 0x8B, 0x3B, 0x4C, 0x8B, 0x63, 8, 0x4C, 0x8B, 0x4B, 0x18, 0x4C, 0x8B, 0x4B, 0x20]), // the table's fields
                b(ROLE),
                b(&[0x4D, 0x8B, 0x77, 0x98]),                         // mov r14,[r15-68h]
                b(&[0x48, 0x8B, 0x71, 0x18, 0x48, 0x8B, 0x41, 0x20]), // mov rsi,[rcx+18h]; mov rax,[rcx+20h]
                b(OR_BITS),
                b(&[0x4C, 0x89, 0xF0, 0xC3]),
            ],
        );
        i.func("find_member", vec![b(FIND_MEMBER)]);
        i.func(
            "member",
            vec![
                b(&[0x56, 0x53, 0x41, 0x55, 0x41, 0x56, 0x48, 0x83, 0xEC, 0x28, 0x48, 0x89, 0xCE, 0x4D, 0x89, 0xC5]), // mov rsi,rcx; mov r13,r8
                b(ID),
                b(OWNER),
                b(&[0x4D, 0x8B, 0xB5, 0xE0, 2, 0, 0]), // mov r14,[r13+2E0h]
                b(MEMBERS),
                Call("find_member"),
                b(ENTRIES),
                b(ENTRY),
                b(ROLE_IDS),
                b(OUT),
                b(&[0x48, 0x83, 0xC4, 0x28, 0x41, 0x5E, 0x41, 0x5D, 0x5B, 0x5E, 0xC3]),
            ],
        );
        i.func(
            "server",
            vec![
                b(&[0x53, 0x41, 0x54, 0x41, 0x55, 0x41, 0x57, 0x48, 0x81, 0xEC, 0x88, 0, 0, 0, 0x49, 0x89, 0xD7, 0x4C, 0x89, 0x44, 0x24, 0x20]),
                b(COUNT),
                b(&[0x49, 0x8B, 0x8F, 8, 0xBE, 0, 0]), // mov rcx,[r15+0BE08h]
                Call("other"),
                b(TABLE),
                b(RECORD),
                b(VALUE),
                b(&[0x4C, 0x8D, 0x6C, 0x24, 0x30, 0x4C, 0x89, 0xE9, 0x4C, 0x89, 0xFA, 0x4D, 0x89, 0xE0]), // rcx=r13=[rsp+30h]; rdx=r15; r8=r12
                Call("member"),
                b(RCX_R13),
                Call("permissions"),
                b(&[0x48, 0x81, 0xC4, 0x88, 0, 0, 0, 0x41, 0x5F, 0x41, 0x5D, 0x41, 0x5C, 0x5B, 0xC3]),
            ],
        );

        i.leaf("text", vec![b(&[0x49, 0x8B, 0x19, 0x49, 0x8B, 0x79, 8, 0x48, 0x83, 0xC3, 0x10, 0xC3])]); // [r9]+10h, [r9+8]
        i.leaf("maybe_text", vec![b(&[0x49, 0x83, 0x39, 0xFF, 0x4D, 0x8B, 0x41, 8, 0x4D, 0x8B, 0x51, 0x10, 0xC3])]); // [r9]==-1, [r9+8], [r9+10h]
        i.leaf("maybe_number", vec![b(&[0x41, 0x83, 0x39, 1, 0x41, 0x8B, 0x51, 4, 0xC3])]); // dword [r9]==1, [r9+4]
        i.leaf("number8", vec![b(&[0x41, 0x0F, 0xB6, 0x19, 0xC3])]);
        i.leaf("number64", vec![b(&[0x49, 0x8B, 0x39, 0xC3])]);
        let (guild, role) = (json(&mut i, &GUILD), json(&mut i, &ROLE_FIELDS));
        i.func("guild_json", guild);
        i.func("role_json", role);
        i
    }

    fn reader(place: u32) -> Vec<Op> {
        vec![
            b(&[0x56, 0x41, 0x54, 0x48, 0x83, 0xEC, 0x48, 0x48, 0x89, 0xD1]), // push rsi; push r12; sub rsp,48h; mov rcx,rdx
            Call("workspace"),
            b(RCX_RAX),
            Call("client"),
            Lea(Reg::R8, place),
            b(GUARD),
            Call("lock"),
            b(STATE),
            Call("check"),
            b(RELEASE),
            Call("unlock"),
            b(&[0x48, 0x83, 0xC4, 0x48, 0x41, 0x5C, 0x5E, 0xC3]),
        ]
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    fn constants(r: &Run, prefix: &str) -> Vec<(String, u32)> {
        r.located.constants.iter().filter(|(k, _)| k.starts_with(prefix)).map(|(k, v)| (k.clone(), *v)).collect()
    }

    /// The way to the state is refused, and what is in it stays known.
    fn assert_no_access(what: &str, change: impl Fn(&mut Image)) {
        let r = run(change);
        assert_eq!(ROLES.map(|role| r.status(role)), [Missing; 3], "{what}");
        assert!(constants(&r, "channels.state").is_empty() && constants(&r, "channels.client").is_empty(), "{what}");
    }

    fn assert_no_data(what: &str, change: impl Fn(&mut Image)) {
        let r = run(change);
        assert_eq!(constants(&r, "channels.guild"), [], "{what}");
        assert_eq!(constants(&r, "channels.role"), [], "{what}");
        assert_eq!(constants(&r, "channels.member"), [], "{what}");
        assert_eq!(r.status("channels.lock"), Found, "{what}");
    }

    #[test]
    fn finds_the_way_to_the_state() {
        let r = run(|_| {});
        for (role, name) in ROLES.into_iter().zip(["workspace", "lock", "unlock"]) {
            r.assert_at(role, name);
        }
        let of = |name: &str| r.located.constants.get(name).copied();
        assert_eq!([of("channels.client"), of("channels.state")], [Some(0x20), Some(0x10)]);
        assert_eq!([of("channels.account_tag"), of("channels.account_id")], [Some(0x3870), Some(0x3898)]);
    }

    #[test]
    fn finds_servers_roles_and_members() {
        let r = run(|_| {});
        let want = |list: &[(&str, u32)]| list.iter().map(|(k, v)| (format!("channels.{k}"), *v)).collect::<Vec<_>>();
        assert_eq!(constants(&r, "channels.guild"), want(&[
            ("guild_boost_level", 0x203), ("guild_boosts", 0x190), ("guild_id", 0x380), ("guild_locale", 0x158), ("guild_members", 0x298),
            ("guild_name", 0x1A0), ("guild_owner", 0x1C0), ("guild_roles", 0x2E8), ("guild_size", 0x3C8), ("guild_vanity", 0x170),
            ("guild_verification", 0x207), ("guilds", 0xBDE8),
        ]));
        assert_eq!(constants(&r, "channels.role"), want(&[("role_name", 0x18), ("role_permissions", 0x30), ("role_size", 0x98)]));
        assert_eq!(constants(&r, "channels.member"), want(&[("member_id", 0xE8), ("member_roles", 0x38), ("member_size", 0xF0)]));
    }

    #[test]
    fn the_check_must_be_the_only_one_of_its_kind() {
        assert_no_access("other rights", |i| i.replace("check", b(CHECK), b(&[&[0x48, 0xB9, 0x2F][..], &CHECK[3..]].concat())));
        let r = run(|i| {
            let code = i.ops("check").clone();
            i.func("check2", code);
        });
        assert_eq!(ROLES.map(|role| r.status(role)), [Ambiguous; 3]);
    }

    #[test]
    fn the_account_is_read_behind_its_tag() {
        let missing = |what: &str, change: &dyn Fn(&mut Image)| {
            let r = run(change);
            assert_eq!(constants(&r, "channels.account"), [], "{what}");
        };
        missing("another tag", &|i| i.replace("mine", b(SIGNED_OUT), b(&[0x83, 0xB9, 0x70, 0x38, 0, 0, 1])));
        missing("the other way round", &|i| i.replace("mine", b(NOBODY), b(&[0x74, 4, 0x31, 0xC0, 0xEB, 0x12])));
        missing("half an id", &|i| i.replace("mine", b(ACCOUNT), b(&[0x8B, 0xB1, 0x98, 0x38, 0, 0, 0x90])));
        missing("a second field", &|i| i.ops("mine").insert(4, b(&[0x48, 0x8B, 0xB9, 0xA0, 0x38, 0, 0]))); // mov rdi,[rcx+38A0h]
    }

    #[test]
    fn readers_must_agree_and_follow_the_known_steps() {
        assert_no_access("another view", |i| i.func("workspace", vec![b(RET)]));
        assert_no_access("a client that is computed", |i| i.leaf("client", vec![b(&[0x48, 0x8B, 0x41, 0x20, 0xC3])])); // mov rax,[rcx+20h]
        assert_no_access("another client", |i| i.ops("reader").retain(|o| *o != b(RCX_RAX)));
        assert_no_access("a call in between", |i| i.ops("reader").insert(3, Call("other")));
        assert_no_access("no place given", |i| i.ops("reader").retain(|o| !matches!(o, Lea(Reg::R8, _))));
        assert_no_access("state elsewhere", |i| i.replace("reader", b(STATE), b(&[0x49, 0x8B, 0x4C, 0x24, 8, 0x48, 0x83, 0xC1, 0x10]))); // [r12+8]
        assert_no_access("released elsewhere", |i| i.replace("reader", b(RELEASE), b(&[0x4C, 0x89, 0xE9]))); // mov rcx,r13
        assert_no_access("not a lock", |i| i.leaf("lock", vec![b(LOCK), b(RET)]));
        assert_no_access("not released", |i| i.func("unlock", vec![b(&UNLOCK[..3]), b(RET)]));
        assert_no_access("a write lock", |i| i.func("unlock", vec![b(&[&UNLOCK[..6], &[0xF8], &UNLOCK[7..]].concat())])); // mov rax,-8
        let r = run(|i| {
            i.leaf("client2", vec![b(&[0x48, 0x8D, 0x41, 0x28, 0xC3])]);
            let mut code = i.ops("reader").clone();
            code[3] = Call("client2");
            i.func("reader2", code);
        });
        assert_eq!(ROLES.map(|role| r.status(role)), [Ambiguous; 3]);
    }

    #[test]
    fn the_permissions_must_be_added_up_as_known() {
        assert_no_data("no default", |i| i.ops("permissions").retain(|o| *o != b(DEFAULT)));
        assert_no_data("another place for the bits", |i| i.replace("permissions", b(OR_BITS), b(&[0x4D, 0x0B, 0x75, 0x90])));
        assert_no_data("two sizes", |i| i.ops("permissions").insert(5, b(&[0x4C, 0x69, 0xE9, 0xA0, 0, 0, 0])));
        assert_no_data("another member", |i| i.replace("server", b(RCX_R13), b(&[0x4C, 0x89, 0xE1]))); // mov rcx,r12
    }

    #[test]
    fn members_and_servers_must_be_laid_out_as_known() {
        assert_no_data("no owner", |i| i.replace("member", b(OWNER), b(&[0x4D, 0x8B, 0x95, 0xC0, 1, 0, 0])));
        assert_no_data("another map", |i| i.replace("member", b(MEMBERS), b(&[0x49, 0x8D, 0x8D, 0x80, 2, 0, 0])));
        assert_no_data("another id", |i| i.ops("member").retain(|o| *o != b(ID)));
        assert_no_data("role ids apart", |i| i.replace("member", b(ROLE_IDS), b(&[0x48, 0x8B, 0x54, 8, 0x38, 0x48, 0x8B, 0x44, 8, 0x48])));
        assert_no_data("members of another size", |i| i.replace("member", b(ENTRY), b(&[0x48, 0x69, 0xCA, 0xE8, 0, 0, 0])));
        assert_no_data("no key", |i| i.func("find_member", vec![b(&FIND_MEMBER[..7]), b(RET)]));
        assert_no_data("another count", |i| i.replace("server", b(COUNT), b(&[0x48, 0x83, 0xBA, 0x10, 0xBE, 0, 0, 0])));
        assert_no_data("another record", |i| i.replace("server", b(VALUE), b(&[0x49, 1, 0xDC, 0x49, 0x81, 0xC4, 0x48, 0xFC, 0xFF, 0xFF])));
    }

    #[test]
    fn fields_must_be_there_once_and_of_the_known_kind() {
        assert_no_data("no boosts", |i| i.ops("guild_json").truncate(1 + 6 * 5));
        assert_no_data("no role name", |i| drop(i.ops("role_json").drain(1..6)));
        for (n, (name, _, writer)) in GUILD.into_iter().enumerate() {
            let other = if writer == "text" { "maybe_text" } else { "text" };
            assert_no_data(name, |i| i.retarget("guild_json", n, other));
        }
        assert_no_data("a computed field", |i| i.ops("guild_json")[1] = b(&[0x49, 0x89, 0xD9])); // mov r9,rbx
        assert_no_data("role bits elsewhere", |i| i.replace("role_json", with32(&[0x4C, 0x8D, 0x8B], 0x28, &[]), with32(&[0x4C, 0x8D, 0x8B], 0x30, &[])));
        assert_no_data("two of them", |i| {
            let mut code = i.ops("guild_json").clone();
            code[1] = with32(&[0x4C, 0x8D, 0x8B], 0x1A0, &[]);
            i.func("guild_json2", code);
        });
    }
}
