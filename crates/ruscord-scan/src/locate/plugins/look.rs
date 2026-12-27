//! What pages and windows need to look like the rest of Discord: a border
//! colour, clicks that also work with the keyboard, the search field of the
//! settings, and colours of the theme by name.

use std::collections::BTreeSet;

use iced_x86::{FlowControl, Mnemonic, OpKind, Register};

use super::super::code::{last_write, lea_target, sets, store, Call, Code, Store, Value};
use super::super::signature::{takes, Base, Flow};
use super::super::{only, Ctx, Pick, Picks};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use super::{fill, Area, Find};
use crate::report::Status;

/// Drawn by a function that also sets a border colour.
const FRAME: &str = "dir-profile-icon-frame";
const ENTER: &str = "Enter";
const SEARCH_ID: &str = "user-settings-search";
const ESCAPE: &str = "Escape";
/// These two lead to the table with the names of all colours.
const STRONG: &str = "text-strong";
const MUTED: &str = "text-muted";

/// The colours in use, and the constants with their offsets in a theme.
const COLORS: [(&str, &str); 10] = [
    ("card-background-default", "theme.card_background"),
    ("border-subtle", "theme.border_subtle"),
    ("background-feedback-mod-warning", "theme.warning_background"),
    ("inlinenotice-border-warning", "theme.warning_border"),
    ("control-primary-background-default", "theme.primary_background"),
    ("control-primary-text-default", "theme.primary_text"),
    ("control-secondary-background-default", "theme.secondary_background"),
    ("control-secondary-text-default", "theme.secondary_text"),
    ("text-default", "theme.text_default"),
    ("text-subtle", "theme.text_subtle"),
];

const SEARCH: &[&str; 3] = &["look.search_new", "look.search_on_clear", "look.search_build"];

pub(super) const AREA: Area = Area {
    roles: &["look.border_color", "look.press", SEARCH[0], SEARCH[1], SEARCH[2]],
    strings: &[FRAME, ENTER, SEARCH_ID, STRONG],
    icons: &["Folder", "Refresh", "Settings"],
    find: Find::Now(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("look.border_color", 0xB0CD090),
        ("look.press", 0xAEB4500),
        ("look.search_new", 0x3A0DC),
        ("look.search_on_clear", 0x13507C),
        ("look.search_build", 0x134CA5),
    ],
    leaves: &[],
    constants: &[
        ("icon.Folder", 0x134),
        ("icon.Refresh", 0x213),
        ("icon.Settings", 0x22A),
        ("look.search_change", 0x14113898),
        ("theme.border_subtle", 0x1B4),
        ("theme.card_background", 0x1CC),
        ("theme.primary_background", 0x4AC),
        ("theme.primary_text", 0x4D0),
        ("theme.secondary_background", 0x4DC),
        ("theme.secondary_text", 0x500),
        ("theme.text_default", 0xAB4),
        ("theme.text_subtle", 0xAF0),
        ("theme.warning_background", 0x94),
        ("theme.warning_border", 0x64C),
    ],
    hooked: &[],
};

/// The border colour in a style, from the field `kit.gap` writes first.
const BORDER_FROM_GAP: i64 = 0x98;

fn find(cx: &Ctx, out: &mut Picks) {
    let known = |role: &str| out.functions.get(role).copied().and_then(Result::ok).and_then(|f| cx.code(f));
    let border = match (known("kit.gap"), known("kit.text_color")) {
        (Some(gap), Some(text_color)) => border_color(cx, &gap, &text_color),
        _ => Err(Status::Missing),
    };
    let press = match (known("kit.flex"), known("kit.on_click")) {
        (Some(flex), Some(on_click)) => press(cx, &flex, on_click.begin),
        _ => Err(Status::Missing),
    };
    out.functions.insert("look.border_color", border);
    out.functions.insert("look.press", press);
    let search = search(cx);
    if let Ok((_, change)) = search {
        out.constants.insert("look.search_change".into(), change);
    }
    fill(out, SEARCH, search.map(|(parts, _)| parts));
    let theme = |name: &str| out.constants.get(name).copied();
    if let (Some(strong), Some(muted)) = (theme("theme.text_strong"), theme("theme.text_muted")) {
        out.constants.extend(colors(cx, strong, muted));
    }
}

