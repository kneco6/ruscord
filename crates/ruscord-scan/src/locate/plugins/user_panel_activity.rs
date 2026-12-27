//! For GameActivityToggle: where the user panel draws its microphone button,
//! who gets the clicks there, and how Discord reads and writes the setting
//! "Share my activity".
//!
//! The setting is one of many on/off settings that share a reader
//! (`activity.read`) and a writer (`activity.write`), each with a number of its
//! own. The number comes from the settings page that shows this one.

use std::collections::BTreeSet;

use iced_x86::{FlowControl, Instruction, Mnemonic, OpKind, Register};

use super::super::code::{last_write, lea_target, store, Call, Code, Value};
use super::super::signature::{passes, takes, Base, Flow};
use super::super::{only, Ctx, Pick, Picks};
use super::{fill, only_using, theme_color, Area, Find, Finish};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::disasm::decode;
use crate::pdata::Func;
use crate::report::Status;

/// Only the function that draws the microphone or the headphones has these.
const MUTE_IDS: [&str; 2] = ["user-panel-mute", "user-panel-deafen"];
/// Only the one that draws the row with both and the name has this.
const ROW_ID: &str = "cog-target";
/// What the whole panel is drawn into.
const CARD_ID: &str = "user-panels-card";
/// The page with the setting, and what its row is called.
const PAGE_IDS: [&str; 2] = ["activity_privacy_setting", "ap-share"];
/// Said when one of the settings could not be written.
const NOT_WRITTEN: &str = "family center switch";

/// The colours to look up, and the constants they become.
const COLORS: [(&str, &str); 4] = [
    ("background-voice-muted", "theme.background_voice_muted"),
    ("icon-subtle", "theme.icon_subtle"),
    ("interactive-background-selected", "theme.interactive_background_selected"),
    ("status-danger", "theme.status_danger"),
];

const DRAWN: [&str; 2] = ["activity.panel", "activity.mic"];
const SETTING: [&str; 2] = ["activity.read", "activity.write"];

pub(super) const AREA: Area = Area {
    roles: &[DRAWN[0], DRAWN[1], "activity.message", SETTING[0], SETTING[1], "activity.plate", "activity.checked"],
    strings: &[
        MUTE_IDS[0], MUTE_IDS[1], ROW_ID, CARD_ID, PAGE_IDS[0], PAGE_IDS[1], NOT_WRITTEN, COLORS[0].0, COLORS[1].0, COLORS[2].0, COLORS[3].0,
    ],
    icons: &[],
    find: Find::Callers(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("activity.panel", 0x12B5417F),
        ("activity.mic", 0x12B5D966),
        ("activity.message", 0x88CA84E),
        ("activity.read", 0xFD63D7F),
        ("activity.write", 0xC9D4EC0),
        ("activity.plate", 0xE7AA6A1),
        ("activity.checked", 0x6AD918D),
    ],
    leaves: &["activity.read"],
    constants: &[
        ("activity.setting", 0x16),
        ("activity.settings", 0x6808),
        ("activity.plate_at", 0xD0),
        ("activity.plate_dark", 0x16E),
        ("theme.background_voice_muted", 0xD4),
        ("theme.icon_subtle", 0x628),
        ("theme.interactive_background_selected", 0x698),
        ("theme.status_danger", 0x9D0),
    ],
    hooked: &["activity.panel", "activity.mic", "activity.message"],
};

/// The panel gets the session, what to show, and the app; the row also a theme
/// and what to do on clicks; a button also which of the two it is.
const PANEL_PARAMS: usize = 3;
const MIC_PARAMS: usize = 4;
/// Out, the plate's colour, whether it is dark.
const PLATE_PARAMS: usize = 3;
/// Which parameter of a settings row is the number, by its place on the stack.
const ROW_NUMBER: i64 = 0x38;
/// How Discord tells screen readers that a button is a switch.
const SWITCH: u64 = 0x19;
/// What a written setting starts with, if it was written.
const WRITTEN: u64 = u32::MAX as u64;
/// The reader's jump into its table is within this many bytes.
const LOOK: usize = 0x30;
/// Hands a message on as (window, app, listener, message), and then a jump:
/// mov rax,rdx; mov r10,rcx; mov rcx,r8; mov rdx,r9; mov r8,r10; mov r9,rax
const HANDS_ON: [u8; 19] = [0x48, 0x89, 0xD0, 0x49, 0x89, 0xCA, 0x4C, 0x89, 0xC1, 0x4C, 0x89, 0xCA, 0x4D, 0x89, 0xD0, 0x49, 0x89, 0xC1, 0xE9];

