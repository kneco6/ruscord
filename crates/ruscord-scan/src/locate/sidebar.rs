//! The user-settings sidebar: the function that takes the finished list of
//! entries (`settings.categories`), and the list's grow function (`list.grow`).
//!
//! Both are callees of the sidebar's render function, the only one that uses
//! both `us-logout` and the search box's id.

use std::collections::BTreeMap;

use iced_x86::Register;

use super::code::{last_write, lea_target, sets, stacks, store, Call, Code, Store, Value};
use super::signature::{passes, takes};
use super::{only, Ctx, Pick, Picks};
use crate::report::Status;

const LOGOUT_ID: &str = "us-logout";
const SEARCH_ID: &str = "user-settings-search";

pub(super) const STRINGS: &[&str] = &[LOGOUT_ID, SEARCH_ID];

/// Size and alignment of one sidebar entry. Ruscord writes whole entries.
const ENTRY_SIZE: u64 = 0xA8;
const ENTRY_ALIGN: u64 = 8;
/// Entry tags Ruscord writes, and the one for a heading without height, which
/// the same function makes.
const TAG_ROW: u64 = 0;
const TAG_HEADING: u64 = 2;
const TAG_HIDDEN_HEADING: u64 = 3;
const TAG_SEPARATOR: u64 = 7;
/// Offsets of a row's tag and click vtable.
const ROW_TAG: i64 = 0x00;
const ROW_VTABLE: i64 = 0x58;
/// Offset and "not expandable" value of a row's `Option<bool>`.
const ROW_EXPANDED: i64 = 0xA4;
const EXPANDED_NONE: u64 = 2;
/// Offset and size of the row's other fields Ruscord fills in: id, label,
/// spoken label, click data, badge, trailing element, name, icon, selected, danger.
const ROW_FIELDS: [(i64, usize); 10] =
    [(0x08, 16), (0x20, 16), (0x38, 16), (0x50, 8), (0x60, 8), (0x70, 8), (0x90, 8), (0xA0, 2), (0xA2, 1), (0xA3, 1)];
/// Where a row builder gets its icon number: the first stack argument.
const ICON_ARG: i64 = 0x20;
/// Parameters of `settings.categories`: out, sidebar state, header, list, window, cx.
const CATEGORIES_PARAMS: usize = 6;
/// The entry list's drop glue is a few instructions; anything longer is not it.
const LIST_DROP_MAX_INS: usize = 20;

pub(super) struct Sidebar {
    grow: Pick,
    /// Fits by shape; its callers are still to be checked.
    categories: Pick,
    /// Click vtables of every kind of row the sidebar makes.
    pub row_vtables: Pick<Vec<u32>>,
    /// The icon number the Log Out row is made with.
    pub logout_icon: Option<u16>,
}

pub(super) fn find(cx: &Ctx) -> Sidebar {
    let mut hosts = cx.functions_using(SEARCH_ID);
    let logout = cx.functions_using(LOGOUT_ID);
    hosts.retain(|h| logout.iter().any(|l| l.begin == h.begin));
    let host = match only(hosts) {
        Ok(host) => host,
        Err(status) => return Sidebar { grow: Err(status), categories: Err(status), row_vtables: Err(status), logout_icon: None },
    };

    let mut callees: BTreeMap<u32, usize> = BTreeMap::new();
    for call in host.calls() {
        *callees.entry(call.target).or_default() += 1;
    }
    let pick = |times: fn(usize) -> bool, fits: &dyn Fn(&Code) -> bool| {
        let targets = callees.iter().filter(|(_, &n)| times(n)).map(|(&t, _)| t);
        only(targets.filter_map(|t| cx.code(t)).filter(|c| fits(c)).map(|c| c.begin))
    };
    let grow = pick(|n| n > 1, &is_entry_grow);
    let categories = pick(|n| n == 1, &|c| drops_two_lists(cx, c));
    let layout_ok = grow.is_ok_and(|grow| has_known_layout(cx, &host, grow));
    let categories = categories.and_then(|c| if layout_ok { Ok(c) } else { Err(Status::Missing) });
    let row_vtables = callees.keys().filter_map(|&t| row_vtable(&cx.code(t)?)).collect();
    let logout_icon = logout_row(cx, &host).ok().and_then(|call| {
        let icon = host.args(call.index).iter().rev().filter_map(store).find(|s| (s.base, s.offset) == (Register::RSP, ICON_ARG))?;
        if let (2, Value::Imm(icon)) = (icon.size, icon.value) { Some(icon as u16) } else { None }
    });
    Sidebar { grow, categories, row_vtables: Ok(row_vtables), logout_icon }
}

impl Sidebar {
    pub fn callers_of(&self) -> Option<u32> {
        self.categories.ok()
    }

