//! More of what Discord knows, for windows about servers and people: who
//! somebody is, what they are to the person at the screen, a server's
//! pictures and channels, and the colour and place of a role.
//!
//! Builds on the area `channels`. Every part stands alone: a plugin shows the
//! rest without it.

use std::collections::{BTreeMap, BTreeSet};

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::super::code::{last_write, lea_target, Code};
use super::super::{only, Ctx, Pick, Picks};
use super::channels::{field, offset, written, Kind, KEY};
use super::{Area, Find, Finish};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

/// The start of what is said about a person that is not known, and all of it.
const NOT_KNOWN: &str = "\u{5}user ";
const NOT_KNOWN_ALL: &[u8] = b"\x05user \xC0\x0E is not cached\0";
/// A channel's own rules, in what is written out of a channel.
const RULES: &str = "permission_overwrites";
/// Kinds of channels between single people, as bits of a mask.
const PRIVATE: u32 = 0x4_000A;

pub(super) const AREA: Area = Area {
    roles: &["people.dm_user"],
    strings: &[NOT_KNOWN, RULES, "owner_id", "mentionable", "user_ignored", "position", "joined_at"],
    icons: &[],
    find: Find::Callers(|_| Box::new(People)),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[("people.dm_user", 0xCDD_5B20)],
    leaves: &[],
    constants: &[
        ("people.channel_flags", 0x88),
        ("people.channel_guild", 0),
        ("people.channel_id", 0x58),
        ("people.channel_name", 0x60),
        ("people.channel_rules", 0x78),
        ("people.channel_rules_list", 0x18),
        ("people.channel_size", 0xC0),
        ("people.channel_type", 0xBC),
        ("people.channels", 0x3B18),
        ("people.guild_banner", 0xE0),
        ("people.guild_description", 0x140),
        ("people.guild_icon", 0xC8),
        ("people.member_joined", 0x70),
        ("people.relation_ignored", 0x7A),
        ("people.relation_kind", 0x7B),
        ("people.role_color", 0x8C),
        ("people.role_emoji", 0x48),
        ("people.role_icon", 0x38),
        ("people.role_position", 0x90),
        ("people.user_avatar", 0x40),
        ("people.user_id", 0x28),
        ("people.user_name", 0x18),
        ("people.user_shown_name", 0x30),
        ("people.user_size", 0x90),
        ("people.users", 0x3AB8),
    ],
    hooked: &[],
};

/// A map that keeps its entries in a list: from its start to the list's
/// address and length.
const LIST: i64 = 0x28;
const LIST_LEN: i64 = 0x30;

/// Has no callers to look for, but comes after `channels`.
struct People;

impl Finish for People {
    fn callers_of(&self) -> Vec<u32> {
        Vec::new()
    }

    fn finish(self: Box<Self>, cx: &Ctx, _: &[(u32, u32)], out: &mut Picks) {
        let known = |name: &str| out.constants.get(name).map(|&at| i64::from(at));
        let users = (|| users(cx, known("channels.state")?, known("channels.account_tag")?, known("channels.account_id")?))();
        let member = known("channels.member_roles").and_then(|roles| member(cx, roles));
        for found in [users, member, channels(cx), channel(cx), guild(cx), role(cx), relation(cx)].into_iter().flatten() {
            let offsets: Option<Vec<_>> = found.into_iter().map(|(name, at)| Some((format!("people.{name}"), offset(at)?))).collect();
            out.constants.extend(offsets.into_iter().flatten());
        }
        let kind = out.constants.get("people.channel_type").copied().ok_or(Status::Missing);
        out.functions.insert("people.dm_user", kind.and_then(|kind| dm_user(cx, kind)));
    }
}