struct Activity {
    setting: Pick<Setting>,
    write: Pick,
}

/// How the page's row reads the setting.
#[derive(Clone, Copy)]
struct Setting {
    number: u32,
    /// Where all of them are, from what the lock gives.
    at: u32,
    read: u32,
    /// The calls before and after: locks and unlocks.
    around: [u32; 2],
}

fn find(cx: &Ctx) -> Box<dyn Finish> {
    Box::new(Activity { setting: setting(cx), write: write(cx) })
}

impl Finish for Activity {
    fn callers_of(&self) -> Vec<u32> {
        self.setting.iter().map(|s| s.read).collect()
    }

    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        let known = |role: &str| out.functions.get(role).and_then(|pick| pick.ok());
        let setting = self.setting.and_then(|s| {
            let locked = [known("channels.lock"), known("channels.unlock")] == s.around.map(Some);
            let write = self.write?;
            (locked && turned_over(cx, sites, s.read, write)).then_some((s, write)).ok_or(Status::Missing)
        });
        let drawn = drawn(cx, known("media.menu_client"), known("rail.theme"));
        let message = message(cx, known("lists.tree_host"));

        fill(out, &SETTING, setting.map(|(s, write)| [s.read, write]));
        if let Ok((s, _)) = setting {
            out.constants.extend([("activity.setting".into(), s.number), ("activity.settings".into(), s.at)]);
        }
        fill(out, &DRAWN, drawn);
        out.functions.insert("activity.message", message);
        let mic = drawn.and_then(|[_, mic]| cx.code(mic).ok_or(Status::Missing));
        out.functions.insert("activity.checked", mic.as_ref().map_err(|&s| s).and_then(|mic| checked(cx, mic)));
        let plate = mic.and_then(|mic| plate(cx, &mic));
        out.functions.insert("activity.plate", plate.map(|p| p[0]));
        if let Ok([_, at, dark]) = plate {
            out.constants.extend([("activity.plate_at".into(), at), ("activity.plate_dark".into(), dark)]);
        }
        for (name, constant) in COLORS {
            if let Some(color) = theme_color(cx, out, name) {
                out.constants.insert(constant.into(), color);
            }
        }
    }
}

/// The value `ins` leaves in the lowest byte of `reg`, if it is a constant.
fn number(ins: &[Instruction], reg: Register) -> Option<u64> {
    let last = last_write(ins, reg)?;
    let same = last.op1_kind() == OpKind::Register && last.op1_register() == last.op0_register();
    match last.mnemonic() {
        Mnemonic::Xor if same => Some(0),
        Mnemonic::Mov => last.try_immediate(1).ok(),
        _ => None,
    }
}

/// What draws the panel, and what draws the microphone (0) and the headphones
/// (1) in its row.
fn drawn(cx: &Ctx, client: Option<u32>, theme: Option<u32>) -> Pick<[u32; 2]> {
    let missing = Status::Missing;
    let (client, theme) = (client.ok_or(missing)?, theme.ok_or(missing)?);
    let mic = only_using(cx, &MUTE_IDS)?;
    let row = only(cx.functions_using(ROW_ID))?;
    let calls = row.calls();
    let buttons: Vec<&Call> = calls.iter().filter(|c| c.target == mic.begin).collect();
    let both = buttons.iter().map(|c| number(row.args(c.index), Register::RCX)).eq([Some(0), Some(1)]);
    let whole = buttons.iter().all(|c| passes(row.args(c.index), MIC_PARAMS));

    let card = only(cx.functions_using(CARD_ID))?;
    let targets: BTreeSet<u32> = card.calls().iter().map(|c| c.target).collect();
    let draws = |code: &Code| code.calls().iter().filter(|c| c.target == row.begin).count() == 1;
    let panel = only(targets.into_iter().filter_map(|t| cx.code(t)).filter(draws))?;
    // The first parameter is what has the client, and the last the app.
    let flow = Flow::of(&panel).ok_or(missing)?;
    let asks_client = |t: u32| cx.code(t).is_some_and(|c| c.calls().iter().any(|c| c.target == client));
    let session = flow.hands_out(cx, Base::Param(0)).iter().any(|&(to, _, at)| at == 0 && to.is_some_and(asks_client));
    let app = flow.hands_out(cx, Base::Param(2)).contains(&(Some(theme), 0, 0));

    let hookable = mic.has_movable_prologue() && panel.has_movable_prologue();
    let fits = both && whole && session && app && hookable && flow.takes(cx, PANEL_PARAMS);
    fits.then_some([panel.begin, mic.begin]).ok_or(missing)
}