/// The twin of `kit.text_color` that writes to the border: the same
/// conversion, then a setter.
fn border_color(cx: &Ctx, gap: &Code, text_color: &Code) -> Pick {
    let [convert, _] = text_color.calls()[..] else { return Err(Status::Missing) };
    let at = gap.object_stores().first().ok_or(Status::Missing)?.offset + BORDER_FROM_GAP;
    let deref_mut = gap.calls().first().ok_or(Status::Missing)?.target;
    let fits = |code: &Code| {
        let [first, set] = code.calls()[..] else { return false };
        first.target == convert.target
            && takes(cx, code, 2)
            && cx.code(set.target).is_some_and(|set| {
                set.calls().first().is_some_and(|c| c.target == deref_mut)
                    && set.object_stores().iter().map(Store::constant).eq([(at, 4, Some(1)), (at + 4, 16, None)])
            })
    };
    let used: BTreeSet<u32> = only(cx.functions_using(FRAME))?.calls().iter().map(|c| c.target).collect();
    only(used.into_iter().filter(|&f| cx.code(f).is_some_and(|c| fits(&c))))
}

/// Makes an element clickable, also with Enter and the space bar once it has
/// the focus, which it then can get. Takes over one count of the message.
fn press(cx: &Ctx, flex: &Code, on_click: u32) -> Pick {
    let deref_mut = flex.calls().first().ok_or(Status::Missing)?.target;
    let fits = |code: &Code| {
        let [focus, enter, space, click] = code.calls()[..] else { return false };
        let key = |call: Call, name: &str| cx.passes_str(code.args(call.index), Register::RDX, Register::R8, name);
        // Each key gets a count of its own.
        let counts = code.ins.iter().filter(|i| i.mnemonic() == Mnemonic::Inc && i.memory_size().size() == 8).count();
        focus.target == deref_mut
            && matches!(code.object_stores()[..], [Store { size: 1, value: Value::Imm(1), .. }, ..])
            && enter.target == space.target
            && key(enter, ENTER)
            && key(space, " ")
            && counts == 2
            && click.target == on_click
            && takes(cx, code, 3)
    };
    only(cx.functions_using(ENTER).into_iter().filter(fits)).map(|c| c.begin)
}

/// Size of the unfinished field, and of the part all text fields have.
const FIELD: u64 = 0x4B0;
const INNER: u64 = 0x478;
/// In the field: the closure that gets a new text, as a pointer and a vtable,
/// and the two texts that are Discord's own while their first byte is FF.
const CHANGE: i64 = 0x430;
const HINT: i64 = 0x478;
const LABEL: i64 = 0x490;
/// Discord's message for "the text was cleared".
const CLEARED: u64 = 4;
/// Its message for a new text, which keeps that text at 8.
const TYPED: u64 = 3;

/// The parts of the function that puts the field together: new, what happens
/// when it is cleared, what Escape does, and the element. Also the closure's
/// vtable.
fn search(cx: &Ctx) -> Pick<([u32; 3], u32)> {
    let parts = |code: &Code| {
        let [new, on_clear, on_key, build, _] = code.calls()[..] else { return None };
        let id = cx.passes_str(code.args(new.index), Register::RDX, Register::R8, SEARCH_ID);
        let clears = |s: Store| s.base == Register::R8 && s.constant() == (0, 1, Some(CLEARED));
        let cleared = code.args(on_clear.index).iter().filter_map(store).any(clears);
        let escape = cx.passes_str(code.args(on_key.index), Register::R8, Register::R9, ESCAPE);
        (id && cleared && escape && takes(cx, code, 2)).then_some([new.target, on_clear.target, build.target])
    };
    let found = only(cx.functions_using(SEARCH_ID).iter().filter_map(parts))?;
    Ok((found, change_vtable(cx, found).ok_or(Status::Missing)?))
}

