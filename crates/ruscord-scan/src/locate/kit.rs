//! The page parts: Discord's UI builder functions, read off the settings
//! placeholder ("This page isn't available here yet"), which uses twelve of
//! them in a fixed order, and four row helpers found by what they write.

use std::collections::{BTreeMap, BTreeSet};

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::code::{copies, last_write, lea_target, sets, stacks, Call, Code, Store, Value};
use super::{only, Ctx, Pick, Picks};
use crate::report::Status;

const PLACEHOLDER_ID: &str = "us-page-placeholder";

pub(super) const STRINGS: &[&str] = &[PLACEHOLDER_ID];

/// Every direct call of the placeholder, in address order. A name used twice
/// must be the same function each time, and two names two functions. `l10n` and
/// `clone` (of a string) have no role of their own.
const CALLS: [&str; 20] = [
    "kit.new", "kit.id", "kit.flex", "kit.flex_col", "kit.px", "kit.gap", // page
    "kit.new", "kit.role", "kit.attr", "kit.text_style", "kit.text_color", "kit.text", "kit.child", // title
    "kit.new", "kit.text_style", "kit.text_color", "l10n", "kit.text", "kit.child", // body
    "clone",
];

/// Size and alignment of an element, as passed to the allocator.
const ELEMENT_SIZE: u64 = 0x110;
const ELEMENT_ALIGN: u64 = 8;
/// The accessibility role of a heading.
const ROLE_HEADING: u64 = 0x25;
/// Bytes per entry of the text style table, and the entries Ruscord uses. The
/// function does no bounds check, so the ids must still mean these styles.
const STYLE_STRIDE: u32 = 40;
const STYLES: [(u32, &str); 4] =
    [(0x07, "heading-lg/semibold"), (0x0F, "body-sm/normal"), (0x12, "body-md/normal"), (0x13, "body-md/medium")];
const TITLE_STYLE: u64 = 0x07;
const BODY_STYLE: u64 = 0x12;
/// Tags of a string that is `&'static str`, which Ruscord builds, and `Arc<str>`.
const STRING_STATIC: u64 = 0x18;
const STRING_ARC: u64 = 0x19;
/// Tags of a child that is an element or a text.
const CHILD_ELEMENT: u64 = 0;
const CHILD_TEXT: u64 = 1;

/// Fields of the style struct, relative to the ones `flex` and `gap` write.
/// Alignment and justification are enums in the bytes after `display`.
const DIRECTION_FROM_DISPLAY: i64 = 1;
const ALIGN_ITEMS_FROM_DISPLAY: i64 = 2;
const JUSTIFY_FROM_DISPLAY: i64 = 5;
/// Whether what is too wide and too high shows.
const OVERFLOW_FROM_DISPLAY: [i64; 2] = [-7, -6];
const OVERFLOW_HIDDEN: u64 = 2;
const MIN_WIDTH_FROM_GAP: i64 = 0x40;
const MIN_HEIGHT_FROM_GAP: i64 = 0x48;
const FLEX_BASIS_FROM_GAP: i64 = 0x80;
/// A length that is no part of the whole, 0 %.
const NO_PART: u64 = 2;
/// Padding right, bottom, top and left, as they are written.
const PADDING_FROM_GAP: [i64; 4] = [-0x20, -0x10, -8, -0x18];
const RADIUS_FROM_GAP: i64 = -0x88;
const BORDER_FROM_GAP: i64 = -0xA8;
/// `Some(1.0)`, as a style keeps how much an element grows and shrinks.
const SOME_ONE: u64 = 0x3F80_0000_0000_0001;
const DISPLAY_FLEX: u64 = 1;
const DIRECTION_COLUMN: u64 = 1;
const ALIGN_START: u64 = 2;
const JUSTIFY_CENTER: u64 = 4;
const JUSTIFY_BETWEEN: u64 = 6;
/// Style setters are smaller than this; `flex_none`, the largest used, is 0x1D4.
const SETTER_MAX: u32 = 0x200;

/// What the row helpers are derived from.
#[derive(Clone, Copy, Default)]
pub(super) struct Style {
    /// Makes an element unique before it is changed; every setter starts with it.
    pub deref_mut: Option<u32>,
    pub display: Option<i64>,
    pub gap: Option<i64>,
}

pub(super) struct Kit {
    picks: Picks,
    style: Style,
}

pub(super) fn find(cx: &Ctx) -> Kit {
    let mut kit = Kit { picks: Picks::default(), style: Style::default() };
    let sets_id = |page: &Code| {
        page.calls().iter().any(|c| cx.passes_str(page.args(c.index), Register::RDX, Register::R8, PLACEHOLDER_ID))
    };
    let page = only(cx.functions_using(PLACEHOLDER_ID).into_iter().filter(sets_id));
    kit.picks.functions.insert("settings.placeholder", page.as_ref().map(|p| p.begin).map_err(|&s| s));
    if let Ok(page) = page {
        let calls = page.calls();
        if let Some(targets) = targets(&calls) {
            read_page(cx, &page, &calls, &targets, &mut kit);
        }
    }
    kit
}