/// Gets every message from inside the panel, before Discord expects it to be
/// one of the panel's own.
fn message(cx: &Ctx, tree_host: Option<u32>) -> Pick {
    let missing = Status::Missing;
    let host = tree_host.ok_or(missing)?;
    let card = only(cx.functions_using(CARD_ID))?;
    let ids = cx.refs.strings(CARD_ID);
    let named = only(card.ins.iter().enumerate().filter(|(_, i)| lea_target(i).is_some_and(|t| ids.contains(&t))).map(|(n, _)| n))?;
    let next = card.calls().into_iter().find(|c| c.index > named).ok_or(missing)?;
    let tree = cx.code(next.target).filter(|t| t.calls().iter().any(|c| c.target == host)).ok_or(missing)?;
    // The vtable of its listener.
    let listens = tree.ins.iter().filter_map(lea_target).collect::<BTreeSet<_>>().into_iter().filter_map(|vtable| {
        let word = |n: u32| cx.bytes(vtable + n * 8, 8).and_then(|w| Some(u64::from_le_bytes(w.try_into().ok()?)));
        let call = cx.ptr_at(vtable + 0x28).filter(|_| [word(1), word(2)] == [Some(0x10), Some(8)])?;
        let same = cx.ptr_at(vtable + 0x20) == Some(call) && cx.bytes(call, HANDS_ON.len()) == Some(&HANDS_ON);
        let leaf = cx.code(call).filter(|_| same)?;
        leaf.tail_jump(leaf.ins.len() - 1)
    });
    let code = cx.code(only(listens)?).ok_or(missing)?;
    code.has_movable_start().then_some(code.begin).ok_or(missing)
}

fn setting(cx: &Ctx) -> Pick<Setting> {
    let missing = Status::Missing;
    let page = only_using(cx, &PAGE_IDS)?;
    let named = page.calls().into_iter().filter(|c| cx.passes_str(page.args(c.index), Register::RDX, Register::R8, PAGE_IDS[0]));
    let row = only(named)?;
    let given = page.args(row.index).iter().filter_map(store).filter(|s| s.base == Register::RSP && s.offset == ROW_NUMBER && s.size == 1);
    let Value::Imm(number) = only(given)?.value else { return Err(missing) };
    let row = cx.code(row.target).ok_or(missing)?;
    let calls = row.calls();
    // mov ecx,<at>; add rcx,[the lock]; mov edx,<which>; call read
    let reads = calls.iter().enumerate().filter_map(|(n, c)| {
        let args = row.args(c.index);
        let add = args.iter().position(|i| i.mnemonic() == Mnemonic::Add && i.op0_register() == Register::RCX && i.op1_kind() == OpKind::Memory)?;
        let at = last_write(&args[..add], Register::RCX).filter(|i| i.mnemonic() == Mnemonic::Mov)?.try_immediate(1).ok()?;
        let which = last_write(args, Register::RDX)?.op1_kind() == OpKind::Register;
        let around = [calls.get(n.checked_sub(1)?)?.target, calls.get(n + 1)?.target];
        let small = (0x100..0x10_0000).contains(&at) && at % 8 == 0;
        (which && small && looks_up(cx, c.target)).then_some(Setting { number: number as u32, at: at as u32, read: c.target, around })
    });
    only(reads)
}