/// The vtable `new` gives the closure, if all three agree on the field.
fn change_vtable(cx: &Ctx, [new, on_clear, build]: [u32; 3]) -> Option<u32> {
    let (new, on_clear, build) = (cx.code(new)?, cx.code(on_clear)?, cx.code(build)?);
    let stores = new.object_stores();
    let has_texts = [HINT, LABEL].iter().all(|&at| stores.iter().any(|s| (s.offset, s.size) == (at, 1)));
    let inner = cx.code(new.calls().first()?.target)?;
    let slots = inner.object_stores();
    let slot = |at: i64| slots.iter().find(|s| (s.offset, s.size) == (at, 8));
    let (_, vtable) = (slot(CHANGE)?, slot(CHANGE + 8)?);
    let Value::Reg(reg) = vtable.value else { return None };
    let change = last_write(&inner.ins[..inner.index_of(vtable.ip as u32)?], reg).and_then(lea_target)?;

    // It copies the inner part out and back, and then all of the field.
    let copies = |size: u64| on_clear.calls().iter().filter(|c| sets(on_clear.args(c.index), Register::R8, size)).count();
    let clears = copies(INNER) == 2 && copies(FIELD) == 1 && takes(cx, &on_clear, 3);
    let looks_at = |at: i64| {
        build.ins.windows(2).any(|w| {
            w[0].op1_kind() == OpKind::Memory
                && (w[0].memory_displacement64() as i64, w[0].memory_size().size()) == (at, 1)
                && w[1].mnemonic() == Mnemonic::Cmp
                && w[1].op0_register() == w[0].op0_register()
                && w[1].try_immediate(1).is_ok_and(|v| v as u8 == 0xFF)
        })
    };
    (has_texts && takes(cx, &new, 4) && clears && looks_at(HINT) && looks_at(LABEL) && gives_a_string(cx, &build) && is_change(cx, change)).then_some(change)
}

/// Whether the closure's text is a `String`, which is freed by its capacity,
/// and not a `SmolStr` of the same size. For an X without a message of its own
/// the field, two calls down, gives the closure an empty text: capacity 0,
/// address 1, length 0.
fn gives_a_string(cx: &Ctx, build: &Code) -> bool {
    let called = |code: &Code| code.calls().iter().filter_map(|c| cx.code(c.target)).collect::<Vec<_>>();
    let fits = |code: &Code| {
        code.ins.iter().enumerate().filter(|(_, i)| i.flow_control() == FlowControl::IndirectCall).any(|(at, _)| {
            let text: Vec<Store> = code.args(at).iter().filter_map(store).filter(|s| s.base == Register::R8).collect();
            let [cap, start, len] = &text[..] else { return false };
            let zero = |s: &Store| match s.value {
                Value::Imm(v) => v == 0,
                Value::Reg(r) => code.index_of(s.ip as u32).and_then(|n| last_write(&code.ins[..n], r)).is_some_and(|i| i.mnemonic() == Mnemonic::Xor && i.op0_register() == i.op1_register()),
                _ => false,
            };
            (cap.offset, cap.size) == (0, 8) && zero(cap) && start.constant() == (8, 8, Some(1)) && (len.offset, len.size) == (0x10, 8) && zero(len)
        })
    };
    called(build).iter().flat_map(called).any(|code| fits(&code))
}

/// Whether `vtable` is that of a closure without data, that is only code:
/// it moves the text from the third parameter into a message in the first.
fn is_change(cx: &Ctx, vtable: u32) -> bool {
    let word = |n: u32| cx.bytes(vtable + n * 8, 8).and_then(|w| Some(u64::from_le_bytes(w.try_into().ok()?)));
    let calls = [3, 4, 5].map(|n| cx.ptr_at(vtable + n * 8));
    let Some(code) = calls[0].and_then(|f| cx.code(f)) else { return false };
    let (out, text) = (Base::Param(0), Base::Param(2));
    [word(0), word(1), word(2)] == [Some(0), Some(0), Some(1)]
        && calls.iter().all(|c| *c == calls[0])
        && code.object_stores().iter().any(|s| s.constant() == (0, 1, Some(TYPED)))
        && Flow::of(&code).is_some_and(|flow| {
            flow.reads.iter().copied().eq([(text, 0, 16), (text, 16, 8)])
                && flow.writes.iter().copied().eq([(out, 0, 1), (out, 8, 16), (out, 24, 8)].map(Some))
                && flow.returns.iter().copied().eq([Some((out, 0))])
        })
}

