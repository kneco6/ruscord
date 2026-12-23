//! The list of direct messages, for PinDMs.
//!
//! Its rows are made by the one function with the id `dm-top-item`, its
//! length by the one with `dm-spacer`. Both ask the same function for the
//! channel ids. How Discord puts its own page parts between the rows is read
//! from the heading above the list, which does it for its menu button. What
//! the workspace shows now is asked where the open conversation is marked.

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::super::code::{last_write, lea_target, sets, store, Call, Code, Value};
use super::super::signature::{passes, takes};
use super::super::{only, Ctx, Pick, Picks};
use super::{Area, Find};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

const TOP_ITEM: &str = "dm-top-item";
const SPACER: &str = "dm-spacer";
const TREE: &str = "dm-header-more-tree";

/// The page of a conversation, and its kind.
const DM: &str = "dm";
const DM_KIND: u64 = 7;

const STRINGS: &[&str] = &[TOP_ITEM, SPACER, TREE];

pub(super) const AREA: Area = Area {
    roles: &[
        "lists.dm_ids",
        "lists.dm_row",
        "lists.dm_update",
        "lists.div",
        "lists.div_child",
        "lists.div_into",
        "lists.tree",
        "lists.tree_host",
        "lists.place",
        "lists.place_kind",
    ],
    strings: STRINGS,
    icons: &[],
    find: Find::Now(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("lists.dm_ids", 0x8A25FAB),
        ("lists.dm_row", 0x15C28EC),
        ("lists.dm_update", 0x11DEB820),
        ("lists.div", 0xCFD50A0),
        ("lists.div_child", 0xB7EB190),
        ("lists.div_into", 0xCFFDC80),
        ("lists.tree", 0xAE4E800),
        ("lists.tree_host", 0xAF3DBD0),
        ("lists.place", 0x8A1ACB5),
        ("lists.place_kind", 0x11DE9AFB),
    ],
    leaves: &["lists.div_into"],
    constants: &[],
    hooked: &["lists.dm_ids", "lists.dm_row", "lists.dm_update"],
};

/// Parameters of the row builder: out, workspace, list, row, header, window, cx.
const ROW_PARAMS: usize = 7;
/// Of the update: workspace, list, selection, two flags, window, cx.
const UPDATE_PARAMS: usize = 7;
/// Of the tree host: out, tree, key, handler and its vtable, window, app.
const HOST_PARAMS: usize = 7;
/// Size of gpui's `Div`, which Ruscord keeps on its own stack.
const DIV_SIZE: u64 = 0x88;
/// Where the header keeps how many rows it has.
const HEADER_BUTTONS: u64 = 0x10;
const HEADER_EXTRA: u64 = 0x18;
/// Tag of a key that is a name.
const KEY_NAME: u64 = 2;

fn find(cx: &Ctx, out: &mut Picks) {
    let mut put = |role: &'static str, pick: Pick| {
        out.functions.insert(role, pick);
    };
    let row = only(cx.functions_using(TOP_ITEM)).and_then(|c| if is_row(cx, &c) { Ok(c) } else { Err(Status::Missing) });
    let fill = only(cx.functions_using(SPACER));
    put("lists.dm_row", begin(&row));
    put("lists.dm_update", fill.as_ref().map_err(|s| *s).and_then(|f| update(cx, f)));
    put("lists.dm_ids", both(&row, &fill).and_then(|(row, fill)| ids(cx, row, fill)));

    let place = fill.as_ref().map_err(|s| *s).and_then(|f| place(cx, f));
    put("lists.place", place.map(|p| p.0));
    put("lists.place_kind", place.map(|p| p.1));

    let divs = row.as_ref().map_err(|s| *s).and_then(|r| divs(cx, r).ok_or(Status::Missing));
    put("lists.div", divs.map(|d| d.new));
    put("lists.div_child", divs.map(|d| d.child));
    put("lists.div_into", divs.map(|d| d.into));

    let tree = row.as_ref().map_err(|s| *s).and_then(|r| tree(cx, r));
    put("lists.tree", tree.map(|t| t.0));
    put("lists.tree_host", tree.map(|t| t.1));
}

fn begin(code: &Pick<Code>) -> Pick {
    code.as_ref().map(|c| c.begin).map_err(|s| *s)
}

