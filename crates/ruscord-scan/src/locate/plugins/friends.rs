//! The list on the Friends page, for BetterFriendList.
//!
//! The page has two ids that no other function uses together. It makes its
//! rows while it holds the lock of Discord's state, and nothing else happens
//! under that lock. The rows' maker gets a pointer to the lock's guard, so a
//! hook there can read the state without a lock of its own.
//!
//! The page keeps its finished list, and makes it again only if one of a few
//! values has changed. The list is drawn by a closure for each row, which has
//! the page's type and the closure behind it in common with no other.

use std::collections::BTreeSet;

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::super::code::{copies, last_write, lea_target, stacks, store, Code, Value};
use super::super::signature::takes;
use super::super::{only, Ctx, Pick, Picks};
use super::{only_using, Area, Find, Finish};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

const RESULTS: &str = "friends-search-results";
const NOTICE: &str = "restricted-notice-tree";
const TITLE: &str = "friends-section-title";
const PAGE: &str = "discord_desktop_friends::nav::friends::FriendsPage";

pub(super) const AREA: Area = Area {
    roles: &["lists.friends", "lists.friends_drop", "lists.friends_page", "lists.friends_item"],
    strings: &[RESULTS, NOTICE, TITLE, PAGE],
    icons: &["ChevronSmallUp"],
    find: Find::Callers(|_| Box::new(Friends)),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("lists.friends", 0x2B922CE),
        ("lists.friends_drop", 0x299FA2C),
        ("lists.friends_page", 0x2A5F3DE),
        ("lists.friends_item", 0x29E3990),
    ],
    leaves: &[],
    constants: &[("lists.relationships", 0xBF78), ("lists.friends_rows", 0x3E8), ("lists.friends_key", 0x480), ("icon.ChevronSmallUp", 0x78)],
    hooked: &["lists.friends", "lists.friends_page", "lists.friends_item"],
};

/// Size of a row; what allocates the list gets it on the stack.
const ROW: u64 = 0x70;
/// Where the iterator over all people keeps the pointer to the guard.
const GUARD: i64 = 0x20;
/// A hash map: where its control bytes are, and how many entries it has.
const MAP_COUNT: u64 = 0x18;
/// Size of 16 relationships, and what kind one is, from the entry's end.
const SIXTEEN: i64 = 16 * 0x80;
const KIND: i64 = -5;
/// `call_mut` and `call` in a closure's vtable, which are one function.
const CALLS: [u32; 2] = [0x20, 0x28];

/// Has no callers to look for, but comes after the area `channels`, which finds
/// the lock in the same step.
struct Friends;

impl Finish for Friends {
    fn callers_of(&self) -> Vec<u32> {
        Vec::new()
    }

    fn finish(self: Box<Self>, cx: &Ctx, _: &[(u32, u32)], out: &mut Picks) {
        find(cx, out);
    }
}

fn find(cx: &Ctx, out: &mut Picks) {
    let page = only_using(cx, &[RESULTS, NOTICE]);
    let of = |role| out.functions.get(role).and_then(|p| p.ok());
    let rows = match (&page, of("channels.lock"), of("channels.unlock")) {
        (Ok(page), Some(lock), Some(unlock)) => rows(cx, page, lock, unlock),
        (Err(status), ..) => Err(*status),
        _ => Err(Status::Missing),
    };
    let of_page = |f: &dyn Fn(&Code) -> Option<u32>| page.as_ref().map_err(|s| *s).and_then(|page| f(page).ok_or(Status::Missing));
    out.functions.insert("lists.friends", rows);
    out.functions.insert("lists.friends_drop", rows.and_then(|rows| of_page(&|page| dropped(cx, page, rows))));
    out.functions.insert("lists.friends_page", of_page(&|page| (page.has_movable_prologue() && is_drawn(page)).then_some(page.begin)));
    let item = item(cx);
    out.functions.insert("lists.friends_item", item.as_ref().map(|i| i.0).map_err(|s| *s));
    let relationships = page.as_ref().ok().and_then(|page| relationships(cx, page).ok());
    for (name, value) in [
        ("lists.relationships", relationships),
        ("lists.friends_rows", item.ok().map(|i| i.1)),
        ("lists.friends_key", of_page(&|page| key(page)).ok()),
    ] {
        if let Some(value) = value {
            out.constants.insert(name.into(), value);
        }
    }
}