type Found = Vec<(&'static str, i64)>;

/// The one answer that all the functions using `text` give.
fn all_agree(cx: &Ctx, text: &str, f: impl Fn(&Code) -> Option<Found>) -> Option<Found> {
    only(cx.functions_using(text).iter().filter_map(f).collect::<BTreeSet<_>>()).ok()
}

fn guild(cx: &Ctx) -> Option<Found> {
    all_agree(cx, "owner_id", |code| {
        let field = |name| Some(KEY + field(cx, code, name, Kind::MaybeText)?);
        field("vanity_url_code")?;
        Some(vec![("guild_icon", field("icon")?), ("guild_banner", field("banner")?), ("guild_description", field("description")?)])
    })
}

fn role(cx: &Ctx) -> Option<Found> {
    all_agree(cx, "mentionable", |code| {
        field(cx, code, "hoist", Kind::Byte)?;
        let color = field(cx, code, "color", Kind::Number)?;
        let mut found = vec![("role_color", KEY + color), ("role_position", KEY + place(cx, code, "position")?)];
        // Kept like other texts, but with 0 for none.
        let text = |name| field(cx, code, name, Kind::Text);
        if let (Some(icon), Some(emoji)) = (text("icon"), text("unicode_emoji")) {
            found.extend([("role_icon", KEY + icon), ("role_emoji", KEY + emoji)]);
        }
        Some(found)
    })
}

/// When a member joined. Members are kept as they are written out, at the
/// start of their entry: the list of their roles is at the same place.
fn member(cx: &Ctx, roles: i64) -> Option<Found> {
    all_agree(cx, "joined_at", |code| {
        let (at, writer) = written(cx, code, "joined_at")?;
        // A list starts with its room.
        let same = written(cx, code, "roles")?.0 + 8 == roles;
        let also = written(cx, code, "premium_since")?.1 == writer;
        (same && also && writes_time(cx, writer)).then(|| vec![("member_joined", at)])
    })
}

/// Whether `writer` writes null for 0, and else the time that is kept as the
/// microseconds since 1970 with the highest bit turned around.
fn writes_time(cx: &Ctx, writer: u32) -> bool {
    const TURNED: u64 = 1 << 63;
    const DAY: u64 = 86_400_000_000;
    let Some(code) = cx.code(writer) else { return false };
    let asks = code.ins.iter().any(|i| {
        i.mnemonic() == Mnemonic::Cmp && i.op0_kind() == OpKind::Memory && i.memory_displacement64() == 0 && i.memory_size().size() == 8 && i.try_immediate(1).ok() == Some(0)
    });
    // mov rcx,[rcx]; jmp
    let shows = |at: u32| {
        let [0x48, 0x8B, 0x09, 0xE9, to @ ..] = cx.bytes(at, 8)? else { return None };
        cx.code((at + 8).wrapping_add_signed(i32::from_le_bytes(to.try_into().ok()?)))
    };
    let splits = |c: &Code| [TURNED, DAY].iter().all(|&n| c.ins.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.try_immediate(1).ok() == Some(n)));
    asks && code.calls().iter().filter_map(|c| cx.code(c.target)).any(|c| c.ins.iter().filter_map(lea_target).filter_map(shows).any(|c| splits(&c)))
}

/// Channels are kept as they are written out, too, but not in a map with keys.
fn channel(cx: &Ctx) -> Option<Found> {
    all_agree(cx, RULES, |code| {
        let name = field(cx, code, "name", Kind::Text)?;
        let (rules, writer) = written(cx, code, RULES)?;
        let list = rules_list(cx, writer)?;
        Some(vec![("channel_name", name), ("channel_flags", place(cx, code, "flags")?), ("channel_rules", rules), ("channel_rules_list", list)])
    })
}

/// Where the rules' address and, behind it, their number is, in what a channel
/// points to. Each has 20h bytes: the id, what is allowed, what is denied, and
/// whether it is for a person.
fn rules_list(cx: &Ctx, writer: u32) -> Option<i64> {
    const ALLOW: i64 = 8;
    const DENY: u64 = 0x10;
    const KIND: i64 = 0x18;
    const SIZE_BITS: u64 = 5;
    let number = |i: &Instruction, op, n: u64| i.op0_kind() == OpKind::Register && i.mnemonic() == op && i.try_immediate(1).ok() == Some(n);
    let one = |target: u32| {
        cx.code(target).is_some_and(|c| {
            let denies = c.calls().iter().any(|call| cx.passes_str(c.args(call.index), Register::RDX, Register::R8, "deny"));
            let last = c.ins.iter().any(|i| number(i, Mnemonic::Add, DENY));
            field(cx, &c, "allow", Kind::Word).is_some_and(|at| at == ALLOW) && written(cx, &c, "type").is_some_and(|w| w.0 == KIND) && denies && last
        })
    };
    let code = cx.code(writer)?;
    let list = only((0..code.ins.len()).filter_map(|n| cx.code(code.tail_jump(n)?)).filter(|c| c.calls().iter().any(|c| one(c.target)))).ok()?;
    let sized = list.ins.iter().any(|i| number(i, Mnemonic::Shl, SIZE_BITS));
    // Both are read from the same address, which is 0 without rules.
    let reads: Vec<(Register, i64)> = list
        .ins
        .iter()
        .take_while(|i| !i.is_call_near())
        .filter(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Memory && i.memory_base() == Register::RAX)
        .map(|i| (i.memory_base(), i.memory_displacement64() as i64))
        .collect();
    let [(_, at), (_, len)] = reads[..] else { return None };
    (sized && len == at + 8).then_some(at)
}

