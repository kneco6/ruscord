//! The list of servers at the left, for ReadAllNotificationsButton: the
//! function that draws one row of it, how it tells rows apart, and the theme.

use std::collections::BTreeSet;

use iced_x86::{FlowControl, Mnemonic, OpKind, Register};

use super::super::code::{last_write, lea_target, Code};
use super::super::signature::{passes, Flow};
use super::super::{only, Ctx, Pick, Picks};
use super::{theme_color, Area, Find, Finish};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

/// The round Discord button, and a row of another kind.
const HOME: &str = "rail-home";
const OTHER: &str = "rail-favorites";
const COLOR: &str = "interactive-icon-default";
/// Out, the list, the row's number, three about its looks, the window, the
/// list's context.
const PARAMS: usize = 8;
/// Bytes of a row's description; its kind comes first.
const ROW_SHIFT: u64 = 4;
/// Where the theme is in what Discord's getter for it gives.
const THEME: u64 = 0x10;
/// More kinds than there are.
const MAX_KINDS: u32 = 0x40;

pub(super) const AREA: Area = Area {
    roles: &["rail.row", "rail.theme"],
    strings: &[HOME, OTHER, COLOR],
    icons: &[],
    find: Find::Callers(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[("rail.row", 0x2696E8B), ("rail.theme", 0xB6D8F80)],
    leaves: &[],
    constants: &[("rail.home", 0), ("rail.rows", 0x380), ("theme.interactive_icon_default", 0x6A0)],
    hooked: &["rail.row"],
};

struct Rail {
    row: u32,
    theme: u32,
    /// Where the list has its rows; their number comes next.
    rows: u32,
    home: u32,
}

struct Found(Pick<Rail>);

fn find(cx: &Ctx) -> Box<dyn Finish> {
    Box::new(Found(super::only_using(cx, &[HOME, OTHER]).and_then(|code| rail(cx, &code).ok_or(Status::Missing))))
}

impl Finish for Found {
    fn callers_of(&self) -> Vec<u32> {
        self.0.iter().map(|r| r.row).collect()
    }

    /// Its own code is too branched to count its parameters, so a caller must show them.
    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        let shown = |r: &Rail| {
            cx.real_sites(sites, r.row).into_iter().any(|at| {
                let Some(code) = cx.pdata.containing(at).and_then(|f| cx.code(f.begin)) else { return false };
                code.index_of(at).is_some_and(|index| passes(code.args(index), PARAMS))
            })
        };
        let found = self.0.and_then(|r| if shown(&r) { Ok(r) } else { Err(Status::Missing) });
        out.functions.insert("rail.row", found.as_ref().map(|r| r.row).map_err(|s| *s));
        out.functions.insert("rail.theme", found.as_ref().map(|r| r.theme).map_err(|s| *s));
        if let Ok(rail) = found {
            out.constants.extend([("rail.rows".to_string(), rail.rows), ("rail.home".to_string(), rail.home)]);
        }
        let color = theme_color(cx, out, COLOR);
        out.constants.extend(color.map(|c| ("theme.interactive_icon_default".to_string(), c)));
    }
}

fn rail(cx: &Ctx, code: &Code) -> Option<Rail> {
    if !code.has_movable_prologue() {
        return None;
    }
    Some(Rail { row: code.begin, theme: theme(cx, code)?, rows: rows(code)?, home: home(cx, code)? })
}

/// N in `cmp r8,[rdx+N+8]; ..; mov rows,[rdx+N]; mov at,r8; shl at,4; mov kind,[rows+at]`,
/// all before the first call.
fn rows(code: &Code) -> Option<u32> {
    let ins = &code.ins[..code.calls().first()?.index];
    let list = |mnemonic, reg| {
        ins.iter().position(|i| {
            i.mnemonic() == mnemonic && i.op0_register() == reg && i.op1_kind() == OpKind::Memory && i.memory_base() == Register::RDX
        })
    };
    let compare = list(Mnemonic::Cmp, Register::R8)?;
    let kind = ins.iter().position(|i| {
        i.mnemonic() == Mnemonic::Mov && i.memory_size().size() == 4 && i.memory_index() != Register::None && i.memory_displacement64() == 0
    })?;
    let read = ins[kind];
    let base = last_write(&ins[..kind], read.memory_base())?;
    let scaled = last_write(&ins[..kind], read.memory_index())?;
    let number = ins[..kind].iter().any(|i| {
        i.mnemonic() == Mnemonic::Mov && i.op0_register() == read.memory_index() && i.op1_kind() == OpKind::Register && i.op1_register() == Register::R8
    });
    let fits = number
        && compare < kind
        && scaled.mnemonic() == Mnemonic::Shl
        && scaled.try_immediate(1).ok() == Some(ROW_SHIFT)
        && (base.mnemonic(), base.op1_kind(), base.memory_base()) == (Mnemonic::Mov, OpKind::Memory, Register::RDX)
        && ins[compare].memory_displacement64() == base.memory_displacement64() + 8
        && last_write(&ins[..kind], Register::RDX).is_none_or(|w| w.ip() > base.ip());
    fits.then(|| base.memory_displacement64().try_into().ok())?
}