fn both<'a>(a: &'a Pick<Code>, b: &'a Pick<Code>) -> Pick<(&'a Code, &'a Code)> {
    Ok((a.as_ref().map_err(|s| *s)?, b.as_ref().map_err(|s| *s)?))
}

fn is_row(cx: &Ctx, code: &Code) -> bool {
    code.has_movable_prologue() && counts_header_rows(code) && takes(cx, code, ROW_PARAMS)
}

/// The first row that is a conversation comes after the header's own rows:
/// `buttons + extra + 1`, compared with the row's number, the fourth parameter.
fn counts_header_rows(code: &Code) -> bool {
    let loads = |i: &Instruction, mnemonic, offset, size| {
        i.mnemonic() == mnemonic
            && i.op0_kind() == OpKind::Register
            && i.op1_kind() == OpKind::Memory
            && i.memory_displacement64() == offset
            && i.memory_size().size() == size
    };
    code.ins.windows(5).enumerate().any(|(at, w)| {
        let [buttons, extra, sum, one, compare] = w else { return false };
        // The register still holds the parameter: nothing wrote or called.
        let untouched = last_write(&code.ins[..at], Register::R9).is_none() && code.calls().first().is_some_and(|c| c.index > at);
        let parts = [sum.memory_base(), sum.memory_index()];
        loads(buttons, Mnemonic::Mov, HEADER_BUTTONS, 8)
            && loads(extra, Mnemonic::Movzx, HEADER_EXTRA, 1)
            && buttons.memory_base() == extra.memory_base()
            && sum.mnemonic() == Mnemonic::Lea
            && (sum.memory_displacement64(), sum.memory_index_scale()) == (0, 1)
            && parts.contains(&buttons.op0_register().full_register())
            && parts.contains(&extra.op0_register().full_register())
            && one.mnemonic() == Mnemonic::Inc
            && one.op0_register() == sum.op0_register()
            && compare.mnemonic() == Mnemonic::Cmp
            && [compare.op0_register(), compare.op1_register()] == [Register::R9, sum.op0_register()]
            && untouched
    })
}

/// The only caller of the function that fills the list. Discord reaches it
/// through a vtable, so nothing calls it directly.
fn update(cx: &Ctx, fill: &Code) -> Pick {
    let sites = crate::disasm::call_sites(cx.pe, &[fill.begin]);
    let (code, _) = cx.only_caller(&sites, fill.begin).ok_or(Status::Missing)?;
    let fits = code.has_movable_prologue() && cx.pointers_to(code.begin).len() == 1 && takes(cx, &code, UPDATE_PARAMS);
    if fits { Ok(code.begin) } else { Err(Status::Missing) }
}

/// Both functions ask it, the second one three times: once for how many there
/// are, once for those on screen, once for all.
fn ids(cx: &Ctx, row: &Code, fill: &Code) -> Pick {
    let count = |code: &Code, target| code.calls().iter().filter(|c| c.target == target).count();
    let mut targets: Vec<u32> = fill.calls().iter().map(|c| c.target).collect();
    targets.sort();
    targets.dedup();
    targets.retain(|&t| count(fill, t) == 3 && count(row, t) == 1);
    only(targets.into_iter().filter(|&t| cx.code(t).is_some_and(|c| is_ids(cx, &c))))
}

/// Returns a slice in rax and rdx, and an empty one if there is no list.
fn is_ids(cx: &Ctx, code: &Code) -> bool {
    let empty = code.ins.windows(2).any(|w| {
        w[0].mnemonic() == Mnemonic::Xor && w[0].op0_register() == Register::EDX && w[0].op1_register() == Register::EDX && sets(&w[1..], Register::RAX, 8)
    });
    let next_to_each_other = code.ins.windows(2).any(|w| {
        let word = |i: &Instruction, to| i.mnemonic() == Mnemonic::Mov && i.op0_register() == to && i.op1_kind() == OpKind::Memory;
        word(&w[0], Register::RAX) && word(&w[1], Register::RDX) && w[0].memory_base() == w[1].memory_base() && w[0].memory_displacement64() + 8 == w[1].memory_displacement64()
    });
    // Its first call may be among the bytes kept for the check, but a hook
    // ends before it.
    empty && next_to_each_other && !code.jumps_into(&code.prologue()) && takes(cx, code, 2)
}

