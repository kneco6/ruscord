//! What the formatting toolbar needs: the end of the message box's drawing,
//! where it can be put in, and the page parts that place and shape it.
//!
//! The parts are setters, told apart by the one field they write. Where the
//! fields are follows from those that `kit` and `title_bar` know.

use std::collections::BTreeSet;

use iced_x86::{Mnemonic, OpKind, Register};

use super::super::code::{sets, Code, Store};
use super::super::kit::setters;
use super::super::signature::takes;
use super::super::{only, Ctx, Pick, Picks};
use super::message_log::functions_with;
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use super::{only_using, Area, Find, Finish};
use crate::disasm::call_sites;
use crate::report::Status::{Ambiguous, Missing};

/// The bar above the message box that says, for example, whom one answers.
const NOTICE: &str = "composer-notice";

const STRINGS: &[&str] = &[NOTICE];

pub(super) const AREA: Area = Area {
    roles: &[
        "format-bar.draw",
        "format-bar.notice",
        "format-bar.absolute",
        "format-bar.top",
        "format-bar.right",
        "format-bar.left",
        "format-bar.width",
        "format-bar.height",
        "format-bar.justify_center",
        "format-bar.hover",
        "format-bar.tooltip",
    ],
    strings: STRINGS,
    icons: &["AngleBrackets", "ArrowSmallRight", "ArrowSmallUp", "Bold", "Italic", "Spoiler", "Strikethrough", "Underline"],
    find: Find::Callers(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("format-bar.draw", 0x656BF80),
        ("format-bar.notice", 0x5F488CB),
        ("format-bar.absolute", 0xCFFD990),
        ("format-bar.top", 0xB1E9EE0),
        ("format-bar.right", 0xB1EA340),
        ("format-bar.left", 0xB1E9FF0),
        ("format-bar.width", 0xAD3BD00),
        ("format-bar.height", 0xAD3BA10),
        ("format-bar.justify_center", 0xB0CAAA0),
        ("format-bar.hover", 0x58CC22D),
        ("format-bar.tooltip", 0x339C1B),
    ],
    leaves: &[],
    constants: &[
        ("icon.AngleBrackets", 0x7),
        ("icon.ArrowSmallRight", 0x20),
        ("icon.ArrowSmallUp", 0x21),
        ("icon.Bold", 0x38),
        ("icon.Italic", 0x172),
        ("icon.Spoiler", 0x248),
        ("icon.Strikethrough", 0x268),
        ("icon.Underline", 0x28E),
    ],
    hooked: &["format-bar.draw", "format-bar.notice"],
};

/// Parameters of the box's drawing: out, pane, three more, the context.
const DRAW_PARAMS: usize = 6;
/// Size of gpui's `Div`.
const DIV_SIZE: u64 = 0x88;
/// White at 10 %, which Discord's own small buttons have behind them.
const HOVER: u32 = 0xFFFF_FF1A;
/// Where an element has its style for when the pointer is on it.
const HOVER_FIELD: u64 = 0x78;
/// The same for its tooltip, and the size of one.
const TOOLTIP_FIELD: u64 = 0xA0;
const TOOLTIP_SIZE: u64 = 0x60;

/// Fields of the style, from `display` and from the gap.
const POSITION_FROM_DISPLAY: i64 = -2;
const JUSTIFY_FROM_DISPLAY: i64 = 5;
const TOP_FROM_GAP: i64 = 0x10;
const RIGHT_FROM_GAP: i64 = 0x18;
const LEFT_FROM_GAP: i64 = 0x28;
const WIDTH_FROM_GAP: i64 = 0x30;
const HEIGHT_FROM_GAP: i64 = 0x38;
const ABSOLUTE: u64 = 1;
const CENTER: u64 = 4;

struct Bar {
    notice: Pick<Code>,
}

fn find(cx: &Ctx) -> Box<dyn Finish> {
    Box::new(Bar { notice: only_using(cx, &[NOTICE]) })
}