/// What it calls first, with the app, and copies the theme's two words from.
fn theme(cx: &Ctx, code: &Code) -> Option<u32> {
    let first = *code.calls().first()?;
    let app = last_write(code.args(first.index), Register::RCX)?;
    let after: Vec<_> = code.ins[first.index + 1..].iter().filter(|i| i.mnemonic() != Mnemonic::Nop).take(2).collect();
    let copies = [THEME, THEME + 8].iter().zip(&after).all(|(&at, i)| {
        i.mnemonic() == Mnemonic::Mov && (i.memory_base(), i.memory_displacement64(), i.memory_size().size()) == (Register::RAX, at, 8)
    });
    let fits = app.op1_kind() == OpKind::Memory && app.memory_displacement64() == 0 && after.len() == 2 && copies;
    let getter = cx.code(first.target)?;
    let flow = Flow::of(&getter).or_else(|| Flow::of_jump_table(cx, &getter))?;
    (fits && flow.takes(cx, 1)).then_some(first.target)
}

/// The only kind of row whose code comes to the text of the Discord button.
fn home(cx: &Ctx, code: &Code) -> Option<u32> {
    let jump = code.ins.iter().position(|i| i.flow_control() == FlowControl::IndirectBranch)?;
    let [lea, load, add, go] = code.ins.get(jump.checked_sub(3)?..=jump)? else { return None };
    let table = lea_target(lea)?;
    let (at, to) = (lea.op0_register(), go.op0_register());
    let fits = (load.mnemonic(), load.op0_register(), load.memory_base(), load.memory_index_scale()) == (Mnemonic::Movsxd, to, at, 4)
        && (add.mnemonic(), add.op0_register(), add.op1_register()) == (Mnemonic::Add, to, at);
    if !fits {
        return None;
    }
    let kinds = (0..MAX_KINDS).map_while(|kind| {
        let entry = i32::from_le_bytes(cx.bytes(table.checked_add(kind * 4)?, 4)?.try_into().ok()?);
        Some((kind, code.index_of(table.checked_add_signed(entry)?)?))
    });
    only(kinds.filter(|&(_, start)| comes_to(cx, code, start, HOME)).map(|(kind, _)| kind)).ok()
}