/// Some fields have a function for themselves, which knows the name.
fn place(cx: &Ctx, code: &Code, name: &str) -> Option<i64> {
    // lea rdx,[name]; mov r8d,length, within its first bytes.
    let named = |target: u32| {
        let Some(start) = cx.bytes(target, 0x30) else { return false };
        let lea = memchr::memmem::find_iter(start, &[0x48, 0x8D, 0x15]).any(|at| {
            let Some(to) = start.get(at + 3..at + 7) else { return false };
            let next = target + at as u32 + 7;
            cx.bytes(next.wrapping_add_signed(i32::from_le_bytes([to[0], to[1], to[2], to[3]])), name.len()) == Some(name.as_bytes())
        });
        lea && memchr::memmem::find(start, &[0x41, 0xB8, name.len() as u8, 0, 0, 0]).is_some()
    };
    let found = code.calls().into_iter().filter(|c| named(c.target)).filter_map(|c| {
        let value = last_write(code.args(c.index), Register::RDX)?;
        (value.mnemonic() == Mnemonic::Lea && !value.is_ip_rel_memory_operand()).then(|| value.memory_displacement64() as i64)
    });
    only(found).ok()
}

fn relation(cx: &Ctx) -> Option<Found> {
    all_agree(cx, "user_ignored", |code| {
        field(cx, code, "is_spam_request", Kind::Byte)?;
        let byte = |name| Some(KEY + field(cx, code, name, Kind::Byte)?);
        Some(vec![("relation_ignored", byte("user_ignored")?), ("relation_kind", byte("type")?)])
    })
}

/// `lea r,[n+n*2^k]; shl r,s` multiplies by the size of an entry.
fn size_of_entry(ins: &[Instruction]) -> Option<i64> {
    let at = ins.iter().position(|i| i.mnemonic() == Mnemonic::Lea && i.memory_index() != Register::None && i.memory_index() == i.memory_base())?;
    let (lea, shift) = (&ins[at], ins[at + 1..].iter().take(3).find(|i| i.mnemonic() == Mnemonic::Shl)?);
    let by = shift.try_immediate(1).ok().filter(|&by| by < 12)?;
    (shift.op0_register() == lea.op0_register()).then(|| (1 + i64::from(lea.memory_index_scale())) << by)
}

/// Whether something reads or compares what is at `at` from `base`.
fn uses(ins: &[Instruction], base: Option<Register>, at: i64) -> bool {
    ins.iter().any(|i| {
        let memory = (0..i.op_count()).any(|n| i.op_kind(n) == OpKind::Memory);
        memory && i.mnemonic() != Mnemonic::Lea && base.is_none_or(|b| i.memory_base() == b) && i.memory_displacement64() as i64 == at
    })
}

/// Looks somebody up, first in the map of all people, then as the account
/// itself, and copies what it finds.
fn users(cx: &Ctx, state: i64, tag: i64, id: i64) -> Option<Found> {
    let says = |code: &Code| code.ins.iter().filter_map(lea_target).any(|t| cx.bytes(t, NOT_KNOWN_ALL.len()) == Some(NOT_KNOWN_ALL));
    let found = cx.functions_using(NOT_KNOWN).into_iter().filter(says).filter_map(|code| {
        if !uses(&code.ins, None, state + tag) || !uses(&code.ins, None, state + id) {
            return None;
        }
        let maps = code.calls().into_iter().filter_map(|c| {
            let map = last_write(code.args(c.index), Register::RCX).filter(|i| i.mnemonic() == Mnemonic::Lea)?.memory_displacement64() as i64;
            let get = cx.code(c.target)?;
            let size = size_of_entry(&get.ins).filter(|_| uses(&get.ins, None, LIST) && uses(&get.ins, None, LIST_LEN))?;
            Some((map - state, size, c.index))
        });
        let (map, size, at) = only(maps).ok()?;
        // The next function gets the entry, or the account.
        let copy = code.calls().into_iter().find(|c| c.index > at)?;
        last_write(code.args(copy.index), Register::RDX).filter(|i| i.op1_register() == Register::RAX)?;
        let [name, shown, avatar] = texts(&cx.code(copy.target)?)?;
        let fits = map > 0 && (0..size).contains(&(id - tag)) && avatar + 0x10 <= size;
        fits.then(|| {
            vec![
                ("users", map + LIST),
                ("user_size", size),
                ("user_id", id - tag),
                ("user_name", name),
                ("user_shown_name", shown),
                ("user_avatar", avatar),
            ]
        })
    });
    only(found.collect::<BTreeSet<_>>()).ok()
}