impl Finish for Bar {
    fn callers_of(&self) -> Vec<u32> {
        self.notice.iter().map(|c| c.begin).collect()
    }

    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        let role = |out: &Picks, name| out.functions.get(name).copied().unwrap_or(Err(Missing)).and_then(|f| cx.code(f).ok_or(Missing));
        let (flex, gap, div_flex) = (role(out, "kit.flex"), role(out, "kit.gap"), role(out, "read-state.div_flex"));
        let deref_mut = flex.as_ref().ok().and_then(|f| Some(f.calls().first()?.target));

        // The box's drawing is the only one with such a bar.
        let inner = self.notice.as_ref().map_err(|e| *e).and_then(|n| {
            let (code, _) = cx.only_caller(sites, n.begin).ok_or(Missing)?;
            Ok(code.begin)
        });
        let hover = hover(cx, deref_mut);
        let wanted: Vec<u32> = inner.ok().into_iter().chain(hover.map(|h| h.1)).collect();
        let more = call_sites(cx.pe, &wanted);

        let mut put = |name: &'static str, pick: Pick| {
            out.functions.insert(name, pick);
        };
        put("format-bar.draw", inner.and_then(|i| draw(cx, &more, i)));
        put("format-bar.notice", self.notice.and_then(|n| if is_notice(cx, &n) { Ok(n.begin) } else { Err(Missing) }));
        put("format-bar.hover", hover.map(|h| h.0));
        put("format-bar.tooltip", hover.and_then(|h| tooltip(cx, &more, h.1)));

        let el = flex.as_ref().ok().and_then(display).zip(gap.ok().and_then(|g| Some(g.object_stores().first()?.offset)));
        let all = deref_mut.map(|d| setters(cx, sites, d)).unwrap_or_default();
        let mut set = |name: &'static str, fits: &dyn Fn(&Code, i64, i64) -> bool| {
            let found = el.ok_or(Missing).and_then(|(x, y)| only(all.iter().filter(|c| fits(c, x, y)).map(|c| c.begin)));
            put(name, found);
        };
        set("format-bar.justify_center", &|c, x, _| constants(c) == [(x + JUSTIFY_FROM_DISPLAY, 1, Some(CENTER))]);
        set("format-bar.width", &|c, _, y| sets_pixels(c, y + WIDTH_FROM_GAP));
        set("format-bar.height", &|c, _, y| sets_pixels(c, y + HEIGHT_FROM_GAP));

        // A `Div` has the same style, but not at the same place.
        let div = el.zip(div_flex.as_ref().ok().and_then(display)).ok_or(Missing);
        let [absolute, top, right, left] = match (div, &div_flex) {
            (Ok(((x, y), div_x)), Ok(flex)) => placing(cx, flex, div_x, y - (x - div_x)),
            _ => [Err(Missing); 4],
        };
        put("format-bar.absolute", absolute);
        put("format-bar.top", top);
        put("format-bar.right", right);
        put("format-bar.left", left);
    }
}

/// What places a `Div`, given what makes one flex, and where that has its
/// display and its gap.
fn placing(cx: &Ctx, flex: &Code, display: i64, gap: i64) -> [Pick; 4] {
    let absolute = absolute(cx, flex, display);
    let inset = |from| inset(cx, absolute.as_ref().map_err(|e| *e)?, gap + from);
    let (top, right, left) = (inset(TOP_FROM_GAP), inset(RIGHT_FROM_GAP), inset(LEFT_FROM_GAP));
    [absolute.map(|a| a.begin), top, right, left]
}

fn constants(code: &Code) -> Vec<(i64, usize, Option<u64>)> {
    code.object_stores().iter().map(Store::constant).collect()
}

/// Where a setter for `flex` finds the display.
fn display(flex: &Code) -> Option<i64> {
    match constants(flex)[..] {
        [(at, 1, Some(1))] => Some(at),
        _ => None,
    }
}

/// Puts a float into the upper half of a length, above the 0 for pixels.
fn sets_pixels(code: &Code, at: i64) -> bool {
    let shifts = code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Shl && i.op1_kind() == OpKind::Immediate8 && i.immediate8() == 0x20);
    constants(code) == [(at, 8, None)] && shifts
}