/// Asks the workspace what it shows, and right after that for the kind of it.
fn place(cx: &Ctx, fill: &Code) -> Pick<(u32, u32)> {
    let calls = fill.calls();
    let out = |c: &Call| {
        let i = last_write(fill.args(c.index), Register::RCX).filter(|i| i.mnemonic() == Mnemonic::Lea)?;
        Some((i.memory_base(), i.memory_displacement64()))
    };
    let is_dm = |i: &Instruction| lea_target(i).is_some_and(|t| cx.bytes(t, DM.len()) == Some(DM.as_bytes()));
    let asks_kind = |c: &Call| {
        let after = &fill.ins[c.index + 1..];
        let Some(at) = after.iter().take(4).position(|i| i.mnemonic() == Mnemonic::Cmp) else { return false };
        let compares = after[at].op0_register() == Register::RAX && after[at].immediate(1) == DM_KIND;
        compares && after.get(at + 1).is_some_and(|i| i.mnemonic() == Mnemonic::Jne) && after.get(at + 2).is_some_and(is_dm)
    };
    only(calls.windows(2).filter_map(|w| {
        let fits = asks_kind(&w[1]) && out(&w[0]).is_some() && out(&w[0]) == out(&w[1]) && passes(fill.args(w[0].index), 3);
        let fits = fits && takes(cx, &cx.code(w[0].target)?, 3) && takes(cx, &cx.code(w[1].target)?, 1);
        fits.then_some((w[0].target, w[1].target))
    }))
}

#[derive(Clone, Copy)]
struct Divs {
    new: u32,
    child: u32,
    into: u32,
}

/// An empty row is `div, scale, height, into` and an unknown one
/// `div, its height, scale, height, into`, with one shared `into`. A row of
/// the header is `div, id, role, style, child, into`.
fn divs(cx: &Ctx, row: &Code) -> Option<Divs> {
    let calls = row.calls();
    let pairs = calls.windows(8).filter(|w| {
        let t: Vec<u32> = w.iter().map(|c| c.target).collect();
        t[0] == t[3] && t[1] == t[5] && t[2] == t[6] && t[0] != t[1] && t[0] != t[2]
    });
    let empty: Vec<&[Call]> = pairs.collect();
    let [empty] = empty[..] else { return None };
    let (new, into) = (empty[0].target, empty[7].target);

    let at = row.ins.iter().position(|i| lea_target(i).is_some_and(|t| cx.bytes(t, TOP_ITEM.len()) == Some(TOP_ITEM.as_bytes())))?;
    let wrap = cx.code(calls.iter().find(|c| c.index > at)?.target)?;
    let [first, _, _, _, child, _] = wrap.calls()[..] else { return None };
    let copies_div = |rva: u32| {
        let code = cx.code(rva)?;
        // Without anything else to do it jumps to the one that does it.
        let code = code.ins.first().filter(|_| code.ins.len() == 1).and_then(|_| cx.code(code.tail_jump(0)?)).unwrap_or(code);
        code.calls().iter().any(|c| sets(code.args(c.index), Register::R8, DIV_SIZE)).then_some(())
    };
    copies_div(child.target)?;
    copies_div(into)?;
    let fits = first.target == new && takes(cx, &cx.code(child.target)?, 3);
    fits.then_some(Divs { new, child: child.target, into })
}