/// Whether it takes a place, the page, the window and a context, whose id it
/// reads before anything else. It has too many jump tables for `takes`.
fn is_drawn(page: &Code) -> bool {
    let start = &page.ins[..page.calls().first().map_or(0, |c| c.index)];
    let kept = |reg: Register| start.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Register && i.op1_register() == reg);
    let id = |at: u64| start.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.memory_base() == Register::R9 && i.memory_displacement64() == at && i.memory_size().size() == 4);
    [Register::RCX, Register::RDX, Register::R8, Register::R9].into_iter().all(kept) && id(8) && id(12)
}

/// What frees the rows: the only function that gets nothing but the place that
/// they were made in.
fn dropped(cx: &Ctx, page: &Code, rows: u32) -> Option<u32> {
    let calls = page.calls();
    let place = |index| last_write(page.args(index), Register::RCX).filter(|i| i.mnemonic() == Mnemonic::Lea && i.memory_base() == Register::RBP);
    let made = place(calls.iter().find(|c| c.target == rows)?.index)?.memory_displacement64();
    let gets = |index| place(index).is_some_and(|i| i.memory_displacement64() == made) && last_write(page.args(index), Register::RDX).is_none();
    let frees = |code: &Code| code.ins.len() < 40 && code.ins.iter().any(|i| i.op0_register() == Register::R8D && i.try_immediate(1).ok() == Some(ROW));
    let found = calls.iter().filter(|c| gets(c.index)).map(|c| c.target);
    only(found.filter(|&t| cx.code(t).is_some_and(|c| frees(&c))).collect::<BTreeSet<_>>()).ok()
}

/// The first of the values that the page compares, a `bool`: right after it
/// has looked whether there is a finished list at all.
fn key(page: &Code) -> Option<u32> {
    let mut found = BTreeSet::new();
    for (n, none) in page.ins.iter().enumerate() {
        // It keeps other things on the stack before it jumps.
        let rest = &page.ins[n + 1..];
        let jump = rest.iter().take(8).position(|i| i.mnemonic() != Mnemonic::Mov).unwrap_or(0);
        let Some([je, load, compare, jne]) = rest.get(jump..jump + 4) else { continue };
        let object = none.memory_base();
        let is_none = none.mnemonic() == Mnemonic::Cmp && none.memory_size().size() == 8 && none.try_immediate(1).ok() == Some(u64::MAX);
        let byte = load.mnemonic() == Mnemonic::Mov && load.op0_register() == Register::AL && load.memory_base() == object;
        let same = compare.mnemonic() == Mnemonic::Cmp && compare.op0_register() == Register::AL && compare.memory_base() == Register::RBP;
        let away = je.mnemonic() == Mnemonic::Je && jne.mnemonic() == Mnemonic::Jne && je.near_branch64() == jne.near_branch64();
        if is_none && byte && same && away && !matches!(object, Register::RBP | Register::RSP | Register::None) {
            found.insert(u32::try_from(load.memory_displacement64()).ok()?);
        }
    }
    only(found).ok()
}

/// What draws one row, and where the page has the list of them.
fn item(cx: &Ctx) -> Pick<(u32, u32)> {
    let inner = only_using(cx, &[TITLE])?;
    let vtables: BTreeSet<u32> = cx.pointers_to(inner.begin).into_iter().filter_map(|at| at.checked_sub(CALLS[0])).collect();
    let outer = cx.functions_using(PAGE).into_iter().filter(|c| c.ins.iter().filter_map(lea_target).any(|t| vtables.contains(&t)));
    // Another copy is for the closure given away as a whole.
    let shared = |c: &Code| {
        let at = cx.pointers_to(c.begin);
        at.windows(2).any(|w| w[1] - w[0] == CALLS[1] - CALLS[0])
    };
    let outer = only(outer.filter(|c| shared(c) && c.has_movable_prologue() && takes(cx, c, 5)).collect::<Vec<_>>())?;
    Ok((outer.begin, rows_at(&inner).ok_or(Status::Missing)?))
}

/// The row's place is its number times the size of one, plus where they start.
/// Behind that is how many there are.
fn rows_at(code: &Code) -> Option<u32> {
    let sized = |i: &Instruction| i.mnemonic() == Mnemonic::Imul && i.op_count() == 3 && i.try_immediate(2).ok() == Some(ROW);
    let found = code.ins.windows(4).filter(|w| sized(&w[0])).filter_map(|w| {
        let add = &w[1];
        let start = add.memory_displacement64();
        let adds = add.mnemonic() == Mnemonic::Add && add.op0_register() == w[0].op0_register() && add.op1_kind() == OpKind::Memory;
        let counts = w[2..].iter().any(|i| {
            i.mnemonic() == Mnemonic::Cmp && i.op1_kind() == OpKind::Memory && i.memory_base() == add.memory_base() && i.memory_displacement64() == start + 8
        });
        (adds && counts).then(|| u32::try_from(start).ok())?
    });
    only(found.collect::<BTreeSet<_>>()).ok()
}

