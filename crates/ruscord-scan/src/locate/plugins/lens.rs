//! The large view of a picture, for a lens on it: what draws it, what the
//! mouse does there, and Discord's own functions for painting a picture and a
//! ring.

use std::collections::BTreeSet;

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::super::code::{copies, lea_target, sets, Code};
use super::super::signature::{takes, Flow};
use super::super::{only, Ctx, Pick, Picks};
use super::message_log::functions_with;
use super::messages::{agree, is_box};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use super::{only_using, Area, Find};
use crate::report::Status;

const STAGE: &str = "media-viewer-pan";
const PICTURE: &str = "media-viewer-media";
/// Only the viewer's own drawing has both.
const VIEWER: [&str; 2] = ["discord_desktop_media_viewer::viewer::pan::PanStage", "mv-media"];
/// The view that every listener here belongs to.
const LISTENS: &str = "discord_desktop_media_viewer::view::Viewer";
const NO_TILE: &str = "the atlas built no tile";

/// `movss xmm0,[rcx+43B8h]; movsd xmm7,[rdx+4Ch]`: the screen's scale, then
/// the bounds of the box to paint.
const BOX_START: &[u8] = &[0xF3, 0x0F, 0x10, 0x81, 0xB8, 0x43, 0, 0, 0xF2, 0x0F, 0x10, 0x7A, 0x4C];
/// Where the box has its corners, its border's widths and colour, by size.
const BOX_PARTS: [(i64, usize); 6] = [(0x5C, 16), (0x6C, 4), (0x70, 4), (0x74, 4), (0x78, 4), (0x7C, 16)];

/// In a listener's vtable: `FnMut` and `Fn` are the same function.
const CALLS: [u32; 2] = [0x20, 0x28];
/// The view, and for a button's listener which button.
const PLAIN: (u64, u64) = (0x20, 8);
const BUTTON: (u64, u64) = (0x28, 8);
const LEFT: u64 = 2;

const ROLES: &[&str] = &[
    "lens.stage",
    "lens.picture",
    "lens.down",
    "lens.up_click",
    "lens.up_pan",
    "lens.move",
    "lens.wheel",
    "lens.hovered",
    "lens.paint_picture",
    "lens.paint_box",
];

pub(super) const AREA: Area = Area {
    roles: ROLES,
    strings: &[STAGE, PICTURE, VIEWER[0], VIEWER[1], LISTENS, NO_TILE],
    icons: &["CheckmarkSmall"],
    find: Find::Now(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("lens.stage", 0x54F76BB),
        ("lens.picture", 0x548A740),
        ("lens.down", 0x54649A0),
        ("lens.up_click", 0x5464430),
        ("lens.up_pan", 0x5464600),
        ("lens.move", 0x5464D30),
        ("lens.wheel", 0x5465500),
        ("lens.hovered", 0xB92D7D0),
        ("lens.paint_picture", 0xB958840),
        ("lens.paint_box", 0xB950690),
    ],
    leaves: &[],
    constants: &[("icon.CheckmarkSmall", 0x6F), ("lens.zoom", 0x55C), ("lens.masks", 0x2E70), ("lens.propagates", 0x5F8)],
    hooked: &["lens.stage", "lens.picture", "lens.down", "lens.up_click", "lens.up_pan", "lens.move", "lens.wheel", "lens.paint_picture"],
};