/// Colours are in a theme in the order of their names. `strong` and `muted`,
/// known from Discord's code, tell a table of these names. The exe has the same
/// one twice, so there may be more, if they agree.
fn colors(cx: &Ctx, strong: u32, muted: u32) -> Vec<(String, u32)> {
    let named = |table: u32, at: u32| table.checked_add(at.checked_mul(4)?).and_then(|slot| cx.str_at(slot));
    let tables = cx.refs.strings(STRONG).iter().flat_map(|&text| cx.pointers_to(text)).filter_map(|slot| slot.checked_sub(strong * 4));
    let fits = |&t: &u32| named(t, strong) == Some(STRONG.as_bytes()) && named(t, muted) == Some(MUTED.as_bytes());
    let mut places = tables.filter(fits).map(|table| {
        let names: Vec<&[u8]> = (0..0x1000).map_while(|n| named(table, n * 4)).collect();
        let sorted = names.windows(2).take_while(|w| w[0] < w[1]).count() + 1;
        COLORS.map(|(name, _)| names[..sorted.min(names.len())].binary_search(&name.as_bytes()).ok())
    });
    let Some(first) = places.next().filter(|first| places.all(|other| other == *first)) else { return Vec::new() };
    COLORS.iter().zip(first).filter_map(|((_, constant), at)| Some((constant.to_string(), at? as u32 * 4))).collect()
}

#[cfg(test)]
mod tests {
    use super::super::super::controls::tests::image as controls_image;
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::super::super::kit::tests::{byte, setter};
    use super::*;
    use crate::report::Status::{Ambiguous, Found, Missing};
    use Op::{Call, Lea};

    const RET: &[u8] = &[0xC3];
    /// What the kit's fixture has `kit.gap` write first.
    const GAP: u32 = 0x120;
    const BORDER: u32 = GAP + 0x98;
    /// push rsi; sub rsp,50h
    const ENTRY: &[u8] = &[0x56, 0x48, 0x83, 0xEC, 0x50];
    const EXIT: &[u8] = &[0x48, 0x83, 0xC4, 0x50, 0x5E, 0xC3];
    /// mov [rsp+40h],rcx; mov [rsp+38h],edx: both parameters are used.
    const TWO: &[u8] = &[0x48, 0x89, 0x4C, 0x24, 0x40, 0x89, 0x54, 0x24, 0x38];

    fn sets_border(at: u32) -> Vec<Op> {
        // mov dword [rax+at],1; movups [rax+at+4],xmm0
        setter(vec![with32(&[0xC7, 0x80], at, &[1, 0, 0, 0]), with32(&[0x0F, 0x11, 0x80], at + 4, &[])])
    }

    fn color(set: &'static str) -> Vec<Op> {
        vec![b(ENTRY), b(TWO), Call("to_hsla"), Call(set), b(EXIT)]
    }

    const INC: &[u8] = &[0x48, 0xFF, 0x00]; // inc qword [rax]
    const FOCUS: u32 = 0xF1;

    fn press(enter: u32, space: u32) -> Vec<Op> {
        let r8 = |n: u8| b(&[0x41, 0xB8, n, 0, 0, 0]);
        vec![
            b(ENTRY),
            // mov rsi,r8; mov [rsp+40h],rdx; mov [rsp+38h],rcx
            b(&[0x4C, 0x89, 0xC6, 0x48, 0x89, 0x54, 0x24, 0x40, 0x48, 0x89, 0x4C, 0x24, 0x38]),
            Call("deref_mut"),
            byte(FOCUS, 1),
            b(INC),
            Lea(Reg::Rdx, enter),
            r8(5),
            Call("on_key"),
            b(INC),
            Lea(Reg::Rdx, space),
            r8(1),
            Call("on_key"),
            b(&[0x48, 0x89, 0xC1]), // mov rcx,rax
            Call("on_click"),
            b(EXIT),
        ]
    }