/// Adds the bar to the box's outermost element: `(out, element, bar) -> out`.
fn is_notice(cx: &Ctx, code: &Code) -> bool {
    // Without a bar, whose first word is then -1, the element just moves.
    let start = code.ins.iter().position(|i| i.mnemonic() == Mnemonic::Je);
    let none = start.is_some_and(|n| n > 0 && {
        let test = &code.ins[n - 1];
        test.mnemonic() == Mnemonic::Cmp && test.memory_base() == Register::R8 && test.memory_displacement64() == 0 && test.try_immediate(1).ok() == Some(u64::MAX)
    });
    let moves = code.calls().iter().filter(|c| sets(code.args(c.index), Register::R8, DIV_SIZE)).count();
    none && moves >= 2 && code.has_movable_prologue() && takes(cx, code, 3)
}

/// Discord draws the box through a vtable, and this is what is in there: it
/// packs the parameters for the only call of the real one.
fn draw(cx: &Ctx, sites: &[(u32, u32)], inner: u32) -> Pick {
    let (code, _) = cx.only_caller(sites, inner).ok_or(Missing)?;
    let ok = code.calls().len() == 1 && code.has_movable_prologue() && cx.pointers_to(code.begin).len() == 1 && takes(cx, &code, DRAW_PARAMS);
    if ok { Ok(code.begin) } else { Err(Missing) }
}

/// The function that gives an element `HOVER`, and the one it gets the
/// element's fields from.
fn hover(cx: &Ctx, deref_mut: Option<u32>) -> Pick<(u32, u32)> {
    let deref_mut = deref_mut.ok_or(Missing)?;
    // mov r8d,HOVER
    let users: BTreeSet<u32> = functions_with(cx, &[&[0x41, 0xB8][..], &HOVER.to_le_bytes()].concat()).into_iter().collect();
    only(users.into_iter().filter_map(|f| {
        let code = cx.code(f)?;
        let [fields, _, _, set] = code.calls()[..] else { return None };
        let goes_to = |rva: u32, n: usize| cx.code(rva)?.tail_jump(n);
        let set = cx.code(set.target)?;
        let adds = set.ins.first().is_some_and(|i| i.mnemonic() == Mnemonic::Add && i.op0_register() == Register::RCX && i.try_immediate(1).ok() == Some(HOVER_FIELD));
        (goes_to(fields.target, 0) == Some(deref_mut) && adds && set.tail_jump(1).is_some() && takes(cx, &code, 1)).then_some((f, fields.target))
    }))
}

/// Gives an element a tooltip that is only a text: `(element, text, 0, 0, 0)`.
/// The text is moved out of its pointer. Discord has it several times, once
/// for each part of its program; any will do if they are the same code.
fn tooltip(cx: &Ctx, sites: &[(u32, u32)], fields: u32) -> Pick {
    let callers: BTreeSet<u32> = cx.real_sites(sites, fields).into_iter().filter_map(|at| Some(cx.pdata.containing(at)?.begin)).collect();
    let found: Vec<Code> = callers.into_iter().filter_map(|f| cx.code(f)).filter(|code| code.ins.len() < 0x60).filter(|code| {
        let boxes = code.calls().iter().any(|c| sets(code.args(c.index), Register::RCX, TOOLTIP_SIZE) && sets(code.args(c.index), Register::RDX, 8));
        let reads = |base: Option<Register>, at: u64, size: usize| {
            code.ins.iter().any(|i| i.op1_kind() == OpKind::Memory && base.is_none_or(|b| i.memory_base() == b) && i.memory_displacement64() == at && i.memory_size().size() == size)
        };
        let text = reads(Some(Register::RDX), 0, 16) && reads(Some(Register::RDX), 0x10, 8);
        boxes && text && reads(None, TOOLTIP_FIELD, 8) && takes(cx, code, 5)
    }).collect();
    let same = |a: &Code, b: &Code| {
        let operands = |c: &Code| {
            // Where a call goes, how far a jump, or what is read.
            let place = |i: &iced_x86::Instruction| match i.op0_kind() {
                OpKind::NearBranch64 if i.is_call_near() => i.near_branch64(),
                OpKind::NearBranch64 => i.near_branch64().wrapping_sub(c.begin as u64),
                _ => i.memory_displacement64(),
            };
            c.ins.iter().map(|i| (i.code(), i.op0_register(), i.op1_register(), i.memory_base(), place(i), i.try_immediate(1).ok())).collect::<Vec<_>>()
        };
        operands(a) == operands(b)
    };
    let first = found.first().ok_or(Missing)?;
    if found.iter().all(|c| same(first, c)) { Ok(first.begin) } else { Err(Ambiguous) }
}