/// Whether the function only looks at its first parameter, by a table for its
/// second.
fn looks_up(cx: &Ctx, rva: u32) -> bool {
    // It has no entry in .pdata, and its first return is far away.
    if cx.pdata.containing(rva).is_some() || cx.bytes(rva, LOOK).is_none() {
        return false;
    }
    let ins = decode(cx.pe, Func { begin: rva, end: rva + LOOK as u32 });
    let Some(jump) = ins.iter().position(|i| i.flow_control() != FlowControl::Next) else { return false };
    let before = &ins[..jump];
    let own = |i: &Instruction| i.op_count() == 2 && i.op1_kind() == OpKind::Memory;
    ins[jump].flow_control() == FlowControl::IndirectBranch
        && before.iter().any(|i| own(i) && i.memory_base() == Register::RCX)
        && before.iter().any(|i| i.mnemonic() == Mnemonic::Movzx && i.op1_register() == Register::DL)
        && before.iter().any(|i| lea_target(i).is_some())
        && before.iter().all(|i| store(i).is_none())
}

/// The first thing that the function with this message does is to write one.
fn write(cx: &Ctx) -> Pick {
    let missing = Status::Missing;
    let user = only(cx.functions_using(NOT_WRITTEN))?;
    let call = *user.calls().first().ok_or(missing)?;
    let numbered = number(user.args(call.index), Register::R8).is_some();
    let answer = user.ins.get(call.index + 1).ok_or(missing)?;
    let asks = answer.mnemonic() == Mnemonic::Cmp && answer.op0_kind() == OpKind::Memory && answer.memory_size().size() == 4 && answer.memory_displacement64() == 0;
    let asks = asks && answer.try_immediate(1).is_ok_and(|v| v as u32 as u64 == WRITTEN);
    let code = cx.code(call.target).ok_or(missing)?;
    (numbered && asks && writes(cx, &code)).then_some(code.begin).ok_or(missing)
}

/// Whether `code` takes these four, and hands the client on as it is.
fn writes(cx: &Ctx, code: &Code) -> bool {
    let first = code.calls().first().map(|c| c.index);
    let client = first.is_some_and(|at| last_write(code.args(at), Register::RDX).is_none());
    // What is only handed on may be too deep to follow.
    let own = Flow::of(code).and_then(|flow| flow.params(cx));
    client && own.is_some_and(|p| p.registers[0] && p.registers[2] && p.registers[3] && !p.floats && p.stack.is_empty())
}

/// Whether some function of Discord's reads a setting and writes the opposite
/// under the same number: then both mean the same by it.
fn turned_over(cx: &Ctx, sites: &[(u32, u32)], read: u32, write: u32) -> bool {
    let users: BTreeSet<u32> = cx.real_sites(sites, read).into_iter().filter_map(|at| Some(cx.pdata.containing(at)?.begin)).collect();
    users.into_iter().filter_map(|f| cx.code(f)).any(|code| {
        let calls = code.calls();
        let Some(first) = calls.iter().find(|c| c.target == read) else { return false };
        let Some(then) = calls.iter().find(|c| c.target == write && c.index > first.index) else { return false };
        let which = number(code.args(first.index), Register::RDX);
        let turned = code.ins[first.index..then.index].iter().any(|i| i.mnemonic() == Mnemonic::Xor && i.try_immediate(1).ok() == Some(1));
        turned && which.is_some() && which == number(code.args(then.index), Register::R8)
    })
}

/// What tells screen readers whether a switch is on, from the microphone, which
/// is one.
fn checked(cx: &Ctx, mic: &Code) -> Pick {
    let calls = mic.calls();
    let sets_one = |rva: u32| cx.code(rva).filter(|c| takes(cx, c, 2)).is_some_and(|c| c.object_stores().iter().filter(|s| s.size == 1).count() == 1);
    let named = calls.windows(2).filter(|w| number(mic.args(w[0].index), Register::RDX) == Some(SWITCH) && sets_one(w[0].target));
    let given = named.filter(|w| last_write(mic.args(w[1].index), Register::RDX).is_some_and(|i| i.op1_kind() == OpKind::Register));
    only(given.map(|w| w[1].target)).and_then(|t| sets_one(t).then_some(t).ok_or(Status::Missing))
}