/// The first three texts of a person: a name, then a name and a picture that
/// may both be missing. Copying a text counts it.
fn texts(copy: &Code) -> Option<[i64; 3]> {
    let counts = copy.ins.iter().enumerate().filter(|(_, i)| i.mnemonic() == Mnemonic::Inc && i.has_lock_prefix()).take(3);
    let found = counts.map(|(at, inc)| {
        let text = inc.memory_base();
        let load = copy.ins[..at].iter().rposition(|i| i.mnemonic() == Mnemonic::Mov && i.op0_register() == text)?;
        let from = &copy.ins[load];
        let may_miss = copy.ins[load..at].iter().any(|i| i.mnemonic() == Mnemonic::Test && i.op0_register() == text && i.op1_register() == text);
        let length = from.memory_displacement64() + 8;
        let whole = copy.ins.iter().any(|i| i.op1_kind() == OpKind::Memory && i.memory_displacement64() == length && i.memory_size().size() == 8);
        (from.op1_kind() == OpKind::Memory && whole).then(|| (from.memory_displacement64() as i64, may_miss))
    });
    let [(name, false), (shown, true), (avatar, true)] = found.collect::<Option<Vec<_>>>()?[..] else { return None };
    (name < shown && shown < avatar).then_some([name, shown, avatar])
}

/// The list of all channels, from the functions that tell channels between
/// people from those of a server.
fn channels(cx: &Ctx) -> Option<Found> {
    let text = cx.pe.section(".text")?;
    let mask = PRIVATE.to_le_bytes();
    let hits = memchr::memmem::find_iter(cx.pe.section_bytes(text), &mask).map(|at| text.rva + at as u32);
    let begins: BTreeSet<u32> = hits.filter_map(|at| Some(cx.pdata.containing(at)?.begin)).collect();
    let (mut lists, mut lookups) = (BTreeSet::new(), BTreeSet::new());
    let mut owners: BTreeMap<i64, usize> = BTreeMap::new();
    for code in begins.into_iter().filter_map(|begin| cx.code(begin)) {
        let masks = code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.try_immediate(1).ok() == Some(PRIVATE.into()));
        if !masks || !code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Bt) {
            continue;
        }
        for (lookup, (list, owner)) in code.calls().into_iter().filter_map(|c| Some((c.target, channel_list(&code, c.index)?))) {
            lookups.insert(lookup);
            lists.insert(list);
            *owners.entry(owner).or_default() += 1;
        }
    }
    let [list, size, kind] = only(lists).ok()?;
    // A few ask for the category instead, which is kept the same way. A plugin
    // must compare the id that follows with that of a real server.
    let most = *owners.values().max()?;
    let guild = only(owners.into_iter().filter(|o| o.1 == most).map(|o| o.0)).ok()?;
    let mut found = vec![("channels", list), ("channel_size", size), ("channel_type", kind), ("channel_guild", guild)];
    let ids = lookups.into_iter().map(|at| channel_id(&cx.code(at)?, size));
    found.extend(ids.collect::<Option<BTreeSet<_>>>().and_then(|ids| only(ids).ok()).map(|id| ("channel_id", id)));
    Some(found)
}

/// The lookup compares the id in the entry with the one that it was asked for:
/// mov r,[list+n+id]; soon after it cmp r,[asked]
fn channel_id(lookup: &Code, size: i64) -> Option<i64> {
    let at = lookup.ins.iter().position(|i| i.mnemonic() == Mnemonic::Lea && i.memory_index() != Register::None && i.memory_index() == i.memory_base())?;
    size_of_entry(&lookup.ins[at..]).filter(|&s| s == size)?;
    let after = &lookup.ins[at..];
    let ids = after.iter().enumerate().take(8).filter_map(|(n, load)| {
        let compare = after[n + 1..].iter().take(3).find(|i| i.mnemonic() == Mnemonic::Cmp)?;
        let loads = load.mnemonic() == Mnemonic::Mov && load.op1_kind() == OpKind::Memory && load.memory_size().size() == 8 && load.memory_index() != Register::None;
        let compares = compare.op0_register() == load.op0_register() && compare.op1_kind() == OpKind::Memory && compare.memory_displacement64() == 0;
        (loads && compares).then(|| load.memory_displacement64() as i64)
    });
    only(ids).ok().filter(|&id| (0..size - 7).contains(&id))
}

