//! The small preview of a stream, for BiggerStreamPreview: what makes a picture
//! of its address (`preview.picture`), and what shows a list of pictures in
//! the large view (`preview.open_list`, with `preview.alloc` for the list).

use iced_x86::{ConditionCode, Instruction, Mnemonic, OpKind, Register};

use super::super::code::{copies, last_write, sets, store, Call, Code, Value};
use super::super::signature::takes;
use super::super::{only, Ctx, Pick, Picks};
use super::{Area, Find};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

/// A preview may also be written out in the address itself.
const INLINE: &str = "data:image/jpeg;";
/// The name Discord itself opens a list of pictures with.
const LIST: &str = "GameProfileMedia";

pub(super) const AREA: Area = Area {
    roles: &["preview.picture", "preview.alloc", "preview.open_list"],
    strings: &[INLINE, LIST],
    icons: &[],
    find: Find::Now(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[("preview.picture", 0x4B10680), ("preview.alloc", 0x69901C0), ("preview.open_list", 0xA0DF700)],
    leaves: &[],
    constants: &[],
    hooked: &["preview.picture"],
};

/// Size of a picture in the list, and where it has its optional texts.
const PICTURE: i64 = 0x80;
const OPTIONAL: [u64; 2] = [0x40, 0x58];

fn find(cx: &Ctx, out: &mut Picks) {
    let picture = only(cx.functions_using(INLINE)).and_then(|c| if makes_picture(cx, &c) { Ok(c) } else { Err(Status::Missing) });
    let alloc = picture.as_ref().map_err(|s| *s).and_then(|c| alloc(cx, c));
    out.functions.insert("preview.picture", picture.map(|c| c.begin));
    out.functions.insert("preview.alloc", alloc);
    out.functions.insert("preview.open_list", open_list(cx));
}

/// Takes a key and its length, the address, which may be none, and the app.
fn makes_picture(cx: &Ctx, code: &Code) -> bool {
    reads_address(code).is_some() && takes(cx, code, 4) && code.has_movable_prologue()
}

/// It keeps the address on its stack at first. Then it reads all three words of
/// the `Option<String>`, and compares the first one.
fn reads_address(code: &Code) -> Option<()> {
    let start = code.ins.iter().take_while(|i| !i.is_call_near());
    let kept = only(start.filter_map(store).filter(|s| s.on_stack() && s.value == Value::Reg(Register::R8))).ok()?;
    let load = |i: &Instruction, base: Register, at: i64| {
        let loads = i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.op1_kind() == OpKind::Memory;
        (loads && i.memory_base() == base && i.memory_displacement64() as i64 == at && i.memory_size().size() == 8).then(|| i.op0_register())
    };
    let back = code.ins.iter().position(|i| load(i, kept.base, kept.offset).is_some())?;
    let address = code.ins[back].op0_register();
    let words = &code.ins[back + 1..code.ins.len().min(back + 6)];
    let capacity = load(words.first()?, address, 0)?;
    let compared = words.iter().any(|i| i.mnemonic() == Mnemonic::Cmp && i.op0_kind() == OpKind::Register && i.op0_register() == capacity && is_none(i));
    let rest = [8, 16].iter().all(|&at| words.iter().any(|i| load(i, address, at).is_some()));
    (compared && rest).then_some(())
}

/// Whether it is compared with -1, which marks an `Option<String>` without one.
fn is_none(i: &Instruction) -> bool {
    i.try_immediate(1).ok() == Some(u64::MAX)
}

/// It copies the key into new memory: from a function for "this many of this
/// size, aligned like this, zeroed or not", which asks the real one.
fn alloc(cx: &Ctx, picture: &Code) -> Pick {
    let bytes = picture.calls().into_iter().filter(|c| {
        let args = picture.args(c.index);
        let not_zeroed = last_write(args, Register::R8).is_some_and(|i| i.mnemonic() == Mnemonic::Xor && i.op0_register() == i.op1_register());
        not_zeroed && sets(args, Register::R9, 1)
    });
    let ask = only(bytes.map(|c| c.target)).and_then(|at| cx.code(at).ok_or(Status::Missing))?;
    let kept = |from| only(ask.ins.iter().filter(|i| i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.op1_kind() == OpKind::Register && i.op1_register() == from).map(|i| i.op0_register()));
    let (align, zeroed) = (kept(Register::R9)?, kept(Register::R8D)?);
    // test zeroed; je to the call of the one that leaves it as it is
    let plain = ask.ins.windows(2).enumerate().filter_map(|(n, w)| {
        let asks = w[0].mnemonic() == Mnemonic::Test && w[0].op0_register() == w[0].op1_register() && w[0].op0_register().full_register() == zeroed.full_register();
        let goes = w[1].is_jcc_short_or_near() && w[1].condition_code() == ConditionCode::e;
        let sized = copies(&ask.ins[..n], Register::RDX, align);
        let call = ask.ins.get(ask.index_of(w[1].near_branch64().try_into().ok()?)?)?;
        (asks && goes && sized && call.is_call_near()).then(|| call.near_branch64() as u32)
    });
    let alloc = only(plain)?;
    if takes(cx, &cx.code(alloc).ok_or(Status::Missing)?, 2) { Ok(alloc) } else { Err(Status::Missing) }
}

/// Everyone who shows a game's pictures hands them to the same function.
fn open_list(cx: &Ctx) -> Pick {
    let named = |code: &Code| -> Vec<u32> {
        let names = |c: &Call| cx.passes_str(code.args(c.index), Register::R8, Register::R9, LIST);
        code.calls().iter().filter(|c| names(c)).map(|c| c.target).collect()
    };
    let mut open: Vec<u32> = cx.functions_using(LIST).iter().flat_map(named).collect();
    open.sort_unstable();
    open.dedup();
    let open = only(open).and_then(|open| cx.code(open).ok_or(Status::Missing))?;
    // Without a large view it frees the list, which shows what is in it.
    let drops = open.calls().last().is_some_and(|c| drops_pictures(cx, c.target).is_some());
    if drops && takes(cx, &open, 6) { Ok(open.begin) } else { Err(Status::Missing) }
}

fn drops_pictures(cx: &Ctx, list: u32) -> Option<()> {
    let each = cx.code(cx.code(list)?.calls().first()?.target)?;
    let next = |i: &Instruction| match (i.mnemonic(), i.try_immediate(1)) {
        (Mnemonic::Sub, Ok(by)) => by as i64 == -PICTURE,
        (Mnemonic::Add, Ok(by)) => by as i64 == PICTURE,
        _ => false,
    };
    let picture = cx.code(only(each.calls()).ok()?.target)?;
    let checks: Vec<u64> = picture.ins.iter().filter(|i| i.mnemonic() == Mnemonic::Cmp && i.op0_kind() == OpKind::Memory && is_none(i)).map(|i| i.memory_displacement64()).collect();
    (each.ins.iter().any(next) && checks == OPTIONAL).then_some(())
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, Image, Op, Reg, Run};
    use super::*;
    use crate::report::Status::{Ambiguous, Missing};
    use Op::{Call, Lea};

    const RET: &[u8] = &[0xC3];
    const ENTER: &[u8] = &[0x48, 0x81, 0xEC, 0xA8, 0, 0, 0]; // sub rsp,0A8h
    const LEAVE: &[u8] = &[0x48, 0x81, 0xC4, 0xA8, 0, 0, 0, 0xC3];
    const KEEP: &[u8] = &[0x4C, 0x89, 0x44, 0x24, 0x40]; // mov [rsp+40h],r8
    /// mov rax,[rsp+40h]; mov r10,[rax]; cmp r10,-1; mov r11,[rax+8]; mov rdx,[rax+10h]
    const ADDRESS: &[u8] = &[0x48, 0x8B, 0x44, 0x24, 0x40, 0x4C, 0x8B, 0x10, 0x49, 0x83, 0xFA, 0xFF, 0x4C, 0x8B, 0x58, 0x08, 0x48, 0x8B, 0x50, 0x10];
    const NOT_ZEROED: &[u8] = &[0x41, 0xB9, 1, 0, 0, 0, 0x45, 0x31, 0xC0]; // mov r9d,1; xor r8d,r8d
    /// test bpl,bpl; je over the next call and jump
    const WHICH: &[u8] = &[0x40, 0x84, 0xED, 0x74, 0x07];
    const STRIDE: &[u8] = &[0x48, 0x83, 0xE9, 0x80]; // sub rcx,-80h
    /// cmp qword [rcx+40h],-1; cmp qword [rcx+58h],-1
    const TEXTS: &[u8] = &[0x48, 0x83, 0x79, 0x40, 0xFF, 0x48, 0x83, 0x79, 0x58, 0xFF];

    fn image() -> Image {
        let mut i = Image::default();
        let (inline, list) = (i.string(INLINE), i.string(LIST));
        for name in ["other", "table", "show"] {
            i.func(name, vec![b(RET)]);
        }
        i.func(
            "picture",
            vec![
                b(ENTER),
                b(&[0x48, 0x8B, 0x01, 0x48, 0x01, 0xD0, 0x49, 0x8B, 0x01]), // mov rax,[rcx]; add rax,rdx; mov rax,[r9]
                b(KEEP),
                b(&[0x90; 20]),
                Call("other"),
                b(ADDRESS),
                Lea(Reg::R8, inline),
                Call("other"),
                b(NOT_ZEROED),
                Call("ask"),
                b(LEAVE),
            ],
        );
        i.func(
            "ask",
            vec![
                b(&[0x57, 0x55, 0x48, 0x83, 0xEC, 0x28]),                         // push rdi; push rbp; sub rsp,28h
                b(&[0x4C, 0x89, 0xCF, 0x44, 0x89, 0xC5, 0x48, 0x89, 0xD1, 0x48, 0x89, 0xFA]), // mov rdi,r9; mov ebp,r8d; mov rcx,rdx; mov rdx,rdi
                b(WHICH),
                Call("alloc_zeroed"),
                b(&[0xEB, 0x05]),
                Call("alloc"),
                b(&[0x48, 0x83, 0xC4, 0x28, 0x5D, 0x5F, 0xC3]),
            ],
        );
        for name in ["alloc", "alloc_zeroed"] {
            i.func(name, vec![b(&[0x48, 0x89, 0xC8, 0x48, 0x01, 0xD0]), b(RET)]); // mov rax,rcx; add rax,rdx
        }
        for name in ["game", "game_store"] {
            i.func(name, vec![Lea(Reg::R8, list), b(&[0x41, 0xB9, 0x10, 0, 0, 0]), Call("open_list"), b(RET)]);
        }
        i.func(
            "open_list",
            vec![
                b(ENTER),
                // mov rax,[rcx]; add rax,rdx; add rax,r8; add rax,r9; mov r10,[rsp+0D0h]; mov r11,[rsp+0D8h]
                b(&[0x48, 0x8B, 0x01, 0x48, 0x01, 0xD0, 0x4C, 0x01, 0xC0, 0x4C, 0x01, 0xC8]),
                b(&[0x4C, 0x8B, 0x94, 0x24, 0xD0, 0, 0, 0, 0x4C, 0x8B, 0x9C, 0x24, 0xD8, 0, 0, 0]),
                Call("table"),
                Call("drop_list"),
                b(LEAVE),
            ],
        );
        i.func("drop_list", vec![Call("drop_each"), b(RET)]);
        i.func("drop_each", vec![Call("drop_one"), b(STRIDE), b(RET)]);
        i.func("drop_one", vec![b(TEXTS), b(RET)]);
        i
    }

    fn changed(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    #[track_caller]
    fn assert_missing(role: &str, what: &str, change: impl Fn(&mut Image)) {
        assert_eq!(changed(change).status(role), Missing, "{what}");
    }

    #[test]
    fn finds_all_three() {
        let r = image().locate();
        r.assert_at("preview.picture", "picture");
        r.assert_at("preview.alloc", "alloc");
        r.assert_at("preview.open_list", "open_list");
    }

    #[test]
    fn a_changed_address_is_missing() {
        let with = |at: usize, byte| [&ADDRESS[..at], &[byte], &ADDRESS[at + 1..]].concat();
        assert_missing("preview.picture", "another none", |i| i.replace("picture", b(ADDRESS), b(&with(11, 0))));
        assert_missing("preview.picture", "its text elsewhere", |i| i.replace("picture", b(ADDRESS), b(&with(15, 0x20))));
        let two = changed(|i| {
            let same = i.ops("picture").clone();
            i.func("picture2", same);
        });
        assert_eq!(two.status("preview.picture"), Ambiguous);
    }

    #[test]
    fn the_memory_must_come_from_the_known_way() {
        assert_missing("preview.alloc", "zeroed", |i| i.replace("picture", b(NOT_ZEROED), b(&[0x41, 0xB9, 1, 0, 0, 0, 0x45, 0x31, 0xC9])));
        assert_missing("preview.alloc", "the other way round", |i| i.replace("ask", b(WHICH), b(&[0x40, 0x84, 0xED, 0x75, 0x07])));
        assert_missing("preview.alloc", "other parameters", |i| i.func("alloc", vec![b(&[0x48, 0x89, 0xC8]), b(RET)]));
    }

    #[test]
    fn a_changed_list_is_missing() {
        assert_missing("preview.open_list", "another size", |i| i.replace("drop_each", b(STRIDE), b(&[0x48, 0x83, 0xE9, 0x90])));
        assert_missing("preview.open_list", "other texts", |i| i.replace("drop_one", b(TEXTS), b(&[0x48, 0x83, 0x79, 0x40, 0xFF, 0x48, 0x83, 0x79, 0x60, 0xFF])));
        assert_missing("preview.open_list", "another name", |i| ["game", "game_store"].iter().for_each(|f| i.replace(f, b(&[0x41, 0xB9, 0x10, 0, 0, 0]), b(&[0x41, 0xB9, 0x11, 0, 0, 0]))));
        assert_eq!(changed(|i| i.replace("game", Call("open_list"), Call("show"))).status("preview.open_list"), Ambiguous);
    }
}
