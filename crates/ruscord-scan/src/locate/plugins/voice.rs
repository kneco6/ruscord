//! The voice panel at the bottom left, for CallTimer: what builds its texts
//! (`voice.row`), the view around it (`voice.panel`), what makes the column
//! with its lines (`voice.lines`) and then the buttons beside it
//! (`voice.button`), and Discord's own second counter (`voice.timer`) with
//! what that needs.

use std::collections::BTreeSet;

use iced_x86::{Mnemonic, OpKind, Register};
use memchr::memmem;

use super::super::code::{last_write, lea_target, Call, Code};
use super::super::signature::{takes, Base, Flow};
use super::super::{only, Ctx, Pick, Picks};
use super::{theme_color, Area, Find};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

/// Only the function that collects the row's texts has these two.
const ROW_IDS: [&str; 2] = ["rtc-popout-anchor", "status-roll"];
/// Draws the row, and within it the column of lines and then the buttons.
const DRAWN_ID: &str = "rtc-status-box";
const LINES_ID: &str = "rtc-label-wrapper";
const BUTTONS_ID: &str = "rtc-voice-buttons";
/// The colour of the time, by its name in the theme.
const COLOR: &str = "text-voice-connected";
/// The view around the panel, and the form of the panel that it draws.
const PANEL_ID: &str = "voice-panel-slide";
const FORM_ID: &str = "rtc-panel-shared";
/// Two texts that count seconds with the same function, which uses `SLOT`.
const COUNTED_IDS: [&str; 2] = ["channel-voice-start", "activity-panel-main-frame-elapsed"];
const SLOT: &str = "discord_desktop_shared::scope::WindowSlot";

const STRINGS: &[&str] =
    &[ROW_IDS[0], ROW_IDS[1], DRAWN_ID, PANEL_ID, FORM_ID, COUNTED_IDS[0], COUNTED_IDS[1], SLOT, COLOR];

pub(super) const AREA: Area = Area {
    roles: &[
        "voice.row",
        "voice.panel",
        "voice.timer",
        "voice.window_active",
        "voice.reduced_motion",
        "voice.lines",
        "voice.button",
        "voice.digits",
    ],
    strings: STRINGS,
    icons: &[],
    find: Find::Now(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("voice.row", 0x449E126),
        ("voice.panel", 0x4921E0B),
        ("voice.timer", 0x95F2E5E),
        ("voice.window_active", 0xB9633C0),
        ("voice.reduced_motion", 0xB3B8710),
        ("voice.lines", 0x95F0416),
        ("voice.button", 0x95CC37B),
        ("voice.digits", 0xB0CE500),
    ],
    leaves: &[],
    constants: &[("theme.text_voice_connected", 0xAF4), ("voice.row_state", 0x186)],
    hooked: &["voice.row", "voice.panel", "voice.lines", "voice.button"],
};

const ROW_PARAMS: usize = 11;
const PANEL_PARAMS: usize = 6;
const TIMER_PARAMS: usize = 6;
/// The row is written through the first parameter; the third is the scope.
const ROW: Base = Base::Param(0);
const SCOPE: usize = 2;
/// Offsets of the colours behind a theme that is shared one way or the other.
const THEMES: [u64; 2] = [0x10, 0x70];
/// Font feature for digits of equal width, and the size of what sets it.
const TABULAR: &[u8] = b"tnum";
const FEATURE_MAX: u32 = 0x200;
/// How far a check may be from what it is about, in instructions.
const NEAR: usize = 40;

