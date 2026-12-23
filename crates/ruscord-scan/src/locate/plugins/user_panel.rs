//! The user panel under both lists, for CollapsibleUI: what lays out the lists,
//! the panel and the page, what draws a part of the window with a style, and
//! what the panel's contents ask and make.
//!
//! The panel floats at the bottom left, with a width of its own, before the
//! page in the same row. The hook finds that row in the finished layout, so the
//! way elements keep their children is checked here, too.

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::super::code::{last_write, lea_target, sets, store, Call, Code, Value};
use super::super::signature::{passes, takes};
use super::super::{only, Ctx, Pick, Picks};
use super::{only_using, Area, Find, Finish};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

const ROW: &str = "app-body-row";
/// The type of the panel's view: the hook knows it by this name.
const PANEL: &str = "discord_desktop_workspace::frame_regions::user_panel::PanelView";

/// What the panel's contents are in, and one of the parts above the name.
const HOST: &str = "user-panels-host";
const PART: &str = "voice-panel";

const ROLES: [&str; 5] = ["panel.layout", "panel.view", "panel.width", "panel.part", "panel.drop_part"];

pub(super) const AREA: Area = Area { roles: &ROLES, strings: &[ROW, PANEL, HOST], icons: &[], find: Find::Callers(find) };

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("panel.layout", 0xA051EBE),
        ("panel.view", 0xDC870F0),
        ("panel.width", 0x8A76D25),
        ("panel.part", 0x8BF49C8),
        ("panel.drop_part", 0x8BCD3B1),
    ],
    leaves: &[],
    constants: &[],
    hooked: &["panel.layout", "panel.view", "panel.width", "panel.part"],
};

/// The size of what the layout takes, and where in it are the page, the list of
/// channels and the panel. The last two are left out with a tag of -1.
const PARTS: u64 = 0xE8;
const PAGE: u64 = 0x38;
const CHANNELS: u64 = 0x78;
const FLOATS: u64 = 0xB8;
/// The size of a style, and its width and height.
const STYLE: u64 = 0x280;
const WIDTH: i64 = 0x1E8;
const HEIGHT: i64 = 0x1F0;
/// In a view: the function that draws it, and the length of its type's name.
/// The name itself is between the two.
const DRAWS: u64 = 0x20;
const NAME_LEN: u64 = 0x30;
/// An element points at its counts, then its data: a list of children with
/// room for one in place, else at an address; how many; how much room there is.
const DATA: u64 = 0x10;
const CHILDREN: u64 = 0xB0;
const COUNT: u64 = 0xB8;
const ROOM: u64 = 0xD0;
/// How often the size of a child doubles from 1.
const CHILD_BITS: u64 = 5;
/// The size of a part above the name.
const PART_SIZE: u64 = 0x168;

struct Panel {
    /// The only user of the row's name.
    row: Pick<Code>,
}

fn find(cx: &Ctx) -> Box<dyn Finish> {
    Box::new(Panel { row: only(cx.functions_using(ROW)) })
}

impl Finish for Panel {
    fn callers_of(&self) -> Vec<u32> {
        self.row.iter().map(|c| c.begin).collect()
    }

    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        let role = |name: &str| out.functions.get(name).copied().unwrap_or(Err(Status::Missing));
        let found = (|| {
            let row = self.row.as_ref().map_err(|s| *s)?;
            let (child, flex, servers) = (role("kit.child")?, role("kit.flex")?, role("lists.servers_width")?);
            let layout = layout(cx, row).ok_or(Status::Missing)?;
            if !ends_with_row(cx, &layout, child, flex) || !keeps_children(cx, child) {
                return Err(Status::Missing);
            }
            let window = only(cx.real_sites(sites, row.begin))?;
            let window = cx.pdata.containing(window).and_then(|f| cx.code(f.begin)).ok_or(Status::Missing)?;
            let view = only(views(cx, &window, servers))?;
            if !names_panel(cx) {
                return Err(Status::Missing);
            }
            let host = only_using(cx, &[HOST])?;
            let part = part(cx, &host).ok_or(Status::Missing)?;
            let drops = only(drops(cx, &host))?;
            Ok([layout.begin, view, width(cx, &host, servers)?, part, drops])
        })();
        super::fill(out, &ROLES, found);
    }
}