/// The heading above the list makes a key named `dm-header-more-tree` and
/// hands it over with its page part. That goes through a function which makes
/// the part a tree and calls the host for every such tree.
fn tree(cx: &Ctx, row: &Code) -> Pick<(u32, u32)> {
    let mut users = cx.functions_using(TREE);
    users.retain(|h| row.calls().iter().any(|c| c.target == h.begin));
    let header = only(users)?;
    let calls = header.calls();
    let named = calls.iter().position(|c| cx.passes_str(header.args(c.index), Register::RDX, Register::R8, TREE)).ok_or(Status::Missing)?;
    let show = calls.get(named + 1).ok_or(Status::Missing)?;
    let key_ok = header.args(show.index).iter().filter_map(store).any(|s| (s.offset, s.size, s.value) == (0, 1, Value::Imm(KEY_NAME)));
    let code = cx.code(show.target).ok_or(Status::Missing)?;
    let [.., tree, host] = code.calls()[..] else { return Err(Status::Missing) };
    let host_ok = cx.code(host.target).is_some_and(|c| takes(cx, &c, HOST_PARAMS));
    let tree_ok = cx.code(tree.target).is_some_and(|c| c.calls().len() == 1 && c.ins.len() < 10);
    if key_ok && host_ok && tree_ok { Ok((tree.target, host.target)) } else { Err(Status::Missing) }
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::{DM, SPACER, TOP_ITEM, TREE};
    use crate::report::Status::{Ambiguous, Found, Missing};
    use Op::{Call, Lea};

    const ROLES: [(&str, &str); 10] = [
        ("lists.dm_ids", "ids"),
        ("lists.dm_row", "row"),
        ("lists.dm_update", "update"),
        ("lists.div", "div"),
        ("lists.div_child", "child"),
        ("lists.div_into", "into"),
        ("lists.tree", "tree"),
        ("lists.tree_host", "host"),
        ("lists.place", "place"),
        ("lists.place_kind", "kind"),
    ];

    /// push rbp; sub rsp,0A0h; lea rbp,[rsp+80h]: the stack parameters are at
    /// [rbp+50h], [rbp+58h] and [rbp+60h].
    const FRAME: &[u8] = &[0x55, 0x48, 0x81, 0xEC, 0xA0, 0, 0, 0, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0, 0, 0];
    /// mov rbx,rcx; mov [rbp-10h],rdx; mov r13,r8
    const KEEP: &[u8] = &[0x48, 0x89, 0xCB, 0x48, 0x89, 0x55, 0xF0, 0x4D, 0x89, 0xC5];
    /// mov r12,[rbp+58h]; mov r15,[rbp+60h]
    const LAST_TWO: &[u8] = &[0x4C, 0x8B, 0x65, 0x58, 0x4C, 0x8B, 0x7D, 0x60];
    /// mov rax,rbx; add rsp,0A0h; pop rbp; ret
    const LEAVE: &[u8] = &[0x48, 0x89, 0xD8, 0x48, 0x81, 0xC4, 0xA0, 0, 0, 0, 0x5D, 0xC3];
    /// mov rax,[rbp+50h]; mov rsi,[rax+10h]; movzx edi,byte [rax+18h]
    const HEADER: &[u8] = &[0x48, 0x8B, 0x45, 0x50, 0x48, 0x8B, 0x70, 0x10, 0x0F, 0xB6, 0x78, 0x18];
    /// lea r14,[rsi+rdi]; inc r14; cmp r9,r14
    const FIRST_ROW: &[u8] = &[0x4C, 0x8D, 0x34, 0x3E, 0x49, 0xFF, 0xC6, 0x4D, 0x39, 0xF1];
    const ENTER: &[u8] = &[0x48, 0x83, 0xEC, 0x28]; // sub rsp,28h
    const EXIT: &[u8] = &[0x48, 0x83, 0xC4, 0x28, 0xC3]; // add rsp,28h; ret
    /// mov rax,[rcx+18h]; mov rdx,[rcx+20h]
    const SLICE: &[u8] = &[0x48, 0x8B, 0x41, 0x18, 0x48, 0x8B, 0x51, 0x20];
    const EMPTY: &[u8] = &[0x31, 0xD2, 0xB8, 8, 0, 0, 0]; // xor edx,edx; mov eax,8
    const OUT: &[u8] = &[0x48, 0x8D, 0x4C, 0x24, 0x20]; // lea rcx,[rsp+20h]
    const ASK: &[u8] = &[0x48, 0x89, 0xF2, 0x49, 0x89, 0xF8]; // mov rdx,rsi; mov r8,rdi
    const IS_DM: &[u8] = &[0x48, 0x83, 0xF8, 7, 0x75, 7]; // cmp rax,7; jne over the lea
    const KEY: &[u8] = &[0x41, 0xC6, 0x00, 2]; // mov byte [r8],2

    fn calls(names: &[&'static str]) -> Vec<Op> {
        let mut ops = vec![b(ENTER)];
        ops.extend(names.iter().map(|n| Call(n)));
        ops.push(b(EXIT));
        ops
    }

    fn image() -> Image {
        let mut i = Image::default();
        let (top, spacer, tree, dm) = (i.string(TOP_ITEM), i.string(SPACER), i.string(TREE), i.string(DM));
        for name in ["div", "px", "height", "own_height", "id", "role", "style", "into_id", "smol", "handler", "other"] {
            i.func(name, vec![b(&[0xC3])]);
        }
        // mov rax,[rdx]; mov [rcx],rax; mov rax,r8; ret
        i.func("memcpy", vec![b(&[0x48, 0x8B, 0x02, 0x48, 0x89, 0x01, 0x4C, 0x89, 0xC0, 0xC3])]);
        let size = with32(&[0x41, 0xB8], 0x88, &[]); // mov r8d,88h
        i.func("into_div", vec![b(ENTER), size.clone(), Call("memcpy"), b(EXIT)]);
        i.leaf("into", vec![Op::Jmp("into_div")]);
        i.func("child", vec![b(ENTER), b(&[0x49, 0x8B, 0x00]), size, Call("memcpy"), b(EXIT)]); // mov rax,[r8]
        i.func("wrap", calls(&["div", "id", "role", "style", "child", "into_id"]));
        // mov rax,[rdx+28h]; test rcx,rcx; je to the empty slice. Nothing
        // may jump into the first 32 bytes.
        i.func("ids", vec![b(ENTER), b(&[0x90; 24]), b(&[0x48, 0x8B, 0x42, 0x28, 0x48, 0x85, 0xC9, 0x74, 10]), b(SLICE), b(&[0xEB, 7]), b(EMPTY), b(EXIT)]);
        // mov rax,[rcx]; mov rax,[rdx]; mov rax,[r8]; ret
        i.func("place", vec![b(&[0x48, 0x8B, 0x01, 0x48, 0x8B, 0x02, 0x49, 0x8B, 0x00, 0xC3])]);
        i.func("kind", vec![b(&[0x48, 0x8B, 0x01, 0xC3])]);
        let mut fill = vec![b(ENTER), Call("ids"), Call("ids"), Lea(Reg::Rcx, spacer), Call("other"), Call("ids")];
        fill.extend([b(OUT), b(ASK), Call("place"), b(OUT), Call("kind"), b(IS_DM), Lea(Reg::Rax, dm), b(EXIT)]);
        i.func("fill", fill);
        // mov rax,[rbp+50h]; mov r14,r9
        i.func("update", vec![b(FRAME), b(KEEP), b(&[0x48, 0x8B, 0x45, 0x50, 0x4D, 0x89, 0xCE]), b(LAST_TWO), Call("fill"), b(LEAVE)]);
        i.vtable(&[(0x10, "update")]);
        i.func("tree", vec![b(ENTER), Call("other"), b(EXIT)]);
        i.func("host", vec![b(FRAME), b(KEEP), b(&[0x48, 0x8B, 0x45, 0x50, 0x4D, 0x89, 0xCE]), b(LAST_TWO), b(LEAVE)]);
        i.func("show", calls(&["handler", "tree", "host"]));
        let name_len = with32(&[0x41, 0xB8], TREE.len() as u32, &[]); // mov r8d,13h
        i.func("header", vec![b(ENTER), Lea(Reg::Rdx, tree), name_len, Call("smol"), b(KEY), Call("show"), b(EXIT)]);
        let mut row = vec![b(FRAME), b(KEEP), b(HEADER), b(FIRST_ROW), b(LAST_TWO)];
        row.extend(["ids", "header", "div", "px", "height", "div", "own_height", "px", "height", "into"].map(Call));
        row.extend([Lea(Reg::Rax, top), Call("wrap"), b(LEAVE)]);
        i.func("row", row);
        i
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    /// Only the roles whose name starts with one of `missing` are gone.
    fn assert_missing(what: &str, missing: &[&str], change: impl Fn(&mut Image)) {
        let r = run(change);
        for (role, _) in ROLES {
            let gone = missing.iter().any(|m| role.starts_with(m));
            assert_eq!(r.status(role), if gone { Missing } else { Found }, "{what}: {role}");
        }
    }

    const DIVS: &str = "lists.div";
    const TREES: &str = "lists.tree";
    const IDS: &str = "lists.dm_ids";
    const UPDATE: &str = "lists.dm_update";
    /// What cannot be found without the row builder.
    const ROW: &[&str] = &["lists.dm_row", IDS, DIVS, TREES];

    #[test]
    fn finds_all() {
        let r = run(|_| {});
        for (role, name) in ROLES {
            r.assert_at(role, name);
        }
    }

    #[test]
    fn row_builder_counts_the_headers_rows() {
        assert_missing("another offset", ROW, |i| {
            i.replace("row", b(HEADER), b(&[0x48, 0x8B, 0x45, 0x50, 0x48, 0x8B, 0x70, 0x08, 0x0F, 0xB6, 0x78, 0x18]))
        });
        assert_missing("no extra row", ROW, |i| i.replace("row", b(FIRST_ROW), b(&[0x4C, 0x8D, 0x34, 0x3E, 0x4D, 0x39, 0xF1])));
        assert_missing("not the row's number", ROW, |i| {
            // mov r9,rax first
            i.replace("row", b(FIRST_ROW), b(&[0x49, 0x89, 0xC1, 0x4C, 0x8D, 0x34, 0x3E, 0x49, 0xFF, 0xC6, 0x4D, 0x39, 0xF1]))
        });
        assert_missing("six parameters", ROW, |i| i.replace("row", b(LAST_TWO), b(&[0x4C, 0x8B, 0x65, 0x58])));
    }

    #[test]
    fn two_row_builders_are_ambiguous() {
        let r = run(|i| {
            let row = i.ops("row").clone();
            i.func("row2", row);
        });
        assert_eq!(r.status("lists.dm_row"), Ambiguous);
        assert_eq!(r.status(DIVS), Ambiguous);
    }

    #[test]
    fn update_is_the_only_caller_and_in_one_vtable() {
        assert_missing("another caller", &[UPDATE], |i| i.func("second", calls(&["fill"])));
        assert_missing("in no vtable", &[UPDATE], |i| i.retarget_pointers("update", "other"));
        assert_missing("in two", &[UPDATE], |i| {
            i.vtable(&[(0, "update")]);
        });
        assert_missing("six parameters", &[UPDATE], |i| i.replace("update", b(LAST_TWO), b(&[0x4C, 0x8B, 0x65, 0x58])));
    }

    #[test]
    fn ids_are_a_slice_both_ask_for() {
        assert_missing("asked twice", &[IDS], |i| i.retarget("fill", 0, "other"));
        assert_missing("not by the row", &[IDS], |i| i.retarget("row", 0, "other"));
        assert_missing("another empty slice", &[IDS], |i| i.replace("ids", b(EMPTY), b(&[0x31, 0xD2, 0xB8, 4, 0, 0, 0])));
        assert_missing("no length", &[IDS], |i| i.replace("ids", b(SLICE), b(&[0x48, 0x8B, 0x41, 0x18, 0x48, 0x8B, 0x51, 0x28])));
    }

    #[test]
    fn the_place_is_asked_for_its_kind() {
        const PLACE: &[&str] = &["lists.place"];
        assert_missing("another kind", PLACE, |i| i.replace("fill", b(IS_DM), b(&[0x48, 0x83, 0xF8, 6, 0x75, 7])));
        assert_missing("no answer in the first parameter", PLACE, |i| i.retarget("fill", 4, "other"));
        assert_missing("no workspace", PLACE, |i| i.replace("fill", b(ASK), b(&[0x90; 6])));
    }

    #[test]
    fn divs_have_the_size_ruscord_keeps_free() {
        let smaller = || with32(&[0x41, 0xB8], 0x80, &[]);
        let size = || with32(&[0x41, 0xB8], 0x88, &[]);
        assert_missing("child", &[DIVS], |i| i.replace("child", size(), smaller()));
        assert_missing("into", &[DIVS], |i| i.replace("into_div", size(), smaller()));
        assert_missing("another start", &[DIVS], |i| i.retarget("wrap", 0, "other"));
        assert_missing("another order", &[DIVS], |i| i.retarget("row", 4, "other"));
    }

    #[test]
    fn tree_host_is_used_with_a_named_key() {
        assert_missing("another key", &[TREES], |i| i.replace("header", b(KEY), b(&[0x41, 0xC6, 0x00, 1])));
        assert_missing("not in the list", &[TREES], |i| i.retarget("row", 1, "other"));
        assert_missing("six parameters", &[TREES], |i| i.replace("host", b(LAST_TWO), b(&[0x4C, 0x8B, 0x65, 0x58])));
        assert_missing("more than a tree", &[TREES], |i| i.func("tree", calls(&["other", "other"])));
    }
}