    /// `sites`: every direct call and jump to `callers_of`, among others.
    pub fn finish(self, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        out.functions.insert("list.grow", self.grow);
        // The hook sees every call, so the sidebar must be the only caller. It
        // calls once, so a second site is someone else.
        let fits = |c| {
            cx.only_caller(sites, c).is_some_and(|(host, call)| passes(host.args(call), CATEGORIES_PARAMS))
                && cx.code(c).is_some_and(|code| takes(cx, &code, CATEGORIES_PARAMS))
        };
        let categories = self.categories.and_then(|c| if fits(c) { Ok(c) } else { Err(Status::Missing) });
        out.functions.insert("settings.categories", categories);
    }
}

/// `RawVec::grow_one` for entries: it passes the entry's size and align on.
fn is_entry_grow(code: &Code) -> bool {
    code.calls().first().is_some_and(|first| {
        let args = code.args(first.index);
        stacks(args, Some(0x20), 8, ENTRY_SIZE) && sets(args, Register::R9, ENTRY_ALIGN) && sets(args, Register::R8, 1)
    })
}

/// Takes the header and the list by value, so its early exit drops both: two
/// calls to the drop glue of an entry list.
fn drops_two_lists(cx: &Ctx, code: &Code) -> bool {
    let calls = code.calls();
    calls.iter().any(|call| {
        calls.iter().filter(|c| c.target == call.target).count() == 2
            && cx.code(call.target).is_some_and(|drop| {
                drop.ins.len() < LIST_DROP_MAX_INS
                    && sets(&drop.ins, Register::RDX, ENTRY_ALIGN)
                    && sets(&drop.ins, Register::R8, ENTRY_SIZE)
            })
    })
}

/// The call that makes the Log Out row.
fn logout_row(cx: &Ctx, host: &Code) -> Pick<Call> {
    let passes_id = |c: &Call| cx.passes_str(host.args(c.index), Register::RDX, Register::R8, LOGOUT_ID);
    only(host.calls().into_iter().filter(passes_id))
}

/// Whether the render function still makes entries the way Ruscord does: the
/// Log Out row, a separator and a heading.
fn has_known_layout(cx: &Ctx, host: &Code, grow: u32) -> bool {
    let calls = host.calls();
    let row = logout_row(cx, host);
    // An entry is pushed right after it is made, and the push starts with `grow`.
    let separator = calls.iter().any(|c| c.target == grow && stacks(host.args(c.index), None, 4, TAG_SEPARATOR));
    let heading = calls.windows(2).any(|w| w[1].target == grow && cx.code(w[0].target).is_some_and(|c| makes_heading(&c)));
    separator && heading && row.is_ok_and(|call| cx.code(call.target).is_some_and(|c| row_vtable(&c).is_some()))
}

/// Returns an entry whose tag is one of the two heading tags.
fn makes_heading(code: &Code) -> bool {
    let picks = |tag| code.ins.iter().any(|i| sets(std::slice::from_ref(i), Register::EAX, tag));
    picks(TAG_HEADING)
        && picks(TAG_HIDDEN_HEADING)
        && code.object_stores().iter().any(|s| s.offset == ROW_TAG && s.value == Value::Reg(Register::EAX))
}