fn find(cx: &Ctx, out: &mut Picks) {
    let row = only(cx.functions_using(ROW_IDS[0])).and_then(|row| {
        let same = only(cx.functions_using(ROW_IDS[1]))?.begin == row.begin;
        let fits = same && row.has_movable_prologue() && takes(cx, &row, ROW_PARAMS);
        fits.then_some(row).ok_or(Status::Missing)
    });
    let timer = timer(cx, row.as_ref().ok());
    let drawn = row.as_ref().map_err(|&s| s).and_then(|_| only(cx.functions_using(DRAWN_ID)));
    let row = row.and_then(|row| Ok((state(drawn.as_ref().map_err(|&s| s)?, &row)?, row)));
    let deref_mut = out.functions.get("kit.flex").and_then(|flex| Some(cx.code(flex.ok()?)?.calls().first()?.target));
    if let Ok((state, _)) = &row {
        out.constants.insert("voice.row_state".into(), *state);
    }
    if let Some(color) = theme_color(cx, out, COLOR) {
        out.constants.insert("theme.text_voice_connected".into(), color);
    }

    let mut put = |name: &'static str, pick: Pick| _ = out.functions.insert(name, pick);
    let parts = row.as_ref().map_err(|&s| s).and_then(|_| parts(cx, drawn.as_ref().map_err(|&s| s)?).ok_or(Status::Missing));
    put("voice.lines", parts.map(|p| p[0]));
    put("voice.button", parts.map(|p| p[1]));
    put("voice.digits", deref_mut.ok_or(Status::Missing).and_then(|d| digits(cx, d)));
    put("voice.panel", row.as_ref().map_err(|&s| s).and_then(|(_, row)| panel(cx, row)));
    put("voice.row", row.map(|(_, row)| row.begin));
    put("voice.timer", timer.map(|t| t.timer));
    put("voice.window_active", timer.map(|t| t.active));
    put("voice.reduced_motion", timer.map(|t| t.reduced));
}

/// The view that draws the panel with `row` in it.
fn panel(cx: &Ctx, row: &Code) -> Pick {
    let panel = only(cx.functions_using(PANEL_ID).into_iter().filter(|c| takes(cx, c, PANEL_PARAMS)))?;
    let calls = |code: &Code, target: u32| code.calls().iter().any(|c| c.target == target);
    let forms = cx.functions_using(FORM_ID);
    let draws_it = forms.iter().any(|form| calls(form, row.begin) && calls(&panel, form.begin));
    (draws_it && panel.has_movable_prologue()).then_some(panel.begin).ok_or(Status::Missing)
}

/// Where the row has its state, by what the function that draws it does with
/// that.
fn state(drawn: &Code, row: &Code) -> Pick<u32> {
    let missing = Status::Missing;
    let from = Flow::of(row).ok_or(missing)?;
    // It has jump tables, so instead of following every path this looks only at
    // the part before the register with its first parameter is used again.
    let entry = drawn.ins.iter().take_while(|i| !i.is_call_near());
    let given = only(entry.filter(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Register && i.op1_register() == Register::RCX))?;
    let props = given.op0_register();
    let kept = drawn.ins.iter().skip_while(|i| i.ip() <= given.ip()).take_while(|i| last_write(std::slice::from_ref(i), props).is_none());
    // Two of the three states are told apart: 1 connecting, 2 an error.
    let states = kept.filter(|i| {
        let Some(at) = drawn.index_of(i.ip() as u32) else { return false };
        let reg = i.op0_register().full_register();
        let is = |value: u64| {
            let next = &drawn.ins[at + 1..(at + 1 + NEAR / 4).min(drawn.ins.len())];
            next.iter().any(|i| {
                i.mnemonic() == Mnemonic::Cmp && i.op0_kind() == OpKind::Register && i.op0_register().full_register() == reg && i.try_immediate(1).ok() == Some(value)
            })
        };
        let reads = i.mnemonic() == Mnemonic::Movzx && i.memory_base() == props && i.memory_index() == Register::None && i.memory_size().size() == 1;
        reads && is(1) && is(2) && from.writes.contains(&Some((ROW, i.memory_displacement64() as i64, 1)))
    });
    let state = only(states.map(|i| i.memory_displacement64()).collect::<BTreeSet<_>>())?;
    u32::try_from(state).map_err(|_| missing)
}

