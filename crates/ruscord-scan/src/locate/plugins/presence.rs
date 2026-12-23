//! What the platform icons in the member list need: where Discord works out a
//! member's status (`presence.member`), where it keeps the status on each
//! platform (`presence.entry`), where it draws the member's row
//! (`presence.row`), and how it puts an icon into an element
//! (`presence.icon`).

use std::collections::BTreeSet;

use iced_x86::{Mnemonic, OpKind, Register};
use memchr::memmem;

use super::super::code::{last_write, sets, stacks, store, Code, Store, Value};
use super::super::signature::{takes, Base, Flow, Memory};
use super::super::{only, Ctx, Pick, Picks};
use super::{Area, Find};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::disasm::call_sites;
use crate::report::Status;

/// The state of the member list; its `render` uses it.
const LIST: &str = "discord_desktop_channel_members::mana_member_list::MemberListRetained";
/// Accessible name of the part that every member row is.
const ROW: &str = "member-row";
/// Name of the row's data attribute that holds the member's user id.
const ROW_USER: &str = "member";

const STRINGS: &[&str] = &[LIST, ROW];

pub(super) const AREA: Area = Area {
    roles: &["presence.member", "presence.entry", "presence.row", "presence.icon"],
    strings: STRINGS,
    icons: &["Screen", "MobilePhone", "GlobeEarth", "GameController", "VrHeadset"],
    find: Find::Now(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("presence.member", 0xF4F5930),
        ("presence.entry", 0xCCDC950),
        ("presence.row", 0xDDD6181),
        ("presence.icon", 0xAB55D10),
    ],
    leaves: &[],
    constants: &[
        ("icon.GameController", 0x13E),
        ("icon.GlobeEarth", 0x141),
        ("icon.MobilePhone", 0x19D),
        ("icon.Screen", 0x220),
        ("icon.VrHeadset", 0x2AF),
        ("presence.row_user", 0x270),
    ],
    hooked: &["presence.member", "presence.row"],
};

/// Offline, for someone whose status Discord doesn't show.
const OFFLINE: u64 = 4;
/// In the result of `presence.member`: the status, and two flags before it.
const STATUS: i64 = 0x2C;
const FLAGS: i64 = 0x28;
/// In its third parameter: the member's user id.
const MEMBER_USER: Memory = (Base::Param(2), 0x20, 8);
/// Where one user's entry in the table has the status on mobile, desktop and
/// VR, from the entry's end. Web and consoles are between mobile and VR.
const PLATFORMS: [i64; 3] = [-7, -8, -4];
/// What `presence.entry` returns, from the entry's end.
const ENTRY: i64 = -0x18;
/// How many calls deep `presence.member` asks for the status on mobile.
const DEPTH: usize = 3;
/// The table's getters are small.
const GETTER_MAX: u32 = 0x200;

fn find(cx: &Ctx, out: &mut Picks) {
    let list = list(cx);
    let entry = list.as_ref().map_err(|e| *e).and_then(|l| entry(cx, &l.on_mobile));
    out.functions.insert("presence.member", list.as_ref().map(|l| l.member).map_err(|e| *e));
    out.functions.insert("presence.entry", entry);
    out.functions.insert("presence.row", list.as_ref().map(|l| l.row).map_err(|e| *e));
    if let Ok(list) = list {
        out.constants.insert("presence.row_user".into(), list.row_user);
    }
    out.functions.insert("presence.icon", icon(cx, out));
}

struct List {
    member: u32,
    /// The getter for "online on mobile only".
    on_mobile: Code,
    row: u32,
    /// Where a row's description has the member's user id.
    row_user: u32,
}

