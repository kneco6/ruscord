//! The menu behind the three dots at "Direct Messages" (`lists.dots_*`): what
//! makes its rows, a row and the room for one more, and what a chosen row goes
//! to.
//!
//! It is not like the right-click menus. A row has only an id and a label, and
//! one function for the whole menu gets the id of the chosen one.

use std::collections::BTreeSet;

use iced_x86::{Mnemonic, Register};

use super::super::code::{copies, lea_target, sets, stacks, Code, Store};
use super::super::signature::takes;
use super::super::{only, Ctx, Pick, Picks};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use super::{only_using, Area, Find, Finish};
use crate::report::Status;

const DOTS: &str = "dm-header-more";
const MENU_VIEW: &str = "leyline::context_menu::ContextMenuView";
/// The id of Discord's one row there.
const CLEAN_UP: &str = "clean-up-inactive-gdms";

const ROWS: &str = "lists.dots_rows";
const ITEM: &str = "lists.dots_item";
const GROW: &str = "lists.dots_grow";
const SELECT: &str = "lists.dots_select";

pub(super) const AREA: Area = Area {
    roles: &[ROWS, ITEM, GROW, SELECT],
    strings: &[DOTS, MENU_VIEW, CLEAN_UP],
    icons: &[],
    find: Find::Callers(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[(ROWS, 0x11C201D0), (ITEM, 0xDA88359), (GROW, 0x6FC4450), (SELECT, 0x2B6C790)],
    leaves: &[],
    constants: &[],
    hooked: &[ROWS, SELECT],
};

const ROW_SIZE: u64 = 0x4B0;
/// A row's id and label: where their first 16 bytes go.
const ID: i64 = 0x1A0;
const LABEL: i64 = 0x1B8;
/// The handler for a chosen row is a box with a weak reference in it.
const HANDLER: [u64; 2] = [0x20, 8];
/// `call_mut` and `call` in a closure's vtable.
const CALL_MUT: u32 = 0x20;
const CALL: u32 = 0x28;

struct Dots {
    rows: Pick<(u32, u32)>,
    select: Pick,
}

fn find(cx: &Ctx) -> Box<dyn Finish> {
    Box::new(Dots { rows: rows(cx), select: select(cx) })
}

impl Finish for Dots {
    fn callers_of(&self) -> Vec<u32> {
        self.rows.iter().map(|r| r.1).collect()
    }

    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        out.functions.insert(ROWS, self.rows.map(|r| r.0));
        out.functions.insert(ITEM, self.rows.map(|r| r.1));
        out.functions.insert(GROW, self.rows.and_then(|r| grow(cx, sites, r.1)));
        out.functions.insert(SELECT, self.select);
    }
}

/// The closure that makes the list with the one row, and what makes a row of an
/// id and a label.
fn rows(cx: &Ctx) -> Pick<(u32, u32)> {
    let code = only_using(cx, &[CLEAN_UP])?;
    let calls = code.calls();
    let makes = |c: &&super::super::code::Call| cx.passes_str(code.args(c.index), Register::RDX, Register::R8, CLEAN_UP);
    let item = only(calls.iter().filter(makes))?.target;
    let is_item = cx.code(item).is_some_and(|c| {
        let puts = |at: i64| c.object_stores().iter().any(|s: &Store| (s.offset, s.size) == (at, 16));
        puts(ID) && puts(LABEL) && takes(cx, &c, 4)
    });
    let allocates = calls.iter().any(|c| sets(code.args(c.index), Register::ECX, ROW_SIZE) && sets(code.args(c.index), Register::EDX, 8));
    let is_closure = !cx.pointers_to(code.begin).is_empty();
    if is_item && allocates && is_closure && code.has_movable_start() { Ok((code.begin, item)) } else { Err(Status::Missing) }
}

/// Who makes several rows puts them into a list, which grows by one.
fn grow(cx: &Ctx, sites: &[(u32, u32)], item: u32) -> Pick {
    let users: BTreeSet<u32> = cx.real_sites(sites, item).into_iter().filter_map(|at| Some(cx.pdata.containing(at)?.begin)).collect();
    let called: BTreeSet<u32> = users.into_iter().filter_map(|u| cx.code(u)).flat_map(|c| c.calls()).map(|c| c.target).collect();
    let small = |&at: &u32| cx.pdata.containing(at).is_some_and(|f| f.begin == at && f.end - f.begin < 0x60);
    only(called.into_iter().filter(small).filter_map(|t| cx.code(t)).filter(grows).map(|c| c.begin))
}