/// The function that first gets the column of lines after its id, and the one
/// that then draws both buttons.
fn parts(cx: &Ctx, drawn: &Code) -> Option<[u32; 2]> {
    let calls = drawn.calls();
    let named = |id: &str| {
        let ids = calls.iter().enumerate().filter(|(_, c)| cx.passes_str(drawn.args(c.index), Register::RDX, Register::R8, id));
        only(ids.map(|(n, _)| n)).ok()
    };
    let (lines_id, buttons_id) = (named(LINES_ID)?, named(BUTTONS_ID)?);

    let lines = *calls.get(lines_id + 1)?;
    let given = last_write(drawn.args(lines.index), Register::RCX)?;
    let gets_it = given.mnemonic() == Mnemonic::Mov && given.op1_register() == Register::RAX;
    let code = cx.code(lines.target)?;
    let sets_one = matches!(code.object_stores().iter().filter(|s| s.constant().2.is_some()).collect::<Vec<_>>()[..], [s] if s.size == 1);
    let once = calls.iter().filter(|c| c.target == lines.target).count() == 1;
    let lines_fit = gets_it && once && sets_one && code.has_movable_start() && takes(cx, &code, 1);

    // Both buttons get the theme, which has three forms.
    let theme = |c: &Call| last_write(drawn.args(c.index), Register::RDX).filter(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Register);
    let button = calls.iter().enumerate().filter_map(|(n, first)| {
        let same: Vec<(usize, &Call)> = calls.iter().enumerate().filter(|(_, c)| c.target == first.target).collect();
        let [(one, a), (_, b)] = same[..] else { return None };
        let fits = one == n && n > buttons_id && theme(a)?.op1_register() == theme(b)?.op1_register();
        let code = cx.code(first.target).filter(|_| fits)?;
        (code.has_movable_prologue() && takes(cx, &code, 2)).then_some(first.target)
    });
    let button = only(button).ok()?;
    let forms = drawn.ins.windows(3).any(|w| {
        let two = w[0].mnemonic() == Mnemonic::Cmp && w[0].try_immediate(1).ok() == Some(2) && w[1].mnemonic() == Mnemonic::Jne;
        let shared = |at: u64| drawn.ins.iter().any(|i| i.mnemonic() == Mnemonic::Lea && i.memory_base() == w[2].memory_base() && i.memory_displacement64() == at);
        two && w[2].mnemonic() == Mnemonic::Lea && w[2].memory_displacement64() == THEMES[0] && shared(THEMES[1])
    });
    (lines_fit && forms && lines.index < calls[buttons_id].index).then_some([lines.target, button])
}

/// Gives an element digits of equal width. There is a copy for every kind of
/// element; the kit's changes its element with `deref_mut`.
fn digits(cx: &Ctx, deref_mut: u32) -> Pick {
    let text = cx.pe.section(".text").ok_or(Status::Missing)?;
    let users: BTreeSet<u32> = memmem::find_iter(cx.pe.section_bytes(text), TABULAR)
        .filter_map(|at| cx.pdata.containing(text.rva + at as u32))
        .filter(|f| f.end - f.begin < FEATURE_MAX)
        .map(|f| f.begin)
        .collect();
    let first_calls = |rva: u32| cx.code(rva).is_some_and(|c| c.calls().first().is_some_and(|c| c.target == deref_mut));
    let fits = |code: &Code| {
        let stored = code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.try_immediate(1).ok() == Some(u32::from_le_bytes(*b"tnum") as u64));
        stored && code.calls().iter().any(|c| first_calls(c.target)) && takes(cx, code, 1)
    };
    only(users.into_iter().filter_map(|f| cx.code(f)).filter(fits).map(|c| c.begin))
}

#[derive(Clone, Copy)]
struct Timer {
    timer: u32,
    /// Whether the window is the active one, and whether the person wants
    /// less motion. Both slow the timer down.
    active: u32,
    reduced: u32,
}