/// Which function each name of `CALLS` is, if the calls fit that order.
fn targets(calls: &[Call]) -> Option<BTreeMap<&'static str, u32>> {
    if calls.len() != CALLS.len() {
        return None;
    }
    let mut targets = BTreeMap::new();
    for (name, call) in CALLS.into_iter().zip(calls) {
        if *targets.entry(name).or_insert(call.target) != call.target {
            return None;
        }
    }
    let distinct: BTreeSet<u32> = targets.values().copied().collect();
    (distinct.len() == targets.len()).then_some(targets)
}

/// Checks each part by the arguments the page gives it and by its own code.
fn read_page(cx: &Ctx, page: &Code, calls: &[Call], targets: &BTreeMap<&'static str, u32>, kit: &mut Kit) {
    // Arguments of the `nth` call (from 0) to the part `name`.
    let args = |name: &str, nth: usize| {
        let mut of_name = CALLS.iter().zip(calls).filter(|(n, _)| **n == name);
        of_name.nth(nth).map_or(&[][..], |(_, call)| page.args(call.index))
    };
    let code = |name: &str| cx.code(targets[name]);
    let calls_of = |name: &str| -> Vec<u32> {
        code(name).map_or(Vec::new(), |c| c.calls().iter().map(|call| call.target).collect())
    };
    let first_call = |name: &str| calls_of(name).first().copied();
    let stores = |name: &str| code(name).map_or(Vec::new(), |c| c.object_stores());
    let mut put = |name: &'static str, ok: bool| {
        kit.picks.functions.insert(name, if ok { Ok(targets[name]) } else { Err(Status::Missing) });
    };

    put("kit.new", code("kit.new").is_some_and(|c| allocates_element(cx, c)));

    let deref_mut = first_call("kit.flex").filter(|&d| first_call("kit.flex_col") == Some(d));
    let changes_element = |name: &str| deref_mut.is_some() && first_call(name) == deref_mut;
    let new_string = first_call("kit.id");

    put(
        "kit.id",
        cx.passes_str(args("kit.id", 0), Register::RDX, Register::R8, PLACEHOLDER_ID)
            && deref_mut.is_some_and(|d| calls_of("kit.id").iter().skip(1).any(|&c| c == d)),
    );

    let display = match stores("kit.flex")[..] {
        [s] if s.constant() == (s.offset, 1, Some(DISPLAY_FLEX)) => Some(s.offset),
        _ => None,
    };
    let column = display.map(|x| (x + DIRECTION_FROM_DISPLAY, 1, Some(DIRECTION_COLUMN)));
    let is_column = matches!(stores("kit.flex_col")[..], [s] if Some(s.constant()) == column);
    // The two prove each other: neighbouring fields, set by twin functions.
    let display = display.filter(|_| is_column && deref_mut.is_some());
    put("kit.flex", display.is_some());
    put("kit.flex_col", display.is_some());

    put("kit.px", sets(args("kit.px", 0), Register::CL, 8) && code("kit.px").is_some_and(|c| scales_u8(&c)));

    let gap = match stores("kit.gap")[..] {
        [row, column]
            if (row.size, column.size) == (8, 8)
                && column.offset == row.offset + 8
                && matches!(row.value, Value::Reg(_))
                && row.value == column.value =>
        {
            Some(row.offset)
        }
        _ => None,
    };
    let gap = gap.filter(|_| changes_element("kit.gap") && copies(args("kit.gap", 0), Register::XMM1, Register::XMM0));
    put("kit.gap", gap.is_some());

    put(
        "kit.role",
        sets(args("kit.role", 0), Register::DL, ROLE_HEADING)
            && changes_element("kit.role")
            && matches!(stores("kit.role")[..], [Store { size: 1, value: Value::Reg(_), .. }]),
    );

    let attr = args("kit.attr", 0);
    let value = last_write(attr, Register::R9).and_then(lea_target);
    put(
        "kit.attr",
        cx.passes_str(attr, Register::RDX, Register::R8, "aria-level")
            && value.is_some_and(|at| cx.bytes(at, 1) == Some(b"2"))
            && stacks(attr, Some(0x20), 8, 1)
            && changes_element("kit.attr")
            && new_string.is_some_and(|n| calls_of("kit.attr").contains(&n)),
    );

    put(
        "kit.text_style",
        sets(args("kit.text_style", 0), Register::DX, TITLE_STYLE)
            && sets(args("kit.text_style", 1), Register::DX, BODY_STYLE)
            && calls_of("kit.text_style").last().and_then(|&t| cx.code(t)).is_some_and(|c| uses_known_styles(cx, &c)),
    );

    let theme = [0, 1].map(|nth| theme_color(args("kit.text_color", nth)));
    let colors = match theme {
        [Some((theme, strong)), Some((also, muted))]
            if theme == also && strong != muted && copies(page.args(calls[0].index), theme, Register::RDX) =>
        {
            Some((strong, muted))
        }
        _ => None,
    };
    let converts = match calls_of("kit.text_color")[..] {
        [convert, set] => swaps_bytes(cx, convert) && cx.code(set).and_then(|c| Some(c.calls().first()?.target)) == deref_mut,
        _ => false,
    };
    put("kit.text_color", colors.is_some() && converts && deref_mut.is_some());

    // Both end in the same push of a child, tagged text or element.
    let pushes = |name: &str, tag: u64| {
        let c = code(name)?;
        let calls = c.calls();
        let push = calls.last().filter(|p| calls.len() == 2 && stacks(c.args(p.index), None, 4, tag))?;
        changes_element(name).then_some(push.target)
    };
    let push = pushes("kit.text", CHILD_TEXT).filter(|&p| pushes("kit.child", CHILD_ELEMENT) == Some(p));
    let takes_string = code("kit.text").is_some_and(|c| c.calls().first().is_some_and(|f| copies_string(c.args(f.index))));
    let known_strings = code("clone").is_some_and(|c| clones_string(&c));
    put("kit.text", push.is_some() && takes_string && known_strings);
    put("kit.child", push.is_some() && copies(args("kit.child", 0), Register::RDX, Register::RAX));

    if let Some((strong, muted)) = colors {
        kit.picks.constants.extend([("theme.text_strong".into(), strong), ("theme.text_muted".into(), muted)]);
    }
    kit.style = Style { deref_mut, display, gap };
}