/// By one, for this size and alignment, from the room it has.
fn grows(code: &Code) -> bool {
    let Some(reserve) = code.calls().first().copied() else { return false };
    let args = code.args(reserve.index);
    let has = args.iter().any(|i| {
        i.mnemonic() == Mnemonic::Mov && i.op0_register() == Register::RDX && i.memory_base() == Register::RCX && i.memory_displacement64() == 0
    });
    has && sets(args, Register::R8D, 1) && sets(args, Register::R9D, 8) && stacks(args, Some(0x20), 8, ROW_SIZE)
}

/// What opens the menu gives it the handler for a chosen row.
fn select(cx: &Ctx) -> Pick {
    let opens = only_using(cx, &[DOTS, MENU_VIEW])?;
    let vtables: BTreeSet<u32> = opens.ins.iter().filter_map(lea_target).collect();
    let word = |at: u32| Some(u64::from_le_bytes(cx.bytes(at, 8)?.try_into().ok()?));
    let handlers = vtables.into_iter().filter(|&v| [word(v + 8), word(v + 16)] == HANDLER.map(Some)).filter_map(|v| {
        let call = cx.ptr_at(v + CALL).filter(|&f| cx.ptr_at(v + CALL_MUT) == Some(f))?;
        cx.pdata.containing(call).filter(|f| f.begin == call)?;
        cx.code(call).filter(|c| handles(cx, c))
    });
    only(handlers.map(|c| c.begin))
}

/// Gets itself, the id and the app, and asks whether the id is Discord's.
fn handles(cx: &Ctx, code: &Code) -> bool {
    let calls = code.calls();
    let [text, compare, ..] = calls[..] else { return false };
    copies(code.args(text.index), Register::RCX, Register::RDX)
        && copies(code.args(compare.index), Register::RCX, Register::RAX)
        && cx.code(compare.target).is_some_and(|c| compares(cx, &c))
        && takes(cx, code, 3)
        && code.has_movable_start()
}

