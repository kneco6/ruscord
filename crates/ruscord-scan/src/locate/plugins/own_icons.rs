//! What draws an icon goes through two functions: `lists.icon_path` turns an
//! icon's number into the name of its file, and `own_icons.load` gives the
//! contents of the file with a name. With both, Ruscord can have icons that
//! Discord has not.

use std::collections::{BTreeSet, HashSet};

use super::super::code::{Code, Value};
use super::super::signature::takes;
use super::super::{only, Ctx, Pick, Picks};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use super::{takes_a_jump, Area, Find};
use crate::xref::find_rip_refs;

/// One of the files, all of which are in a table in the exe.
const FILE: &str = "icons/Clock.svg";
/// Bytes of a row of that table: the name, its length, and a number.
const ROW: u32 = 24;
/// More files than there are.
const MOST: u64 = 0x1_0000;

pub(super) const AREA: Area = Area {
    roles: &["own_icons.load"],
    strings: &[FILE],
    icons: &[],
    find: Find::Now(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[("own_icons.load", 0xB4B7D30)],
    leaves: &[],
    constants: &[],
    hooked: &["own_icons.load"],
};

fn find(cx: &Ctx, out: &mut Picks) {
    out.functions.insert("own_icons.load", load(cx));
}

/// The table with the files is part of a record, a static points to that, and
/// two functions use the static: one gives a file and the other lists them.
/// They are neighbours in the table of functions of Discord's files.
fn load(cx: &Ctx) -> Pick {
    let texts = cx.refs.strings(FILE);
    let rows = cx.refs.slots.iter().filter(|s| texts.contains(&s.1)).map(|s| s.0);
    let table = only(rows.filter_map(|row| start(cx, row)).collect::<BTreeSet<_>>())?;
    let record = only(pointers_to(cx, table))?;
    let place = only(pointers_to(cx, record))?;
    let users = find_rip_refs(cx.pe, &HashSet::from([place])).into_iter();
    let users: BTreeSet<u32> = users.filter_map(|(at, _)| Some(cx.pdata.containing(at)?.begin)).collect();
    let is_method = |f: u32| {
        cx.pointers_to(f).iter().any(|&at| {
            let number = |at: u32| cx.bytes(at, 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()));
            let has_list = cx.ptr_at(at + 8).is_some_and(|list| list != f && users.contains(&list));
            has_list && at.checked_sub(8).and_then(number) == Some(8)
        })
    };
    only(users.iter().copied().filter(|&f| is_method(f) && cx.code(f).is_some_and(|c| gives_a_file(cx, &c))))
}

/// Where the table starts that has `row` with others around it.
fn start(cx: &Ctx, row: u32) -> Option<u32> {
    let fits = |row: u32| {
        let number = cx.bytes(row.checked_add(16)?, 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()));
        (number? < MOST && cx.str_at(row)?.starts_with(b"icons/")).then_some(())
    };
    fits(row)?;
    fits(row.checked_add(ROW)?)?;
    let mut first = row;
    while let Some(before) = first.checked_sub(ROW).filter(|&r| fits(r).is_some()) {
        first = before;
    }
    Some(first)
}

fn pointers_to(cx: &Ctx, rva: u32) -> Vec<u32> {
    let pointer = (cx.pe.image_base + rva as u64).to_le_bytes();
    let sections = [".rdata", ".data"].into_iter().filter_map(|name| cx.pe.section(name));
    let hits = sections.flat_map(|s| memchr::memmem::find_iter(cx.pe.section_bytes(s), &pointer).map(|off| s.rva + off as u32).collect::<Vec<_>>());
    hits.filter(|at| at % 8 == 0).collect()
}