impl Kit {
    pub fn placeholder(&self) -> Pick {
        self.picks.functions.get("settings.placeholder").copied().unwrap_or(Err(Status::Missing))
    }

    pub fn style(&self) -> Style {
        self.style
    }

    pub fn callers_of(&self) -> Option<u32> {
        self.style.deref_mut
    }

    /// `sites`: every direct call to `callers_of`, among others. The row helpers
    /// are setters, so they are all among its callers.
    pub fn finish(self, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        out.functions.extend(self.picks.functions);
        out.constants.extend(self.picks.constants);
        let Style { deref_mut: Some(deref_mut), display, gap } = self.style else { return };

        let setters: Vec<(u32, Vec<Store>)> = setters(cx, sites, deref_mut).iter().map(|c| (c.begin, c.object_stores())).collect();
        let put = |out: &mut Picks, name: &'static str, fits: &dyn Fn(&[Store]) -> bool| {
            out.functions.insert(name, only(setters.iter().filter(|(_, s)| fits(s)).map(|&(begin, _)| begin)));
        };
        let sets_one = |stores: &[Store], want| matches!(stores, [s] if s.constant() == want);

        if let Some(x) = display {
            put(out, "kit.items_start", &|s| sets_one(s, (x + ALIGN_ITEMS_FROM_DISPLAY, 1, Some(ALIGN_START))));
            put(out, "kit.justify_center", &|s| sets_one(s, (x + JUSTIFY_FROM_DISPLAY, 1, Some(JUSTIFY_CENTER))));
            put(out, "kit.justify_between", &|s| sets_one(s, (x + JUSTIFY_FROM_DISPLAY, 1, Some(JUSTIFY_BETWEEN))));

            // Discord's limit of lines is `Some(n)`, and hides what is beyond it.
            let hidden = OVERFLOW_FROM_DISPLAY.map(|at| (x + at, 1, Some(OVERFLOW_HIDDEN)));
            let hides = |f: u32| setters.iter().any(|(begin, s)| *begin == f && s.iter().map(Store::constant).eq(hidden));
            let limits = |(_, s): &&(u32, Vec<Store>)| {
                matches!(s[..], [some, lines]
                    if some.constant() == (some.offset, 8, Some(1))
                        && (lines.offset, lines.size) == (some.offset + 8, 8)
                        && matches!(lines.value, Value::Reg(_)))
            };
            let last_hides = |f: &u32| cx.code(*f).is_some_and(|c| c.calls().iter().skip(1).any(|call| hides(call.target)));
            let clamp = only(setters.iter().filter(limits).map(|&(begin, _)| begin).filter(last_hides));
            out.functions.insert("kit.line_clamp", clamp);
        }
        let dots = |f: &u32| cx.code(*f).is_some_and(|c| c.ins.iter().any(|i| copies_dots(cx, i)));
        out.functions.insert("kit.ellipsis", only(setters.iter().map(|&(begin, _)| begin).filter(dots)));
        if let Some(y) = gap {
            put(out, "kit.min_w_0", &|s| sets_one(s, (y + MIN_WIDTH_FROM_GAP, 8, Some(0))));
            // A number of pixels comes in xmm1.
            let pixels = |f: &u32| cx.code(*f).is_some_and(|c| c.ins.iter().take_while(|i| !i.is_call_near()).any(keeps_xmm1));
            let min_height = setters.iter().filter(|(_, s)| sets_one(s, (y + MIN_HEIGHT_FROM_GAP, 8, None))).map(|&(begin, _)| begin);
            out.functions.insert("kit.min_height", only(min_height.filter(pixels)));
            // Grow and shrink become `Some(0.0)`: tag 1, and 0 in the upper half.
            put(out, "kit.flex_none", &|s| {
                matches!(s, [grow, shrink, basis]
                    if grow.constant() == (grow.offset, 8, Some(1))
                        && shrink.constant() == (grow.offset + 8, 8, Some(1))
                        && (basis.offset, basis.size) == (y + FLEX_BASIS_FROM_GAP, 8))
            });
            // It starts from nothing. `flex_auto` is the same but starts from what
            // is inside, so parts of a row would differ in width.
            put(out, "kit.flex_1", &|s| {
                matches!(s, [grow, shrink, basis]
                    if matches!(grow.value, Value::Reg(_))
                        && (grow.size, shrink.size, shrink.value) == (8, 8, grow.value)
                        && shrink.offset == grow.offset + 8
                        && basis.constant() == (y + FLEX_BASIS_FROM_GAP, 8, Some(NO_PART)))
            });
            put(out, "kit.padding", &|s| {
                s.iter().map(|s| (s.offset, s.size)).eq(PADDING_FROM_GAP.map(|at| (y + at, 8)))
                    && s.iter().all(|side| matches!(side.value, Value::Reg(_)) && side.value == s[0].value)
            });
            // Each side or corner is a tag, 0 for a length, and the length.
            let sides = |s: &[Store], at: i64| {
                let want = (0..4).flat_map(|n| [(at + n * 8, 4, Some(0)), (at + n * 8 + 4, 4, None)]);
                s.iter().map(Store::constant).eq(want) && s.iter().skip(1).step_by(2).all(|side| side.value == s[1].value)
            };
            put(out, "kit.rounded", &|s| sides(s, y + RADIUS_FROM_GAP));
            put(out, "kit.border_width", &|s| sides(s, y + BORDER_FROM_GAP));
            // By how much it grows is not in the stores.
            if let Some(pick) = out.functions.get_mut("kit.flex_1") {
                let grows_by_one = |&f: &u32| cx.code(f).is_some_and(|c| c.ins.iter().any(|i| i.try_immediate(1).ok() == Some(SOME_ONE)));
                *pick = pick.and_then(|f| if grows_by_one(&f) { Ok(f) } else { Err(Status::Missing) });
            }
        }
    }
}