/// The function that both counted texts get their seconds from.
fn timer(cx: &Ctx, row: Option<&Code>) -> Pick<Timer> {
    let users = [only(cx.functions_using(COUNTED_IDS[0]))?, only(cx.functions_using(COUNTED_IDS[1]))?];
    let slots: BTreeSet<u32> = cx.functions_using(SLOT).iter().map(|c| c.begin).collect();
    let near = |user: &Code, id: &str| -> Vec<(Call, Vec<Call>)> {
        let ids = cx.refs.strings(id);
        let calls = user.calls();
        let named: Vec<usize> = (0..user.ins.len()).filter(|&i| lea_target(&user.ins[i]).is_some_and(|t| ids.contains(&t))).collect();
        let hits = calls.iter().enumerate().filter(|(_, c)| slots.contains(&c.target) && named.iter().any(|&n| n < c.index && c.index - n < NEAR));
        hits.map(|(n, &c)| (c, calls[n.saturating_sub(3)..n].to_vec())).collect()
    };
    let (channel, elapsed) = (near(&users[0], COUNTED_IDS[0]), near(&users[1], COUNTED_IDS[1]));
    let targets = |hits: &[(Call, Vec<Call>)]| hits.iter().map(|(c, _)| c.target).collect::<BTreeSet<_>>();
    let timer = only(targets(&channel).intersection(&targets(&elapsed)).copied())?;

    let fits = || {
        // Right before it, one asks the window and then the app.
        let (_, before) = elapsed.iter().find(|(c, _)| c.target == timer)?;
        let [.., active, reduced] = before[..] else { return None };
        let also = &channel.iter().find(|(c, _)| c.target == timer)?.1;
        let order = |t: u32| also.iter().position(|c| c.target == t);
        let same = order(active.target)? < order(reduced.target)?;
        let asks = |c: Call| cx.code(c.target).is_some_and(|code| takes(cx, &code, 1));

        // The scope is the same kind of thing as the row's: the other user
        // gives both to one function.
        let (at, _) = channel.iter().find(|(c, _)| c.target == timer)?;
        let given = last_write(users[0].args(at.index), Register::RCX)?;
        let next = users[0].calls().into_iter().find(|c| c.index > at.index)?;
        let again = last_write(users[0].args(next.index), Register::RCX)?;
        let place = |i: &iced_x86::Instruction| (i.mnemonic(), i.memory_base(), i.memory_displacement64());
        let scope = given.mnemonic() == Mnemonic::Lea
            && place(given) == place(again)
            && Flow::of(row?)?.hands_out(cx, Base::Param(SCOPE)).contains(&(Some(next.target), 0, 0));

        let ok = same && asks(active) && asks(reduced) && scope && takes(cx, &cx.code(timer)?, TIMER_PARAMS);
        ok.then_some(Timer { timer, active: active.target, reduced: reduced.target })
    };
    fits().ok_or(Status::Missing)
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::*;
    use crate::report::Status::{Ambiguous, Missing};
    use Op::{Call, Lea};

    const RET: &[u8] = &[0xC3];
    /// push rbp; push rbx; sub rsp,0A8h; lea rbp,[rsp+80h]: rbp is entry-38h,
    /// so the stack parameters start at [rbp+60h].
    const FRAME: &[u8] = &[0x55, 0x53, 0x48, 0x81, 0xEC, 0xA8, 0, 0, 0, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0, 0, 0];
    const END: &[u8] = &[0x48, 0x81, 0xC4, 0xA8, 0, 0, 0, 0x5B, 0x5D, 0xC3];
    const SCOPE_LOCAL: &[u8] = &[0x48, 0x8D, 0x4D, 0xD0]; // lea rcx,[rbp-30h]
    const SCOPE_PARAM: &[u8] = &[0x4C, 0x89, 0xC1]; // mov rcx,r8
    const STATE: &[u8] = &[0x88, 0x83, 0x86, 1, 0, 0]; // mov [rbx+186h],al
    const READ_STATE: &[u8] = &[0x0F, 0xB6, 0x83, 0x86, 1, 0, 0]; // movzx eax,byte [rbx+186h]
    const TWO: &[u8] = &[0x83, 0xFA, 2, 0x75, 4]; // cmp edx,2; jne to the next
    const THEME_A: &[u8] = &[0x48, 0x8D, 0x47, 0x10]; // lea rax,[rdi+10h]
    const THEME_B: &[u8] = &[0x48, 0x8D, 0x47, 0x70]; // lea rax,[rdi+70h]
    const PASS_ON: &[u8] = &[0x48, 0x89, 0xC1]; // mov rcx,rax
    /// As short as the real one.
    const SET: &[u8] = &[0x48, 0x8B, 0x01, 0xC6, 0x40, 0x7A, 0]; // mov rax,[rcx]; mov byte [rax+7Ah],0
    const GIVE_THEME: &[u8] = &[0x48, 0x89, 0xFA]; // mov rdx,rdi

    /// Uses `params` parameters, the first four by saving them.
    fn enter(params: u32) -> Vec<Op> {
        let mut ops = vec![b(FRAME), b(&[0x48, 0x89, 0xCB, 0x48, 0x89, 0x55, 0xF0, 0x4C, 0x89, 0x45, 0xE0, 0x4C, 0x89, 0x4D, 0xE8])];
        ops.extend((0..params - 4).map(|n| with32(&[0x48, 0x8B, 0x85], 0x60 + n * 8, &[]))); // mov rax,[rbp+..]
        ops
    }

    fn image() -> Image {
        let mut i = Image::default();
        let [popout, roll] = ROW_IDS.map(|t| i.string(t));
        let [drawn, lines, buttons] = [DRAWN_ID, LINES_ID, BUTTONS_ID].map(|t| i.string(t));
        let (panel, form) = (i.string(PANEL_ID), i.string(FORM_ID));
        let [start, elapsed] = COUNTED_IDS.map(|t| i.string(t));
        let slot = i.string(SLOT);
        i.func("other", vec![b(RET)]);
        i.func("scope", vec![b(&[0x48, 0x8D, 0x41, 0x20, 0xC3])]); // lea rax,[rcx+20h]
        i.func("active", vec![b(&[0x48, 0x8B, 0x01, 0xC3])]); // mov rax,[rcx]
        i.func("reduced", vec![b(&[0x48, 0x8B, 0x41, 8, 0xC3])]); // mov rax,[rcx+8]
        i.func("lines", vec![b(&[0x90; 14]), b(SET), b(RET)]);
        i.func("button", vec![b(&[0x90; 32]), b(&[0x48, 0x8B, 0x01, 0x48, 0x8B, 0x12]), b(RET)]);

        let mut row = enter(11);
        row.extend([b(SCOPE_PARAM), Call("scope"), Lea(Reg::Rax, popout), Lea(Reg::Rax, roll)]);
        row.extend([b(STATE), b(&[0x48, 0x89, 0xD8]), b(END)]); // mov rax,rbx
        i.func("row", row);

        i.func(
            "drawn",
            vec![
                b(&[0x53, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x89, 0xCB]), // push rbx; sub rsp,20h; mov rbx,rcx
                Lea(Reg::Rdx, drawn),
                Call("other"),
                b(READ_STATE),
                b(&[0x83, 0xF8, 2, 0x83, 0xF8, 1]), // cmp eax,2; cmp eax,1
                b(TWO),
                b(THEME_A),
                b(THEME_B),
                Lea(Reg::Rdx, lines),
                b(&[0x41, 0xB8, LINES_ID.len() as u8, 0, 0, 0]), // mov r8d,..
                Call("other"),
                b(PASS_ON),
                Call("lines"),
                Lea(Reg::Rdx, buttons),
                b(&[0x41, 0xB8, BUTTONS_ID.len() as u8, 0, 0, 0]),
                Call("other"),
                b(GIVE_THEME),
                Call("button"),
                b(GIVE_THEME),
                Call("button"),
                b(&[0x48, 0x83, 0xC4, 0x20, 0x5B, 0xC3]),
            ],
        );
        i.func("form", vec![Lea(Reg::Rax, form), Call("row"), b(RET)]);
        i.func("panel", [enter(6), vec![Lea(Reg::Rax, panel), Call("form"), b(END)]].concat());

        i.func("timer", [enter(6), vec![Lea(Reg::R8, slot), b(END)]].concat());
        i.func("slot_too", vec![Lea(Reg::R8, slot), b(RET)]);
        let count = |id: u32| vec![b(FRAME), Call("active"), Call("reduced"), Lea(Reg::Rax, id), b(SCOPE_LOCAL), Call("timer")];
        i.func("elapsed", [count(elapsed), vec![b(END)]].concat());
        i.func("start", [count(start), vec![b(SCOPE_LOCAL), Call("scope"), b(END)]].concat());
        i
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    const OF_ROW: [&str; 4] = ["voice.row", "voice.panel", "voice.lines", "voice.button"];
    const PARTS: [&str; 2] = ["voice.lines", "voice.button"];
    const OF_TIMER: [&str; 3] = ["voice.timer", "voice.window_active", "voice.reduced_motion"];

    #[track_caller]
    fn assert_missing(roles: &[&str], what: &str, change: impl Fn(&mut Image)) {
        let r = run(change);
        for role in roles {
            assert_eq!(r.status(role), Missing, "{role}: {what}");
        }
        if roles.contains(&"voice.row") {
            assert!(r.located.constants.is_empty(), "{what}");
        }
    }

    #[test]
    fn finds_the_row_and_the_timer() {
        let r = run(|_| {});
        for name in ["row", "panel", "timer", "lines", "button"] {
            r.assert_at(&format!("voice.{name}"), name);
        }
        r.assert_at("voice.window_active", "active");
        r.assert_at("voice.reduced_motion", "reduced");
        let constants: Vec<_> = r.located.constants.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        assert_eq!(constants, [("voice.row_state", 0x186)]);
    }

    #[test]
    fn the_row_must_be_the_only_one_with_its_parameters() {
        let copy = run(|i| {
            let ops = i.ops("row").clone();
            i.func("row2", ops);
        });
        assert_eq!(copy.status("voice.row"), Ambiguous);
        assert_missing(&OF_ROW, "ten parameters", |i| drop(i.ops("row").remove(8)));
        assert_missing(&OF_ROW, "twelve parameters", |i| i.ops("row").insert(8, with32(&[0x48, 0x8B, 0x85], 0x98, &[])));
        assert_missing(&OF_ROW, "one id elsewhere", |i| {
            let id = i.string("none");
            let at = i.ops("row").iter().position(|o| matches!(o, Lea(..))).unwrap();
            i.ops("row")[at + 1] = Lea(Reg::Rax, id);
        });
    }

    #[test]
    fn both_functions_must_agree_on_the_state() {
        assert_missing(&OF_ROW, "another state", |i| i.replace("drawn", b(READ_STATE), b(&[0x0F, 0xB6, 0x83, 0x87, 1, 0, 0])));
        assert_missing(&OF_ROW, "state not written", |i| i.replace("row", b(STATE), b(&[0x90; 6])));
        assert_missing(&OF_ROW, "register used again", |i| i.ops("drawn").insert(3, b(&[0x48, 0x89, 0xC3]))); // mov rbx,rax
    }

    #[test]
    fn the_lines_and_the_buttons_must_look_as_known() {
        for (what, old, new) in [
            ("no theme behind a count", THEME_B, &[0x48, 0x8D, 0x47, 0x78][..]),
            ("no other theme", THEME_A, &[0x48, 0x8D, 0x47, 0x18]),
            ("not that element", PASS_ON, &[0x48, 0x89, 0xD9]), // mov rcx,rbx
        ] {
            assert_missing(&PARTS, what, |i| i.replace("drawn", b(old), b(new)));
        }
        assert_missing(&PARTS, "sets two things", |i| i.ops("lines").insert(2, b(&[0xC6, 0x40, 0x7B, 0])));
        assert_missing(&PARTS, "sets a number", |i| i.replace("lines", b(SET), b(&[0x48, 0x8B, 0x01, 0xC7, 0x40, 0x7A, 0, 0, 0, 0])));
        assert_missing(&PARTS, "can't be hooked", |i| i.ops("lines").insert(0, Call("other")));
        assert_missing(&PARTS, "one button", |i| i.retarget("drawn", 5, "other"));
        assert_missing(&PARTS, "used before", |i| i.ops("drawn").insert(2, Call("button")));
        assert_missing(&PARTS, "another theme", |i| {
            let at = i.ops("drawn").iter().rposition(|o| *o == b(GIVE_THEME)).unwrap();
            i.ops("drawn")[at] = b(&[0x48, 0x89, 0xDA]); // mov rdx,rbx
        });
        run(|i| i.retarget("drawn", 5, "other")).assert_at("voice.row", "row");
    }

    #[test]
    fn the_panel_draws_the_row() {
        for (from, to) in [("panel", "form"), ("form", "row")] {
            let r = run(|i| i.replace(from, Call(to), Call("other")));
            assert_eq!(r.status("voice.panel"), Missing, "{from}");
            r.assert_at("voice.row", "row");
        }
        let r = run(|i| drop(i.ops("panel").remove(3)));
        assert_eq!(r.status("voice.panel"), Missing, "five parameters");
    }

    #[test]
    fn both_texts_count_with_the_same_function() {
        for user in ["start", "elapsed"] {
            assert_missing(&OF_TIMER, user, |i| i.replace(user, Call("timer"), Call("slot_too")));
            assert_missing(&OF_TIMER, user, |i| i.replace(user, Call("active"), Call("other")));
        }
        assert_missing(&OF_TIMER, "the other way round", |i| {
            i.retarget("start", 0, "reduced");
            i.retarget("start", 1, "active");
        });
        assert_missing(&OF_TIMER, "five parameters", |i| drop(i.ops("timer").remove(3)));
        run(|_| {}).assert_at("voice.timer", "timer");
    }

    #[test]
    fn the_scope_must_be_the_rows() {
        assert_missing(&OF_TIMER, "the row's first", |i| i.replace("row", b(SCOPE_PARAM), b(&[0x48, 0x89, 0xD9]))); // mov rcx,rbx
        assert_missing(&OF_TIMER, "another function", |i| i.replace("start", Call("scope"), Call("other")));
        assert_missing(&OF_TIMER, "another value", |i| *i.ops("start").iter_mut().rfind(|o| **o == b(SCOPE_LOCAL)).unwrap() = b(&[0x48, 0x8D, 0x4D, 0xD8]));
    }

    #[test]
    fn digits_are_the_ones_for_the_kits_elements() {
        const LOAD: &[u8] = &[0x48, 0x8B, 0x01]; // mov rax,[rcx]
        const TAG: &[u8] = &[0xC7, 0x00, b't', b'n', b'u', b'm']; // mov dword [rax],"tnum"
        let digits_of = |tag: &[u8], load: &[u8]| {
            let mut i = Image::default();
            i.func("deref", vec![b(RET)]);
            i.func("another", vec![b(RET)]);
            i.func("set", vec![Call("deref"), b(RET)]);
            i.func("set_other", vec![Call("another"), b(RET)]);
            i.func("digits", vec![b(load), b(tag), Call("set"), b(RET)]);
            i.func("digits_other", vec![b(LOAD), b(TAG), Call("set_other"), b(RET)]);
            i.ask(|cx, at| digits(cx, at["deref"]).ok().map(|d| d == at["digits"]))
        };
        assert_eq!(digits_of(TAG, LOAD), Some(true));
        assert_eq!(digits_of(&[0xC7, 0x00, b'o', b'n', b'u', b'm'], LOAD), None, "another feature");
        assert_eq!(digits_of(TAG, &[0x48, 0x8B, 0x01, 0x48, 0x8B, 0x12]), None, "two parameters"); // mov rdx,[rdx]
    }
}