/// What makes the colours for buttons on a name plate, and where the panel's
/// state has the plate and whether it is dark.
fn plate(cx: &Ctx, mic: &Code) -> Pick<[u32; 3]> {
    const NEAR: usize = 20;
    let made = mic.calls().into_iter().filter_map(|c| {
        let args = mic.args(c.index);
        let dark = last_write(args, Register::R8).filter(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Memory && i.memory_size().size() == 1)?;
        let state = dark.memory_base();
        let none = mic.ins[c.index.saturating_sub(NEAR)..c.index].iter().rfind(|i| {
            i.mnemonic() == Mnemonic::Cmp && i.op0_kind() == OpKind::Memory && i.memory_base() == state && i.memory_size().size() == 1 && i.try_immediate(1).is_ok_and(|v| v as u8 == 0xFF)
        })?;
        let at = none.memory_displacement64();
        let copied = args.iter().any(|i| i.mnemonic() == Mnemonic::Lea && i.memory_base() == state && i.memory_displacement64() == at);
        let code = cx.code(c.target).filter(|code| copied && takes(cx, code, PLATE_PARAMS))?;
        let mut colors: Vec<_> = code.object_stores().iter().map(|s| (s.offset, s.size)).collect();
        colors.sort_unstable();
        (colors == [(0, 4), (4, 4), (8, 4), (12, 4)]).then_some([code.begin, at as u32, dark.memory_displacement64() as u32])
    });
    only(made)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::super::super::fixture::{b, Image, Op, Reg};
    use super::*;
    use crate::disasm::call_sites;
    use crate::xref::StringRefs;
    use Op::{Call, Jmp, Lea};

    const RET: &[u8] = &[0xC3];
    const ENTER: &[u8] = &[0x53, 0x56, 0x48, 0x83, 0xEC, 0x58]; // push rbx; push rsi; sub rsp,58h
    const LEAVE: &[u8] = &[0x48, 0x83, 0xC4, 0x58, 0x5E, 0x5B, 0xC3];

    const NUMBER: &[u8] = &[0xC6, 0x44, 0x24, 0x38, 0x16]; // mov byte [rsp+38h],16h
    const LOCKED: &[u8] = &[0x48, 0x8D, 0x4C, 0x24, 0x40]; // lea rcx,[rsp+40h]
    const AT: &[u8] = &[0xB9, 0x08, 0x68, 0, 0, 0x48, 0x03, 0x4C, 0x24, 0x40]; // mov ecx,6808h; add rcx,[rsp+40h]
    const WHICH: &[u8] = &[0x89, 0xDA]; // mov edx,ebx
    // mov r8b,[rcx+60Ah]; mov rax,[rcx+338h]; movzx edx,dl; lea r9,[rip+100h]; movsxd rdx,[r9+rdx*4]; add rdx,r9; jmp rdx
    const READ: &[u8] = &[
        0x44, 0x8A, 0x81, 0x0A, 6, 0, 0, 0x48, 0x8B, 0x81, 0x38, 3, 0, 0, 0x0F, 0xB6, 0xD2, 0x4C, 0x8D, 0x0D, 0, 1, 0, 0, 0x49, 0x63, 0x14, 0x91, 0x4C, 1,
        0xCA, 0xFF, 0xE2,
    ];
    // mov rsi,rcx; mov [rsp+30h],r8b; mov [rsp+31h],r9b
    const KEEP: &[u8] = &[0x48, 0x89, 0xCE, 0x44, 0x88, 0x44, 0x24, 0x30, 0x44, 0x88, 0x4C, 0x24, 0x31];
    const ONE: &[u8] = &[0x41, 0xB0, 0x1D]; // mov r8b,1Dh
    const ANSWER: &[u8] = &[0x83, 0x3E, 0xFF]; // cmp dword [rsi],-1
    const ASKED: &[u8] = &[0xB2, 0x2F]; // mov dl,2Fh
    const TURNED: &[u8] = &[0x34, 1]; // xor al,1
    const SAME: &[u8] = &[0x41, 0xB0, 0x2F]; // mov r8b,2Fh

    const MIC: &[u8] = &[0x31, 0xC9]; // xor ecx,ecx
    const HEADPHONES: &[u8] = &[0xB1, 1]; // mov cl,1
    const GIVE: &[u8] = &[0x48, 0x89, 0xDA, 0x4D, 0x89, 0xE0, 0x4C, 0x8D, 0x4C, 0x24, 0x40]; // mov rdx,rbx; mov r8,r12; lea r9,[rsp+40h]
    // mov rbx,rcx; mov rsi,r8; mov [rsp+30h],rdx; 20 bytes of nothing
    const PANEL: &[u8] = &[0x48, 0x89, 0xCB, 0x4C, 0x89, 0xC6, 0x48, 0x89, 0x54, 0x24, 0x30];
    const IS_SWITCH: &[u8] = &[0xB2, 0x19]; // mov dl,19h
    const SET: &[u8] = &[0x48, 0x8B, 1, 0x88, 0x90, 0xF8, 0, 0, 0]; // mov rax,[rcx]; mov [rax+0F8h],dl
    const NOTHING: &[u8] = &[0x90; 32];
    const SESSION: &[u8] = &[0x48, 0x89, 0xD9]; // mov rcx,rbx
    const APP: &[u8] = &[0x48, 0x89, 0xF1]; // mov rcx,rsi
    const PLATED: &[u8] = &[0x41, 0x80, 0xBD, 0xD0, 0, 0, 0, 0xFF]; // cmp byte [r13+0D0h],0FFh
    const COPIED: &[u8] = &[0x49, 0x8D, 0x85, 0xD0, 0, 0, 0]; // lea rax,[r13+0D0h]
    const DARK: &[u8] = &[0x45, 0x8A, 0x85, 0x6E, 1, 0, 0]; // mov r8b,[r13+16Eh]
    const OUT: &[u8] = &[0x48, 0x8D, 0x54, 0x24, 0x20, 0x48, 0x8D, 0x4C, 0x24, 0x40]; // lea rdx,[rsp+20h]; lea rcx,[rsp+40h]
    // mov eax,[rdx]; mov [rcx],eax; mov [rcx+4],r8d; mov [rcx+8],eax
    const COLORED: &[u8] = &[0x8B, 2, 0x89, 1, 0x44, 0x89, 0x41, 4, 0x89, 0x41, 8];
    const LAST: &[u8] = &[0x89, 0x41, 0x0C, 0x48, 0x89, 0xC8, 0xC3]; // mov [rcx+0Ch],eax; mov rax,rcx; ret

    fn image() -> Image {
        let mut i = Image::default();
        i.func("other", vec![b(RET)]);
        for name in ["client", "theme", "host", "lock", "unlock"] {
            i.func(name, vec![b(&[0x48, 0x8B, 1, 0xC3])]); // mov rax,[rcx]
        }

        let [setting, share] = PAGE_IDS.map(|t| i.string(t));
        let length = b(&[0x41, 0xB8, PAGE_IDS[0].len() as u8, 0, 0, 0]);
        i.func("page", vec![b(ENTER), Call("other"), b(NUMBER), Lea(Reg::Rdx, setting), Lea(Reg::R9, share), length, Call("setting_row"), b(LEAVE)]);
        i.func(
            "setting_row",
            vec![b(ENTER), b(LOCKED), Call("lock"), b(AT), b(WHICH), Call("read"), b(LOCKED), Call("unlock"), b(LEAVE)],
        );
        i.leaf("read", vec![b(READ)]);
        i.func("write", vec![b(ENTER), b(KEEP), Call("other"), b(LEAVE)]);
        let text = i.string(NOT_WRITTEN);
        i.func("family", vec![b(ENTER), b(ONE), Call("write"), b(ANSWER), Lea(Reg::Rdx, text), b(LEAVE)]);
        i.func("turn", vec![b(ENTER), b(LOCKED), Call("lock"), b(AT), b(ASKED), Call("read"), b(LOCKED), Call("unlock"), b(TURNED), b(SAME), Call("write"), b(LEAVE)]);

        let card = i.string(CARD_ID);
        i.func("card", vec![b(ENTER), Lea(Reg::Rcx, card), Call("tree"), Call("panel"), b(LEAVE)]);
        let listener = i.box_vtable(0x10, 8, &[(0x18, "other"), (0x20, "hands_on"), (0x28, "hands_on")]);
        i.func("tree", vec![b(ENTER), Lea(Reg::R8, listener), Call("host"), b(LEAVE)]);
        i.leaf("hands_on", vec![b(&HANDS_ON[..18]), Jmp("message")]);
        i.func("message", vec![b(NOTHING), Call("other"), b(RET)]);

        i.func("session", vec![b(&[0x48, 0x8B, 1]), Call("client"), b(RET)]); // mov rax,[rcx]
        i.func("panel", vec![b(ENTER), b(PANEL), b(NOTHING), b(SESSION), Call("session"), b(APP), Call("theme"), Call("row"), b(LEAVE)]);
        let row = i.string(ROW_ID);
        i.func("row", vec![b(ENTER), Lea(Reg::Rax, row), b(MIC), b(GIVE), Call("mic"), b(HEADPHONES), b(GIVE), Call("mic"), b(LEAVE)]);
        let [mute, deafen] = MUTE_IDS.map(|t| i.string(t));
        i.func(
            "mic",
            vec![b(ENTER), b(NOTHING), Lea(Reg::Rax, mute), Lea(Reg::Rax, deafen), Call("other"), b(IS_SWITCH), Call("is"), b(WHICH), Call("checked"), b(PLATED), b(COPIED), b(DARK), b(OUT), Call("plate"), b(LEAVE)],
        );
        for name in ["is", "checked"] {
            i.func(name, vec![b(SET), b(RET)]);
        }
        i.func("plate", vec![b(COLORED), b(LAST)]);
        i
    }

    fn ask<R>(change: impl Fn(&mut Image), rule: impl Fn(&Ctx, &dyn Fn(&str) -> u32) -> R) -> R {
        let mut i = image();
        change(&mut i);
        i.ask(|cx, at: &HashMap<&'static str, u32>| {
            let refs = StringRefs::collect(cx.pe, &AREA.strings.iter().copied().collect());
            rule(&Ctx { refs: &refs, ..*cx }, &|name| at[name])
        })
    }

    /// Whether the setting, with who reads and writes it, is found.
    fn has_setting(change: impl Fn(&mut Image)) -> bool {
        ask(change, |cx, at| {
            let (Ok(s), Ok(w)) = (setting(cx), write(cx)) else { return false };
            assert_eq!((s.number, s.at, s.read, w), (0x16, 0x6808, at("read"), at("write")));
            s.around == [at("lock"), at("unlock")] && turned_over(cx, &call_sites(cx.pe, &[s.read]), s.read, w)
        })
    }
    fn has_drawn(change: impl Fn(&mut Image)) -> bool {
        ask(change, |cx, at| {
            let found = drawn(cx, Some(at("client")), Some(at("theme")));
            found.is_ok_and(|f| f == [at("panel"), at("mic")])
        })
    }
    fn has_message(change: impl Fn(&mut Image)) -> bool {
        ask(change, |cx, at| message(cx, Some(at("host"))) == Ok(at("message")))
    }
    fn has_plate(change: impl Fn(&mut Image)) -> bool {
        ask(change, |cx, at| plate(cx, &cx.code(at("mic")).unwrap()) == Ok([at("plate"), 0xD0, 0x16E]))
    }

    fn has_checked(change: impl Fn(&mut Image)) -> bool {
        ask(change, |cx, at| checked(cx, &cx.code(at("mic")).unwrap()) == Ok(at("checked")))
    }

    #[test]
    fn finds_everything_as_it_is() {
        assert!(has_setting(|_| {}));
        assert!(has_drawn(|_| {}));
        assert!(has_message(|_| {}));
        assert!(has_plate(|_| {}));
        assert!(has_checked(|_| {}));
    }

    #[test]
    fn the_microphone_is_a_switch() {
        type Change = (&'static str, fn(&mut Image));
        let changes: [Change; 4] = [
            ("no switch", |i| i.replace("mic", b(IS_SWITCH), b(&[0xB2, 4]))),
            ("always the same", |i| i.replace("mic", b(WHICH), b(&[0xB2, 1]))),
            ("sets nothing", |i| i.replace("checked", b(SET), b(&[0x90; 9]))),
            ("sets two things", |i| i.ops("checked").insert(0, b(SET))),
        ];
        for (what, change) in changes {
            assert!(!has_checked(change), "{what}");
        }
    }

    #[test]
    fn the_setting_is_read_and_written_as_known() {
        type Change = (&'static str, fn(&mut Image));
        let changes: [Change; 10] = [
            ("no number", |i| i.replace("page", b(NUMBER), b(&[0x90; 5]))),
            ("another lock", |i| i.retarget("setting_row", 0, "other")),
            ("a place that is not in the state", |i| i.replace("setting_row", b(AT), b(&[0xB9, 8, 0, 0, 0, 0x48, 0x03, 0x4C, 0x24, 0x40]))),
            ("the number is not handed on", |i| i.replace("setting_row", b(WHICH), b(&[0xB2, 1]))),
            ("the reader does something else", |i| i.leaf("read", vec![b(&[0x90; 0x40]), b(RET)])),
            ("the writer takes less", |i| i.replace("write", b(KEEP), b(&KEEP[..8]))),
            ("another client", |i| i.ops("write").insert(2, b(&[0x31, 0xD2]))), // xor edx,edx
            ("another answer", |i| i.replace("family", b(ANSWER), b(&[0x83, 0x3E, 1]))),
            ("other numbers for the writer", |i| i.replace("turn", b(SAME), b(ONE))),
            ("not turned over", |i| i.replace("turn", b(TURNED), b(&[0x90; 2]))),
        ];
        for (what, change) in changes {
            assert!(!has_setting(change), "{what}");
        }
    }

    #[test]
    fn the_panel_and_its_buttons_are_as_known() {
        type Change = (&'static str, fn(&mut Image));
        let changes: [Change; 8] = [
            ("the headphones first", |i| i.replace("row", b(MIC), b(HEADPHONES))),
            ("a third button", |i| i.ops("row").insert(2, Call("mic"))),
            ("a parameter less", |i| i.ops("row").retain(|o| *o != b(GIVE))),
            ("the row is elsewhere", |i| i.retarget("panel", 2, "other")),
            ("no session", |i| i.retarget("session", 0, "other")),
            ("no app", |i| i.replace("panel", b(APP), b(SESSION))),
            ("the panel can't be hooked", |i| i.ops("panel").insert(0, Call("other"))),
            ("the button can't be hooked", |i| i.ops("mic").insert(0, Call("other"))),
        ];
        for (what, change) in changes {
            assert!(!has_drawn(change), "{what}");
        }
    }

    #[test]
    fn messages_are_handed_on_as_known() {
        type Change = (&'static str, fn(&mut Image));
        let changes: [Change; 5] = [
            ("another tree", |i| i.retarget("tree", 0, "other")),
            ("other parameters", |i| i.leaf("hands_on", vec![b(&[0x90; 18]), Jmp("message")])),
            ("two ways to call it", |i| {
                let two = i.box_vtable(0x10, 8, &[(0x18, "other"), (0x20, "other"), (0x28, "hands_on")]);
                i.func("tree", vec![Lea(Reg::R8, two), Call("host"), b(RET)]);
            }),
            ("another listener", |i| {
                let other = i.box_vtable(0x18, 8, &[(0x20, "hands_on"), (0x28, "hands_on")]);
                i.func("tree", vec![Lea(Reg::R8, other), Call("host"), b(RET)]);
            }),
            ("can't be hooked", |i| i.ops("message").insert(0, Call("other"))),
        ];
        for (what, change) in changes {
            assert!(!has_message(change), "{what}");
        }
    }

    #[test]
    fn the_name_plate_is_as_known() {
        type Change = (&'static str, fn(&mut Image));
        let changes: [Change; 4] = [
            ("never none", |i| i.replace("mic", b(PLATED), b(&[0x90; 8]))),
            ("another one", |i| i.replace("mic", b(COPIED), b(&[0x49, 0x8D, 0x85, 0xD4, 0, 0, 0]))),
            ("not dark or light", |i| i.replace("mic", b(DARK), b(&[0x90; 7]))),
            ("three colours", |i| i.replace("plate", b(LAST), b(RET))),
        ];
        for (what, change) in changes {
            assert!(!has_plate(change), "{what}");
        }
    }
}