/// The small functions that change an element: all start with `deref_mut`.
pub(super) fn setters(cx: &Ctx, sites: &[(u32, u32)], deref_mut: u32) -> Vec<Code> {
    let small = |f: &crate::pdata::Func| f.end - f.begin < SETTER_MAX;
    let callers: BTreeSet<u32> = sites
        .iter()
        .filter(|&&(_, target)| target == deref_mut)
        .filter_map(|&(at, _)| Some(cx.pdata.containing(at).filter(small)?.begin))
        .collect();
    let codes = callers.into_iter().filter_map(|begin| cx.code(begin));
    codes.filter(|c| c.calls().first().is_some_and(|first| first.target == deref_mut)).collect()
}

/// Allocates one element, directly or behind a `jmp`.
fn allocates_element(cx: &Ctx, code: Code) -> bool {
    let code = match code.ins[..] {
        [jmp] if jmp.is_jmp_short_or_near() => u32::try_from(jmp.near_branch64()).ok().and_then(|t| cx.code(t)),
        _ => Some(code),
    };
    code.is_some_and(|c| {
        c.calls().iter().any(|call| {
            let args = c.args(call.index);
            sets(args, Register::RCX, ELEMENT_SIZE) && sets(args, Register::RDX, ELEMENT_ALIGN)
        })
    })
}

/// `n as f32 * scale`: takes only cl, reads the scale from thread-local
/// storage, and calls nothing.
fn scales_u8(code: &Code) -> bool {
    let has = |fits: &dyn Fn(&Instruction) -> bool| code.ins.iter().any(fits);
    code.calls().is_empty()
        && code.ins.first().is_some_and(|i| i.mnemonic() == Mnemonic::Movzx && i.op1_register() == Register::CL)
        && has(&|i| i.mnemonic() == Mnemonic::Cvtsi2ss && i.op0_register() == Register::XMM0)
        && has(&|i| i.memory_segment() == Register::GS)
        && has(&|i| i.mnemonic() == Mnemonic::Mulss && i.op0_register() == Register::XMM0)
        && code.ins.last().is_some_and(|i| i.mnemonic() == Mnemonic::Ret)
}

pub(super) fn keeps_xmm1(i: &Instruction) -> bool {
    matches!(i.mnemonic(), Mnemonic::Movaps | Mnemonic::Movdqa) && i.op1_register() == Register::XMM1
}

/// Reads a constant string that says "…" and is never freed.
fn copies_dots(cx: &Ctx, i: &Instruction) -> bool {
    let read = i.mnemonic() == Mnemonic::Movups && i.is_ip_rel_memory_operand();
    let Some(at) = read.then(|| i.ip_rel_memory_address()).and_then(|a| u32::try_from(a).ok()) else { return false };
    cx.bytes(at, 1) == Some(&[STRING_STATIC as u8]) && at.checked_add(8).and_then(|s| cx.str_at(s)) == Some("…".as_bytes())
}

/// Uses a table whose entries are still the styles Ruscord asks for by number.
fn uses_known_styles(cx: &Ctx, code: &Code) -> bool {
    code.ins.iter().filter_map(lea_target).any(|table| {
        STYLES.iter().all(|&(id, name)| {
            table.checked_add(id * STYLE_STRIDE).and_then(|entry| cx.str_at(entry)) == Some(name.as_bytes())
        })
    })
}