/// Who the other person of a DM is: gets only the channel, and gives nothing
/// if it is of another kind. Starts with sub rsp,n; cmp word [rcx+kind],1
fn dm_user(cx: &Ctx, kind: u32) -> Pick<u32> {
    const ROOM: usize = 4;
    let text = cx.pe.section(".text").ok_or(Status::Missing)?;
    let asks = [&[0x66, 0x83, 0xB9][..], &kind.to_le_bytes(), &[1]].concat();
    let code = memchr::memmem::find_iter(cx.pe.section_bytes(text), &asks).filter_map(|at| {
        let begin = text.rva + at.checked_sub(ROOM)? as u32;
        cx.code(begin).filter(|c| c.begin == begin && c.ins[0].mnemonic() == Mnemonic::Sub && c.ins[0].op0_register() == Register::RSP)
    });
    let gives = |c: &Code| {
        let id = c.ins.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.op0_register() == Register::RDX && i.op1_kind() == OpKind::Memory && i.memory_base() != Register::RSP);
        let one = c.ins.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.op0_register() == Register::EAX && i.try_immediate(1).ok() == Some(1));
        id && one
    };
    only(code.filter(gives).map(|c| c.begin))
}

/// After the call at `at` has looked up a channel: takes the entry, and looks
/// at its kind and whether it belongs to something. Gives the list, the size
/// of an entry and the kind, and where in the entry the owner is.
fn channel_list(code: &Code, at: usize) -> Option<([i64; 3], i64)> {
    let map = last_write(code.args(at), Register::RCX).filter(|i| i.mnemonic() == Mnemonic::Lea)?;
    let (state, map) = (map.memory_base(), map.memory_displacement64() as i64);
    let after = &code.ins[at + 1..code.ins.len().min(at + 40)];
    let list = uses(after, Some(state), map + LIST) && uses(after, Some(state), map + LIST_LEN);
    let size = size_of_entry(after).filter(|_| list && map > 0x1000)?;
    let add = after.iter().position(|i| i.mnemonic() == Mnemonic::Add && i.op1_kind() == OpKind::Memory && i.memory_displacement64() as i64 == map + LIST)?;
    let entry = after[add].op0_register();
    let of_entry = |i: &&Instruction| i.memory_base() == entry && i.memory_index() == Register::None;
    let kind = after[add..].iter().filter(of_entry).find(|i| i.mnemonic() == Mnemonic::Movzx && i.memory_size().size() == 2)?;
    // 1 if it belongs to one, whose id follows.
    let owner = after[add..].iter().filter(of_entry).find(|i| i.mnemonic() == Mnemonic::Cmp && i.memory_size().size() == 4 && i.try_immediate(1).ok() == Some(1))?;
    let (kind, owner) = (kind.memory_displacement64() as i64, owner.memory_displacement64() as i64);
    ((0..size).contains(&kind) && (0..size).contains(&owner)).then_some(([map + LIST, size, kind], owner))
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::super::channels::tests::{image as state_image, json};
    use super::Status;
    use Op::{Call, Lea};

    const RET: &[u8] = &[0xC3];
    const OPEN: &[u8] = &[0x53, 0x48, 0x83, 0xEC, 0x20]; // push rbx; sub rsp,20h
    const CLOSE: &[u8] = &[0x48, 0x83, 0xC4, 0x20, 0x5B, 0xC3];
    /// Two channels between people: mov r8d,4000Ah; bt r8d,ecx
    const MASK: &[u8] = &[0x41, 0xB8, 0x0A, 0, 4, 0, 0x41, 0x0F, 0xA3, 0xC8];
    const ASKS: &[u8] = &[0x49, 0x83, 0x39, 0, 0x4C, 0x89, 0xCA];
    const TURNED: &[u8] = &[0x49, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0x80];
    const OWNER: &[u8] = &[0x83, 0x3B, 1]; // cmp dword [rbx],1
    const CATEGORY: &[u8] = &[0x83, 0x7B, 0x10, 1]; // cmp dword [rbx+10h],1

    const RULE_LIST: &[u8] = &[0x48, 0x8B, 0x01, 0x48, 0x8B, 0x78, 0x18, 0x4C, 0x8B, 0x78, 0x20];
    const ID: &[u8] = &[0x48, 0x8B, 0x4C, 0x08, 0x58]; // mov rcx,[rax+rcx+58h]
    const DM: &[u8] = &[0x66, 0x83, 0xB9, 0xBC, 0, 0, 0, 1]; // cmp word [rcx+0BCh],1

    /// Looks up a channel in the state in rsi, and asks for `owner`.
    fn channel(owner: &[u8]) -> Vec<Op> {
        vec![
            b(OPEN),
            with32(&[0x48, 0x8D, 0x8E], 0x3AF0, &[]), // lea rcx,[rsi+3AF0h]
            Call("p_lookup"),
            with32(&[0x48, 0x3B, 0x96], 0x3B20, &[]),             // cmp rdx,[rsi+3B20h]
            b(&[0x48, 0x8D, 0x1C, 0x52, 0x48, 0xC1, 0xE3, 6]),    // lea rbx,[rdx+rdx*2]; shl rbx,6
            with32(&[0x48, 0x03, 0x9E], 0x3B18, &[]),             // add rbx,[rsi+3B18h]
            with32(&[0x0F, 0xB7, 0x8B], 0xBC, &[]),               // movzx ecx,word [rbx+0BCh]
            b(MASK),
            b(owner),
            b(CLOSE),
        ]
    }

    /// Copies a person: two texts that may be missing, after one that is not.
    fn copy() -> Vec<Op> {
        vec![
            b(OPEN),
            b(&[0x48, 0x8B, 0x42, 0x18, 0xF0, 0x48, 0xFF, 0x00, 0x48, 0x8B, 0x4A, 0x20]), // mov rax,[rdx+18h]; lock inc [rax]; mov rcx,[rdx+20h]
            b(&[0x48, 0x8B, 0x5A, 0x30, 0x48, 0x85, 0xDB, 0xF0, 0x48, 0xFF, 0x03, 0x48, 0x8B, 0x4A, 0x38]), // the same with rbx and a test
            b(&[0x48, 0x8B, 0x42, 0x40, 0x48, 0x85, 0xC0, 0xF0, 0x48, 0xFF, 0x00, 0x48, 0x8B, 0x4A, 0x48]),
            b(CLOSE),
        ]
    }

    fn dm_user() -> Vec<Op> {
        vec![
            b(&[0x48, 0x83, 0xEC, 0x68]),
            b(DM),
            b(&[0x48, 0x8B, 0x51, 0x28, 0xB8, 1, 0, 0, 0]), // mov rdx,[rcx+28h]; mov eax,1
            b(&[0x48, 0x83, 0xC4, 0x68, 0xC3]),
        ]
    }

    fn image() -> Image {
        let mut i = state_image();
        i.leaf("number32", vec![b(&[0x41, 0x8B, 0x39, 0xC3])]); // mov edi,[r9]
        let guild = json(&mut i, &[
            ("owner_id", 0x1B8, "number64"), ("vanity_url_code", 0x168, "maybe_text"), ("icon", 0xC0, "maybe_text"),
            ("banner", 0xD8, "maybe_text"), ("description", 0x138, "maybe_text"),
        ]);
        i.func("p_guild", guild);
        let position = i.string("position");
        i.leaf("p_position", vec![b(&[0x49, 0x89, 0xD1]), Lea(Reg::Rdx, position), b(&[0x41, 0xB8, 8, 0, 0, 0]), b(RET)]); // mov r9,rdx; .. mov r8d,8
        let mut role = json(&mut i, &[("mentionable", 0x8E, "number8"), ("hoist", 0x8C, "number8"), ("color", 0x84, "number32"), ("icon", 0x30, "text"), ("unicode_emoji", 0x40, "text")]);
        let end = role.pop().unwrap();
        role.extend([with32(&[0x48, 0x8D, 0x93], 0x88, &[]), Call("p_position"), end]); // lea rdx,[rbx+88h]
        i.func("p_role", role);
        let flags = i.string("flags");
        i.leaf("p_flags", vec![b(&[0x49, 0x89, 0xD1]), Lea(Reg::Rdx, flags), b(&[0x41, 0xB8, 5, 0, 0, 0]), b(RET)]);
        let mut rule = json(&mut i, &[("type", 0x18, "number8"), ("allow", 8, "number64"), ("deny", 0x10, "number64")]);
        rule.insert(1, b(&[0x48, 0x83, 0xC6, 0x10])); // add rsi,10h
        i.func("p_rule", rule);
        // mov rax,[rcx]; mov rdi,[rax+18h]; mov r15,[rax+20h]; .. shl r15,5
        i.func("p_rules", vec![b(OPEN), b(RULE_LIST), Call("p_rule"), b(&[0x49, 0xC1, 0xE7, 5]), b(CLOSE)]);
        i.func("p_maybe_rules", vec![b(&[0x48, 0x89, 0xF1]), Op::Jmp("p_rules")]); // mov rcx,rsi
        let mut kept = json(&mut i, &[("id", 0x58, "number64"), ("name", 0x60, "text"), (super::RULES, 0x78, "p_maybe_rules")]);
        let end = kept.pop().unwrap();
        kept.extend([with32(&[0x48, 0x8D, 0x93], 0x88, &[]), Call("p_flags"), end]); // lea rdx,[rbx+88h]
        i.func("p_kept", kept);
        let relation = json(&mut i, &[("is_spam_request", 0x70, "number8"), ("user_ignored", 0x72, "number8"), ("type", 0x73, "number8")]);
        i.func("p_relation", relation);
        // cmp qword [r9],0; mov rdx,r9
        i.func("p_maybe_time", vec![b(OPEN), b(ASKS), Call("p_time"), b(CLOSE)]);
        i.func("p_time", vec![b(OPEN), Op::LeaFn(Reg::Rax, "p_show"), Call("other"), b(CLOSE)]);
        i.leaf("p_show", vec![b(&[0x48, 0x8B, 0x09]), Op::Jmp("p_split")]);
        // mov r8,8000000000000000h; mov rax,141DD76000h
        i.func("p_split", vec![b(TURNED), b(&[0x48, 0xB8, 0x00, 0x60, 0xD7, 0x1D, 0x14, 0, 0, 0]), b(RET)]);
        let member = json(&mut i, &[("roles", 0x30, "text"), ("joined_at", 0x70, "p_maybe_time"), ("premium_since", 0x78, "p_maybe_time")]);
        i.func("p_member", member);

        for name in ["p_channel1", "p_channel2"] {
            i.func(name, channel(OWNER));
        }
        i.func("p_category", channel(CATEGORY));
        i.func(
            "p_lookup",
            vec![
                b(OPEN),
                b(&[0x48, 0x8D, 0x0C, 0x52, 0x48, 0xC1, 0xE1, 6]), // lea rcx,[rdx+rdx*2]; shl rcx,6
                b(ID),
                b(&[0x31, 0xC0, 0x48, 0x3B, 0x0E]), // xor eax,eax; cmp rcx,[rsi]
                b(CLOSE),
            ],
        );
        i.func("p_dm_user", dm_user());

        // The text has bytes that are no letters, so it is put together.
        let mut text = super::NOT_KNOWN_ALL.to_vec();
        text.resize(text.len().next_multiple_of(8), 0);
        let words: Vec<u64> = text.chunks(8).map(|w| u64::from_le_bytes(w.try_into().unwrap())).collect();
        let text = i.words(&words);
        i.func(
            "p_get",
            vec![
                b(OPEN),
                b(&[0x48, 0x8D, 0x0C, 0xD2, 0x48, 0xC1, 0xE1, 4]), // lea rcx,[rdx+rdx*8]; shl rcx,4
                b(&[0x48, 0x03, 0x4E, 0x28, 0x48, 0x3B, 0x56, 0x30]), // add rcx,[rsi+28h]; cmp rdx,[rsi+30h]
                b(CLOSE),
            ],
        );
        i.func("p_copy", copy());
        i.func(
            "p_find",
            vec![
                b(OPEN),
                with32(&[0x48, 0x8D, 0x8F], 0x3AA0, &[]), // lea rcx,[rdi+3AA0h]
                Call("p_get"),
                b(&[0x48, 0x89, 0xC2]), // mov rdx,rax
                Call("p_copy"),
                with32(&[0x83, 0xBF], 0x3880, &[2]),      // cmp dword [rdi+3880h],2
                with32(&[0x48, 0x39, 0x87], 0x38A8, &[]), // cmp [rdi+38A8h],rax
                Lea(Reg::Rdx, text),
                Call("other"),
                b(CLOSE),
            ],
        );
        i
    }

    fn found(change: impl FnOnce(&mut Image)) -> Vec<(String, u32)> {
        let mut i = image();
        change(&mut i);
        let r: Run = i.locate();
        r.located.constants.iter().filter(|(k, _)| k.starts_with("people.")).map(|(k, v)| (k.clone(), *v)).collect()
    }

    /// Everything whose name starts with one of these is gone, and only that.
    fn assert_gone(gone: &[&str], why: &str, change: impl FnOnce(&mut Image)) {
        let is_gone = |name: &str| gone.iter().any(|g| name["people.".len()..].starts_with(g));
        let rest: Vec<_> = super::EXPECTED.constants.iter().filter(|(k, _)| !is_gone(k)).map(|(k, v)| (k.to_string(), *v)).collect();
        assert_eq!(found(change), rest, "{why}");
    }

    #[test]
    fn finds_all() {
        assert_gone(&["nothing"], "as built", |_| {});
    }

    #[test]
    fn each_part_stands_alone() {
        assert_gone(&["user"], "another text", |i| i.ops("p_find").retain(|o| !matches!(o, Lea(..))));
        assert_gone(&["user"], "another account", |i| i.replace("p_find", with32(&[0x48, 0x39, 0x87], 0x38A8, &[]), with32(&[0x48, 0x39, 0x87], 0x38B0, &[])));
        assert_gone(&["user"], "something else is copied", |i| i.replace("p_find", b(&[0x48, 0x89, 0xC2]), b(&[0x48, 0x89, 0xCA])));
        assert_gone(&["user"], "the first name may be missing", |i| {
            i.ops("p_copy")[1] = b(&[0x48, 0x8B, 0x42, 0x18, 0x48, 0x85, 0xC0, 0xF0, 0x48, 0xFF, 0x00, 0x48, 0x8B, 0x4A, 0x20])
        });
        assert_gone(&["guild_"], "no banner", |i| i.retarget("p_guild", 3, "number8"));
        assert_gone(&["role_"], "no place", |i| i.remove_call("p_role", "p_position"));
        assert_gone(&["role_"], "a colour of one byte", |i| i.retarget("p_role", 2, "number8"));
        assert_gone(&["role_icon", "role_emoji"], "a picture kept in another way", |i| i.retarget("p_role", 3, "maybe_text"));
        assert_gone(&["member_"], "another time", |i| i.retarget("p_member", 1, "number64"));
        assert_gone(&["member_"], "0 is a time", |i| i.replace("p_maybe_time", b(ASKS), b(&ASKS[4..])));
        assert_gone(&["member_"], "kept as it is", |i| i.replace("p_split", b(TURNED), b(&[&TURNED[..9], &[0]].concat())));
        assert_gone(&["member_"], "not laid out like a member", |i| i.replace("p_member", with32(&[0x4C, 0x8D, 0x8B], 0x30, &[]), with32(&[0x4C, 0x8D, 0x8B], 0x38, &[])));
        assert_gone(&["relation_"], "another kind", |i| i.retarget("p_relation", 2, "number64"));
    }

    #[test]
    fn a_channels_rules_must_be_laid_out_as_known() {
        const OWN: &[&str] = &["channel_name", "channel_flags", "channel_rules"];
        assert_gone(OWN, "no flags", |i| i.remove_call("p_kept", "p_flags"));
        assert_gone(OWN, "another list", |i| i.replace("p_rules", b(RULE_LIST), b(&[&RULE_LIST[..10], &[0x28]].concat())));
        assert_gone(OWN, "another size", |i| i.replace("p_rules", b(&[0x49, 0xC1, 0xE7, 5]), b(&[0x49, 0xC1, 0xE7, 6])));
        assert_gone(OWN, "denied elsewhere", |i| i.replace("p_rule", b(&[0x48, 0x83, 0xC6, 0x10]), b(&[0x90])));
        assert_gone(OWN, "allowed is no number", |i| i.retarget("p_rule", 1, "text"));
    }

    #[test]
    fn a_dm_and_its_person() {
        let user = |change: fn(&mut Image)| {
            let mut i = image();
            change(&mut i);
            i.locate()
        };
        user(|_| {}).assert_at("people.dm_user", "p_dm_user");
        let a_group = user(|i| i.replace("p_dm_user", b(DM), b(&[&DM[..7], &[3]].concat())));
        assert_eq!(a_group.status("people.dm_user"), Status::Missing);
        let two = user(|i| i.func("p_twice", dm_user()));
        assert_ne!(two.status("people.dm_user"), Status::Found);
        assert_gone(&["channel_id"], "the lookup asks for something else", |i| i.replace("p_lookup", b(ID), b(&[0x48, 0x8B, 0x49, 0x58])));
    }

    #[test]
    fn channels_must_agree() {
        assert_gone(&["channel_guild", "channel_id", "channel_size", "channel_type", "channels"], "as many ask for the category", |i| i.remove("p_channel2"));
        assert_gone(&["channel_guild", "channel_id", "channel_size", "channel_type", "channels"], "two lists", |i| i.replace("p_channel2", with32(&[0x0F, 0xB7, 0x8B], 0xBC, &[]), with32(&[0x0F, 0xB7, 0x8B], 0xBA, &[])));
    }
}