/// The one member list that both works out a status and draws rows.
fn list(cx: &Ctx) -> Pick<List> {
    let rows: BTreeSet<u32> = cx.functions_using(ROW).iter().map(|c| c.begin).collect();
    let lists = cx.functions_using(LIST).into_iter().filter_map(|list| {
        let called: Vec<Code> = targets(&list).into_iter().filter_map(|t| cx.code(t)).collect();
        let members: Vec<_> = called.iter().filter_map(|c| Some((c.begin, member(cx, c)?))).collect();
        let drawn: BTreeSet<u32> = called.iter().flat_map(|c| draws(c, &rows)).collect();
        (!members.is_empty() && !drawn.is_empty()).then_some((members, drawn))
    });
    let (members, drawn) = only(lists)?;
    let (member, on_mobile) = only(members)?;
    let row = only(drawn)?;
    let row_user = cx.code(row).and_then(|c| row_user(cx, &c)).ok_or(Status::Missing)?;
    Ok(List { member, on_mobile, row, row_user })
}

fn targets(code: &Code) -> BTreeSet<u32> {
    code.calls().iter().map(|c| c.target).collect()
}

/// The getter for mobile, if `code` is `presence.member`: it hides the status
/// of some members, all in one place.
fn member(cx: &Ctx, code: &Code) -> Option<Code> {
    let stores = code.object_stores();
    let hides = |s: &Store| {
        s.constant() == (STATUS, 1, Some(OFFLINE)) && stores.iter().any(|f| f.base == s.base && f.constant() == (FLAGS, 2, Some(0)))
    };
    if !stores.iter().any(hides) || !code.has_movable_prologue() || !takes(cx, code, 4) {
        return None;
    }
    let reads_user = Flow::of(code)?.reads.contains(&MEMBER_USER);
    reads_user.then(|| on_mobile(cx, code, DEPTH))?
}

/// The only function up to `depth` calls below `code` that checks a user's
/// status on mobile, desktop and VR.
fn on_mobile(cx: &Ctx, code: &Code, depth: usize) -> Option<Code> {
    let mut level: BTreeSet<u32> = [code.begin].into();
    for _ in 0..depth {
        let called: BTreeSet<u32> = level.iter().filter_map(|&f| cx.code(f)).flat_map(|c| targets(&c)).collect();
        let mut found = called.iter().filter_map(|&f| cx.code(f)).filter(checks_platforms);
        if let Some(one) = found.next() {
            return found.next().is_none().then_some(one);
        }
        level = called;
    }
    None
}

/// Whether the only bytes that `code` compares with 0 ("online") are the
/// `PLATFORMS` of one entry, in this order.
fn checks_platforms(code: &Code) -> bool {
    let checks: Vec<_> = code
        .ins
        .iter()
        .filter(|i| i.mnemonic() == Mnemonic::Cmp && i.op0_kind() == OpKind::Memory && i.memory_size().size() == 1)
        .map(|i| (i.memory_base(), i.memory_displacement64() as i64, i.try_immediate(1).ok()))
        .collect();
    checks.first().is_some_and(|&(entry, ..)| checks == PLATFORMS.map(|at| (entry, at, Some(0))))
}

/// The function that looks up an entry in the same table as `on_mobile`.
fn entry(cx: &Ctx, on_mobile: &Code) -> Pick {
    let through_store = |code: &Code| -> Option<BTreeSet<Memory>> {
        Some(Flow::of(code)?.reads.into_iter().filter(|r| r.0 == Base::Param(0)).collect())
    };
    let known = through_store(on_mobile).ok_or(Status::Missing)?;
    let count = is_empty_check(on_mobile).ok_or(Status::Missing)?;
    let text = cx.pe.section(".text").ok_or(Status::Missing)?;
    // cmp qword [rcx+count],0
    let check = [&[0x48, 0x83, 0xB9][..], &count.to_le_bytes(), &[0]].concat();
    let at = memmem::find_iter(cx.pe.section_bytes(text), &check).map(|off| text.rva + off as u32);
    let near: BTreeSet<u32> = at.filter_map(|at| cx.pdata.containing(at)).filter(|f| f.end - f.begin < GETTER_MAX).map(|f| f.begin).collect();
    let fits = |code: &Code| {
        let entry = |i: &iced_x86::Instruction| {
            i.mnemonic() == Mnemonic::Lea && i.op0_register() == Register::RAX && i.memory_index() == Register::None && i.memory_displacement64() as i64 == ENTRY
        };
        let or_null = |i: &iced_x86::Instruction| i.mnemonic() == Mnemonic::Cmove && i.op0_register() == Register::RAX;
        is_empty_check(code) == Some(count)
            && code.ins.iter().any(entry)
            && code.ins.iter().any(or_null)
            && takes(cx, code, 2)
            // The same table, and nothing else of the store.
            && through_store(code).is_some_and(|reads| reads.len() > 1 && reads.is_subset(&known))
    };
    only(near.into_iter().filter_map(|f| cx.code(f)).filter(fits).map(|c| c.begin))
}