/// The register and offset a colour argument is loaded from.
fn theme_color(args: &[Instruction]) -> Option<(Register, u32)> {
    let load = last_write(args, Register::EDX)?;
    let is_field = load.mnemonic() == Mnemonic::Mov
        && load.op1_kind() == OpKind::Memory
        && load.memory_size().size() == 4
        && load.memory_index() == Register::None
        && !load.is_ip_rel_memory_operand();
    let offset = u32::try_from(load.memory_displacement64()).ok()?;
    (is_field && offset % 4 == 0).then_some((load.memory_base(), offset))
}

/// Turns 0xRRGGBBAA into bytes, in the function itself or one it calls.
fn swaps_bytes(cx: &Ctx, rva: u32) -> bool {
    let has_swap = |c: &Code| c.ins.iter().any(|i| i.mnemonic() == Mnemonic::Bswap);
    cx.code(rva).is_some_and(|c| {
        has_swap(&c) || c.calls().iter().filter_map(|call| cx.code(call.target)).any(|callee| has_swap(&callee))
    })
}

/// Reads all 24 bytes behind rdx: the string is moved in, not borrowed.
fn copies_string(ins: &[Instruction]) -> bool {
    let reads = |offset: u64, size: usize| {
        ins.iter().any(|i| {
            i.op1_kind() == OpKind::Memory
                && i.memory_base() == Register::RDX
                && i.memory_displacement64() == offset
                && i.memory_size().size() == size
        })
    };
    reads(0, 16) && reads(16, 8)
}