/// What the row's function calls just before it uses the name.
fn layout(cx: &Ctx, row: &Code) -> Option<Code> {
    let named = row.ins.iter().filter_map(|i| Some((i.ip(), lea_target(i)?))).find(|&(_, at)| cx.bytes(at, ROW.len()) == Some(ROW.as_bytes()))?.0;
    let calls = row.calls();
    let before: Vec<&Call> = calls.iter().filter(|c| row.ins[c.index].ip() < named).collect();
    let last = before.last()?;
    let copies = before.iter().any(|c| sets(row.args(c.index), Register::R8D, PARTS));
    let code = cx.code(last.target)?;
    (copies && passes(row.args(last.index), 3) && code.has_movable_prologue() && has_parts(&code)).then_some(code)
}

/// Whether it takes the parts from where the hook expects them.
fn has_parts(code: &Code) -> bool {
    let Some(kept) = code.ins.iter().find(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Register && i.op1_register() == Register::RDX) else {
        return false;
    };
    let parts = [Register::RDX, kept.op0_register()];
    let tag = code.ins.iter().find(|i| i.mnemonic() == Mnemonic::Mov && loads(i, &parts, CHANNELS, 4)).map(|i| i.op0_register());
    let left_out = |reg: Register| code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Cmp && i.op0_register() == reg && i.try_immediate(1).is_ok_and(|by| by as u32 == u32::MAX));
    tag.is_some_and(left_out) && code.ins.iter().any(|i| loads(i, &parts, FLOATS, 16))
}

fn loads(i: &Instruction, bases: &[Register], at: u64, size: usize) -> bool {
    i.op1_kind() == OpKind::Memory && bases.contains(&i.memory_base()) && i.memory_displacement64() == at && i.memory_size().size() == size
}

/// Whether the row with the page is the last child of the column, and that the
/// second one of all. The layout ends with: three parts that may be missing, the
/// page into the row, the row into the column, two styles, the servers, the
/// column, and what floats over all.
fn ends_with_row(cx: &Ctx, layout: &Code, child: u32, flex: u32) -> bool {
    let calls = layout.calls();
    let Some(last) = calls.last_chunk::<10>() else { return false };
    let [a, b, c, page, column, _, row, servers, all, _] = last.map(|c| c.target);
    let fits = (a == b && b == c) && page == servers && a != page && (column, row, all) == (child, flex, child);
    let at = last[3].index;
    // Both end in the same push of a child.
    let push = |f: u32| cx.code(f)?.calls().last().map(|c| c.target);
    fits && passes(layout.args(at), 2) && is_page(layout, at) && push(page).is_some() && push(page) == push(child)
}

/// Whether elements keep their children as the hook reads them.
fn keeps_children(cx: &Ctx, child: u32) -> bool {
    let calls = cx.code(child).map_or(Vec::new(), |c| c.calls());
    let [data, push] = calls[..] else { return false };
    let (Some(data), Some(push)) = (cx.code(data.target), cx.code(push.target)) else { return false };
    let is = |code: &Code, what: Mnemonic, by: u64| code.ins.iter().any(|i| i.mnemonic() == what && i.op0_kind() == OpKind::Register && i.try_immediate(1).ok() == Some(by));
    let starts = |at| push.ins.iter().any(|i| i.mnemonic() == Mnemonic::Lea && i.memory_displacement64() == at);
    let reads = |at| push.ins.iter().any(|i| i.mnemonic() == Mnemonic::Mov && loads(i, &[Register::RCX], at, 8));
    data.ins.iter().any(|i| i.mnemonic() == Mnemonic::Mov && loads(i, &[Register::RCX], 0, 8))
        && is(&data, Mnemonic::Add, DATA)
        && reads(COUNT)
        && reads(ROOM)
        && starts(CHILDREN)
        && is(&push, Mnemonic::Cmp, 1)
        && is(&push, Mnemonic::Shl, CHILD_BITS)
}