/// The offset in the store of the only number that `code` compares with 0
/// before it looks into the table: how many entries that has.
fn is_empty_check(code: &Code) -> Option<u32> {
    let checks = code.ins.iter().filter(|i| {
        i.mnemonic() == Mnemonic::Cmp
            && i.op0_kind() == OpKind::Memory
            && i.memory_base() == Register::RCX
            && i.memory_size().size() == 8
            && i.try_immediate(1).ok() == Some(0)
    });
    only(checks.map(|i| i.memory_displacement32())).ok()
}

/// The rows that `code` draws, if it takes the row's element from the start of
/// the result.
fn draws(code: &Code, rows: &BTreeSet<u32>) -> Vec<u32> {
    let calls = code.calls();
    let draws = calls.iter().filter(|c| rows.contains(&c.target)).filter(|c| {
        let place = last_write(code.args(c.index), Register::RCX)
            .filter(|i| i.mnemonic() == Mnemonic::Lea && matches!(i.memory_base(), Register::RSP | Register::RBP))
            .map(|i| (i.memory_base(), i.memory_displacement64()));
        let takes_element = |i: &iced_x86::Instruction| {
            i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Memory && i.memory_size().size() == 8 && Some((i.memory_base(), i.memory_displacement64())) == place
        };
        place.is_some() && code.ins[c.index + 1..].iter().any(takes_element)
    });
    draws.map(|c| c.target).collect()
}

/// Where the row `code` reads the number from that it calls the member's id.
fn row_user(cx: &Ctx, code: &Code) -> Option<u32> {
    if !code.has_movable_prologue() || !takes(cx, code, 5) {
        return None;
    }
    let named = code.calls().into_iter().filter(|c| cx.passes_str(code.args(c.index), Register::RDX, Register::R8, ROW_USER));
    let args = code.args(only(named).ok()?.index);
    let kept = last_write(args, Register::R9).filter(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Memory)?;
    // It was put aside only once, right after it was read.
    let slot = (kept.memory_base(), kept.memory_displacement64() as i64);
    let same_slot = |s: &Store| s.on_stack() && (s.base, s.offset) == slot;
    let put = only(code.ins.iter().enumerate().filter(|(_, i)| store(i).is_some_and(|s| same_slot(&s)))).ok()?;
    let Value::Reg(reg) = store(put.1)?.value else { return None };
    let read = last_write(&code.ins[..put.0], reg).filter(|i| i.mnemonic() == Mnemonic::Mov)?;
    match Flow::of(code)?.places.get(&read.ip()) {
        Some(&(Base::Param(1), at, 8)) => u32::try_from(at).ok(),
        _ => None,
    }
}

/// An element's list of children has this number for an icon. Every kind of
/// child has its own; anything else in its place crashes Discord.
const CHILD_ICON: u64 = 9;
/// Bytes of an icon's description.
const ICON_SIZE: u64 = 0x38;
/// An icon that Discord draws: no other width, a colour, no change of the look.
const ICON_FIELDS: [(i64, usize, u64); 3] = [(0, 4, 0), (8, 4, 1), (0x30, 2, 0x200)];