    const CLEAR: &[u8] = &[0x41, 0xC6, 0x00, 4]; // mov byte [r8],4
    const CHANGE_CODE: &[u8] = &[
        0x48, 0x89, 0xC8, // mov rax,rcx
        0x49, 0x8B, 0x48, 0x10, 0x48, 0x89, 0x48, 0x18, // [rax+18h] = [r8+10h]
        0x41, 0x0F, 0x10, 0x00, 0x0F, 0x11, 0x40, 0x08, // [rax+8] = [r8]
        0xC6, 0x00, 3, 0xC3, // mov byte [rax],3
    ];
    const HINT_CHECK: &[u8] = &[0x8A, 0x83, 0x78, 4, 0, 0, 0x3C, 0xFF]; // mov al,[rbx+478h]; cmp al,0FFh
    const LABEL_CHECK: &[u8] = &[0x8A, 0x81, 0x90, 4, 0, 0, 0x3C, 0xFF]; // mov al,[rcx+490h]; cmp al,0FFh
    /// xor eax,eax; [r8] = rax; [r8+8] = 1; [r8+10h] = rax; rax = [rcx+28h]
    const EMPTY: &[u8] = &[0x31, 0xC0, 0x49, 0x89, 0x00, 0x49, 0xC7, 0x40, 0x08, 1, 0, 0, 0, 0x49, 0x89, 0x40, 0x10, 0x48, 0x8B, 0x41, 0x28];
    const COPY_ALL: &[u8] = &[0x41, 0xB8, 0xB0, 4, 0, 0]; // mov r8d,4B0h

    fn store_al(at: u32) -> Op {
        with32(&[0x88, 0x86], at, &[]) // mov [rsi+at],al
    }

    fn store_rax(at: u32) -> Op {
        with32(&[0x48, 0x89, 0x86], at, &[]) // mov [rsi+at],rax
    }

    fn image() -> Image {
        let mut i = controls_image();
        let (frame, enter, space) = (i.string(FRAME), i.string("Enter{}/taken-key"), i.string(" "));
        i.func("frame", vec![Lea(Reg::Rdx, frame), Call("text_color"), Call("border_color"), Call("bg"), b(RET)]);
        i.func("border_color", color("set_border"));
        i.func("set_border", sets_border(BORDER));
        i.func("bg", color("set_bg"));
        i.func("set_bg", sets_border(BORDER - 0x100));

        i.func("press", press(enter, space));
        i.func("on_key", vec![b(RET)]);
        i.func("other_enter", vec![Lea(Reg::Rdx, enter), Call("on_key"), b(RET)]);

        let (id, escape) = (i.string("user-settings-searchEscape"), i.string(ESCAPE));
        let change = i.box_vtable(0, 1, &[(24, "change"), (32, "change"), (40, "change")]);
        i.func(
            "search",
            vec![
                b(ENTRY),
                b(&[0x48, 0x89, 0xD6, 0x48, 0x89, 0xCA]), // mov rsi,rdx; mov rdx,rcx
                b(&[0x80, 0x3A, 0x19]),                   // cmp byte [rdx],19h
                Lea(Reg::Rdx, id),
                b(&[0x4C, 0x8D, 0x4C, 0x24, 0x30]), // lea r9,[rsp+30h]
                b(&[0x41, 0xB8, 0x14, 0, 0, 0]),
                Call("search_new"),
                b(CLEAR),
                Call("search_on_clear"),
                Lea(Reg::R8, escape),
                b(&[0x41, 0xB9, 6, 0, 0, 0]),
                Call("search_on_key"),
                b(&[0x48, 0x89, 0xF2]), // mov rdx,rsi
                Call("search_build"),
                b(EXIT),
                Call("clone"),
            ],
        );
        i.func(
            "search_new",
            vec![
                b(ENTRY),
                b(&[0x48, 0x89, 0xCE]), // mov rsi,rcx
                Call("field_new"),
                b(&[0xB0, 0xFF]),
                store_al(0x478),
                store_al(0x490),
                b(EXIT),
            ],
        );
        i.func(
            "field_new",
            vec![
                // mov [rcx],rdx; mov [rcx],r8; mov [rcx],r9; mov rsi,rcx
                b(&[0x48, 0x89, 0x11, 0x4C, 0x89, 0x01, 0x4C, 0x89, 0x09, 0x48, 0x89, 0xCE]),
                store_rax(0x430),
                Lea(Reg::Rax, change),
                store_rax(0x438),
                b(RET),
            ],
        );
        i.leaf("change", vec![b(CHANGE_CODE)]);
        let copy = || b(&[0x41, 0xB8, 0x78, 4, 0, 0]);
        i.func(
            "search_on_clear",
            vec![
                b(ENTRY),
                // mov rdi,r8; mov rsi,rcx; mov [rsp+40h],rdx
                b(&[0x4C, 0x89, 0xC7, 0x48, 0x89, 0xCE, 0x48, 0x89, 0x54, 0x24, 0x40]),
                copy(),
                Call("other"),
                Call("search_on_key"),
                copy(),
                Call("other"),
                b(COPY_ALL),
                Call("other"),
                b(EXIT),
            ],
        );
        i.func("search_on_key", vec![b(RET)]);
        i.func("search_build", vec![b(&[0x48, 0x89, 0xCB]), b(HINT_CHECK), b(LABEL_CHECK), Call("search_x"), Call("other"), b(RET)]);
        i.func("search_x", vec![Call("search_ask"), b(RET)]);
        i.func("search_ask", vec![b(EMPTY), b(&[0xFF, 0xD0]), b(RET)]);

        i.str_table(16, &NAMES.map(String::from));
        i.words(&[0, 0]);
        i
    }