/// The id is in two overlapping constants.
fn compares(cx: &Ctx, code: &Code) -> bool {
    let id = CLEAN_UP.as_bytes();
    let constants = code.ins.iter().filter(|i| i.is_ip_rel_memory_operand() && i.memory_size().size() == 16);
    let constants: BTreeSet<&[u8]> = constants.filter_map(|i| cx.bytes(i.ip_rel_memory_address() as u32, 16)).collect();
    constants == BTreeSet::from([&id[..16], &id[id.len() - 16..]])
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::*;
    use Op::{Call, Lea, Rip};

    const ENTER: &[u8] = &[0x48, 0x83, 0xEC, 0x38]; // sub rsp,38h
    const EXIT: &[u8] = &[0x48, 0x83, 0xC4, 0x38, 0xC3]; // add rsp,38h; ret
    const ID_TO_TEXT: &[u8] = &[0x48, 0x89, 0xD1]; // mov rcx,rdx
    const TEXT_ON: &[u8] = &[0x48, 0x89, 0xC1]; // mov rcx,rax
    const ONE_MORE: &[u8] = &[0x41, 0xB8, 1, 0, 0, 0]; // mov r8d,1

    fn within(ops: Vec<Op>) -> Vec<Op> {
        [vec![b(ENTER)], ops, vec![b(EXIT)]].concat()
    }
    fn room(size: u32) -> Op {
        with32(&[0x48, 0xC7, 0x44, 0x24, 0x20], size, &[]) // mov qword [rsp+20h],size
    }
    fn label(at: u32) -> Op {
        with32(&[0x0F, 0x11, 0x80], at, &[]) // movups [rax+at],xmm0
    }

    fn image() -> Image {
        let mut i = Image::default();
        for name in ["other", "alloc", "l10n", "reserve", "text", "defer"] {
            i.func(name, vec![b(&[0xC3])]);
        }
        let (dots, view, id) = (i.string(DOTS), i.string(MENU_VIEW), i.string(CLEAN_UP));
        // The rows.
        i.func("item", within(vec![
            b(&[0x48, 0x89, 0xC8]),             // mov rax,rcx
            b(&[0x48, 0x8B, 0x12]),             // mov rdx,[rdx]
            b(&[0x4D, 0x89, 0xC0]),             // mov r8,r8
            b(&[0x41, 0x0F, 0x10, 0x01]),       // movups xmm0,[r9]
            label(0x1B8),
            label(0x1A0),
        ]));
        i.func("rows", within(vec![
            b(&[0x48, 0x89, 0xCE]),                                 // mov rsi,rcx
            with32(&[0xB9], 0x4B0, &[0xBA, 8, 0, 0, 0]),            // mov ecx,4B0h; mov edx,8
            Call("alloc"),
            Call("l10n"),
            Lea(Reg::Rdx, id),
            b(&[0x48, 0x89, 0xC1, 0x49, 0x89, 0xC1]),               // mov rcx,rax; mov r9,rax
            with32(&[0x41, 0xB8], CLEAN_UP.len() as u32, &[]),      // mov r8d,len
            Call("item"),
        ]));
        i.vtable(&[(0x18, "rows"), (0x20, "rows"), (0x28, "rows")]);
        i.func("grow", within(vec![
            b(&[0x48, 0x8B, 0x11]), // mov rdx,[rcx]
            room(0x4B0),
            b(ONE_MORE),
            b(&[0x41, 0xB9, 8, 0, 0, 0]), // mov r9d,8
            Call("reserve"),
        ]));
        i.func("several", within(vec![Call("item"), Call("grow"), Call("item"), Call("other")]));
        // The choice.
        let halves = i.string(&[&CLEAN_UP[..16], &CLEAN_UP[6..]].concat());
        i.leaf("compare", vec![
            Rip(&[0x66, 0x0F, 0x74, 0x05], halves),      // pcmpeqb xmm0,[..]
            Rip(&[0x66, 0x0F, 0x74, 0x0D], halves + 16), // pcmpeqb xmm1,[..]
            b(&[0xC3]),
        ]);
        i.func("select", vec![
            b(&[0x56, 0x57]), // push rsi; push rdi
            b(ENTER),
            b(&[0x4C, 0x89, 0xC6, 0x48, 0x89, 0xCF]), // mov rsi,r8; mov rdi,rcx
            b(ID_TO_TEXT),
            Call("text"),
            b(TEXT_ON),
            Call("compare"),
            b(&[0x48, 0x89, 0xF1, 0x48, 0x89, 0xFA]), // mov rcx,rsi; mov rdx,rdi
            Call("defer"),
            b(&[0x48, 0x83, 0xC4, 0x38, 0x5F, 0x5E, 0xC3]),
        ]);
        i.func("closed", within(vec![Call("other")]));
        let chosen = i.box_vtable(0x20, 8, &[(0x20, "select"), (0x28, "select")]);
        let closed = i.box_vtable(0x20, 8, &[(0x20, "closed"), (0x28, "closed")]);
        i.func("open", within(vec![Lea(Reg::Rdx, dots), Lea(Reg::Rax, chosen), Lea(Reg::R8, closed), Lea(Reg::R9, view), Call("other")]));
        i.func("button", within(vec![Lea(Reg::Rdx, dots), Call("other")]));
        i
    }

    const ALL: [(&str, &str); 4] = [(ROWS, "rows"), (ITEM, "item"), (GROW, "grow"), (SELECT, "select")];

    fn assert_missing(what: &str, missing: &[&str], change: impl Fn(&mut Image)) {
        let mut i = image();
        change(&mut i);
        let r: Run = i.locate();
        for (role, _) in ALL {
            assert_eq!(r.status(role), if missing.contains(&role) { Status::Missing } else { Status::Found }, "{what}: {role}");
        }
    }

    #[test]
    fn finds_all() {
        let r = image().locate();
        for (role, name) in ALL {
            r.assert_at(role, name);
        }
    }

    #[test]
    fn a_row_has_its_id_and_label_where_they_are_known() {
        let rows = &[ROWS, ITEM, GROW];
        assert_missing("another place", rows, |i| i.replace("item", label(0x1B8), label(0x1C0)));
        assert_missing("not a closure", rows, |i| i.retarget_pointers("rows", "other"));
    }

    #[test]
    fn the_list_grows_by_one_such_row() {
        assert_missing("another size", &[GROW], |i| i.replace("grow", room(0x4B0), room(0x220)));
        assert_missing("by two", &[GROW], |i| i.replace("grow", b(ONE_MORE), b(&[0x41, 0xB8, 2, 0, 0, 0])));
    }

    #[test]
    fn the_choice_goes_to_what_knows_discords_id() {
        assert_missing("another id", &[SELECT], |i| {
            let other = i.string(&"x".repeat(16));
            i.ops("compare")[0] = Rip(&[0x66, 0x0F, 0x74, 0x05], other);
        });
        assert_missing("not the id", &[SELECT], |i| i.replace("select", b(ID_TO_TEXT), b(&[0x48, 0x89, 0xF9])));
        assert_missing("another box", &[SELECT], |i| i.retarget_pointers("select", "closed"));
    }
}