/// The click vtable of the row `code` makes, if it writes every field of a row
/// where Ruscord writes it.
fn row_vtable(code: &Code) -> Option<u32> {
    let stores = code.object_stores();
    let address = |store: &Store| {
        let Value::Reg(reg) = store.value else { return None };
        let before = code.ins.partition_point(|i| i.ip() < store.ip);
        last_write(&code.ins[..before], reg).and_then(lea_target)
    };
    stores.iter().filter(|s| s.constant() == (ROW_TAG, 4, Some(TAG_ROW))).find_map(|tag| {
        let entry = || stores.iter().filter(|s| s.base == tag.base);
        let known = entry().any(|s| s.constant() == (ROW_EXPANDED, 1, Some(EXPANDED_NONE)))
            && ROW_FIELDS.iter().all(|&field| entry().any(|s| (s.offset, s.size) == field));
        let vtable = entry().find(|s| (s.offset, s.size) == (ROW_VTABLE, 8)).and_then(address);
        vtable.filter(|_| known)
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::fixture::{b, row_builder, with32, Image, Op, Reg, Run};
    use crate::report::Status::{Ambiguous, Found, Missing};
    use Op::{Call, Jmp, Lea};

    const RET: &[u8] = &[0xC3];

    /// `mov dword ptr [rbp+0C10h], 7`: a separator entry.
    fn separator() -> Op {
        with32(&[0xC7, 0x85], 0xC10, &7u32.to_le_bytes())
    }

    /// mov rcx,rbx; mov rdx,rsi; mov r8,r15; mov r9,r12
    const RCX_RDX_R8_R9: &[u8] = &[0x48, 0x89, 0xD9, 0x48, 0x89, 0xF2, 0x4D, 0x89, 0xF8, 0x4D, 0x89, 0xE1];
    /// mov [rsp+20h],r15; mov [rsp+28h],r12
    const WINDOW_AND_CX: &[u8] = &[0x4C, 0x89, 0x7C, 0x24, 0x20, 0x4C, 0x89, 0x64, 0x24, 0x28];

    fn categories_args() -> Op {
        b(&[RCX_RDX_R8_R9, WINDOW_AND_CX].concat())
    }

    /// push rbx; sub rsp,30h: `[entry rsp+N]` is `[rsp+N+38h]`.
    fn enter() -> Op {
        b(&[0x53, 0x48, 0x83, 0xEC, 0x30])
    }

    fn state_and_header() -> Op {
        b(&[0x48, 0x89, 0xCB, 0x48, 0x8B, 0x02, 0x49, 0x8B, 0x00]) // mov rbx,rcx; mov rax,[rdx]; mov rax,[r8]
    }

    fn list() -> Op {
        b(&[0x4C, 0x89, 0xC9]) // mov rcx, r9
    }

    fn window_and_cx() -> Op {
        b(&[0x48, 0x8B, 0x44, 0x24, 0x60, 0x48, 0x8B, 0x44, 0x24, 0x68]) // mov rax,[rsp+60h]; mov rax,[rsp+68h]
    }

    fn categories() -> Vec<Op> {
        vec![enter(), state_and_header(), list(), Call("vec_drop"), Call("vec_drop"), window_and_cx(), b(&[0x48, 0x83, 0xC4, 0x30, 0x5B, 0xC3])]
    }

    /// The sidebar render function and everything the rules look at in it.
    pub(in crate::locate) fn image() -> Image {
        let mut i = Image::default();
        let search = i.string("user-settings-search");
        let logout = i.string("us-logoutinternal error");
        let vtable = i.string("vtable");
        i.func(
            "host",
            vec![
                Lea(Reg::R8, search),
                Call("other"),
                Call("heading"),
                Call("grow"),
                separator(),
                Call("grow"),
                Lea(Reg::Rdx, logout),
                b(&[0x41, 0xB8, 9, 0, 0, 0]), // mov r8d, 9
                Call("row"),
                Call("grow"),
                categories_args(),
                Call("categories"),
                b(RET),
            ],
        );
        i.func("other", vec![b(RET)]);
        i.func("only_logout", vec![Lea(Reg::Rdx, logout), b(RET)]);
        i.func(
            "grow",
            vec![
                b(&[0x48, 0xC7, 0x44, 0x24, 0x20, 0xA8, 0, 0, 0]), // mov qword [rsp+20h], 0A8h
                b(&[0x41, 0xB8, 1, 0, 0, 0]),                      // mov r8d, 1
                b(&[0x41, 0xB9, 8, 0, 0, 0]),                      // mov r9d, 8
                Call("other"),
                b(RET),
            ],
        );
        i.func(
            "vec_drop",
            vec![Call("other"), b(&[0xBA, 8, 0, 0, 0]), b(&[0x41, 0xB8, 0xA8, 0, 0, 0]), Jmp("other")],
        );
        i.func("categories", categories());
        i.func(
            "heading",
            vec![
                b(&[0xB8, 3, 0, 0, 0, 0xEB, 5]), // mov eax,3; jmp +5
                b(&[0xB8, 2, 0, 0, 0]),          // mov eax,2
                b(&[0x89, 0x06, 0xC3]),          // mov [rsi],eax; ret
            ],
        );
        i.func("row", row_builder(vtable));
        i
    }

    fn statuses(r: &Run) -> [crate::report::Status; 2] {
        [r.status("settings.categories"), r.status("list.grow")]
    }

    #[test]
    fn finds_categories_and_grow() {
        let r = image().locate();
        r.assert_at("settings.categories", "categories");
        r.assert_at("list.grow", "grow");
        assert!(r.get("list.grow").prologue.starts_with(&[0x48, 0xC7, 0x44, 0x24, 0x20]));
        assert_eq!(r.get("list.grow").size, Some(27));
    }

    #[test]
    fn no_function_with_both_strings_is_missing() {
        let mut i = image();
        let search = i.ops("host").remove(0);
        i.func("elsewhere", vec![search, b(RET)]);
        assert_eq!(statuses(&i.locate()), [Missing, Missing]);
    }

    #[test]
    fn two_hosts_are_ambiguous() {
        let mut i = image();
        let host = i.ops("host").clone();
        i.func("host2", host);
        let r = i.locate();
        assert_eq!(statuses(&r), [Ambiguous, Ambiguous]);
        assert_eq!(r.get("list.grow").rva, None);
    }

    #[test]
    fn two_category_candidates_are_ambiguous() {
        let mut i = image();
        i.func("categories2", categories());
        i.ops("host").insert(1, Call("categories2"));
        assert_eq!(statuses(&i.locate()), [Ambiguous, Found]);
    }

    #[test]
    fn two_grow_candidates_are_ambiguous() {
        let mut i = image();
        let grow = i.ops("grow").clone();
        i.func("grow2", grow);
        i.ops("host").splice(1..1, [Call("grow2"), Call("grow2")]);
        assert_eq!(statuses(&i.locate()), [Missing, Ambiguous]);
    }

    #[test]
    fn categories_with_another_caller_is_missing() {
        for call in [Call("categories"), Jmp("categories")] {
            let mut i = image();
            i.func("caller", vec![call, b(RET)]);
            assert_eq!(statuses(&i.locate()), [Missing, Found]);
        }
    }

    #[test]
    fn caller_scan_ignores_bytes_inside_an_instruction() {
        let mut i = image();
        // mov rax, imm64, where the constant's bytes spell `call categories`.
        i.func("constant", vec![b(&[0x48, 0xB8]), Call("categories"), b(&[0, 0, 0, 0xC3])]);
        let r = i.locate();
        r.assert_at("settings.categories", "categories");
    }

    #[test]
    fn categories_with_other_parameters_is_missing() {
        type Change = fn(&mut Image);
        let changes: [(&str, Change); 9] = [
            ("extra stack argument", |i| i.ops("categories").insert(5, b(&[0x48, 0x8B, 0x44, 0x24, 0x70]))), // mov rax,[rsp+70h]
            ("dropped last stack argument", |i| i.replace("categories", window_and_cx(), b(&[0x48, 0x8B, 0x44, 0x24, 0x60]))),
            ("dropped stack arguments", |i| i.replace("categories", window_and_cx(), b(&[0x90]))),
            ("dropped register argument", |i| i.replace("categories", list(), b(&[0x48, 0x89, 0xD9]))), // mov rcx, rbx
            ("unknown frame", |i| i.replace("categories", enter(), b(&[0x53, 0x48, 0x29, 0xC4]))), // sub rsp, rax
            ("caller passes one more", |i| i.ops("host").insert(11, b(&[0x48, 0x89, 0x44, 0x24, 0x30]))), // mov [rsp+30h],rax
            ("caller passes one less", |i| i.replace("host", categories_args(), b(&[RCX_RDX_R8_R9, &WINDOW_AND_CX[..5]].concat()))),
            ("caller passes only registers", |i| i.replace("host", categories_args(), b(RCX_RDX_R8_R9))),
            ("caller does not pass the list", |i| i.replace("host", categories_args(), b(&[&RCX_RDX_R8_R9[..9], WINDOW_AND_CX].concat()))),
        ];
        for (what, change) in changes {
            let mut i = image();
            change(&mut i);
            assert_eq!(statuses(&i.locate()), [Missing, Found], "{what}");
        }
    }

    #[test]
    fn changed_entry_layout_is_missing() {
        let changes: [(&str, Op, Op); 5] = [
            ("row", with32(&[0xC6, 0x86], 0xA4, &[2]), with32(&[0xC6, 0x86], 0xAC, &[2])),
            ("row", b(&[0xC7, 0x06, 0, 0, 0, 0]), b(&[0xC7, 0x06, 1, 0, 0, 0])),
            ("row", b(&[0x48, 0x89, 0x46, 0x58]), b(&[0x48, 0x89, 0x46, 0x48])),
            ("host", separator(), with32(&[0xC7, 0x85], 0xC10, &8u32.to_le_bytes())),
            ("heading", b(&[0xB8, 2, 0, 0, 0]), b(&[0xB8, 4, 0, 0, 0])),
        ];
        for (func, old, new) in changes {
            let mut i = image();
            i.replace(func, old.clone(), new);
            assert_eq!(statuses(&i.locate()), [Missing, Found], "{func}: {old:?}");
        }
    }

    #[test]
    fn changed_entry_size_is_missing() {
        let mut i = image();
        i.replace("vec_drop", b(&[0x41, 0xB8, 0xA8, 0, 0, 0]), b(&[0x41, 0xB8, 0xB0, 0, 0, 0]));
        assert_eq!(statuses(&i.locate()), [Missing, Found]);
        let mut i = image();
        i.replace("grow", b(&[0x48, 0xC7, 0x44, 0x24, 0x20, 0xA8, 0, 0, 0]), b(&[0x48, 0xC7, 0x44, 0x24, 0x20, 0xB0, 0, 0, 0]));
        assert_eq!(statuses(&i.locate()), [Missing, Missing]);
    }
}