/// What the contents ask for both widths: between two questions for that of the
/// servers, each time.
fn width(cx: &Ctx, host: &Code, servers: u32) -> Pick {
    let calls = host.calls();
    let mut asked: Vec<u32> = calls.windows(3).filter(|w| w[0].target == servers && w[2].target == servers).map(|w| w[1].target).collect();
    asked.dedup();
    let width = only(asked)?;
    let fits = cx.code(width).is_some_and(|c| c.has_movable_prologue() && takes(cx, &c, 2));
    if fits { Ok(width) } else { Err(Status::Missing) }
}

/// Makes a part: `(out, name, length, element)`.
fn part(cx: &Ctx, host: &Code) -> Option<u32> {
    let named = host.ins.iter().position(|i| lea_target(i).is_some_and(|at| cx.bytes(at, PART.len()) == Some(PART.as_bytes())))?;
    let call = host.calls().into_iter().find(|c| c.index > named)?;
    let args = host.args(call.index);
    let code = cx.code(call.target)?;
    let writes = code.calls().iter().any(|c| sets(code.args(c.index), Register::R8D, PART_SIZE));
    (passes(args, 4) && sets(args, Register::R8D, PART.len() as u64) && writes && code.has_movable_prologue() && takes(cx, &code, 4))
        .then_some(call.target)
}

/// What drops a part. The contents collect the parts that are there, and what
/// collects them drops the rest at its end: those in the list first, one by
/// one, then one before and one behind it.
fn drops(cx: &Ctx, host: &Code) -> Vec<u32> {
    let mut callees: Vec<u32> = host.calls().iter().map(|c| c.target).collect();
    callees.sort_unstable();
    callees.dedup();
    let steps = |code: &Code| code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Imul && i.try_immediate(2).ok() == Some(PART_SIZE));
    let mut found: Vec<u32> = callees
        .into_iter()
        .filter_map(|f| {
            let collects = cx.code(f).filter(steps)?;
            let rest = cx.code(collects.calls().iter().find(|c| cx.code(c.target).is_some_and(|r| r.calls().len() == 2))?.target)?;
            let [list, before] = rest.calls()[..] else { return None };
            let list = cx.code(list.target).filter(steps)?;
            let [each] = list.calls()[..] else { return None };
            let none = list.ins[..each.index].iter().any(|i| {
                i.mnemonic() == Mnemonic::Cmp && i.memory_displacement64() as i64 == -(PART_SIZE as i64) && i.try_immediate(1).is_ok_and(|by| by as u32 == u32::MAX)
            });
            let behind = rest.ins.iter().any(|i| i.mnemonic() == Mnemonic::Jmp && i.near_branch64() == before.target as u64);
            (none && behind && each.target == before.target && takes(cx, &cx.code(before.target)?, 1)).then_some(before.target)
        })
        .collect();
    found.dedup();
    found
}

/// Whether the part for the call at `at` is the page: kept in the frame from
/// the start, and copied for the call.
fn is_page(code: &Code, at: usize) -> bool {
    let Some(first) = code.calls().first().map(|c| c.index) else { return false };
    let args = code.args(at);
    let Some(kept) = args.iter().find(|i| i.mnemonic() == Mnemonic::Movaps && i.op1_kind() == OpKind::Memory && i.memory_base() == Register::RBP) else {
        return false;
    };
    let start = &code.ins[..first];
    let from = start.iter().position(|i| {
        store(i).is_some_and(|s| (s.base, s.offset, s.size) == (Register::RBP, kept.memory_displacement64() as i64, 16))
    });
    from.and_then(|n| last_write(&start[..n], start[n].op1_register())).is_some_and(|i| loads(i, &[Register::RDX], PAGE, 16))
}