/// Knows the static and the reference-counted string by their tags.
fn clones_string(code: &Code) -> bool {
    let writes = |tag| code.ins.iter().any(|i| sets(std::slice::from_ref(i), Register::AL, tag));
    let counts = code.ins.iter().any(|i| i.has_lock_prefix() && i.mnemonic() == Mnemonic::Inc);
    writes(STRING_STATIC) && writes(STRING_ARC) && counts
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::super::ROLES;
    use crate::report::Status::{Ambiguous, Found, Missing};
    use Op::{Call, Jmp, Lea};

    const RET: &[u8] = &[0xC3];
    /// Offsets the fixture uses, unlike the real ones, so nothing is hard-coded.
    pub(in crate::locate) const DISPLAY: u32 = 0x187;
    const GAP: u32 = 0x120;

    /// A style setter: `deref_mut`, then the given stores through rax.
    pub(in crate::locate) fn setter(stores: Vec<Op>) -> Vec<Op> {
        [vec![b(&[0x48, 0x89, 0x4D, 0xF8, 0x48, 0x8D, 0x4D, 0xF8]), Call("deref_mut")], stores, vec![b(&[0x48, 0x8B, 0x45, 0xF8, 0xC3])]]
            .concat()
    }

    /// `mov byte ptr [rax+off], value`
    pub(in crate::locate) fn byte(off: u32, value: u8) -> Op {
        with32(&[0xC6, 0x80], off, &[value])
    }

    /// `mov qword ptr [rax+off], value`
    fn qword(off: u32, value: u32) -> Op {
        with32(&[0x48, 0xC7, 0x80], off, &value.to_le_bytes())
    }

    /// `mov [rax+off], rcx`
    fn rcx(off: u32) -> Op {
        with32(&[0x48, 0x89, 0x88], off, &[])
    }

    /// `px` for all four sides or corners from `off` on: tag 0 and xmm6 each.
    fn sides(off: u32) -> Vec<Op> {
        (0..4).flat_map(|n| [with32(&[0xC7, 0x80], off + n * 8, &[0; 4]), with32(&[0xF3, 0x0F, 0x11, 0xB0], off + n * 8 + 4, &[])]).collect()
    }

    /// `mov rcx, 1.0f32 with the tag of Some`
    const ONE: &[u8] = &[0x48, 0xB9, 1, 0, 0, 0, 0, 0, 0x80, 0x3F];

    /// `mov edx, [rsi+off]`: a colour read from the theme.
    fn color(off: u32) -> Op {
        with32(&[0x8B, 0x96], off, &[])
    }

    pub(in crate::locate) fn image() -> Image {
        let mut i = Image::default();
        let anchor = i.string("us-page-placeholder");
        let (aria, two) = (i.string("aria-level2"), i.string("2"));
        let mut names: Vec<String> = (0..0x26).map(|n| format!("style {n}")).collect();
        for (id, name) in [(7, "heading-lg/semibold"), (0xF, "body-sm/normal"), (0x12, "body-md/normal"), (0x13, "body-md/medium")] {
            names[id] = name.into();
        }
        let styles = i.str_table(40, &names);

        let to_rcx = || b(&[0x48, 0x89, 0xC1]); // mov rcx, rax
        let to_rdx = || b(&[0x48, 0x89, 0xC2]); // mov rdx, rax
        let local = || b(&[0x48, 0x8D, 0x55, 0xB0]); // lea rdx, [rbp-50h]
        i.func(
            "page",
            vec![
                b(&[0x48, 0x89, 0xD6]), // mov rsi, rdx
                Call("new"),
                Lea(Reg::Rdx, anchor),
                b(&[0x41, 0xB8, 0x13, 0, 0, 0]), // mov r8d, 13h
                to_rcx(),
                Call("id"),
                to_rcx(),
                Call("flex"),
                to_rcx(),
                Call("flex_col"),
                b(&[0xB1, 8]), // mov cl, 8
                Call("px"),
                b(&[0x0F, 0x28, 0xC8]), // movaps xmm1, xmm0
                Call("gap"),
                Call("new"),
                to_rcx(),
                b(&[0xB2, 0x25]), // mov dl, 25h
                Call("role"),
                b(&[0x48, 0xC7, 0x44, 0x24, 0x20, 1, 0, 0, 0]), // mov qword [rsp+20h], 1
                Lea(Reg::Rdx, aria),
                Lea(Reg::R9, two),
                b(&[0x41, 0xB8, 0x0A, 0, 0, 0]), // mov r8d, 0Ah
                Call("attr"),
                b(&[0x66, 0xBA, 7, 0]), // mov dx, 7
                Call("text_style"),
                color(0x40),
                Call("text_color"),
                local(),
                Call("text"),
                to_rdx(),
                Call("child"),
                Call("new"),
                b(&[0x66, 0xBA, 0x12, 0]), // mov dx, 12h
                Call("text_style"),
                color(0x30),
                Call("text_color"),
                Call("l10n"),
                local(),
                Call("text"),
                to_rdx(),
                Call("child"),
                b(RET),
                Call("clone"),
            ],
        );
        for name in ["other", "l10n", "deref_mut", "smol_new", "push"] {
            i.func(name, vec![b(RET)]);
        }
        i.leaf("new", vec![Jmp("new_box")]);
        i.func("new_box", vec![b(&[0xB9, 0x10, 1, 0, 0, 0xBA, 8, 0, 0, 0]), Call("other"), b(RET)]);
        i.func("id", vec![Call("smol_new"), Call("deref_mut"), b(RET)]);
        i.func("flex", setter(vec![byte(DISPLAY, 1)]));
        i.func("flex_col", setter(vec![byte(DISPLAY + 1, 1)]));
        i.leaf(
            "px",
            vec![b(&[
                0x0F, 0xB6, 0xC1, // movzx eax, cl
                0xF3, 0x0F, 0x2A, 0xC0, // cvtsi2ss xmm0, eax
                0x65, 0x48, 0x8B, 0x0C, 0x25, 0x58, 0, 0, 0, // mov rcx, gs:[58h]
                0xF3, 0x0F, 0x59, 0x80, 0x8C, 0x30, 0, 0, // mulss xmm0, [rax+308Ch]
                0xC3,
            ])],
        );
        i.func("gap", setter(vec![rcx(GAP), rcx(GAP + 8)]));
        i.func("role", setter(vec![with32(&[0x88, 0x98], 0xFB, &[])])); // mov [rax+0FBh], bl
        i.func("attr", vec![Call("deref_mut"), Call("other"), Call("smol_new"), b(RET)]);
        i.func("text_style", vec![Call("other"), Call("apply_style"), b(RET)]);
        i.func("apply_style", vec![Lea(Reg::R13, styles), b(RET)]);
        i.func("text_color", vec![Call("to_hsla"), Call("set_color"), b(RET)]);
        i.func("to_hsla", vec![Call("swap"), b(RET)]);
        i.leaf("swap", vec![b(&[0x0F, 0xCA, 0xC3])]); // bswap edx; ret
        i.func("set_color", setter(vec![]));
        let tag = |kind: u8| b(&[0xC7, 0x45, 0xA0, kind, 0, 0, 0]); // mov dword [rbp-60h], kind
        i.func("text", vec![b(&[0x48, 0x8B, 0x42, 0x10, 0x0F, 0x10, 0x02]), Call("deref_mut"), tag(1), Call("push"), b(RET)]);
        i.func("child", vec![Call("deref_mut"), tag(0), Call("push"), b(RET)]);
        i.func("clone", vec![b(&[0xB0, 0x18, 0xF0, 0x49, 0xFF, 0x00, 0xB0, 0x19, 0xC3])]);

        i.func("items_start", setter(vec![byte(DISPLAY + 2, 2)]));
        i.func("items_center", setter(vec![byte(DISPLAY + 2, 4)]));
        i.func("justify_center", setter(vec![byte(DISPLAY + 5, 4)]));
        i.func("justify_between", setter(vec![byte(DISPLAY + 5, 6)]));
        i.func("min_w_0", setter(vec![qword(GAP + 0x40, 0)]));
        i.func("min_height", min_height(&[0x0F, 0x28, 0xF1])); // movaps xmm6,xmm1
        i.func("min_height_full", min_height(&[0x90]));
        i.func("flex_none", setter(vec![qword(0x58, 1), qword(0x60, 1), rcx(GAP + 0x80)]));
        i.func("flex_auto", setter(vec![b(ONE), rcx(0x58), rcx(0x60), rcx(GAP + 0x80)]));
        i.func("flex_1", setter(vec![b(ONE), rcx(0x58), rcx(0x60), qword(GAP + 0x80, 2)]));
        i.func("padding", setter([0x20, 0x10, 8, 0x18].map(|at| rcx(GAP - at)).to_vec()));
        i.func("padding_x", setter(vec![rcx(GAP - 8), rcx(GAP - 0x18)]));
        i.func("rounded", setter(sides(GAP - 0x88)));
        i.func("border_width", setter(sides(GAP - 0xA8)));
        i.func("hides", setter(vec![byte(DISPLAY - 7, 2), byte(DISPLAY - 6, 2)]));
        i.func("line_clamp", line_clamp("hides"));
        let dots = i.string("\u{2026}");
        let ops = ellipsis(&mut i, dots, 0x18);
        i.func("ellipsis", ops);
        i
    }

    fn min_height(first: &[u8]) -> Vec<Op> {
        [vec![b(first)], setter(vec![rcx(GAP + 0x48)])].concat()
    }

    /// `[+10h] = Some(rsi)`, and it calls `last`.
    fn line_clamp(last: &'static str) -> Vec<Op> {
        [setter(vec![qword(0x10, 1), with32(&[0x48, 0x89, 0xB0], 0x18, &[])]), vec![Call(last), b(RET)]].concat()
    }

    /// Copies a constant string of three bytes into the style.
    fn ellipsis(i: &mut Image, text: u32, tag: u64) -> Vec<Op> {
        let string = i.words(&[tag, Image::pointer(text), 3]);
        setter(vec![Op::Rip(&[0x0F, 0x10, 0x05], string), b(&[0x0F, 0x11, 0x40, 0x28])]) // movups [rax+28h],xmm0
    }

    const HELPERS: [&str; 12] = [
        "kit.items_start",
        "kit.justify_center",
        "kit.justify_between",
        "kit.min_w_0",
        "kit.flex_none",
        "kit.flex_1",
        "kit.padding",
        "kit.rounded",
        "kit.border_width",
        "kit.min_height",
        "kit.line_clamp",
        "kit.ellipsis",
    ];

    /// The roles of this file; the other `kit` ones belong to `pages` and `controls`.
    fn kit_roles() -> impl Iterator<Item = &'static str> {
        const OTHERS: [&str; 5] = ["kit.page_frame", "kit.switch_row", "kit.on_click", "kit.cursor_pointer", "kit.opacity"];
        ROLES.iter().copied().filter(|r| r.starts_with("kit.") && !OTHERS.contains(r))
    }

    fn assert_kit_missing(r: &Run) {
        for role in kit_roles() {
            assert_eq!(r.status(role), Missing, "{role}");
        }
        assert!(r.located.constants.is_empty());
    }

    #[test]
    fn finds_the_placeholder_and_every_part() {
        let r = image().locate();
        r.assert_at("settings.placeholder", "page");
        for role in kit_roles() {
            r.assert_at(role, role.strip_prefix("kit.").unwrap());
        }
        assert_eq!(r.get("kit.new").size, None);
        assert_eq!(r.get("kit.px").size, None);
        assert_eq!(r.get("kit.px").prologue[..3], [0x0F, 0xB6, 0xC1]);
        let constants: Vec<_> = r.located.constants.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        assert_eq!(constants, [("theme.text_muted", 0x30), ("theme.text_strong", 0x40)]);
    }

    #[test]
    fn changed_call_order_makes_the_kit_missing() {
        // The second `new` goes elsewhere: calls 1, 7 and 14 no longer agree.
        let mut i = image();
        i.retarget("page", 6, "other");
        let r = i.locate();
        r.assert_at("settings.placeholder", "page");
        assert_kit_missing(&r);

        let mut i = image();
        i.ops("page").insert(1, Call("other"));
        assert_kit_missing(&i.locate());

        // Two parts folded into one function cannot be told apart.
        let mut i = image();
        i.retarget("page", 3, "flex");
        assert_kit_missing(&i.locate());
    }

    #[test]
    fn two_placeholders_are_ambiguous() {
        let mut i = image();
        let page = i.ops("page").clone();
        i.func("page2", page);
        let r = i.locate();
        assert_eq!(r.status("settings.placeholder"), Ambiguous);
        assert!(kit_roles().all(|role| r.get(role).rva.is_none()));
        assert!(r.located.constants.is_empty());
    }

    #[test]
    fn no_placeholder_is_missing() {
        let mut i = image();
        i.remove("page");
        let r = i.locate();
        assert_eq!(r.status("settings.placeholder"), Missing);
        assert_kit_missing(&r);
    }

    #[test]
    fn a_part_that_does_something_else_is_missing_alone() {
        type Change = (&'static str, fn(&mut Image));
        let changes: [Change; 9] = [
            ("kit.new", |i| i.replace("new_box", b(&[0xB9, 0x10, 1, 0, 0, 0xBA, 8, 0, 0, 0]), b(&[0xB9, 0x20, 1, 0, 0, 0xBA, 8, 0, 0, 0]))),
            ("kit.px", |i| i.replace("page", b(&[0xB1, 8]), b(&[0xB2, 8]))),
            ("kit.gap", |i| i.replace("page", b(&[0x0F, 0x28, 0xC8]), b(&[0x0F, 0x28, 0xD0]))),
            ("kit.role", |i| i.replace("page", b(&[0xB2, 0x25]), b(&[0xB2, 0x26]))),
            ("kit.attr", |i| i.replace("page", b(&[0x41, 0xB8, 0x0A, 0, 0, 0]), b(&[0x41, 0xB8, 0x0B, 0, 0, 0]))),
            ("kit.text_style", |i| i.replace("page", b(&[0x66, 0xBA, 7, 0]), b(&[0x66, 0xBA, 6, 0]))),
            ("kit.text_color", |i| i.leaf("swap", vec![b(RET)])),
            ("kit.text", |i| i.func("clone", vec![b(&[0xB0, 0x18, 0xF0, 0x49, 0xFF, 0x00, 0xB0, 0x1A, 0xC3])])),
            ("kit.id", |i| i.func("id", vec![Call("smol_new"), b(RET)])),
        ];
        // `gap` also gives the offset most of the row helpers are derived from.
        let follows = |role: &str| if role == "kit.gap" { &HELPERS[3..10] } else { &[] };
        for (changed, change) in changes {
            let mut i = image();
            change(&mut i);
            let r = i.locate();
            for role in kit_roles() {
                let want = if role == changed || follows(changed).contains(&role) { Missing } else { Found };
                assert_eq!(r.status(role), want, "{role} after changing {changed}");
            }
        }
    }

    #[test]
    fn style_table_with_other_names_is_missing() {
        let mut i = image();
        let table = i.str_table(40, &vec!["heading".to_string(); 0x26]);
        i.func("apply_style", vec![Lea(Reg::R13, table), b(RET)]);
        assert_eq!(i.locate().status("kit.text_style"), Missing);
    }

    #[test]
    fn theme_offsets_need_the_theme_argument() {
        let mut i = image();
        i.replace("page", b(&[0x48, 0x89, 0xD6]), b(&[0x48, 0x89, 0xCE])); // mov rsi, rcx
        let r = i.locate();
        assert_eq!(r.status("kit.text_color"), Missing);
        assert!(r.located.constants.is_empty());
    }

    #[test]
    fn a_missing_row_helper_leaves_the_rest() {
        for missing in HELPERS {
            let mut i = image();
            i.remove(missing.strip_prefix("kit.").unwrap());
            let r = i.locate();
            for role in kit_roles() {
                assert_eq!(r.status(role), if role == missing { Missing } else { Found }, "{role} without {missing}");
            }
        }
    }

    #[test]
    fn card_helpers_must_treat_all_sides_alike() {
        let mut i = image();
        i.func("padding", setter([0x20, 0x10, 8].map(|at| rcx(GAP - at)).to_vec()));
        i.func("rounded", setter(sides(GAP - 0x88)[..6].to_vec()));
        i.func("border_width", setter(sides(GAP - 0xA0)));
        i.func("flex_1", setter(vec![rcx(0x58), rcx(0x60), qword(GAP + 0x80, 2)])); // by what?
        let r = i.locate();
        for role in &HELPERS[5..9] {
            assert_eq!(r.status(role), Missing, "{role}");
        }
        assert_eq!(r.status("kit.flex_none"), Found);
    }

    #[test]
    fn the_line_limit_must_also_hide_the_rest() {
        let mut i = image();
        i.func("line_clamp", line_clamp("other"));
        assert_eq!(i.locate().status("kit.line_clamp"), Missing);
        let mut i = image();
        i.func("hides", setter(vec![byte(DISPLAY - 7, 2)])); // one direction only
        assert_eq!(i.locate().status("kit.line_clamp"), Missing);
        let mut i = image();
        i.replace("line_clamp", qword(0x10, 1), qword(0x10, 0));
        assert_eq!(i.locate().status("kit.line_clamp"), Missing);
    }

    #[test]
    fn the_ellipsis_must_be_dots_that_are_never_freed() {
        for (text, tag) in [("...", 0x18), ("\u{2026}", 0x19)] {
            let mut i = image();
            let text = i.string(text);
            let ops = ellipsis(&mut i, text, tag);
            i.func("ellipsis", ops);
            assert_eq!(i.locate().status("kit.ellipsis"), Missing);
        }
    }

    #[test]
    fn two_matching_row_helpers_are_ambiguous() {
        let mut i = image();
        i.func("items_start2", setter(vec![byte(DISPLAY + 2, 2)]));
        let r = i.locate();
        assert_eq!(r.status("kit.items_start"), Ambiguous);
        assert_eq!(r.get("kit.items_start").rva, None);
        assert_eq!(r.status("kit.justify_between"), Found);
    }

    #[test]
    fn row_helpers_must_only_do_their_one_thing() {
        let mut i = image();
        i.func("min_w_0", setter(vec![qword(GAP + 0x40, 0), qword(GAP + 0x48, 0)]));
        assert_eq!(i.locate().status("kit.min_w_0"), Missing);
        // Same store, but not on an element: it never calls deref_mut.
        let mut i = image();
        i.func("min_w_0", vec![Call("other"), qword(GAP + 0x40, 0), b(RET)]);
        assert_eq!(i.locate().status("kit.min_w_0"), Missing);
    }
}