/// `fn(out, files, name, length)`: -2 in `out` if there is no such file, or
/// the contents as a `Vec`, whose three words it writes one after another.
fn gives_a_file(cx: &Ctx, code: &Code) -> bool {
    const NONE: u64 = -2i64 as u64;
    let stores = code.object_stores();
    let none = stores.iter().find(|s| s.constant() == (0, 8, Some(NONE))).map(|s| s.base);
    let vec = |out| {
        stores.windows(3).any(|w| [0, 8, 0x10].iter().zip(w).all(|(&at, s)| (s.base, s.offset, s.size) == (out, at, 8) && matches!(s.value, Value::Reg(_))))
    };
    none.is_some_and(vec) && takes_a_jump(code) && takes(cx, code, 4)
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, Image, Op, Run};
    use super::*;
    use crate::report::Status;
    use Op::Rip;
    use Status::{Ambiguous, Found, Missing};

    /// push rsi, rdi, rbx; sub rsp,100h; mov rsi,rcx; mov rdi,rdx; mov rbx,r8
    const ENTER: &[u8] = &[0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0, 1, 0, 0, 0x48, 0x89, 0xCE, 0x48, 0x89, 0xD7, 0x4C, 0x89, 0xC3];
    /// test r9,r9; mov rdx,[rdi]
    const LENGTH: &[u8] = &[0x4D, 0x85, 0xC9, 0x48, 0x8B, 0x17];
    /// mov rcx,[rip+..]
    const LOAD: &[u8] = &[0x48, 0x8B, 0x0D];
    /// mov [rsi],rdi; mov [rsi+8],rbx; mov [rsi+10h],r14
    const VEC: &[u8] = &[0x48, 0x89, 0x3E, 0x48, 0x89, 0x5E, 8, 0x4C, 0x89, 0x76, 0x10];
    /// mov qword [rsi],-2, and the same with -1
    const NONE: &[u8] = &[0x48, 0xC7, 0x06, 0xFE, 0xFF, 0xFF, 0xFF];
    const ERROR: &[u8] = &[0x48, 0xC7, 0x06, 0xFF, 0xFF, 0xFF, 0xFF];
    const LEAVE: &[u8] = &[0x48, 0x81, 0xC4, 0, 1, 0, 0, 0x5B, 0x5F, 0x5E, 0xC3];

    fn user(place: u32, none: &[u8]) -> Vec<Op> {
        vec![b(ENTER), b(LENGTH), Rip(LOAD, place), b(VEC), b(none), b(LEAVE)]
    }

    fn files(i: &mut Image, names: &[&str]) -> u32 {
        i.str_table(ROW as usize, &names.iter().map(|n| n.to_string()).collect::<Vec<_>>())
    }

    /// `change` gets the place of the static, too.
    fn run(change: impl Fn(&mut Image, u32)) -> Run {
        let mut i = Image::default();
        // The icons' own table has the name too, alone.
        i.str_table(0x50, &[FILE.to_string()]);
        i.words(&[7; 3]);
        let table = files(&mut i, &["icons/Bell.svg", FILE, "icons/Eye.svg"]);
        let record = i.words(&[1, Image::pointer(table), 3]) + 8;
        let place = i.words(&[3, Image::pointer(record)]) + 8;
        i.func("load", user(place, NONE));
        i.func("list", user(place, ERROR));
        // Drop, size and alignment come before the methods.
        let methods = i.words(&[0, 0x10, 8, 0, 0]);
        i.point(methods + 24, "load");
        i.point(methods + 32, "list");
        change(&mut i, place);
        i.locate()
    }

    fn status(change: impl Fn(&mut Image, u32)) -> Status {
        run(change).status("own_icons.load")
    }

    #[test]
    fn finds_what_gives_a_file() {
        run(|_, _| {}).assert_at("own_icons.load", "load");
        assert_eq!(status(|i, place| i.func("other", user(place, ERROR))), Found, "a third one that is no method");
    }

    #[test]
    fn anything_else_is_refused() {
        assert_eq!(status(|i, _| i.replace("load", b(NONE), b(ERROR))), Missing);
        assert_eq!(status(|i, _| i.replace("load", b(VEC), b(&VEC[..7]))), Missing);
        assert_eq!(status(|i, _| i.replace("load", b(LENGTH), b(&LENGTH[3..]))), Missing, "three parameters");
        assert_eq!(status(|i, _| i.ops("load").insert(0, Op::Call("list"))), Missing, "no room for a hook");
        assert_eq!(status(|i, _| i.retarget_pointers("list", "load")), Missing);
        assert_eq!(status(|i, _| i.replace("list", b(ERROR), b(NONE))), Found, "the order in the table decides");
    }

    #[test]
    fn there_must_be_one_table_and_one_way_to_it() {
        assert_eq!(status(|i, _| _ = files(i, &["icons/Bell.svg", FILE, "icons/Eye.svg"])), Ambiguous);
        assert_eq!(status(|i, place| _ = i.words(&[Image::pointer(place - 32)])), Found, "a pointer to something else");
        assert_eq!(status(|i, place| {
            let record = place - 8 - 16;
            i.words(&[Image::pointer(record)]);
        }), Ambiguous);
    }
}