fn rows(cx: &Ctx, page: &Code, lock: u32, unlock: u32) -> Pick {
    let calls = page.calls();
    let made = calls.windows(3).filter(|w| {
        let between = &page.ins[w[0].index + 1..w[1].index];
        let given = between.iter().filter_map(store).find_map(|s| match s.value {
            Value::Reg(guard) if (s.offset, s.size) == (GUARD, 8) => Some(guard),
            _ => None,
        });
        (w[0].target, w[2].target) == (lock, unlock)
            && given.is_some_and(|guard| copies(page.args(w[0].index), Register::RCX, guard) && last_write(between, guard).is_none())
    });
    let made: BTreeSet<u32> = made.map(|w| w[1].target).filter(|&t| cx.code(t).is_some_and(|c| is_rows(cx, &c))).collect();
    let made = only(made)?;
    let sites = crate::disasm::call_sites(cx.pe, &[made]);
    cx.only_caller(&sites, made).map(|_| made).ok_or(Status::Missing)
}

fn is_rows(cx: &Ctx, code: &Code) -> bool {
    let allocates = code.calls().iter().any(|c| stacks(code.args(c.index), Some(0x20), 8, ROW));
    allocates && code.has_movable_prologue() && takes(cx, code, 2)
}

/// Where the state keeps the map of relationships: the page counts them by
/// kind, and goes through all entries for it.
fn relationships(cx: &Ctx, page: &Code) -> Pick<u32> {
    let callees: BTreeSet<u32> = page.calls().iter().map(|c| c.target).collect();
    only(callees.into_iter().filter_map(|t| map_of(&cx.code(t)?)).collect::<BTreeSet<_>>())
}