    /// The kit's fixture has text-muted at 30h and text-strong at 40h.
    const NAMES: [&str; 19] = [
        "b",
        "background-feedback-mod-warning",
        "border-subtle",
        "card-background-default",
        "control-primary-background-default",
        "control-primary-text-default",
        "control-secondary-background-default",
        "control-secondary-text-default",
        "f",
        "g",
        "inlinenotice-border-warning",
        "text-default",
        "text-muted",
        "text-n",
        "text-o",
        "text-p",
        "text-strong",
        "text-subtle",
        "white",
    ];

    const ROLES: [&str; 5] = ["look.border_color", "look.press", "look.search_new", "look.search_on_clear", "look.search_build"];

    fn colors_of(r: &Run) -> Vec<(&str, u32)> {
        let ours = |name: &str| COLORS.iter().any(|c| c.1 == name);
        r.located.constants.iter().filter(|(name, _)| ours(name)).map(|(name, at)| (name.as_str(), *at)).collect()
    }

    #[test]
    fn finds_all_of_it() {
        let r = image().locate();
        for role in ROLES {
            r.assert_at(role, role.strip_prefix("look.").unwrap());
        }
        assert!(r.located.constants.contains_key("look.search_change"));
        assert_eq!(
            colors_of(&r),
            [
                ("theme.border_subtle", 8),
                ("theme.card_background", 0xC),
                ("theme.primary_background", 0x10),
                ("theme.primary_text", 0x14),
                ("theme.secondary_background", 0x18),
                ("theme.secondary_text", 0x1C),
                ("theme.text_default", 0x2C),
                ("theme.text_subtle", 0x44),
                ("theme.warning_background", 4),
                ("theme.warning_border", 0x28),
            ]
        );
    }

    /// Only `roles` are missing after the change.
    fn assert_missing(what: &str, roles: &[&str], change: impl Fn(&mut Image)) {
        let mut i = image();
        change(&mut i);
        let r = i.locate();
        for role in ROLES {
            assert_eq!(r.status(role), if roles.contains(&role) { Missing } else { Found }, "{what}: {role}");
        }
        assert_eq!(r.located.constants.contains_key("look.search_change"), !roles.contains(&SEARCH[0]), "{what}");
    }

    #[test]
    fn border_color_writes_the_border() {
        let role = &ROLES[..1];
        assert_missing("another field", role, |i| i.func("set_border", sets_border(BORDER + 4)));
        assert_missing("another conversion", role, |i| i.retarget("border_color", 0, "other"));
        assert_missing("no element", role, |i| i.replace("set_border", Call("deref_mut"), Call("other")));
        assert_missing("nobody uses it", role, |i| i.remove_call("frame", "border_color"));
        let mut i = image();
        i.func("border_color2", color("set_border"));
        i.ops("frame").insert(1, Call("border_color2"));
        assert_eq!(i.locate().status(ROLES[0]), Ambiguous);
    }

    #[test]
    fn press_takes_both_keys_and_the_click() {
        let role = &ROLES[1..2];
        assert_missing("another click", role, |i| i.replace("press", Call("on_click"), Call("other")));
        assert_missing("two kinds of key", role, |i| i.retarget("press", 2, "other"));
        assert_missing("no focus", role, |i| i.replace("press", byte(FOCUS, 1), byte(FOCUS, 0)));
        assert_missing("another key", role, |i| {
            let tab = i.string("\t");
            let at = i.ops("press").iter().rposition(|o| matches!(o, Lea(..))).unwrap();
            i.ops("press")[at] = Lea(Reg::Rdx, tab);
        });
        assert_missing("one count too few", role, |i| {
            i.ops("press").remove(4);
        });
    }