/// Differs from `flex` only in the field: `(out, element) -> out`.
fn absolute(cx: &Ctx, flex: &Code, display: i64) -> Pick<Code> {
    let at = u32::try_from(display + POSITION_FROM_DISPLAY).map_err(|_| Missing)?;
    // mov byte [rax+at],1
    let users: BTreeSet<u32> = functions_with(cx, &[&[0xC6, 0x80][..], &at.to_le_bytes(), &[ABSOLUTE as u8]].concat()).into_iter().collect();
    let same = |code: &Code| {
        let calls = |c: &Code| c.calls().iter().map(|c| c.target).collect::<Vec<_>>();
        let shape = |c: &Code| c.ins.iter().map(|i| (i.code(), i.op0_register(), i.op1_register(), i.memory_base())).collect::<Vec<_>>();
        calls(code) == calls(flex) && shape(code) == shape(flex) && constants(code) == [(at as i64, 1, Some(ABSOLUTE))]
    };
    only(users.into_iter().filter_map(|f| cx.code(f)).filter(same))
}

/// Sets a distance from the parent's edge: `(out, element, pixels) -> out`.
/// It gets to the style on the way that `absolute` goes, and moves the
/// element as that does.
fn inset(cx: &Ctx, absolute: &Code, at: i64) -> Pick {
    let displacement = u32::try_from(at).map_err(|_| Missing)?;
    // mov [rax+at],rcx
    let users: BTreeSet<u32> = functions_with(cx, &[&[0x48, 0x89, 0x88][..], &displacement.to_le_bytes()].concat()).into_iter().collect();
    let moves = absolute.calls().first().ok_or(Missing)?.target;
    let style = |code: &Code, from: Register| {
        code.ins.windows(2).find_map(|w| {
            let load = |i: &iced_x86::Instruction, base| i.mnemonic() == Mnemonic::Mov && i.op0_register() == Register::RAX && i.op1_kind() == OpKind::Memory && i.memory_base() == base;
            (load(&w[0], from) && load(&w[1], Register::RAX)).then(|| (w[0].memory_displacement64(), w[1].memory_displacement64()))
        })
    };
    let way = style(absolute, Register::RDX).ok_or(Missing)?;
    only(users.into_iter().filter(|&f| {
        let Some(code) = cx.code(f) else { return false };
        let [first, second] = code.calls()[..] else { return false };
        let same_way = cx.code(first.target).is_some_and(|c| style(&c, Register::RCX) == Some(way));
        same_way && second.target == moves && sets(code.args(second.index), Register::R8, DIV_SIZE) && sets_pixels(&code, at)
    }))
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::super::super::kit::tests::{byte, image as kit_image, setter, DISPLAY};
    use super::*;
    use crate::report::Status::Found;
    use Op::{Call, Jmp, Lea};

    const RET: &[u8] = &[0xC3];
    /// Where the kit's fixture has the gap.
    const GAP: u32 = 0x120;
    const OURS: [&str; 7] = ["draw", "notice", "width", "height", "justify_center", "hover", "tooltip"];
    const NO_BAR: &[u8] = &[0x49, 0x83, 0x38, 0xFF]; // cmp qword [r8],-1
    const SHIFT: &[u8] = &[0x48, 0xC1, 0xE1, 0x20]; // shl rcx,20h

    fn r8d(value: u32) -> Op {
        with32(&[0x41, 0xB8], value, &[])
    }
    /// mov [rax+at],rcx
    fn rcx(at: u32) -> Op {
        with32(&[0x48, 0x89, 0x88], at, &[])
    }

    fn a_tooltip() -> Vec<Op> {
        vec![
            b(&[0x48, 0x83, 0xEC, 0x38, 0x8B, 0x44, 0x24, 0x60]), // sub rsp,38h; mov eax,[rsp+60h]
            b(&[0x48, 0x8B, 0x42, 0x10, 0x0F, 0x10, 0x02]),       // mov rax,[rdx+10h]; movups xmm0,[rdx]
            b(&[0x4C, 0x89, 0x4C, 0x24, 0x20, 0x44, 0x88, 0x44, 0x24, 0x28]), // r9 and r8b to the stack
            b(&[0x48, 0x89, 0x4C, 0x24, 0x30]),                   // and rcx
            b(&[0xB9, 0x60, 0, 0, 0, 0xBA, 8, 0, 0, 0]),          // mov ecx,60h; mov edx,8
            Call("other"),
            Call("fields"),
            with32(&[0x48, 0x8B, 0x80], 0xA0, &[]), // mov rax,[rax+0A0h]
            b(&[0x48, 0x83, 0xC4, 0x38, 0xC3]),
        ]
    }

    fn image() -> Image {
        let mut i = kit_image();
        let text = i.string(NOTICE);
        i.func(
            "notice",
            vec![
                b(&[0x56, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x89, 0xCE, 0x48, 0x8B, 0x02]), // rsi=rcx; rax=[rdx]
                b(&[0x90; 24]),
                b(NO_BAR),
                b(&[0x74, 0x1D]), // je end
                r8d(0x88),
                Call("other"),
                Lea(Reg::Rdx, text),
                r8d(0x88),
                Call("other"),
                b(&[0x48, 0x89, 0xF0, 0x48, 0x83, 0xC4, 0x20, 0x5E, 0xC3]), // end: mov rax,rsi
            ],
        );
        i.func("box", vec![Call("notice"), b(RET)]);
        i.func(
            "draw",
            vec![
                b(&[0x48, 0x83, 0xEC, 0x38, 0x49, 0x89, 0xCB]), // sub rsp,38h; mov r11,rcx
                b(&[0x48, 0x8B, 0x44, 0x24, 0x60, 0x48, 0x89, 0x44, 0x24, 0x20]), // the fifth
                b(&[0x48, 0x8B, 0x44, 0x24, 0x68, 0x48, 0x89, 0x44, 0x24, 0x28]), // and the sixth
                b(&[0x4D, 0x8B, 0x11, 0x4D, 0x8B, 0x10, 0x4C, 0x8B, 0x12]), // r10=[r9], [r8], [rdx]
                Call("box"),
                b(&[0x48, 0x83, 0xC4, 0x38, 0xC3]),
            ],
        );
        i.vtable(&[(0x18, "draw")]);

        i.leaf("fields", vec![Jmp("deref_mut")]);
        i.leaf("set_hover", vec![b(&[0x48, 0x83, 0xC1, 0x78]), Jmp("other")]); // add rcx,78h
        let hover = vec![b(&[0x48, 0x8B, 0x01]), Call("fields"), Call("other"), r8d(HOVER), Call("other"), Call("set_hover"), b(RET)];
        i.func("hover", hover);
        i.func("tooltip", a_tooltip());

        i.func("justify_center", setter(vec![byte(DISPLAY + 5, 4)]));
        i.func("width", setter(vec![b(SHIFT), rcx(GAP + 0x30)]));
        i.func("height", setter(vec![b(SHIFT), rcx(GAP + 0x38)]));
        i
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    /// Only these are lost, and their absence has no other effect.
    fn assert_lost(what: &str, lost: &[&str], change: impl Fn(&mut Image)) {
        let r = run(change);
        for name in OURS {
            assert_eq!(r.status(&format!("format-bar.{name}")) != Found, lost.contains(&name), "{what}: {name}");
        }
    }

    #[test]
    fn finds_all_but_what_needs_the_title_bar() {
        let r = run(|_| {});
        for name in OURS {
            r.assert_at(&format!("format-bar.{name}"), name);
        }
        for name in ["absolute", "top", "right", "left"] {
            assert_eq!(r.status(&format!("format-bar.{name}")), Missing);
        }
    }

    #[test]
    fn refuses_what_is_not_as_known() {
        assert_lost("another way to say no bar", &["notice"], |i| i.replace("notice", b(NO_BAR), b(&[0x49, 0x83, 0x38, 0x00])));
        assert_lost("two users of the bar", &["draw"], |i| i.func("box2", vec![Call("notice"), b(RET)]));
        assert_lost("two pointers to the drawing", &["draw"], |i| assert!(i.vtable(&[(0, "draw")]) > 0));
        assert_lost("active, not hover", &["hover", "tooltip"], |i| i.leaf("set_hover", vec![b(&[0x48, 0x83, 0xC1, 0x7F]), Jmp("other")]));
        assert_lost("other fields", &["hover", "tooltip"], |i| i.leaf("fields", vec![Jmp("other")]));
        assert_lost("not pixels", &["width"], |i| i.replace("width", b(SHIFT), b(&[0x90; 4])));
        assert_lost("two setters", &["height"], |i| i.func("height2", setter(vec![b(SHIFT), rcx(GAP + 0x38)])));
    }

    #[test]
    fn a_tooltip_may_be_there_twice_if_it_is_the_same() {
        let r = run(|i| i.func("tooltip2", a_tooltip()));
        r.assert_at("format-bar.tooltip", "tooltip");
        assert_lost("two kinds", &["tooltip"], |i| {
            i.func("tooltip2", a_tooltip());
            i.replace("tooltip2", b(&[0xB9, 0x60, 0, 0, 0, 0xBA, 8, 0, 0, 0]), b(&[0xB9, 0x60, 0, 0, 0, 0xBA, 8, 0, 0, 0, 0x90]));
        });
    }

    /// `mov rax,[from+8]; mov rax,[rax+arena]`, as the elements of one frame
    /// are reached.
    fn way(from_rdx: bool, arena: u32) -> [Op; 2] {
        [b(&[0x48, 0x8B, if from_rdx { 0x42 } else { 0x41 }, 8]), with32(&[0x48, 0x8B, 0x80], arena, &[])]
    }

    fn div_image() -> Image {
        let mut i = Image::default();
        let flag = |at| [way(true, 0x448).to_vec(), vec![byte(at, 1), r8d(0x88), Call("move"), b(RET)]].concat();
        let inset = |at| vec![b(&[0x48, 0x89, 0xD1]), Call("style"), b(SHIFT), rcx(at), r8d(0x88), Call("move"), b(RET)];
        i.func("move", vec![b(RET)]);
        i.func("style", [&way(false, 0x448)[..], &[b(RET)]].concat());
        i.func("other_style", [&way(false, 0x440)[..], &[b(RET)]].concat());
        i.func("flex", flag(0x177));
        i.func("absolute", flag(0x175));
        for (name, at) in [("top", 0x120), ("right", 0x128), ("bottom", 0x130), ("left", 0x138), ("of_another", 0x120)] {
            i.func(name, inset(at));
        }
        i.retarget("of_another", 0, "other_style");
        i
    }

    #[test]
    fn a_div_is_placed_by_its_own_setters() {
        let ask = |i: &Image| i.ask(|cx, at| (placing(cx, &cx.code(at["flex"]).unwrap(), 0x177, 0x110), ["absolute", "top", "right", "left"].map(|n| Ok(at[n]))));
        let (found, want) = ask(&div_image());
        assert_eq!(found, want);

        let mut i = div_image();
        i.retarget("absolute", 0, "style");
        assert_eq!(ask(&i).0, [Err(Missing); 4], "it does not move the element");
        let mut i = div_image();
        i.retarget("of_another", 0, "style");
        let (found, want) = ask(&i);
        assert_eq!(found, [want[0], Err(Ambiguous), want[2], want[3]]);
    }
}