/// What the window draws its parts with: a view and a style. For one of them
/// the style just got the servers' width, a width and a height.
fn views(cx: &Ctx, window: &Code, servers: u32) -> Vec<u32> {
    let calls = window.calls();
    let mut found: Vec<u32> = calls.iter().map(|c| c.target).collect();
    found.sort_unstable();
    found.dedup();
    found.retain(|&f| calls.iter().filter(|c| c.target == f).count() >= 3 && cx.code(f).is_some_and(|c| is_view(&c)));
    let sized = |f: &u32| {
        calls.split(|c| c.target == *f).any(|before| {
            let sets_at = |at| before.iter().any(|c| cx.code(c.target).is_some_and(|c| sets_pixels(&c, at)));
            before.iter().any(|c| c.target == servers) && sets_at(WIDTH) && sets_at(HEIGHT)
        })
    };
    found.retain(sized);
    found
}

/// Out, the view, the style, and whether to draw it anew.
fn is_view(code: &Code) -> bool {
    let copies = |from: Register| {
        code.ins.iter().find(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Register && i.op1_register() == from).map(|i| i.op0_register())
    };
    let keeps_style = code.ins.iter().any(|i| store(i).is_some_and(|s| s.value == Value::Reg(Register::R8)));
    let asks = code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Test && i.op0_register() == Register::R9L && i.op1_register() == Register::R9L);
    let moves = code.calls().iter().any(|c| sets(code.args(c.index), Register::R8D, STYLE));
    copies(Register::RDX).is_some_and(|view| {
        let reads = |at, size| code.ins.iter().any(|i| loads(i, &[view], at, size));
        reads(DRAWS, 16) && reads(NAME_LEN, 8)
    }) && copies(Register::RCX).is_some()
        && keeps_style
        && asks
        && moves
        && code.has_movable_prologue()
}

/// `movd eax,xmm2; shl rax,20h; mov [rdx+at],rax`: a tag of 0 and pixels.
fn sets_pixels(code: &Code, at: i64) -> bool {
    let has = |fits: &dyn Fn(&Instruction) -> bool| code.ins.iter().any(fits);
    has(&|i| i.mnemonic() == Mnemonic::Movd && i.op0_register() == Register::EAX && i.op1_register() == Register::XMM2)
        && has(&|i| i.mnemonic() == Mnemonic::Shl && i.op0_register() == Register::RAX && i.try_immediate(1).ok() == Some(32))
        && has(&|i| store(i).is_some_and(|s| (s.base, s.offset, s.size, s.value) == (Register::RDX, at, 8, Value::Reg(Register::RAX))))
}