fn find(cx: &Ctx, out: &mut Picks) {
    let found = stage_and_picture(cx);
    let zoom = found.as_ref().ok().map(|f| f.2);
    let listeners = found.as_ref().map_err(|s| *s).and_then(|f| listeners(cx, &f.1));
    let painted = paint_box(cx);
    let mut put = |role, pick: Pick| {
        out.functions.insert(role, pick);
    };
    put("lens.stage", found.as_ref().map(|f| f.0.begin).map_err(|s| *s));
    put("lens.picture", found.as_ref().map(|f| f.1.begin).map_err(|s| *s));
    for (n, role) in ROLES[2..8].iter().enumerate() {
        put(role, listeners.map(|l| l[n]));
    }
    put("lens.paint_picture", paint_picture(cx));
    put("lens.paint_box", painted.map(|p| p.0));
    out.constants.extend(zoom.map(|at| ("lens.zoom".to_string(), at)));
    let down = listeners.ok().and_then(|l| cx.code(l[0]));
    out.constants.extend(down.and_then(|c| propagates(&c)).map(|at| ("lens.propagates".to_string(), at)));
    out.constants.extend(painted.ok().map(|p| ("lens.masks".to_string(), p.1)));
}

/// The part that is drawn anew while the picture moves, what draws the picture
/// in it, and where the viewer keeps its zoom: both read it, and the picture
/// compares it with "not zoomed".
fn stage_and_picture(cx: &Ctx) -> Pick<(Code, Code, u32)> {
    let stage = only(cx.functions_using(STAGE))?;
    let picture = only(cx.functions_using(PICTURE))?;
    let loads = |i: &Instruction| {
        let load = i.mnemonic() == Mnemonic::Movss && i.op1_kind() == OpKind::Memory && !matches!(i.memory_base(), Register::RBP | Register::RSP | Register::RIP);
        load.then(|| (i.op0_register(), i.memory_displacement64() as i64))
    };
    let compared = picture.ins.windows(2).filter_map(|w| {
        let (value, at) = loads(&w[0])?;
        let compares = |i: &Instruction| i.mnemonic() == Mnemonic::Ucomiss && i.op0_register() == value && i.is_ip_rel_memory_operand();
        compares(&w[1]).then_some(at)
    });
    let zoom = agree(compared)?;
    let same = stage.ins.iter().filter_map(loads).any(|(_, at)| at == zoom);
    // Out, the viewer, bounds, a float; then a flag, the video, window, context.
    let params = Flow::of(&picture).and_then(|f| f.params(cx));
    let fits = params.is_some_and(|p| p.registers[..3] == [true; 3] && !p.registers[3] && p.floats && p.stack == [0x28, 0x30, 0x38, 0x40].into());
    let ok = same && fits && takes(cx, &stage, 4) && stage.has_movable_prologue() && picture.has_movable_prologue();
    let zoom = u32::try_from(zoom).ok().filter(|_| ok).ok_or(Status::Missing)?;
    Ok((stage, picture, zoom))
}