/// The function that puts an icon into an element: like `kit.child`, but it
/// moves the description to memory of its own first.
fn icon(cx: &Ctx, out: &Picks) -> Pick {
    let child = out.functions.get("kit.child").and_then(|p| p.ok()).and_then(|c| cx.code(c)).map(|c| targets_in_order(&c));
    let Some([deref_mut, push]) = child.as_deref() else { return Err(Status::Missing) };
    let puts_icon = |(c, at): &(Code, usize)| {
        let calls = c.calls();
        let allocates = calls.iter().any(|call| sets(c.args(call.index), Register::RCX, ICON_SIZE));
        let ends = calls.iter().map(|call| call.target).filter(|t| [deref_mut, push].contains(&t)).eq([*deref_mut, *push]);
        allocates && ends && stacks(c.args(*at), None, 4, CHILD_ICON) && takes(cx, c, 2) && reads_icon(c)
    };
    let pushes = callers(cx, &call_sites(cx.pe, &[*push]), *push);
    let icon = only(pushes.iter().filter(|p| puts_icon(p)).map(|p| p.0.begin).collect::<BTreeSet<_>>())?;
    // Discord itself makes such a description.
    let used = callers(cx, &call_sites(cx.pe, &[icon]), icon);
    used.iter().any(|(c, at)| makes_icon(c.args(*at))).then_some(icon).ok_or(Status::Missing)
}

fn targets_in_order(code: &Code) -> Vec<u32> {
    code.calls().iter().map(|c| c.target).collect()
}

/// The functions that call `target`, each with the index of the call.
fn callers(cx: &Ctx, sites: &[(u32, u32)], target: u32) -> Vec<(Code, usize)> {
    let caller = |at: u32| {
        let code = cx.code(cx.pdata.containing(at)?.begin)?;
        let index = code.ins.iter().position(|i| i.ip() == at as u64)?;
        Some((code, index))
    };
    sites.iter().filter(|s| s.1 == target).filter_map(|&(at, _)| caller(at)).collect()
}

/// Whether all of `ICON_FIELDS` are written on the stack, as one description.
fn makes_icon(args: &[iced_x86::Instruction]) -> bool {
    let stores: Vec<Store> = args.iter().filter_map(store).filter(Store::on_stack).collect();
    let has = |start: &Store, (at, size, value)| {
        stores.iter().any(|s| s.base == start.base && s.constant() == (start.offset + at, size, Some(value)))
    };
    stores.iter().any(|start| ICON_FIELDS.iter().all(|&field| has(start, field)))
}