fn map_of(code: &Code) -> Option<u32> {
    let is_load = |i: &&Instruction| i.op0_kind() == OpKind::Register && i.op1_kind() == OpKind::Memory;
    let loads: Vec<&Instruction> = code.ins.iter().filter(is_load).collect();
    let walks = code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Add && i.op1_kind() == OpKind::Immediate32to64 && i.immediate32to64() == -SIXTEEN);
    let kind = loads.iter().any(|i| i.mnemonic() == Mnemonic::Movzx && i.memory_displacement64() as i64 == KIND && i.memory_size().size() == 1);
    let of_state = |i: &&Instruction| i.mnemonic() == Mnemonic::Mov && i.memory_base() == Register::RDX && i.memory_size().size() == 8;
    let at: Vec<u64> = loads.iter().filter(|i| of_state(i)).map(|i| i.memory_displacement64()).collect();
    let mut maps = at.iter().filter(|&&a| at.contains(&(a + MAP_COUNT)));
    let map = maps.next().filter(|_| walks && kind)?;
    maps.next().is_none().then_some(u32::try_from(*map).ok())?
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::{NOTICE, PAGE, RESULTS, TITLE};
    use crate::report::Status::{Ambiguous, Found, Missing};
    use Op::{Call, Lea};

    const ENTER: &[u8] = &[0x55, 0x48, 0x81, 0xEC, 0x00, 0x01, 0, 0]; // push rbp; sub rsp,100h
    const EXIT: &[u8] = &[0x48, 0x81, 0xC4, 0x00, 0x01, 0, 0, 0x5D, 0xC3];
    const GUARD: &[u8] = &[0x48, 0x89, 0xF9]; // mov rcx,rdi
    /// lea rdx,[rsp+50h]; mov [rdx+20h],rdi
    const ITER: &[u8] = &[0x48, 0x8D, 0x54, 0x24, 0x50, 0x48, 0x89, 0x7A, 0x20];
    /// lea rcx,[rbp+40h]
    const PLACE: &[u8] = &[0x48, 0x8D, 0x4D, 0x40];
    /// mov rsi,rcx; mov r13,rdx; mov rbx,r8; mov r12,r9; mov ecx,[r9+8];
    /// mov edx,[r9+0Ch]
    const ARGS: &[u8] = &[0x48, 0x89, 0xCE, 0x49, 0x89, 0xD5, 0x4C, 0x89, 0xC3, 0x4D, 0x89, 0xCC, 0x41, 0x8B, 0x49, 0x08, 0x41, 0x8B, 0x51, 0x0C];
    /// cmp q [r13+450h],-1; mov [rbp+18h],r12; je +0Eh
    const FINISHED: &[u8] = &[0x49, 0x83, 0xBD, 0x50, 0x04, 0, 0, 0xFF, 0x4C, 0x89, 0x65, 0x18, 0x74, 0x0E];
    /// mov al,[r13+480h]; cmp al,[rbp+10h]; jne +2; mov cl,1
    const CHANGED: &[u8] = &[0x41, 0x8A, 0x85, 0x80, 0x04, 0, 0, 0x3A, 0x45, 0x10, 0x75, 0x02, 0xB1, 0x01];
    /// imul rax,rbx,70h; add rax,[r14+3E8h]; xor edx,edx; cmp rbx,[r14+3F0h]
    const INDEX: &[u8] = &[0x48, 0x6B, 0xC3, 0x70, 0x49, 0x03, 0x86, 0xE8, 0x03, 0, 0, 0x31, 0xD2, 0x49, 0x3B, 0x9E, 0xF0, 0x03, 0, 0];
    /// mov rsi,rcx; mov rbx,rdx; mov rdi,r8; mov r14,r9; mov rax,[rsp+130h]
    const ITEM: &[u8] = &[0x48, 0x89, 0xCE, 0x48, 0x89, 0xD3, 0x4C, 0x89, 0xC7, 0x4D, 0x89, 0xCE, 0x48, 0x8B, 0x84, 0x24, 0x30, 0x01, 0, 0];
    /// mov q [rsp+20h],70h
    const SIZE: &[u8] = &[0x48, 0xC7, 0x44, 0x24, 0x20, 0x70, 0, 0, 0];
    /// movzx ecx,byte [r13-5]
    const KIND: &[u8] = &[0x41, 0x0F, 0xB6, 0x4D, 0xFB];

    /// add rbx,-800h
    fn step() -> Op {
        with32(&[0x48, 0x81, 0xC3], -0x800i32 as u32, &[])
    }

    /// Added to an image that has the state and its lock.
    fn image() -> Image {
        let mut i = super::super::channels::tests::image();
        let (results, notice, title, kind) = (i.string(RESULTS), i.string(NOTICE), i.string(TITLE), i.string(PAGE));
        i.func("alloc", vec![b(&[0xC3])]);
        i.func("drop_rows", vec![b(ENTER), b(&[0x41, 0xB8, 0x70, 0, 0, 0]), b(EXIT)]); // mov r8d,70h
        i.func("inner", vec![b(ENTER), b(INDEX), Lea(Reg::Rcx, title), b(EXIT)]);
        let inner = i.vtable(&[(0x20, "inner")]);
        i.func("item", vec![b(ENTER), b(ITEM), b(&[0x90; 8]), Lea(Reg::R8, kind), Lea(Reg::Rcx, inner), b(EXIT)]);
        i.func("item_once", vec![b(ENTER), b(ITEM), b(&[0x90; 8]), Lea(Reg::R8, kind), Lea(Reg::Rcx, inner), b(EXIT)]);
        i.vtable(&[(0x18, "item_once"), (0x20, "item"), (0x28, "item")]);
        // mov rbx,rcx; mov rsi,rdx. Its first 32 bytes must hold no call.
        i.func("rows", vec![b(ENTER), b(&[0x48, 0x89, 0xCB, 0x48, 0x89, 0xD6]), b(&[0x90; 16]), b(SIZE), Call("alloc"), b(EXIT)]);
        // mov rbp,[rdx+0BF90h]; mov rbx,[rdx+0BF78h]
        i.func("count", vec![b(ENTER), with32(&[0x48, 0x8B, 0xAA], 0xBF90, &[]), with32(&[0x48, 0x8B, 0x9A], 0xBF78, &[]), step(), b(KIND), b(EXIT)]);
        i.func(
            "page",
            vec![
                b(ENTER), b(ARGS), b(FINISHED), b(CHANGED), Lea(Reg::Rcx, results), b(GUARD), Call("lock"), b(ITER), b(PLACE), Call("rows"),
                Call("unlock"), Lea(Reg::Rcx, notice), Call("lock"), Call("count"), Call("alloc"), Call("unlock"), b(PLACE), Call("drop_rows"), b(EXIT),
            ],
        );
        i
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    fn map(r: &Run) -> Option<u32> {
        r.located.constants.get("lists.relationships").copied()
    }

    #[test]
    fn finds_the_rows_and_the_relationships() {
        let r = run(|_| {});
        r.assert_at("lists.friends", "rows");
        assert_eq!(map(&r), Some(0xBF78));
    }

    #[test]
    fn rows_are_made_under_the_lock_only() {
        let cases: [(&str, fn(&mut Image)); 6] = [
            ("another size", |i| i.replace("rows", b(SIZE), b(&[0x48, 0xC7, 0x44, 0x24, 0x20, 0x78, 0, 0, 0]))),
            ("no lock", |i| i.retarget("page", 0, "alloc")),
            ("not unlocked right after", |i| i.retarget("page", 2, "alloc")),
            ("the guard elsewhere", |i| i.replace("page", b(ITER), b(&[0x48, 0x8D, 0x54, 0x24, 0x50, 0x48, 0x89, 0x7A, 0x28]))),
            ("another guard", |i| i.replace("page", b(GUARD), b(&[0x48, 0x89, 0xF1]))),
            ("another caller", |i| i.func("second", vec![b(ENTER), Call("rows"), b(EXIT)])),
        ];
        for (what, change) in cases {
            let r = run(change);
            assert_eq!(r.status("lists.friends"), Missing, "{what}");
            assert_eq!(map(&r), Some(0xBF78), "{what}");
        }
    }

    #[test]
    fn the_map_is_walked_as_known() {
        let cases: [(&str, fn(&mut Image)); 3] = [
            ("another entry size", |i| i.replace("count", step(), with32(&[0x48, 0x81, 0xC3], -0x780i32 as u32, &[]))),
            ("another kind", |i| i.replace("count", b(KIND), b(&[0x41, 0x0F, 0xB6, 0x4D, 0xFA]))),
            ("no count", |i| i.replace("count", with32(&[0x48, 0x8B, 0xAA], 0xBF90, &[]), with32(&[0x48, 0x8B, 0xAA], 0xBF98, &[]))),
        ];
        for (what, change) in cases {
            let r = run(change);
            assert_eq!((map(&r), r.status("lists.friends")), (None, Found), "{what}");
        }
    }

    #[test]
    fn finds_what_the_columns_need() {
        let r = run(|_| {});
        r.assert_at("lists.friends_page", "page");
        r.assert_at("lists.friends_drop", "drop_rows");
        r.assert_at("lists.friends_item", "item");
        let constant = |name| r.located.constants.get(name).copied();
        assert_eq!((constant("lists.friends_rows"), constant("lists.friends_key")), (Some(0x3E8), Some(0x480)));
    }

    #[test]
    fn what_is_not_as_known_is_not_used() {
        let cases: [(&str, &str, fn(&mut Image)); 6] = [
            ("no context", "lists.friends_page", |i| i.replace("page", b(ARGS), b(&[ARGS, &[0x90; 4]].concat()[4..]))),
            ("freed as another size", "lists.friends_drop", |i| i.replace("drop_rows", b(&[0x41, 0xB8, 0x70, 0, 0, 0]), b(&[0x41, 0xB8, 0x78, 0, 0, 0]))),
            ("only for the closure given away", "lists.friends_item", |i| i.retarget_pointers("item", "alloc")),
            ("another page", "lists.friends_item", |i| {
                let other = i.string("other::Page");
                let kind = match i.ops("item").iter().find(|o| matches!(o, Lea(Reg::R8, _))) {
                    Some(Lea(_, at)) => *at,
                    _ => panic!(),
                };
                i.replace("item", Lea(Reg::R8, kind), Lea(Reg::R8, other));
            }),
            ("rows of another size", "lists.friends_item", |i| i.replace("inner", b(INDEX), b(&[0x48, 0x6B, 0xC3, 0x68]))),
            ("another closure", "lists.friends_item", |i| i.retarget_pointers("inner", "alloc")),
        ];
        for (what, role, change) in cases {
            assert_ne!(run(change).status(role), Found, "{what}");
        }
        let r = run(|i| i.replace("page", b(CHANGED), b(&[0x90; 14])));
        assert_eq!(r.located.constants.get("lists.friends_key"), None);
    }

    #[test]
    fn two_pages_are_ambiguous() {
        let r = run(|i| {
            let page = i.ops("page").clone();
            i.func("page2", page);
        });
        assert_eq!((r.status("lists.friends"), map(&r)), (Ambiguous, None));
    }
}