    #[test]
    fn the_search_field_must_be_laid_out_as_known() {
        let roles = &ROLES[2..];
        assert_missing("another message", roles, |i| i.replace("search", b(CLEAR), b(&[0x41, 0xC6, 0x00, 5])));
        assert_missing("one more step", roles, |i| i.ops("search").insert(8, Call("other")));
        assert_missing("another size", roles, |i| i.replace("search_on_clear", b(COPY_ALL), b(&[0x41, 0xB8, 0xB8, 4, 0, 0])));
        assert_missing("another hint", roles, |i| i.replace("search_new", store_al(0x478), store_al(0x480)));
        assert_missing("hint unread", roles, |i| i.replace("search_build", b(HINT_CHECK), b(&[0x90])));
        assert_missing("label unread", roles, |i| i.replace("search_build", b(LABEL_CHECK), b(&[0x90])));
        assert_missing("another place", roles, |i| i.replace("field_new", store_rax(0x438), store_rax(0x440)));
    }

    #[test]
    fn the_closures_text_must_be_a_string() {
        let roles = &ROLES[2..];
        // mov byte [r8],0: an empty text that stands in itself.
        assert_missing("a SmolStr", roles, |i| i.replace("search_ask", b(EMPTY), b(&[0x41, 0xC6, 0x00, 0])));
        let mut static_text = EMPTY.to_vec();
        static_text[9] = 2;
        assert_missing("another address", roles, |i| i.replace("search_ask", b(EMPTY), b(&static_text)));
        assert_missing("not zero", roles, |i| i.replace("search_ask", b(EMPTY), b(&EMPTY[2..])));
        assert_missing("asks nobody", roles, |i| i.replace("search_ask", b(&[0xFF, 0xD0]), b(&[0x90])));
    }

    #[test]
    fn the_closure_must_only_move_the_text() {
        let roles = &ROLES[2..];
        let with = |old: &[u8], new: &[u8]| {
            let at = CHANGE_CODE.windows(old.len()).position(|w| w == old).unwrap();
            [&CHANGE_CODE[..at], new, &CHANGE_CODE[at + old.len()..]].concat()
        };
        for (what, code) in [
            ("another message", with(&[0xC6, 0x00, 3], &[0xC6, 0x00, 4])),
            ("another place", with(&[0x48, 0x89, 0x48, 0x18], &[0x48, 0x89, 0x48, 0x20])),
            ("uses its data", with(&[0x48, 0x89, 0xC8], &[0x48, 0x89, 0xC8, 0x48, 0x8B, 0x12])),
            ("returns something else", with(&[0xC6, 0x00, 3], &[0xC6, 0x00, 3, 0x31, 0xC0])),
        ] {
            assert_missing(what, roles, |i| i.leaf("change", vec![b(&code)]));
        }
        assert_missing("it has data", roles, |i| {
            let vtable = i.box_vtable(8, 8, &[(24, "change"), (32, "change"), (40, "change")]);
            let at = i.ops("field_new").iter().position(|o| matches!(o, Lea(..))).unwrap();
            i.ops("field_new")[at] = Lea(Reg::Rax, vtable);
        });
    }

    #[test]
    fn colors_need_tables_that_agree() {
        // text-muted is not where Discord's code reads it.
        let mut i = image();
        i.replace("page", with32(&[0x8B, 0x96], 0x30, &[]), with32(&[0x8B, 0x96], 0x34, &[]));
        assert!(colors_of(&i.locate()).is_empty());
        let mut i = image();
        i.str_table(16, &NAMES.map(String::from));
        i.words(&[0, 0]);
        assert_eq!(colors_of(&i.locate()), colors_of(&image().locate()));
        let names = (0..12).map(|n| format!("n{n:02}")).chain(["text-muted", "x1", "x2", "x3", "text-strong"].map(String::from));
        i.str_table(16, &names.collect::<Vec<_>>());
        assert!(colors_of(&i.locate()).is_empty(), "another one");
    }
}