/// Whether `code` takes an icon's whole description out of its second
/// parameter.
fn reads_icon(code: &Code) -> bool {
    let whole = [(0, 16), (0x10, 16), (0x20, 16), (0x30, 8)];
    Flow::of(code).is_some_and(|flow| flow.reads.iter().filter(|r| r.0 == Base::Param(1)).map(|r| (r.1, r.2)).eq(whole))
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, Image, Op, Reg, Run};
    use super::super::super::kit::tests::image as kit_image;
    use super::{LIST, ROW};
    use crate::report::Status::{self, Ambiguous, Missing};
    use Op::{Call, Lea};

    const RET: &[u8] = &[0xC3];
    const LIST_ROLES: [&str; 3] = ["presence.member", "presence.entry", "presence.row"];

    /// push rbp; push r15; push rsi; sub rsp,0C0h
    const ENTER: &[u8] = &[0x55, 0x41, 0x57, 0x56, 0x48, 0x81, 0xEC, 0xC0, 0, 0, 0];
    /// mov rax,rsi; add rsp,0C0h; pop rsi; pop r15; pop rbp; ret
    const LEAVE: &[u8] = &[0x48, 0x89, 0xF0, 0x48, 0x81, 0xC4, 0xC0, 0, 0, 0, 0x5E, 0x41, 0x5F, 0x5D, 0xC3];

    /// Eight bytes, so that the first call is behind what a hook moves.
    const NOP: &[u8] = &[0x0F, 0x1F, 0x84, 0, 0, 0, 0, 0];

    /// mov r15,r9; mov rsi,rcx; mov rcx,rdx
    const MEMBER_PARAMS: &[u8] = &[0x4D, 0x89, 0xCF, 0x48, 0x89, 0xCE, 0x48, 0x89, 0xD1];
    const MEMBER_USER: &[u8] = &[0x49, 0x8B, 0x50, 0x20]; // mov rdx,[r8+20h]
    const HIDE_STATUS: &[u8] = &[0xC6, 0x46, 0x2C, 4]; // mov byte [rsi+2Ch],4
    const HIDE_FLAGS: &[u8] = &[0x66, 0xC7, 0x46, 0x28, 0, 0]; // mov word [rsi+28h],0

    /// push rsi; push rbx; sub rsp,28h
    const TABLE_ENTER: &[u8] = &[0x56, 0x53, 0x48, 0x83, 0xEC, 0x28];
    const TABLE_LEAVE: &[u8] = &[0x48, 0x83, 0xC4, 0x28, 0x5B, 0x5E, 0xC3];
    const MYSELF: &[u8] = &[0x83, 0xB9, 0x70, 0x18, 0, 0, 2]; // cmp dword [rcx+1870h],2
    const IS_EMPTY: &[u8] = &[0x48, 0x83, 0xB9, 0xF8, 5, 0, 0, 0, 0x74, 0]; // cmp qword [rcx+5F8h],0; je
    /// mov rax,[rcx+600h]; mov rbx,[rcx+5E0h]; mov rsi,rdx; mov rcx,rax
    const TABLE: &[u8] = &[0x48, 0x8B, 0x81, 0, 6, 0, 0, 0x48, 0x8B, 0x99, 0xE0, 5, 0, 0, 0x48, 0x89, 0xD6, 0x48, 0x89, 0xC1];
    const FOUND: &[u8] = &[0x49, 0x89, 0xC5]; // mov r13,rax
    /// cmp byte [r13-7],0; je; the same with -8; cmp byte [r13-4],0; setne al
    const PLATFORMS: &[u8] = &[0x41, 0x80, 0x7D, 0xF9, 0, 0x74, 0, 0x41, 0x80, 0x7D, 0xF8, 0, 0x74, 0, 0x41, 0x80, 0x7D, 0xFC, 0, 0x0F, 0x95, 0xC0];
    const ENTRY: &[u8] = &[0x49, 0x8D, 0x45, 0xE8]; // lea rax,[r13-18h]
    const OR_NULL: &[u8] = &[0x4D, 0x85, 0xED, 0x49, 0x0F, 0x44, 0xC5]; // test r13,r13; cmove rax,r13

    const PLACE: &[u8] = &[0x48, 0x8D, 0x4D, 0xA0]; // lea rcx,[rbp-60h]
    const TAKE: &[u8] = &[0x48, 0x8B, 0x45, 0xA0]; // mov rax,[rbp-60h]

    /// lea rbp,[rsp+80h]; save r9 and r8; mov rsi,rcx
    const ROW_PARAMS: &[u8] =
        &[0x48, 0x8D, 0xAC, 0x24, 0x80, 0, 0, 0, 0x4C, 0x89, 0x4D, 0x20, 0x4C, 0x89, 0x45, 0x18, 0x48, 0x89, 0xCE];
    const ROW_FIFTH: &[u8] = &[0x8A, 0x85, 0x80, 0, 0, 0]; // mov al,[rbp+80h]
    const ROW_USER: &[u8] = &[0x48, 0x8B, 0x82, 0xA0, 1, 0, 0]; // mov rax,[rdx+1A0h]
    const KEEP_USER: &[u8] = &[0x48, 0x89, 0x45, 0x10]; // mov [rbp+10h],rax
    const NAME_USER: &[u8] = &[0x4C, 0x8B, 0x4D, 0x10, 0x41, 0xB8, 6, 0, 0, 0]; // mov r9,[rbp+10h]; mov r8d,6

    /// push rsi; push rdi; sub rsp,88h; mov rsi,rdx; mov rdi,rcx
    const ICON_ENTER: &[u8] = &[0x56, 0x57, 0x48, 0x81, 0xEC, 0x88, 0, 0, 0, 0x48, 0x89, 0xD6, 0x48, 0x89, 0xCF];
    const ICON_LAST: &[u8] = &[0x48, 0x8B, 0x46, 0x30]; // mov rax,[rsi+30h]
    /// movups xmm0,[rsi]; movups xmm1,[rsi+10h]; movups xmm2,[rsi+20h]
    const ICON_READ: &[u8] = &[0x0F, 0x10, 0x06, 0x0F, 0x10, 0x4E, 0x10, 0x0F, 0x10, 0x56, 0x20];
    const ICON_ALLOC: &[u8] = &[0xB9, 0x38, 0, 0, 0]; // mov ecx,38h
    const ICON_CHILD: &[u8] = &[0xC7, 0x44, 0x24, 0x20, 9, 0, 0, 0]; // mov dword [rsp+20h],9
    const ICON_LEAVE: &[u8] = &[0x48, 0x89, 0xF8, 0x48, 0x81, 0xC4, 0x88, 0, 0, 0, 0x5F, 0x5E, 0xC3];
    /// mov dword [rbp-50h],0; mov dword [rbp-48h],1; mov word [rbp-20h],200h
    const DRAWN: &[u8] = &[0xC7, 0x45, 0xB0, 0, 0, 0, 0, 0xC7, 0x45, 0xB8, 1, 0, 0, 0, 0x66, 0xC7, 0x45, 0xE0, 0, 2];

    fn image() -> Image {
        let mut i = kit_image();
        let (list, row, member) = (i.string(LIST), i.string(ROW), i.string("member"));
        i.func("list", vec![Lea(Reg::Rdx, list), Call("member"), Call("draw"), b(RET)]);
        i.func("list_too", vec![Lea(Reg::Rdx, list), Call("other"), b(RET)]);
        i.func(
            "member",
            vec![b(ENTER), b(NOP), b(MEMBER_PARAMS), b(MEMBER_USER), Call("visible"), b(HIDE_STATUS), b(HIDE_FLAGS), b(LEAVE)],
        );
        i.func("visible", vec![Call("on_mobile"), b(RET)]);
        let start = [b(IS_EMPTY), b(TABLE), Call("other"), b(FOUND)];
        i.func("on_mobile", [vec![b(TABLE_ENTER), b(MYSELF)], start.to_vec(), vec![b(PLATFORMS), b(TABLE_LEAVE)]].concat());
        i.func("entry", [vec![b(TABLE_ENTER)], start.to_vec(), vec![b(ENTRY), b(OR_NULL), b(TABLE_LEAVE)]].concat());
        i.func("draw", vec![b(PLACE), Call("row"), b(TAKE), b(RET)]);
        i.func(
            "row",
            vec![
                b(ENTER),
                b(ROW_PARAMS),
                b(ROW_USER),
                b(KEEP_USER),
                b(ROW_FIFTH),
                Lea(Reg::Rdx, row),
                Call("other"),
                b(NAME_USER),
                Lea(Reg::Rdx, member),
                Call("other"),
                b(LEAVE),
            ],
        );
        i.func(
            "icon",
            vec![
                b(ICON_ENTER),
                b(ICON_LAST),
                b(ICON_READ),
                b(ICON_ALLOC),
                Call("other"),
                Call("deref_mut"),
                b(ICON_CHILD),
                Call("push"),
                b(ICON_LEAVE),
            ],
        );
        i.func("drawn", vec![b(DRAWN), Call("icon"), b(RET)]);
        i
    }

    fn row_user(r: &Run) -> Option<u32> {
        r.located.constants.get("presence.row_user").copied()
    }

    #[test]
    fn finds_all_of_them() {
        let r = image().locate();
        for role in ["member", "entry", "row", "icon"] {
            r.assert_at(["presence.", role].concat().as_str(), role);
        }
        assert_eq!(row_user(&r), Some(0x1A0));
    }

    /// Asserts the status of these roles, and that the others are still found.
    fn assert_only(what: &str, i: &Image, status: Status, roles: &[&str]) {
        let r = i.locate();
        for role in ["presence.member", "presence.entry", "presence.row", "presence.icon"] {
            let want = if roles.contains(&role) { status } else { Status::Found };
            assert_eq!(r.status(role), want, "{what}: {role}");
        }
        assert_eq!(row_user(&r).is_none(), roles.contains(&"presence.row"), "{what}");
    }

    #[test]
    fn a_changed_member_list_has_no_roles() {
        let changes: [(&str, &str, &[u8], &[u8]); 9] = [
            ("another user id", "member", MEMBER_USER, &[0x49, 0x8B, 0x50, 0x28]),
            ("another status", "member", HIDE_STATUS, &[0xC6, 0x46, 0x2C, 3]),
            ("status elsewhere", "member", HIDE_STATUS, &[0xC6, 0x46, 0x2D, 4]),
            ("flags elsewhere", "member", HIDE_FLAGS, &[0x66, 0xC7, 0x46, 0x26, 0, 0]),
            ("one parameter less", "member", MEMBER_PARAMS, &[0x48, 0x89, 0xCE, 0x48, 0x89, 0xD1]),
            ("other platforms", "on_mobile", PLATFORMS, &PLATFORMS[7..]),
            ("the row goes elsewhere", "draw", TAKE, &[0x48, 0x8B, 0x45, 0xA8]),
            ("four row parameters", "row", ROW_FIFTH, &[0x90]),
            ("the id is not from the row", "row", ROW_USER, &[0x48, 0x8B, 0x86, 0xA0, 1, 0, 0]),
        ];
        for (what, function, old, new) in changes {
            let mut i = image();
            i.replace(function, b(old), b(new));
            assert_only(what, &i, Missing, &LIST_ROLES);
        }
    }

    #[test]
    fn a_second_candidate_is_ambiguous() {
        for (what, function, copy) in [("two members", "member", "member2"), ("two rows", "draw", "draw2")] {
            let mut i = image();
            let ops = i.ops(function).clone();
            i.func(copy, ops);
            i.ops("list").insert(1, Call(copy));
            if copy == "draw2" {
                let row = i.ops("row").clone();
                i.func("row2", row);
                i.retarget("draw2", 0, "row2");
            }
            assert_only(what, &i, Ambiguous, &LIST_ROLES);
        }
        let mut i = image();
        let ops = i.ops("entry").clone();
        i.func("entry2", ops);
        assert_only("two entries", &i, Ambiguous, &["presence.entry"]);
    }

    #[test]
    fn the_entry_must_be_from_the_same_table() {
        let table = |at: u8| [&[0x48, 0x8B, 0x81, 0, 6, 0, 0, 0x48, 0x8B, 0x99, at, 5, 0, 0][..], &TABLE[14..]].concat();
        for (what, old, new) in [
            ("another table", TABLE, table(0xE8)),
            ("another count", IS_EMPTY, [&[0x48, 0x83, 0xB9, 0xF0, 5, 0, 0, 0][..], &[0x74, 0]].concat()),
            ("another start", ENTRY, vec![0x49, 0x8D, 0x45, 0xE0]),
            ("never null", OR_NULL, vec![0x90]),
        ] {
            let mut i = image();
            i.replace("entry", b(old), b(&new));
            assert_only(what, &i, Missing, &["presence.entry"]);
        }
    }

    #[test]
    fn the_icon_must_be_made_as_expected() {
        let (mut no_color, mut other_end) = (DRAWN.to_vec(), DRAWN.to_vec());
        no_color[10] = 0;
        other_end[19] = 3;
        let changes: [(&str, &str, &[u8], &[u8]); 7] = [
            ("a shorter description", "icon", ICON_LAST, &[0x90]),
            ("another size", "icon", ICON_ALLOC, &[0xB9, 0x40, 0, 0, 0]),
            ("another kind of child", "icon", ICON_CHILD, &[0xC7, 0x44, 0x24, 0x20, 10, 0, 0, 0]),
            ("a pointer as the kind", "icon", ICON_CHILD, &[0x48, 0x89, 0x44, 0x24, 0x20]),
            ("never drawn", "drawn", DRAWN, &[0x90]),
            ("drawn without a colour", "drawn", DRAWN, &no_color),
            ("another end", "drawn", DRAWN, &other_end),
        ];
        for (what, function, old, new) in changes {
            let mut i = image();
            i.replace(function, b(old), b(new));
            assert_only(what, &i, Missing, &["presence.icon"]);
        }
        let mut i = image();
        i.retarget("icon", 1, "other");
        assert_only("another element", &i, Missing, &["presence.icon"]);
        let mut i = image();
        let ops = i.ops("icon").clone();
        i.func("icon2", ops);
        assert_only("two icons", &i, Ambiguous, &["presence.icon"]);
    }
}