/// Button down and up on the picture; up, move and wheel around it; and what
/// tells whether the pointer is there.
fn listeners(cx: &Ctx, picture: &Code) -> Pick<[u32; 6]> {
    let viewer = only_using(cx, &VIEWER)?;
    let own: Vec<u32> = cx.functions_using(LISTENS).iter().map(|c| c.begin).collect();
    // What a small function that adds a listener adds.
    let added = |adder: &Code, kind: (u64, u64)| {
        let listener = |table: u32| {
            let same = CALLS.map(|at| cx.ptr_at(table + at));
            (is_box(cx, table, kind) && same[0] == same[1]).then_some(same[0]?).filter(|f| own.contains(f))
        };
        only(adder.ins.iter().filter_map(lea_target).filter_map(listener)).ok()
    };
    // The same through one more function.
    let through = |outer: u32, kind| {
        let outer = cx.code(outer)?;
        only(outer.calls().iter().filter_map(|c| cx.code(c.target)).filter_map(|c| added(&c, kind))).ok()
    };
    let calls = |code: &Code, button: Option<Register>| -> Vec<u32> {
        code.calls().iter().filter(|c| button.is_none_or(|b| sets(code.args(c.index), b, LEFT))).map(|c| c.target).collect()
    };
    let down = only(calls(picture, Some(Register::RDX)).into_iter().filter_map(|f| added(&cx.code(f)?, BUTTON)))?;
    let up_click = only(calls(picture, Some(Register::R8)).into_iter().filter_map(|f| through(f, BUTTON)))?;
    let up_pan = only(calls(&viewer, Some(Register::R8)).into_iter().filter_map(|f| through(f, BUTTON)))?;

    // Each first asks whether the pointer is on its hitbox, the 4th parameter.
    let asks = |listener: u32| {
        let code = cx.code(listener)?;
        let first = *code.calls().first()?;
        (copies(code.args(first.index), Register::RCX, Register::R9)).then_some((listener, first.target))
    };
    let hovered = asks(down).ok_or(Status::Missing)?.1;
    let plain: Vec<(u32, u32)> = calls(&viewer, None).into_iter().filter_map(|f| through(f, PLAIN)).filter_map(asks).collect();
    let moves = only(plain.iter().filter(|p| p.1 == hovered).map(|p| p.0))?;
    let wheel = only(plain.iter().filter(|p| p.1 != hovered).map(|p| p.0))?;

    let all = [down, up_click, up_pan, moves, wheel];
    let same = [up_click, up_pan].iter().all(|&f| asks(f).is_some_and(|a| a.1 == hovered));
    let fits = |&f: &u32| cx.code(f).is_some_and(|c| takes(cx, &c, 6) && c.has_movable_prologue());
    let differ = all.iter().enumerate().all(|(n, f)| !all[..n].contains(f));
    let ok = same && differ && all.iter().all(fits) && cx.code(hovered).is_some_and(|c| takes(cx, &c, 2));
    if ok { Ok([down, up_click, up_pan, moves, wheel, hovered]) } else { Err(Status::Missing) }
}

/// Where the app keeps whether what is around gets the event too: the only
/// thing the button's listener itself sets in it, to 0.
fn propagates(down: &Code) -> Option<u32> {
    let start = &down.ins[..down.calls().first()?.index];
    let entry = entry(start).unwrap_or(0);
    let base = if start.iter().any(|i| i.mnemonic() == Mnemonic::Lea && i.op0_register() == Register::RBP) { Register::RBP } else { Register::RSP };
    // The 6th parameter.
    let app = |i: &&Instruction| i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.op1_kind() == OpKind::Memory && i.memory_base() == base && i.memory_displacement64() as i64 == entry + 0x30;
    let app = only(down.ins.iter().filter(app).map(|i| i.op0_register())).ok()?;
    let stores = down.ins.iter().filter(|i| i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Memory && i.memory_base() == app);
    let (at, size, value) = only(stores.map(|i| (i.memory_displacement64(), i.memory_size().size(), i.try_immediate(1).ok()))).ok()?;
    u32::try_from(at).ok().filter(|_| size == 1 && value == Some(0))
}

/// Window, the part to show, the whole picture's bounds, corners; then the
/// picture, which frame, and whether without colours. Its jump tables can't be
/// followed, so this goes by its start and what it reads of the stack.
fn paint_picture(cx: &Ctx) -> Pick {
    let fits = |paint: &Code| {
        let Some(first) = paint.calls().first().copied() else { return false };
        let start = paint.args(first.index);
        let kept = |reg| start.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.op1_register() == reg);
        // First it cuts the picture to the part to show.
        let cuts = start.iter().all(|i| i.op0_kind() != OpKind::Register || !matches!(i.op0_register(), Register::RDX | Register::R8));
        [Register::RCX, Register::R8, Register::R9].into_iter().all(kept) && cuts && stack_params(start, paint) == Some([0x28, 0x30, 0x38].into())
    };
    let paint = only(cx.functions_using(NO_TILE).into_iter().filter(fits))?;
    if paint.has_movable_prologue() { Ok(paint.begin) } else { Err(Status::Missing) }
}