/// Whether a path from the instruction `start` uses `text`. Paths end at
/// another jump table.
fn comes_to(cx: &Ctx, code: &Code, start: usize, text: &str) -> bool {
    let texts = cx.refs.strings(text);
    let (mut seen, mut open) = (BTreeSet::new(), vec![start]);
    while let Some(at) = open.pop() {
        if at >= code.ins.len() || !seen.insert(at) {
            continue;
        }
        let i = &code.ins[at];
        if lea_target(i).is_some_and(|t| texts.contains(&t)) {
            return true;
        }
        let flow = i.flow_control();
        if matches!(flow, FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch) {
            open.extend(u32::try_from(i.near_branch64()).ok().and_then(|to| code.index_of(to)));
        }
        if matches!(flow, FlowControl::Next | FlowControl::Call | FlowControl::IndirectCall | FlowControl::ConditionalBranch) {
            open.push(at + 1);
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, size, Image, Op, Reg, Run};
    use super::*;
    use crate::report::Status::Missing;
    use Op::{Call, Lea};

    /// sub rsp,28h; mov ebx,r9d; mov rdi,rcx; and room.
    const ENTER: &[u8] = &[
        0x48, 0x83, 0xEC, 0x28, 0x44, 0x89, 0xCB, 0x48, 0x89, 0xCF, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
        0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
    ];
    /// Sets rcx, rdx, r8 and r9.
    const FOUR: &[u8] = &[0x48, 0x89, 0xD9, 0x48, 0x89, 0xF2, 0x4D, 0x89, 0xE0, 0x45, 0x31, 0xC9];
    /// mov [rsp+20h..],rax
    const STACK: &[u8] = &[0x48, 0x89, 0x44, 0x24, 0x20, 0x48, 0x89, 0x44, 0x24, 0x28, 0x48, 0x89, 0x44, 0x24, 0x30, 0x48, 0x89, 0x44, 0x24, 0x38];
    /// cmp r8,[rdx+88h]
    const COMPARE: &[u8] = &[0x4C, 0x3B, 0x82, 0x88, 0, 0, 0];
    /// mov rax,[rdx+80h]; mov rcx,r8; shl rcx,4; mov esi,[rax+rcx]
    const KIND: &[u8] = &[0x48, 0x8B, 0x82, 0x80, 0, 0, 0, 0x4C, 0x89, 0xC1, 0x48, 0xC1, 0xE1, 4, 0x8B, 0x34, 0x08];
    /// mov rcx,[r10]
    const APP: &[u8] = &[0x49, 0x8B, 0x0A];
    /// nop; mov rcx,[rax+10h]; mov rdx,[rax+18h]; mov eax,esi
    const COPY: &[u8] = &[0x90, 0x48, 0x8B, 0x48, 0x10, 0x48, 0x8B, 0x50, 0x18, 0x89, 0xF0];
    /// movsxd rax,[rcx+rax*4]; add rax,rcx; jmp rax
    const GO: &[u8] = &[0x48, 0x63, 0x04, 0x81, 0x48, 0x01, 0xC8, 0xFF, 0xE0];
    /// add rsp,28h; ret
    const LEAVE: &[u8] = &[0x48, 0x83, 0xC4, 0x28, 0xC3];

    /// Kind 0 jumps on to the home button's code; 1 and 2 are others.
    fn image() -> Image {
        let mut i = Image::default();
        let [home, other] = [HOME, OTHER].map(|s| i.string(s));
        i.str_table(16, &["a", COLOR, "b", super::super::TEXT_STRONG].map(String::from));
        let start = vec![b(ENTER), b(COMPARE), b(KIND), b(APP), Call("theme"), b(COPY)];
        let at = size(&start) + 7 + GO.len() as u32;
        // jne +5: around the other one's end, or into it.
        let first = [b(&[0x75, 1]), b(&[0x90]), b(&[0xEB, 17])];
        let second = [Lea(Reg::R8, other), b(LEAVE), b(LEAVE)];
        assert_eq!((size(&first), size(&second)), (5, 17));
        let table = i.jump_table(&[("row", at), ("row", at + 5), ("row", at + 17)]);
        let mut row = start;
        row.extend([Lea(Reg::Rcx, table), b(GO)]);
        row.extend(first);
        row.extend(second);
        row.extend([Lea(Reg::R8, home), b(LEAVE)]);
        i.func("row", row);
        i.func("caller", vec![b(FOUR), b(STACK), Call("row"), b(&[0xC3])]);
        i.func("theme", vec![b(&[0x48, 0x8B, 0x01, 0xC3])]);
        i.func("more", vec![b(&[0x48, 0x8B, 0x01, 0x48, 0x8B, 0x02, 0xC3])]);
        i
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    #[test]
    fn finds_the_row_and_what_tells_rows_apart() {
        let r = run(|_| ());
        r.assert_at("rail.row", "row");
        r.assert_at("rail.theme", "theme");
        assert_eq!(r.located.constants.get("rail.home"), Some(&0));
        assert_eq!(r.located.constants.get("rail.rows"), Some(&0x80));
    }

    #[test]
    fn code_that_looks_different_is_not_used() {
        type Change = (&'static str, fn(&mut Image));
        let changes: [Change; 7] = [
            ("no home button", |i| i.ops("row").retain(|op| !matches!(op, Lea(Reg::R8, _)))),
            ("a count elsewhere", |i| i.replace("row", b(COMPARE), b(&[0x4C, 0x3B, 0x82, 0x90, 0, 0, 0]))),
            ("rows of another size", |i| i.replace("row", b(KIND), b(&[&KIND[..13], &[3], &KIND[14..]].concat()))),
            ("another number", |i| i.replace("row", b(KIND), b(&[&KIND[..7], &[0x4C, 0x89, 0xC9], &KIND[10..]].concat()))),
            ("the theme elsewhere", |i| i.replace("row", b(COPY), b(&[&COPY[..4], &[0x20], &COPY[5..]].concat()))),
            ("a theme of something else", |i| i.retarget("row", 0, "more")),
            ("a parameter less", |i| i.replace("caller", b(STACK), b(&STACK[..15]))),
        ];
        for (what, change) in changes {
            let r = run(change);
            for role in AREA.roles {
                assert_eq!(r.status(role), Missing, "{what}: {role}");
            }
            assert!(!r.located.constants.keys().any(|k| k.starts_with("rail.")), "{what}");
        }
    }

    #[test]
    fn two_kinds_with_the_home_button_are_not_told_apart() {
        let r = run(|i| {
            // The second kind's end goes on to the third's.
            let ops = i.ops("row");
            let at = ops.iter().position(|op| *op == b(LEAVE)).unwrap();
            ops[at] = b(&[0x90; 5]);
            ops[at + 1] = b(&[0x90; 5]);
        });
        assert_eq!(r.status("rail.row"), Missing);
    }
}