/// Whether a view is made with the name: its function, the name, its length.
fn names_panel(cx: &Ctx) -> bool {
    cx.functions_using(PANEL).iter().any(|code| {
        let named = code.ins.iter().position(|i| lea_target(i).is_some_and(|at| cx.bytes(at, PANEL.len()) == Some(PANEL.as_bytes())));
        let Some(rest) = named.map(|n| &code.ins[n..]) else { return false };
        let name = rest[0].op0_register();
        let Some(at) = rest.iter().filter_map(store).find(|s| s.value == Value::Reg(name)) else { return false };
        rest.iter().filter_map(store).take(3).any(|s| {
            (s.base, s.offset, s.size, s.value) == (at.base, at.offset + (NAME_LEN - DRAWS - 8) as i64, 8, Value::Imm(PANEL.len() as u64))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::super::super::kit::tests::image as kit_image;
    use super::super::sidebar::tests::add as add_lists;
    use super::{HOST, PANEL, ROLES, ROW};
    use crate::report::Status::{self, Found};
    use Op::{Call, Jmp, Lea};

    /// push rbp; sub rsp,200h; lea rbp,[rsp+80h], and room for a hook.
    const ENTER: &[u8] = &[
        0x55, 0x48, 0x81, 0xEC, 0, 2, 0, 0, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0, 0, 0, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
        0x90, 0x90, 0x90, 0x90, 0x90,
    ];
    const EXIT: &[u8] = &[0x48, 0x81, 0xC4, 0, 2, 0, 0, 0x5D, 0xC3]; // add rsp,200h; pop rbp; ret
    const KEEP: &[u8] = &[0x48, 0x89, 0xD7]; // mov rdi,rdx
    const TAKE_PAGE: &[u8] = &[0x0F, 0x10, 0x42, 0x38]; // movups xmm0,[rdx+38h]
    const KEEP_PAGE: &[u8] = &[0x0F, 0x29, 0x45, 0x10]; // movaps [rbp+10h],xmm0
    const PAGE_AGAIN: &[u8] = &[0x0F, 0x28, 0x45, 0x10]; // movaps xmm0,[rbp+10h]
    const TAKE_CHANNELS: &[u8] = &[0x8B, 0x4A, 0x78]; // mov ecx,[rdx+78h]
    const LEFT_OUT: &[u8] = &[0x83, 0xF9, 0xFF]; // cmp ecx,-1
    const TO_RCX: &[u8] = &[0x48, 0x89, 0xC1]; // mov rcx,rax
    const PART: &[u8] = &[0x48, 0x8D, 0x55, 0x50]; // lea rdx,[rbp+50h]
    const ELEMENT: &[u8] = &[0x48, 0x89, 0xFA]; // mov rdx,rdi
    const TO_R8: &[u8] = &[0x49, 0x89, 0xC0]; // mov r8,rax
    const PARTS_SIZE: &[u8] = &[0x41, 0xB8, 0xE8, 0, 0, 0]; // mov r8d,0E8h
    const STYLE_SIZE: &[u8] = &[0x41, 0xB8, 0x80, 2, 0, 0]; // mov r8d,280h
    const FRESH: &[u8] = &[0x45, 0x84, 0xC9]; // test r9b,r9b
    const DRAWS: &[u8] = &[0x0F, 0x10, 0x47, 0x20]; // movups xmm0,[rdi+20h]
    const LEN: &[u8] = &[0x48, 0x8B, 0x47, 0x30]; // mov rax,[rdi+30h]
    const PIXELS: &[u8] = &[0x66, 0x0F, 0x7E, 0xD0]; // movd eax,xmm2
    const UPPER: &[u8] = &[0x48, 0xC1, 0xE0, 0x20]; // shl rax,20h
    const ELEMENT_DATA: &[u8] = &[0x48, 0x8B, 0x39]; // mov rdi,[rcx]
    const AFTER_COUNTS: &[u8] = &[0x48, 0x83, 0xC0, 0x10]; // add rax,10h
    const IN_PLACE: &[u8] = &[0x48, 0x83, 0xF8, 1]; // cmp rax,1
    const BY_SIZE: &[u8] = &[0x49, 0xC1, 0xE0, 5]; // shl r8,5
    const NAME_SIZE: &[u8] = &[0x41, 0xB8, 11, 0, 0, 0]; // mov r8d,11
    const PART_SIZE: &[u8] = &[0x41, 0xB8, 0x68, 1, 0, 0]; // mov r8d,168h
    const STEP: &[u8] = &[0x48, 0x69, 0xC9, 0x68, 1, 0, 0]; // imul rcx,rcx,168h
    const NO_PART: &[u8] = &[0x83, 0xB9, 0x98, 0xFE, 0xFF, 0xFF, 0xFF]; // cmp dword [rcx-168h],-1
    /// push rbx; mov rax,rcx; mov rax,rdx, and room for a hook.
    const TWO: &[u8] = &[
        0x53, 0x48, 0x89, 0xC8, 0x48, 0x89, 0xD0, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
        0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
    ];
    const TWO_MORE: &[u8] = &[0x4C, 0x89, 0xC0, 0x4C, 0x89, 0xC8]; // mov rax,r8; mov rax,r9
    const LEAVE: &[u8] = &[0x5B, 0xC3]; // pop rbx; ret
    const NAME_LEN: &[u8] = &[0x48, 0xC7, 0x85, 0xD0, 0, 0, 0, 0x3F, 0, 0, 0]; // mov qword [rbp+0D0h],3Fh

    /// `mov [rdx+at],rax`
    fn length(at: u32) -> Op {
        with32(&[0x48, 0x89, 0x82], at, &[])
    }

    fn floats() -> Op {
        with32(&[0x0F, 0x10, 0x87], 0xB8, &[]) // movups xmm0,[rdi+0B8h]
    }

    /// `mov rax,[rcx+at]`
    fn room(at: u32) -> Op {
        with32(&[0x48, 0x8B, 0x81], at, &[])
    }

    /// `mov rcx,[rcx+at]`
    fn count(at: u32) -> Op {
        with32(&[0x48, 0x8B, 0x89], at, &[])
    }

    /// `lea rdi,[rsi+at]`
    fn children(at: u32) -> Op {
        with32(&[0x48, 0x8D, 0xBE], at, &[])
    }

    /// What asks for the widths, and makes, collects and drops the parts.
    fn contents(i: &mut Image) {
        let (host, name) = (i.string(HOST), i.string("sharing-popoutvoice-panel") + 14);
        i.func("both", vec![b(TWO), Call("other"), b(LEAVE)]);
        i.func("make", vec![b(TWO), b(TWO_MORE), Call("other"), b(PART_SIZE), Call("other"), b(LEAVE)]);
        i.func("drop_part", vec![b(&[0x48, 0x8B, 0x01]), Call("other"), b(&[0xC3])]); // mov rax,[rcx]
        i.func("drop_list", vec![b(STEP), b(NO_PART), Call("drop_part"), b(&[0xC3])]);
        i.func("drop_rest", vec![Call("drop_list"), Call("drop_part"), Jmp("drop_part")]);
        i.func("collect", vec![b(STEP), Call("drop_rest"), b(&[0xC3])]);
        let ask = [Call("servers"), Call("both"), Call("servers"), Call("other")];
        let make = [
            b(&[0x4C, 0x8D, 0x4D, 0x10]), // lea r9,[rbp+10h]
            Lea(Reg::Rdx, name),
            b(&[0x48, 0x8D, 0x4D, 0x20]), // lea rcx,[rbp+20h]
            b(NAME_SIZE),
            Call("make"),
            Call("collect"),
        ];
        i.func("contents", [&[b(ENTER)][..], &ask, &make, &[Lea(Reg::R8, host)], &ask, &[b(EXIT)]].concat());
    }

    fn image() -> Image {
        let mut i = kit_image();
        add_lists(&mut i);
        let (row, panel) = (i.string(ROW), i.string(PANEL));
        i.func("deref_mut", vec![b(ELEMENT_DATA), b(AFTER_COUNTS), b(&[0xC3])]);
        i.func("push", vec![room(0xD0), count(0xB8), children(0xB0), b(IN_PLACE), b(BY_SIZE), b(&[0xC3])]);
        i.func("part", vec![Call("deref_mut"), Call("push"), b(&[0xC3])]);
        i.func("maybe", vec![Call("deref_mut"), b(&[0xC3])]);
        let start = [ENTER, KEEP, TAKE_CHANNELS, TAKE_PAGE, KEEP_PAGE, LEFT_OUT].map(b);
        let part = |to| vec![b(PART), b(TO_RCX), Call(to)];
        let calls = [
            vec![floats(), Call("new")],
            part("maybe"),
            part("maybe"),
            part("maybe"),
            vec![b(PAGE_AGAIN), b(PART), b(&[0x0F, 0x29, 0x02]), b(TO_RCX), Call("part")], // movaps [rdx],xmm0
            vec![b(ELEMENT), b(TO_RCX), Call("child")],
            vec![b(TO_RCX), Call("other"), b(TO_RCX), Call("flex")],
            part("part"),
            vec![b(ELEMENT), b(TO_RCX), Call("child")],
            vec![b(TO_RCX), Call("other"), b(EXIT)],
        ];
        i.func("layout", [start.to_vec(), calls.concat()].concat());
        i.func(
            "row",
            vec![b(ENTER), b(PARTS_SIZE), Call("other"), Call("l10n"), b(PART), b(&[0x48, 0x89, 0xF1]), b(TO_R8), Call("layout"), Lea(Reg::Rdx, row), Call("other"), b(EXIT)],
        );
        i.func("set_width", vec![b(PIXELS), b(UPPER), length(0x1E8), Call("other"), b(&[0xC3])]);
        i.func("set_height", vec![b(PIXELS), b(UPPER), length(0x1F0), Call("other"), b(&[0xC3])]);
        i.func(
            "view",
            vec![
                b(ENTER),
                b(&[0x4C, 0x89, 0x45, 0x40]), // mov [rbp+40h],r8
                b(KEEP),
                b(&[0x48, 0x89, 0xCE]), // mov rsi,rcx
                b(FRESH),
                b(LEN),
                b(DRAWS),
                b(STYLE_SIZE),
                Call("other"),
                b(EXIT),
            ],
        );
        i.func(
            "window",
            vec![b(ENTER), Call("view"), Call("set_width"), Call("view"), Call("servers"), Call("set_width"), Call("set_height"), Call("view"), Call("row"), b(EXIT)],
        );
        i.func(
            "panel",
            vec![b(ENTER), Lea(Reg::Rax, panel), b(&[0x48, 0x89, 0x85, 0xC8, 0, 0, 0]), b(NAME_LEN), Call("other"), b(EXIT)], // mov [rbp+0C8h],rax
        );
        contents(&mut i);
        i
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    fn statuses(r: &Run) -> [Status; 5] {
        ROLES.map(|role| r.status(role))
    }

    #[test]
    fn finds_all_five() {
        let r = run(|_| {});
        assert_eq!(statuses(&r), [Found; 5]);
        r.assert_at("panel.layout", "layout");
        r.assert_at("panel.view", "view");
        r.assert_at("panel.width", "both");
        r.assert_at("panel.part", "make");
        r.assert_at("panel.drop_part", "drop_part");
    }

    #[test]
    fn all_five_or_none() {
        let cases: [(&str, fn(&mut Image)); 39] = [
            ("the parts have another size", |i| i.replace("row", b(PARTS_SIZE), b(&[0x41, 0xB8, 0xF0, 0, 0, 0]))),
            ("the layout takes less", |i| i.replace("row", b(TO_R8), b(&[0x90]))),
            ("the page is elsewhere", |i| i.replace("layout", b(TAKE_PAGE), b(&[0x0F, 0x10, 0x42, 0x58]))),
            ("the page is not that part", |i| i.replace("layout", b(PAGE_AGAIN), b(&[0x0F, 0x28, 0x45, 0x20]))),
            ("the channels are elsewhere", |i| i.replace("layout", b(TAKE_CHANNELS), b(&[0x8B, 0x4A, 0x70]))),
            ("nothing is left out", |i| i.replace("layout", b(LEFT_OUT), b(&[0x83, 0xF9, 1]))),
            ("the panel is elsewhere", |i| i.replace("layout", floats(), with32(&[0x0F, 0x10, 0x87], 0xD8, &[]))),
            ("another order", |i| i.retarget("layout", 3, "part")),
            ("the page is added in another way", |i| i.retarget("layout", 4, "maybe")),
            ("no row", |i| i.retarget("layout", 7, "flex_col")),
            ("no servers", |i| i.retarget("layout", 8, "maybe")),
            ("parts end elsewhere", |i| i.retarget("part", 1, "other")),
            ("an element is not behind a pointer", |i| i.replace("deref_mut", b(ELEMENT_DATA), b(&[0x90]))),
            ("its data starts elsewhere", |i| i.replace("deref_mut", b(AFTER_COUNTS), b(&[0x48, 0x83, 0xC0, 0x18]))),
            ("the room is elsewhere", |i| i.replace("push", room(0xD0), room(0xC8))),
            ("the count is elsewhere", |i| i.replace("push", count(0xB8), count(0xC0))),
            ("the children are elsewhere", |i| i.replace("push", children(0xB0), children(0xA8))),
            ("room for more in place", |i| i.replace("push", b(IN_PLACE), b(&[0x48, 0x83, 0xF8, 4]))),
            ("a child has another size", |i| i.replace("push", b(BY_SIZE), b(&[0x49, 0xC1, 0xE0, 6]))),
            ("nobody asks between the servers", |i| [0, 6].into_iter().for_each(|n| i.retarget("contents", n, "other"))),
            ("the contents ask for two things", |i| i.retarget("contents", 7, "row")),
            ("the width needs more", |i| i.func("both", vec![b(TWO), b(TWO_MORE), Call("other"), b(LEAVE)])),
            ("a part has another size", |i| i.replace("make", b(PART_SIZE), b(&[0x41, 0xB8, 0x70, 1, 0, 0]))),
            ("a part needs less", |i| i.replace("make", b(TWO_MORE), b(&[0x90]))),
            ("the name has another length", |i| i.replace("contents", b(NAME_SIZE), b(&[0x41, 0xB8, 12, 0, 0, 0]))),
            ("the list has other parts", |i| i.replace("drop_list", b(STEP), b(&[0x48, 0x69, 0xC9, 0x70, 1, 0, 0]))),
            ("missing parts are dropped, too", |i| i.replace("drop_list", b(NO_PART), b(&[0x90]))),
            ("the list drops something else", |i| i.retarget("drop_list", 0, "other")),
            ("nothing behind the list", |i| i.replace("drop_rest", Jmp("drop_part"), b(&[0xC3]))),
            ("two contents", |i| {
                let contents = i.ops("contents").clone();
                i.func("contents2", contents);
            }),
            ("the width is elsewhere", |i| i.replace("set_width", length(0x1E8), length(0x1E0))),
            ("the height is elsewhere", |i| i.replace("set_height", length(0x1F0), length(0x1F8))),
            ("the width is no pixels", |i| i.replace("set_width", b(UPPER), b(&[0x48, 0xC1, 0xE0, 0x10]))),
            ("the servers' width is not asked for", |i| i.retarget("window", 3, "other")),
            ("the view has another style", |i| i.replace("view", b(STYLE_SIZE), b(&[0x41, 0xB8, 0x90, 2, 0, 0]))),
            ("the view has its function elsewhere", |i| i.replace("view", b(DRAWS), b(&[0x0F, 0x10, 0x47, 0x28]))),
            ("the view has its name elsewhere", |i| i.replace("view", b(LEN), b(&[0x48, 0x8B, 0x47, 0x38]))),
            ("the view takes less", |i| i.replace("view", b(FRESH), b(&[0x90]))),
            ("the panel's name has another length", |i| i.replace("panel", b(NAME_LEN), b(&[0x48, 0xC7, 0x85, 0xD0, 0, 0, 0, 0x3E, 0, 0, 0]))),
        ];
        for (what, change) in cases {
            assert!(!statuses(&run(change)).contains(&Found), "{what}");
        }
    }

    #[test]
    fn two_views_are_not_one() {
        let r = run(|i| {
            let view = i.ops("view").clone();
            i.func("view2", view);
            let more = [Call("view2"), Call("view2"), Call("servers"), Call("set_width"), Call("set_height"), Call("view2")];
            i.ops("window").splice(1..1, more);
        });
        assert!(!statuses(&r).contains(&Found));
    }

    #[test]
    fn two_windows_are_not_one() {
        let r = run(|i| {
            let window = i.ops("window").clone();
            i.func("window2", window);
        });
        assert!(!statuses(&r).contains(&Found));
    }
}