/// What `code` uses of the stack above its home space, by the offset from rsp
/// at entry. `start`, up to its first call, sets rbp for good.
fn stack_params(start: &[Instruction], code: &Code) -> Option<BTreeSet<i64>> {
    let entry = entry(start)?;
    let used = code.ins.iter().filter(|i| i.memory_base() == Register::RBP).map(|i| i.memory_displacement64() as i64 - entry);
    Some(used.filter(|&at| at >= 0x28).collect())
}

/// rsp at entry as an offset from rbp, which `start` sets for good.
fn entry(start: &[Instruction]) -> Option<i64> {
    let pushed = start.iter().filter(|i| i.mnemonic() == Mnemonic::Push).count() as i64 * 8;
    let frame = start.iter().find(|i| i.mnemonic() == Mnemonic::Sub && i.op0_register() == Register::RSP)?.try_immediate(1).ok()? as i64;
    let rbp = start.iter().find(|i| i.mnemonic() == Mnemonic::Lea && i.op0_register() == Register::RBP && i.memory_base() == Register::RSP)?;
    Some(pushed + frame - rbp.memory_displacement64() as i64)
}

/// Paints a box with a border. Also gives where the window has the number of
/// areas that what is painted is cut to; without any it is the whole window.
fn paint_box(cx: &Ctx) -> Pick<(u32, u32)> {
    let paint = only(functions_with(cx, BOX_START)).and_then(|f| cx.code(f).ok_or(Status::Missing))?;
    let calls = paint.calls();
    let start = &paint.ins[..calls.first().ok_or(Status::Missing)?.index];
    let copy = |of| start.iter().find(|i| i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.op1_register() == of).map(|i| i.op0_register());
    let (window, painted) = copy(Register::RCX).zip(copy(Register::RDX)).ok_or(Status::Missing)?;
    let reads = |(at, size): &(i64, usize)| {
        paint.ins.iter().any(|i| i.op1_kind() == OpKind::Memory && i.memory_base() == painted && i.memory_displacement64() as i64 == *at && i.memory_size().size() == *size)
    };
    let masks = paint.ins.windows(2).enumerate().filter_map(|(n, w)| {
        let load = |i: &Instruction| (i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Memory && i.memory_base() == window).then(|| i.memory_displacement64() as i64);
        let count = load(&w[0]).filter(|_| w[1].mnemonic() == Mnemonic::Test && w[1].op0_register() == w[0].op0_register())?;
        let after = &paint.ins[n + 2..(n + 8).min(paint.ins.len())];
        let none = after.iter().find(|i| i.mnemonic() == Mnemonic::Je).and_then(|i| paint.index_of(i.near_branch64() as u32))?;
        let whole = &paint.ins[none];
        let list = after.iter().any(|i| load(i) == Some(count - 8));
        (list && whole.mnemonic() == Mnemonic::Lea && whole.memory_base() == window).then_some(count)
    });
    let masks = u32::try_from(only(masks)?).map_err(|_| Status::Missing)?;
    if BOX_PARTS.iter().all(reads) { Ok((paint.begin, masks)) } else { Err(Status::Missing) }
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, Image, Op, Reg};
    use super::*;
    use crate::report::Status::Missing;
    use Op::{Call, Lea, Rip};

    /// As long as what must be free of calls for a hook.
    const SPACE: &[u8] = &[0x90; 32];
    const RET: &[u8] = &[0xC3];
    /// movss xmm2,[r12+55Ch]
    const STAGE_ZOOM: &[u8] = &[0xF3, 0x41, 0x0F, 0x10, 0x94, 0x24, 0x5C, 5, 0, 0];
    /// movss xmm8,[rdi+55Ch]
    const PICTURE_ZOOM: &[u8] = &[0xF3, 0x44, 0x0F, 0x10, 0x87, 0x5C, 5, 0, 0];
    /// mov r13,[rsp+40h]
    const LAST: &[u8] = &[0x4C, 0x8B, 0x6C, 0x24, 0x40];
    const DL_LEFT: &[u8] = &[0xB2, 2];
    const R8B_LEFT: &[u8] = &[0x41, 0xB0, 2];
    /// mov rcx,r9
    const HITBOX: &[u8] = &[0x4C, 0x89, 0xC9];
    /// mov rdi,[rsp+30h]
    const APP: &[u8] = &[0x48, 0x8B, 0x7C, 0x24, 0x30];
    /// mov byte [rdi+5F8h],0
    const STOP: &[u8] = &[0xC6, 0x87, 0xF8, 5, 0, 0, 0];
    /// mov r9,[rbp+78h]
    const FRAME: &[u8] = &[0x4C, 0x8B, 0x4D, 0x78];
    /// movss xmm7,[rdi+74h]
    const BORDER: &[u8] = &[0xF3, 0x0F, 0x10, 0x7F, 0x74];
    /// mov rdx,[rsi+2E68h]
    const MASKS: &[u8] = &[0x48, 0x8B, 0x96, 0x68, 0x2E, 0, 0];

    fn listener(i: &mut Image, name: &'static str, asks: &'static str) {
        let view = i.string(LISTENS);
        // test r8b,r8b; mov rsi,rdx; mov rbx,rcx; mov rdx,[rsp+28h]
        let start = b(&[0x45, 0x84, 0xC0, 0x48, 0x89, 0xD6, 0x48, 0x89, 0xCB, 0x48, 0x8B, 0x54, 0x24, 0x28]);
        i.func(name, vec![b(SPACE), start, b(APP), b(HITBOX), Call(asks), b(STOP), Lea(Reg::R8, view), Call("other"), b(RET)]);
    }

    fn adder(i: &mut Image, name: &'static str, listener: &'static str, kind: (u64, u64)) {
        let table = i.box_vtable(kind.0, kind.1, &[(0x20, listener), (0x28, listener)]);
        i.func(name, vec![Lea(Reg::Rax, table), b(RET)]);
    }

    fn image() -> Image {
        let mut i = Image::default();
        let mut s = |text: &str| i.string(text);
        let (stage, picture, pan, media, no_tile, one) = (s(STAGE), s(PICTURE), s(VIEWER[0]), s(VIEWER[1]), s(NO_TILE), s("1"));
        i.func("other", vec![b(RET)]);
        // mov rsi,rcx; mov rdi,rdx; mov rbx,r8; mov r14,r9; mov r12,[r14]
        let start = b(&[0x48, 0x89, 0xCE, 0x48, 0x89, 0xD7, 0x4C, 0x89, 0xC3, 0x4D, 0x89, 0xCE, 0x4D, 0x8B, 0x26]);
        i.func("stage", vec![b(SPACE), start, Lea(Reg::Rdx, stage), b(STAGE_ZOOM), Call("other"), b(RET)]);
        i.func(
            "picture",
            vec![
                // movaps xmm7,xmm3; mov rdi,rdx; mov rsi,rcx; movss xmm6,[r8+8]
                b(&[0x0F, 0x28, 0xFB, 0x48, 0x89, 0xD7, 0x48, 0x89, 0xCE, 0xF3, 0x41, 0x0F, 0x10, 0x70, 0x08]),
                b(LAST),
                // mov rax,[rsp+30h]; mov bl,[rsp+28h]; mov r12,[rsp+38h]
                b(&[0x48, 0x8B, 0x44, 0x24, 0x30, 0x8A, 0x5C, 0x24, 0x28, 0x4C, 0x8B, 0x64, 0x24, 0x38]),
                b(PICTURE_ZOOM),
                Rip(&[0x44, 0x0F, 0x2E, 0x05], one), // ucomiss xmm8,[one]
                Lea(Reg::Rdx, picture),
                Call("other"),
                b(DL_LEFT),
                Call("add_down"),
                b(R8B_LEFT),
                Call("with_up"),
                Call("with_menu"),
                b(RET),
            ],
        );
        i.func(
            "viewer",
            vec![Lea(Reg::Rdx, pan), Lea(Reg::Rcx, media), Call("with_move"), b(R8B_LEFT), Call("with_up_pan"), Call("with_wheel"), Call("with_leave"), b(RET)],
        );
        for (name, add, wrap, asks, kind) in [
            ("down", "add_down", "with_down", "hovered", BUTTON),
            ("up", "add_up", "with_up", "hovered", BUTTON),
            ("menu", "add_menu", "with_menu", "hovered", BUTTON),
            ("up_pan", "add_up_pan", "with_up_pan", "hovered", BUTTON),
            ("move", "add_move", "with_move", "hovered", PLAIN),
            ("wheel", "add_wheel", "with_wheel", "scrolls", PLAIN),
            ("leave", "add_leave", "with_leave", "other", PLAIN),
        ] {
            listener(&mut i, name, asks);
            adder(&mut i, add, name, kind);
            i.func(wrap, vec![Call(add), b(RET)]);
        }
        i.replace("leave", b(HITBOX), b(&[0x48, 0x89, 0xF1])); // mov rcx,rsi
        for name in ["hovered", "scrolls"] {
            // mov rcx,[rcx]; cmp dword [rdx+1D20h],1
            i.func(name, vec![b(&[0x48, 0x8B, 0x09, 0x83, 0xBA, 0x20, 0x1D, 0, 0, 1]), b(RET)]);
        }
        i.func("tile", vec![Lea(Reg::Rcx, no_tile), Call("other"), b(RET)]);
        i.func(
            "paint",
            vec![
                b(SPACE),
                // push rbp; sub rsp,60h; lea rbp,[rsp+20h]; mov rdi,r9; mov rbx,r8; mov rsi,rcx; lea rcx,[rbp-10h]
                b(&[0x55, 0x48, 0x83, 0xEC, 0x60, 0x48, 0x8D, 0x6C, 0x24, 0x20, 0x4C, 0x89, 0xCF, 0x4C, 0x89, 0xC3, 0x48, 0x89, 0xCE, 0x48, 0x8D, 0x4D, 0xF0]),
                Call("other"),
                b(FRAME),
                // mov r13,[rbp+70h]; movzx eax,byte [rbp+80h]
                b(&[0x4C, 0x8B, 0x6D, 0x70, 0x0F, 0xB6, 0x85, 0x80, 0, 0, 0]),
                Lea(Reg::Rcx, no_tile),
                Call("other"),
                b(RET),
            ],
        );
        i.func(
            "box",
            vec![
                b(&[0x48, 0x89, 0xD7, 0x48, 0x89, 0xCE]), // mov rdi,rdx; mov rsi,rcx
                b(BOX_START),
                Call("other"),
                // movss xmm12,[rdi+6Ch]; movss xmm11,[rdi+70h]; movss xmm13,[rdi+78h]
                b(&[0xF3, 0x44, 0x0F, 0x10, 0x67, 0x6C, 0xF3, 0x44, 0x0F, 0x10, 0x5F, 0x70, 0xF3, 0x44, 0x0F, 0x10, 0x6F, 0x78]),
                b(BORDER),
                // mov rcx,[rsi+2E70h]; test rcx,rcx; je to the lea
                b(&[0x48, 0x8B, 0x8E, 0x70, 0x2E, 0, 0, 0x48, 0x85, 0xC9, 0x74, 9]),
                b(MASKS),
                // jmp behind it; lea rax,[rsi+3C20h]
                b(&[0xEB, 7, 0x48, 0x8D, 0x86, 0x20, 0x3C, 0, 0]),
                b(&[0x0F, 0x10, 0x77, 0x5C, 0x0F, 0x10, 0x5F, 0x7C]), // movups xmm6,[rdi+5Ch]; movups xmm3,[rdi+7Ch]
                b(RET),
            ],
        );
        i
    }

    #[test]
    fn finds_the_view_the_listeners_and_what_paints() {
        let run = image().locate();
        let names = ["stage", "picture", "down", "up", "up_pan", "move", "wheel", "hovered", "paint", "box"];
        for (role, name) in ROLES.iter().zip(names) {
            run.assert_at(role, name);
        }
        let constant = |name: &str| run.located.constants.get(name).copied();
        assert_eq!([constant("lens.zoom"), constant("lens.masks"), constant("lens.propagates")], [Some(0x55C), Some(0x2E70), Some(0x5F8)]);
    }

    #[test]
    fn what_stops_an_event_is_sure_or_missing() {
        let found = |change: &dyn Fn(&mut Image)| {
            let mut i = image();
            change(&mut i);
            let run = i.locate();
            assert_eq!(run.status("lens.down"), crate::report::Status::Found, "it is only left out");
            run.located.constants.get("lens.propagates").copied()
        };
        assert_eq!(found(&|_| ()), Some(0x5F8));
        assert_eq!(found(&|i| i.replace("down", b(STOP), b(&[0x90; 7]))), None, "nothing");
        assert_eq!(found(&|i| i.replace("down", b(STOP), b(&[0xC6, 0x87, 0xF8, 5, 0, 0, 1]))), None, "another value");
        assert_eq!(found(&|i| i.replace("down", b(STOP), b(&[0xC6, 0x83, 0xF8, 5, 0, 0, 0]))), None, "not in the app");
        assert_eq!(found(&|i| i.replace("down", b(APP), b(&[0x48, 0x8B, 0x44, 0x24, 0x30, 0x48, 0x8B, 0x7C, 0x24, 0x28]))), None, "the window");
        let two = [STOP, &[0xC6, 0x87, 0xF9, 5, 0, 0, 0]].concat();
        assert_eq!(found(&|i| i.replace("down", b(STOP), b(&two))), None, "two places");
    }

    #[test]
    fn refuses_what_looks_different() {
        let missing = |what: &str, roles: &[&str], change: &dyn Fn(&mut Image)| {
            let mut i = image();
            change(&mut i);
            let run = i.locate();
            for role in ROLES {
                assert_eq!(run.get(role).rva.is_none(), roles.contains(role), "{what}: {role} {:?}", run.status(role));
            }
        };
        let (view, listeners) = (&ROLES[..8], &ROLES[2..8]);
        missing("another place for the zoom", view, &|i| i.replace("stage", b(STAGE_ZOOM), b(&[0xF3, 0x41, 0x0F, 0x10, 0x94, 0x24, 0x60, 5, 0, 0])));
        missing("a parameter less", view, &|i| i.replace("picture", b(LAST), b(&[0x90; 5])));
        missing("another button", listeners, &|i| i.replace("picture", b(DL_LEFT), b(&[0xB2, 3])));
        missing("another hitbox", listeners, &|i| i.replace("up_pan", b(HITBOX), b(&[0x48, 0x89, 0xF1])));
        missing("another question", listeners, &|i| i.retarget("up", 0, "scrolls"));
        missing("no wheel", listeners, &|i| i.remove_call("viewer", "with_wheel"));
        missing("two for a move", listeners, &|i| i.retarget("wheel", 0, "hovered"));
        missing("another frame", &["lens.paint_picture"], &|i| i.replace("paint", b(FRAME), b(&[0x4C, 0x8B, 0x4D, 0x60])));
        missing("another border", &["lens.paint_box"], &|i| i.replace("box", b(BORDER), b(&[0xF3, 0x0F, 0x10, 0x7F, 0x64])));
        missing("another list", &["lens.paint_box"], &|i| i.replace("box", b(MASKS), b(&[0x48, 0x8B, 0x96, 0x60, 0x2E, 0, 0])));
        assert_eq!(image().locate().status("lens.stage"), crate::report::Status::Found);
        let mut two = image();
        two.func("box2", vec![b(BOX_START), b(RET)]);
        assert_ne!(two.locate().status("lens.paint_box"), Missing, "ambiguous");
    }
}
