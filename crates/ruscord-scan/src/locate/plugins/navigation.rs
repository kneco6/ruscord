//! Going to a message (`navigation.jump` and the two functions for the weak
//! pane it takes; `navigation.show`, the pane's own jump that it ends in, which
//! also works for messages that are loaded), and what decides whether the Experiments page is listed
//! (`navigation.page_visible`) and stores a choice made there
//! (`navigation.set_override`). Also what it takes to run something once
//! Discord is done with what it does now (`app.defer`), and where the app
//! keeps its windows (`app.windows`).

use std::collections::BTreeSet;

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use memchr::memmem;

use super::super::code::{copies, last_write, lea_target, sets, stacks, store, Code, Store, Value};
use super::super::signature::{passes, takes};
use super::super::{only, Ctx, Pick, Picks};
use super::{Area, Find};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::disasm::decode;
use crate::pdata::Func;
use crate::report::Status;

/// Both places that save an edit use it, and then go back to the message.
const EDIT: &str = "edit message";
const PANE: &str = "discord_desktop_chat::chat::pane::ChatPaneView";
/// The end of the source file with the workspace's own jump.
const CHAT_JUMP: &[u8] = b"src\\nav\\chat_jump.rs";
const EXPERIMENTS: &str = "Experiments";
const EXPERIMENTS_KEY: &str = "DESKTOP_EXPERIMENTS";
const PHOENIX_DEV_KEY: &str = "DESKTOP_PHOENIX_DEV";
const MENU: &str = "user-settings-menu";
const LAYER: &str = "client_override";
/// Said wherever something is to run in a window that may be closed.
const NO_WINDOW: &str = "window not found";

const STRINGS: &[&str] = &[EDIT, EXPERIMENTS_KEY, PHOENIX_DEV_KEY, MENU, LAYER, NO_WINDOW];

pub(super) const AREA: Area = Area {
    roles: &[
        "navigation.jump",
        "navigation.show",
        "navigation.weak_clone",
        "navigation.weak_drop",
        "navigation.page_visible",
        "navigation.set_override",
        "app.defer",
    ],
    strings: STRINGS,
    icons: &[],
    find: Find::Now(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("navigation.jump", 0x6253E2E),
        ("navigation.show", 0x614AB2A),
        ("navigation.weak_clone", 0x6563E70),
        ("navigation.weak_drop", 0x1884BD0),
        ("navigation.page_visible", 0xA0A1576),
        ("navigation.set_override", 0xC6CCA10),
        ("app.defer", 0xCFCC9C0),
    ],
    leaves: &["navigation.weak_clone", "navigation.weak_drop", "navigation.page_visible"],
    constants: &[("app.windows", 0x108), ("navigation.experiments_page", 0x16)],
    hooked: &["navigation.page_visible", "navigation.set_override"],
};

fn find(cx: &Ctx, out: &mut Picks) {
    let jump = jump(cx);
    out.functions.insert("navigation.jump", jump.map(|j| j.jump));
    out.functions.insert("navigation.show", jump.map(|j| j.show));
    out.functions.insert("navigation.weak_clone", jump.map(|j| j.clone));
    out.functions.insert("navigation.weak_drop", jump.map(|j| j.drop));
    out.functions.insert("app.defer", jump.and_then(|j| cx.code(j.defer).filter(|c| defers(cx, c)).map(|c| c.begin).ok_or(Status::Missing)));
    if let Ok(windows) = windows(cx) {
        out.constants.insert("app.windows".into(), windows);
    }

    let gate = page(cx).and_then(|page| Ok((page, gate(cx, page)?)));
    if let Ok((page, _)) = gate {
        out.constants.insert("navigation.experiments_page".into(), page);
    }
    out.functions.insert("navigation.page_visible", gate.map(|(_, gate)| gate));
    out.functions.insert("navigation.set_override", set_override(cx));
}

/// A weak reference is `{two u32 ids, pointer to the counts or -1, type id}`.
/// This copies one from rdx to rcx: nothing in it depends on its address.
const WEAK_CLONE: &[u8] = &[
    0x8B, 0x02, 0x44, 0x8B, 0x42, 0x04, 0x4C, 0x8B, 0x4A, 0x08, // eax and r8d: the ids, r9: the pointer
    0x49, 0x83, 0xF9, 0xFF, 0x74, 0x07, 0xF0, 0x49, 0xFF, 0x41, 0x08, 0x7E, 0x16, // counts one more
    0x0F, 0x10, 0x42, 0x10, 0x0F, 0x11, 0x41, 0x10, 0x89, 0x01, 0x44, 0x89, 0x41, 0x04, 0x4C, 0x89, 0x49, 0x08, // copies
    0x48, 0x89, 0xC8, 0xC3,
];
/// Drops one, given the address of its pointer: counts one less, and jumps
/// away to free the counts if that was the last.
const WEAK_DROP: &[u8] = &[
    0x48, 0x8B, 0x09, 0x48, 0x83, 0xF9, 0xFF, 0x74, 0x17, 0xF0, 0x48, 0xFF, 0x49, 0x08, 0x75, 0x10, 0xBA, 0x50, 0, 0, 0,
    0x41, 0xB8, 0x08, 0, 0, 0, 0xE9,
];
/// In what the jump takes: the weak pane, whose pointer is at 8, then these.
const WEAK_POINTER: u64 = 0x08;
const CHANNEL: u64 = 0x20;
const MESSAGE: u64 = 0x28;
const TARGET_SIZE: u64 = 0x30;
/// How a vtable of a closure starts that needs no drop: size and alignment.
const THREE_CAPTURES: [u64; 3] = [0, 0x18, 8];
/// In a vtable: the function that takes the closure's box, or its address.
const CALL_ONCE: u32 = 0x18;
const CALL: u32 = 0x20;

#[derive(Clone, Copy)]
struct Jump {
    jump: u32,
    show: u32,
    clone: u32,
    drop: u32,
    defer: u32,
}

fn jump(cx: &Ctx) -> Pick<Jump> {
    // How it is called shows its parameters: an unused one looks used in its
    // own code, because of a function it calls.
    let targets = |c: &Code| -> BTreeSet<u32> {
        c.calls().iter().filter(|call| passes(c.args(call.index), 2)).map(|call| call.target).collect()
    };
    let shared = cx.functions_using(EDIT).iter().map(targets).reduce(|a, b| &a & &b).unwrap_or_default();
    only(shared.into_iter().filter_map(|rva| jump_with(cx, &cx.code(rva)?)))
}

/// `fn({weak pane, channel, message}, app)`: runs `Discord's jump` on the pane,
/// if it is still there, and drops the weak pane.
fn jump_with(cx: &Ctx, code: &Code) -> Option<Jump> {
    let names_pane = leas(code).any(|at| cx.bytes(at, PANE.len()) == Some(PANE.as_bytes()));
    if !names_pane || !passes_fields(code) {
        return None;
    }
    let update = only(leas(code).filter(|&at| words(cx, at) == Some(THREE_CAPTURES))).ok()?;
    let (show, clone, defer) = on_pane(cx, &cx.code(cx.ptr_at(update + CALL)?)?)?;
    let drops = |target: u32| cx.bytes(target, WEAK_DROP.len()) == Some(WEAK_DROP);
    let drop = only(code.calls().into_iter().filter(|c| drops(c.target))).ok()?;
    let [.., load, add, _] = code.ins.get(..=drop.index)? else { return None };
    let of_target = load.op0_register() == Register::RCX
        && slot(load).is_some_and(|slot| holds_target(code, slot))
        && (add.mnemonic(), add.op0_register(), add.try_immediate(1).ok()) == (Mnemonic::Add, Register::RCX, Some(WEAK_POINTER));
    of_target.then_some(Jump { jump: code.begin, show, clone, drop: drop.target, defer })
}

/// Whether the closure's first two captures are the addresses of the channel
/// and the message.
fn passes_fields(code: &Code) -> bool {
    let field = |offset: u64| {
        let loads = |i: &&Instruction| i.mnemonic() == Mnemonic::Lea && i.memory_displacement64() == offset && !on_stack(i);
        let lea = only(code.ins.iter().filter(loads)).ok()?;
        let base = last_write(&code.ins[..code.index_of(lea.ip() as u32)?], lea.memory_base())?;
        let kept = only(code.ins.iter().filter_map(store).filter(|s| s.ip > lea.ip() && s.value == Value::Reg(lea.op0_register()))).ok()?;
        (holds_target(code, slot(base)?) && kept.on_stack()).then_some((kept.base, kept.offset))
    };
    let (Some((base, channel)), Some(message)) = (field(CHANNEL), field(MESSAGE)) else { return false };
    message == (base, channel + 8)
}

fn on_stack(ins: &Instruction) -> bool {
    matches!(ins.memory_base(), Register::RSP | Register::RBP)
}

/// The place on the stack that a `mov` to a register loads.
fn slot(ins: &Instruction) -> Option<(Register, i64)> {
    let loads = ins.mnemonic() == Mnemonic::Mov && ins.op1_kind() == OpKind::Memory && on_stack(ins);
    loads.then(|| (ins.memory_base(), ins.memory_displacement64() as i64))
}

/// Whether `slot` is written once, before the first call, with the function's
/// first parameter.
fn holds_target(code: &Code, slot: (Register, i64)) -> bool {
    let Ok(kept) = only(code.ins.iter().filter_map(store).filter(|s| (s.base, s.offset) == slot)) else { return false };
    let (Some(at), Some(call)) = (code.index_of(kept.ip as u32), code.calls().first().copied()) else { return false };
    let before = &code.ins[..at];
    // rcx itself may have been set to an argument by then.
    let copied = |reg: Register| last_write(before, reg).is_some_and(|i| {
        let untouched = |b: &[Instruction]| last_write(b, Register::RCX).is_none();
        copies(before, reg, Register::RCX) && before.iter().position(|b| b.ip() == i.ip()).is_some_and(|n| untouched(&before[..n]))
    });
    let direct = |reg: Register| reg == Register::RCX && last_write(before, reg).is_none();
    at < call.index && matches!(kept.value, Value::Reg(reg) if copied(reg) || direct(reg))
}

/// What the closure does with the pane: nothing if it shows another channel,
/// else `jump(pane, channel, message, to the top: no, quietly: yes, cx)`. Gives
/// that jump, the function that copies a weak reference, and the one that puts
/// things off.
fn on_pane(cx: &Ctx, code: &Code) -> Option<(u32, u32, u32)> {
    let calls = code.calls();
    let (call, (clone, defer)) = only(calls.iter().filter_map(|c| Some((c, in_jump(cx, &cx.code(c.target)?)?)))).ok()?;
    let args = code.args(call.index);
    let source = |reg: Register| {
        let i = last_write(args, reg).filter(|i| i.op1_kind() == OpKind::Register)?;
        copies(args, reg, i.op1_register()).then(|| i.op1_register())
    };
    let (pane, channel) = (source(Register::RCX)?, source(Register::RDX)?);
    let same_channel = code.ins.iter().any(|i| {
        i.mnemonic() == Mnemonic::Cmp && (i.memory_base(), i.memory_displacement64(), i.op1_register()) == (pane, 8, channel)
    });
    // The channel comes through the first capture, and there are but two.
    let load = |i: &Instruction| {
        let plain = i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.op1_kind() == OpKind::Memory;
        plain.then(|| (i.op0_register(), i.memory_base(), i.memory_displacement64()))
    };
    let loads: Vec<_> = code.ins.iter().filter_map(load).collect();
    let [(captures, Register::RCX, 0), (first, base, 0), (_, base2, 8), ..] = loads[..] else { return None };
    let from_first = (base, base2) == (captures, captures) && loads[3..].iter().find(|l| l.0 == channel) == Some(&(channel, first, 0));
    let not_top = last_write(args, Register::R9)
        .is_some_and(|i| i.mnemonic() == Mnemonic::Xor && i.op1_kind() == OpKind::Register && i.op0_register() == i.op1_register());
    (same_channel && from_first && not_top && stacks(args, Some(0x20), 1, 1)).then_some((call.target, clone, defer))
}

/// If `code` is the pane's jump: the function that copies a weak reference, and
/// the one that puts things off. For another channel it copies the pane's weak
/// workspace, adds channel and message, and hands that over to the workspace's
/// jump.
fn in_jump(cx: &Ctx, code: &Code) -> Option<(u32, u32)> {
    let calls = code.calls();
    let (at, defer) = only((1..calls.len()).filter_map(|n| Some((n, leads_to_workspace(cx, &cx.code(calls[n].target)?)?)))).ok()?;
    let clone = calls[at - 1].target;
    let stored = code.args(calls[at].index).iter().filter_map(store).filter(|s| !s.on_stack());
    let fields: Vec<_> = stored.map(|s| (s.offset, s.size)).collect();
    let ok = cx.bytes(clone, WEAK_CLONE.len()) == Some(WEAK_CLONE)
        && fields == [(CHANNEL as i64, 8), (MESSAGE as i64, 8)]
        && takes(cx, code, 6);
    ok.then_some((clone, defer))
}

/// If `code` puts off a closure of channel, message and weak workspace that
/// ends in the workspace's own jump: the function that does so.
fn leads_to_workspace(cx: &Ctx, code: &Code) -> Option<u32> {
    let from = |code: &Code, start: &[u64], slot: u32| {
        let vtables = leas(code).filter(|&at| words(cx, at).is_some_and(|w| w[3 - start.len()..] == *start));
        cx.code(cx.ptr_at(only(vtables).ok()? + slot)?)
    };
    let names = |c: &Code| leas(c).any(|at| cx.str_at(at).is_some_and(|text| text.ends_with(CHAT_JUMP)));
    let call = from(code, &[TARGET_SIZE, 8], CALL_ONCE).and_then(|run| from(&run, &THREE_CAPTURES, CALL));
    call.filter(|c| c.calls().iter().filter_map(|c| cx.code(c.target)).any(|c| names(&c)))?;
    only((0..code.ins.len()).filter_map(|n| code.tail_jump(n))).ok()
}

/// Whether it is `fn(app, box, vtable)` and lists that for later: as number 4,
/// with the two behind it.
fn defers(cx: &Ctx, code: &Code) -> bool {
    const LATER: u64 = 4;
    let stores: Vec<_> = code.ins.iter().filter_map(store).filter(|s| s.on_stack()).collect();
    let tags = stores.iter().filter(|s| (s.size, s.value) == (2, Value::Imm(LATER)));
    let behind = |tag: &Store, offset, reg| {
        stores.iter().any(|s| (s.base, s.offset, s.size, s.value) == (tag.base, tag.offset + offset, 8, Value::Reg(reg)))
    };
    let Ok(tag) = only(tags) else { return false };
    takes(cx, code, 3) && behind(tag, 8, Register::RDX) && behind(tag, 0x10, Register::R8)
}

/// Where the app has the table of its windows: pointer and length, of 16 bytes
/// for each: a box, which is 0 while it is in use, and a version.
fn windows(cx: &Ctx) -> Pick<u32> {
    let before = |code: Code| {
        let said = code.ins.iter().position(|i| lea_target(i).is_some_and(|at| cx.bytes(at, NO_WINDOW.len()) == Some(NO_WINDOW.as_bytes())))?;
        Some(code.calls().into_iter().rfind(|c| c.index < said)?.target)
    };
    let used: BTreeSet<u32> = cx.functions_using(NO_WINDOW).into_iter().filter_map(before).collect();
    only(used.into_iter().filter_map(|rva| window_table(cx, &cx.code(rva)?)))
}

/// `fn(app, index: r8d, version: edx, ..)` that takes a window out of the table.
fn window_table(cx: &Ctx, code: &Code) -> Option<u32> {
    let is = |i: &Instruction, m, base| i.mnemonic() == m && i.memory_base() == base;
    let at = code.ins.iter().position(|i| is(i, Mnemonic::Cmp, Register::RCX) && i.memory_size().size() == 8)?;
    let (length, rest) = (code.ins[at].memory_displacement64(), &code.ins[at + 1..]);
    let load = rest.iter().position(|i| is(i, Mnemonic::Mov, Register::RCX) && i.op1_kind() == OpKind::Memory)?;
    let (table, base) = (rest[load].memory_displacement64(), rest[load].op0_register());
    let rest: Vec<_> = rest[load + 1..].iter().take_while(|i| !i.is_call_near()).collect();
    let sized = rest.iter().any(|i| i.mnemonic() == Mnemonic::Shl && i.try_immediate(1).ok() == Some(4));
    let version = rest.iter().any(|i| is(i, Mnemonic::Cmp, base) && i.memory_displacement64() == 8 && i.op1_register() == Register::EDX);
    let taken = rest.iter().filter_map(|i| store(i)).any(|s| (s.base, s.offset, s.size, s.value) == (base, 0, 8, Value::Imm(0)));
    (length == table + 8 && sized && version && taken && takes(cx, code, 5)).then(|| u32::try_from(table).ok())?
}

fn leas(code: &Code) -> impl Iterator<Item = u32> + '_ {
    code.ins.iter().filter_map(lea_target)
}

fn words(cx: &Ctx, at: u32) -> Option<[u64; 3]> {
    let bytes = cx.bytes(at, 24)?;
    let word = |n: usize| Some(u64::from_le_bytes(bytes[n * 8..][..8].try_into().ok()?));
    Some([word(0)?, word(1)?, word(2)?])
}

/// The number of the Experiments page: its place in the jump table of the
/// function that gives each settings page its title.
fn page(cx: &Ctx) -> Pick<u32> {
    let also: Vec<u32> = cx.functions_using(PHOENIX_DEV_KEY).iter().map(|c| c.begin).collect();
    let titles = only(cx.functions_using(EXPERIMENTS_KEY).into_iter().filter(|c| also.contains(&c.begin)))?;
    let table = table_by_page(&titles).ok_or(Status::Missing)?;
    let target = |n: u32| {
        let entry = cx.bytes(table.checked_add(n * 4)?, 4)?.try_into().ok()?;
        titles.index_of(table.wrapping_add_signed(i32::from_le_bytes(entry)))
    };
    let is_ours = |at: usize| {
        let mut texts = titles.ins[at..].iter().filter(|i| lea_target(i).is_some());
        let (Some(name), Some(key)) = (texts.next(), texts.next()) else { return false };
        let is = |i: &Instruction, text: &str| lea_target(i).is_some_and(|at| cx.bytes(at, text.len()) == Some(text.as_bytes()));
        let between = titles.ins[at..].iter().filter(|i| (name.ip()..key.ip()).contains(&i.ip()));
        let len = between.filter_map(store).find(|s| s.offset == 8).map(|s| s.value);
        is(name, EXPERIMENTS) && is(key, EXPERIMENTS_KEY) && len == Some(Value::Imm(EXPERIMENTS.len() as u64))
    };
    let pages = (0..=u8::MAX as u32).map_while(|n| Some((n, target(n)?)));
    only(pages.filter(|&(_, at)| is_ours(at)).map(|(n, _)| n))
}

/// The table of `movzx eax,dl; lea b,[table]; movsxd r,[b+rax*4]; add r,b;
/// jmp r`, with which the function must start.
fn table_by_page(code: &Code) -> Option<u32> {
    let at = code.ins.iter().position(|i| lea_target(i).is_some())?;
    let [page, load, entry, add, jump] = code.ins.get(at.checked_sub(1)?..at + 4)? else { return None };
    let (base, index, reg) = (load.op0_register(), page.op0_register().full_register(), jump.op0_register());
    let fits = (page.mnemonic(), page.op1_register()) == (Mnemonic::Movzx, Register::DL)
        && (entry.mnemonic(), entry.op0_register(), entry.memory_base()) == (Mnemonic::Movsxd, reg, base)
        && (entry.memory_index(), entry.memory_index_scale(), entry.memory_displacement64()) == (index, 4, 0)
        && (add.mnemonic(), add.op0_register(), add.op1_register()) == (Mnemonic::Add, reg, base)
        && jump.mnemonic() == Mnemonic::Jmp;
    fits.then(|| lea_target(load))?
}

/// `fn(page: cl, flags: rdx) -> bool`, up to its first jump: mov r8,1<<56;
/// mov rax,rdx; shr rax,28h; and eax,1; test dl,1; je. Without a `.pdata`
/// entry its end is unknown; it is shorter than this.
const GATE: &[u8] = &[
    0x49, 0xB8, 0, 0, 0, 0, 0, 0, 0, 1, 0x48, 0x89, 0xD0, 0x48, 0xC1, 0xE8, 0x28, 0x83, 0xE0, 0x01, 0xF6, 0xC2, 0x01, 0x74,
];
const GATE_MAX: u32 = 0x100;

/// The function that the settings menu asks whether to offer the experiments:
/// it passes the page, and what another function has just returned.
fn gate(cx: &Ctx, page: u32) -> Pick {
    let asks = |c: Code| {
        let asked = c.calls().into_iter().filter(|call| {
            let args = c.args(call.index);
            let answer = c.ins[call.index + 1..].iter().take_while(|i| !i.is_jcc_short_or_near()).any(|i| {
                i.mnemonic() == Mnemonic::Test && (i.op0_register(), i.op1_register()) == (Register::AL, Register::AL)
            });
            args.len() < call.index && sets(args, Register::CL, page as u64) && copies(args, Register::RDX, Register::RAX) && answer
        });
        asked.map(|call| call.target).collect::<Vec<_>>()
    };
    let gate = only(cx.functions_using(MENU).into_iter().flat_map(asks))?;
    let leaf = cx.pdata.containing(gate).is_none() && cx.bytes(gate, GATE.len()) == Some(GATE);
    let code = Code { begin: gate, ins: decode(cx.pe, Func { begin: gate, end: gate + GATE_MAX }) };
    // Nothing in those bytes depends on their address, so a hook can move them.
    let hooked = gate as u64..gate as u64 + GATE.len() as u64;
    if leaf && !code.jumps_into(&hooked) { Ok(gate) } else { Err(Status::Missing) }
}

/// `fn(client, name, length, bucket, variant)`: puts the last four together
/// with a 1, which stands for a choice of the person, and stores that. Its twin
/// with a 0 applies a list. This is all of it but the address of the call.
const OVERRIDE_START: &[u8] = &[
    0x48, 0x83, 0xEC, 0x48, 0x8B, 0x44, 0x24, 0x70, 0x48, 0x89, 0x54, 0x24, 0x30, 0x4C, 0x89, 0x44, 0x24, 0x38, 0x44, 0x89,
    0x4C, 0x24, 0x28, 0x89, 0x44, 0x24, 0x2C, 0xC6, 0x44, 0x24, 0x40, 0x01, 0x48, 0x8D, 0x54, 0x24, 0x28, 0xE8,
];
const OVERRIDE_END: &[u8] = &[0x90, 0x48, 0x83, 0xC4, 0x48, 0xC3];

fn set_override(cx: &Ctx) -> Pick {
    let text = cx.pe.section(".text").ok_or(Status::Missing)?;
    let found = memmem::find_iter(cx.pe.section_bytes(text), OVERRIDE_START).map(|at| text.rva + at as u32);
    let stores: Vec<u32> = cx.functions_using(LAYER).iter().map(|c| c.begin).collect();
    let is_ours = |code: &Code| {
        let ends = cx.bytes(code.begin + OVERRIDE_START.len() as u32 + 4, OVERRIDE_END.len()) == Some(OVERRIDE_END);
        let [call] = code.calls()[..] else { return false };
        ends && stores.contains(&call.target) && code.has_movable_prologue() && takes(cx, code, 5)
    };
    only(found.filter_map(|at| cx.code(at)).filter(is_ours).map(|c| c.begin))
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, size, with32, Image, Op, Reg, Run};
    use crate::report::Status::{Ambiguous, Missing};
    use Op::{Call, Jmp, Lea};

    const RET: &[u8] = &[0xC3];
    const JUMP: &str = "navigation.jump";
    const SHOW: &str = "navigation.show";
    const CLONE: &str = "navigation.weak_clone";
    const DROP: &str = "navigation.weak_drop";
    const VISIBLE: &str = "navigation.page_visible";
    const OVERRIDE: &str = "navigation.set_override";
    const PAGE: &str = "navigation.experiments_page";
    const DEFER: &str = "app.defer";
    const WINDOWS: &str = "app.windows";

    /// The whole function that copies a weak reference.
    const CLONE_CODE: &[u8] = &[
        0x8B, 0x02, 0x44, 0x8B, 0x42, 0x04, 0x4C, 0x8B, 0x4A, 0x08, 0x49, 0x83, 0xF9, 0xFF, 0x74, 0x07, 0xF0, 0x49, 0xFF,
        0x41, 0x08, 0x7E, 0x16, 0x0F, 0x10, 0x42, 0x10, 0x0F, 0x11, 0x41, 0x10, 0x89, 0x01, 0x44, 0x89, 0x41, 0x04, 0x4C,
        0x89, 0x49, 0x08, 0x48, 0x89, 0xC8, 0xC3, 0x0F, 0x0B,
    ];
    /// The one that drops it, up to the `jmp` that frees the counts.
    const DROP_CODE: &[u8] = &[
        0x48, 0x8B, 0x09, 0x48, 0x83, 0xF9, 0xFF, 0x74, 0x17, 0xF0, 0x48, 0xFF, 0x49, 0x08, 0x75, 0x10, 0xBA, 0x50, 0, 0,
        0, 0x41, 0xB8, 0x08, 0, 0, 0,
    ];

    // In the jump: the fields after the weak pane, and where it keeps them.
    const FIELDS: &[u8] = &[0x48, 0x8D, 0x4A, 0x20, 0x4C, 0x8D, 0x42, 0x28]; // lea rcx,[rdx+20h]; lea r8,[rdx+28h]
    const KEEP: &[u8] = &[0x48, 0x89, 0x4D, 0xD0, 0x4C, 0x89, 0x45, 0xD8]; // mov [rbp-30h],rcx; mov [rbp-28h],r8
    const DROP_ARG: &[u8] = &[0x48, 0x8B, 0x4D, 0x20, 0x48, 0x83, 0xC1, 0x08]; // mov rcx,[rbp+20h]; add rcx,8
    // In what it runs on the pane: the two captures, the checks, the call.
    const CAPTURES: &[u8] = &[0x48, 0x8B, 0x01, 0x4C, 0x8B, 0x38, 0x4C, 0x8B, 0x60, 0x08]; // mov rax,[rcx]; mov r15,[rax]; mov r12,[rax+8]
    const CHANNEL: &[u8] = &[0x49, 0x8B, 0x1F]; // mov rbx,[r15]
    const SAME_CHANNEL: &[u8] = &[0x48, 0x39, 0x5F, 0x08]; // cmp [rdi+8],rbx
    const QUIET: &[u8] = &[0xC6, 0x44, 0x24, 0x20, 0x01]; // mov byte [rsp+20h],1
    const NOT_TOP: &[u8] = &[0x45, 0x31, 0xC9]; // xor r9d,r9d
    const CHANNEL_ARG: &[u8] = &[0x48, 0x89, 0xDA]; // mov rdx,rbx
    // In Discord's own jump: what it hands to the workspace.
    const HANDS_OVER: &[u8] = &[0x49, 0x89, 0x7E, 0x20, 0x49, 0x89, 0x76, 0x28]; // mov [r14+20h],rdi; mov [r14+28h],rsi
    const LAST_PARAM: &[u8] = &[0x48, 0x8B, 0x5D, 0x58]; // mov rbx,[rbp+58h]

    const DEFER_ARGS: &[u8] = &[0x48, 0x89, 0xF1, 0x48, 0x89, 0xC2]; // mov rcx,rsi; mov rdx,rax
    /// sub rsp,68h; mov rax,[rcx]; mov [rsp+38h],rdx; mov [rsp+40h],r8
    const DEFER_START: &[u8] = &[0x48, 0x83, 0xEC, 0x68, 0x48, 0x8B, 0x01, 0x48, 0x89, 0x54, 0x24, 0x38, 0x4C, 0x89, 0x44, 0x24, 0x40];
    /// mov word [rsp+30h],4; lea rdx,[rsp+30h]
    const DEFER_TAG: &[u8] = &[0x66, 0xC7, 0x44, 0x24, 0x30, 4, 0, 0x48, 0x8D, 0x54, 0x24, 0x30];

    const EDIT_ARGS: &[u8] = &[0x48, 0x89, 0xF1, 0x48, 0x89, 0xFA]; // mov rcx,rsi; mov rdx,rdi

    fn jumps(i: &mut Image) {
        let edit = i.string("edit message");
        let pane = i.string("discord_desktop_chat::chat::pane::ChatPaneView");
        let path = "discord-desktop-workspace/src\\nav\\chat_jump.rs";
        let path_at = i.string(path);
        let place = i.words(&[Image::pointer(path_at), path.len() as u64, 0x20_0000_001C]);
        for name in ["upgrade", "update", "defer", "free"] {
            i.func(name, vec![b(RET)]);
        }
        i.leaf("clone", vec![b(CLONE_CODE)]);
        i.leaf("drop", vec![b(DROP_CODE), Jmp("free")]);
        // From the workspace's end to the pane's.
        i.func("ws_jump", vec![Lea(Reg::R8, place), b(RET)]);
        i.func("ws_call", vec![Call("ws_jump"), b(RET)]);
        let update_ws = i.words(&[0, 0x18, 8, 0, 0]);
        i.func("ws_run", vec![Lea(Reg::Rax, update_ws), b(RET)]);
        let deferred = i.words(&[0, 0x30, 8, 0, 0]);
        i.func("ws_defer", vec![Lea(Reg::R8, deferred), b(DEFER_ARGS), Jmp("defer")]);
        i.func("push", vec![b(RET)]);
        i.func("defer", vec![b(DEFER_START), b(DEFER_TAG), Call("push"), b(&[0x48, 0x83, 0xC4, 0x68, 0xC3])]);
        i.point(update_ws + 0x20, "ws_call");
        i.point(deferred + 0x18, "ws_run");
        i.func("jump_to", vec![
            // push rbp; push r14; push r12; push rsi; push rdi; sub rsp,80h; lea rbp,[rsp+80h]
            b(&[0x55, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x48, 0x81, 0xEC, 0x80, 0, 0, 0, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0, 0, 0]),
            b(&[0x4C, 0x89, 0xC6, 0x48, 0x89, 0xD7, 0x49, 0x89, 0xCC]), // mov rsi,r8; mov rdi,rdx; mov r12,rcx
            b(&[0x44, 0x88, 0x4D, 0xF0, 0x8A, 0x45, 0x50]),             // mov [rbp-10h],r9b; mov al,[rbp+50h]
            b(LAST_PARAM),
            b(&[0x49, 0x81, 0xC4, 0x68, 0x25, 0, 0]),                   // add r12,2568h
            b(&[0x4C, 0x8D, 0x75, 0x90, 0x4C, 0x89, 0xF1, 0x4C, 0x89, 0xE2]), // lea r14,[rbp-70h]; mov rcx,r14; mov rdx,r12
            Call("clone"),
            b(&[0x48, 0x8B, 0x0B]), // mov rcx,[rbx]
            b(HANDS_OVER),
            b(&[0x4C, 0x89, 0xF2]), // mov rdx,r14
            Call("ws_defer"),
            b(&[0x48, 0x81, 0xC4, 0x80, 0, 0, 0, 0x5F, 0x5E, 0x41, 0x5C, 0x41, 0x5E, 0x5D, 0xC3]),
        ]);
        i.func("on_pane", vec![
            b(CAPTURES),
            b(&[0x48, 0x89, 0xD7]), // mov rdi,rdx
            b(CHANNEL),
            b(SAME_CHANNEL),
            Call("upgrade"),
            b(&[0x4D, 0x8B, 0x3C, 0x24]),                               // mov r15,[r12]
            b(&[0x48, 0x8D, 0x45, 0xB0, 0x48, 0x89, 0x44, 0x24, 0x28]), // lea rax,[rbp-50h]; mov [rsp+28h],rax
            b(QUIET),
            b(&[0x48, 0x89, 0xF9]), // mov rcx,rdi
            b(CHANNEL_ARG),
            b(&[0x4D, 0x89, 0xF8]), // mov r8,r15
            b(NOT_TOP),
            Call("jump_to"),
            b(RET),
        ]);
        let update = i.words(&[0, 0x18, 8, 0, 0]);
        i.point(update + 0x20, "on_pane");
        i.func("jump", vec![
            // push rbp; push rsi; sub rsp,0A8h; lea rbp,[rsp+80h]
            b(&[0x55, 0x56, 0x48, 0x81, 0xEC, 0xA8, 0, 0, 0, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0, 0, 0]),
            b(&[0x48, 0x89, 0xD6, 0x48, 0x89, 0xCA]),       // mov rsi,rdx; mov rdx,rcx
            b(&[0x48, 0x8D, 0x4D, 0xF0, 0x48, 0x89, 0x55, 0x20]), // lea rcx,[rbp-10h]; mov [rbp+20h],rdx
            Call("upgrade"),
            b(&[0x48, 0x8B, 0x55, 0x20]), // mov rdx,[rbp+20h]
            b(FIELDS),
            b(KEEP),
            Lea(Reg::Rax, update),
            Lea(Reg::R8, pane),
            b(&[0x41, 0xB9, 0x2E, 0, 0, 0, 0x48, 0x89, 0xF1]), // mov r9d,2Eh; mov rcx,rsi
            Call("update"),
            b(DROP_ARG),
            Call("drop"),
            b(&[0x48, 0x81, 0xC4, 0xA8, 0, 0, 0, 0x5E, 0x5D, 0xC3]),
        ]);
        i.func("edit", vec![Lea(Reg::Rdx, edit), Call("update"), b(EDIT_ARGS), Call("jump"), b(RET)]);
        i.func("edit2", vec![Lea(Reg::Rdx, edit), Call("update"), b(EDIT_ARGS), Call("jump"), b(RET)]);
    }

    // In the menu that lists the Experiments page for some.
    const ASK: &[u8] = &[0xB1, 0x02, 0x48, 0x89, 0xC2]; // mov cl,2; mov rdx,rax
    const ANSWER: &[u8] = &[0x89, 0xC6, 0x84, 0xC0, 0x74, 0]; // mov esi,eax; test al,al; je +0
    /// mov r8,1<<56; mov rax,rdx; shr rax,28h; and eax,1; test dl,1; je +1Fh
    const GATE: &[u8] = &[
        0x49, 0xB8, 0, 0, 0, 0, 0, 0, 0, 1, 0x48, 0x89, 0xD0, 0x48, 0xC1, 0xE8, 0x28, 0x83, 0xE0, 0x01, 0xF6, 0xC2, 0x01,
        0x74, 0x1F,
    ];
    const GATE_REST: &[u8] = &[0x0F, 0xB6, 0xC9, 0x89, 0xC8, 0xC3]; // movzx ecx,cl; mov eax,ecx; ret
    /// sub rsp,48h; mov eax,[rsp+70h]; mov [rsp+30h],rdx; mov [rsp+38h],r8;
    /// mov [rsp+28h],r9d; mov [rsp+2Ch],eax
    const OVERRIDE_CODE: &[u8] = &[
        0x48, 0x83, 0xEC, 0x48, 0x8B, 0x44, 0x24, 0x70, 0x48, 0x89, 0x54, 0x24, 0x30, 0x4C, 0x89, 0x44, 0x24, 0x38, 0x44,
        0x89, 0x4C, 0x24, 0x28, 0x89, 0x44, 0x24, 0x2C,
    ];
    const BY_PERSON: &[u8] = &[0xC6, 0x44, 0x24, 0x40, 0x01]; // mov byte [rsp+40h],1
    const FROM_LIST: &[u8] = &[0xC6, 0x44, 0x24, 0x40, 0x00];
    const OVERRIDE_ARG: &[u8] = &[0x48, 0x8D, 0x54, 0x24, 0x28]; // lea rdx,[rsp+28h]
    const OVERRIDE_END: &[u8] = &[0x90, 0x48, 0x83, 0xC4, 0x48, 0xC3];

    fn title(name: u32, len: u32, key: u32) -> Vec<Op> {
        // mov [rcx],rax; mov qword [rcx+8],len
        vec![Lea(Reg::Rax, name), with32(&[0x48, 0x89, 0x01, 0x48, 0xC7, 0x41, 0x08], len, &[]), Lea(Reg::Rdx, key), b(RET)]
    }

    fn experiments(i: &mut Image) {
        let texts = i.string("ExperimentsDESKTOP_EXPERIMENTSPhoenix DevDESKTOP_PHOENIX_DEV");
        let menu = i.string("user-settings-menu");
        let layer = i.string("client_override");
        let head = 21; // as below
        let (other, page) = (title(texts + 30, 11, texts + 41), title(texts, 11, texts + 11));
        let table = i.jump_table(&[("titles", head), ("titles", head), ("titles", head + size(&other))]);
        let start = vec![
            b(&[0x0F, 0xB6, 0xC2]), // movzx eax,dl
            Lea(Reg::Rcx, table),
            b(&[0x48, 0x63, 0x04, 0x81, 0x48, 0x01, 0xC8, 0xFF, 0xE0]), // movsxd rax,[rcx+rax*4]; add rax,rcx; jmp rax
            b(&[0x0F, 0x0B]),
        ];
        assert_eq!(size(&start), head);
        i.func("titles", [start, other, page].concat());
        i.func("flags", vec![b(RET)]);
        i.leaf("gate", vec![b(GATE), b(GATE_REST)]);
        i.func("menu", vec![Lea(Reg::Rdx, menu), Call("flags"), b(ASK), Call("gate"), b(ANSWER), b(RET)]);
        i.func("store", vec![Lea(Reg::R9, layer), b(&[0x48, 0x8B, 0x02, 0x48, 0x8B, 0x01, 0xC3])]); // mov rax,[rdx]; mov rax,[rcx]
        let wrapper = |by: &[u8]| vec![b(OVERRIDE_CODE), b(by), b(OVERRIDE_ARG), Call("store"), b(OVERRIDE_END)];
        i.func("override", wrapper(BY_PERSON));
        i.func("override_list", wrapper(FROM_LIST));
    }

    /// inc qword [rcx+5F0h]; mov edi,r8d; cmp [rcx+110h],rdi
    const WINDOW_AT: &[u8] = &[0x48, 0xFF, 0x81, 0xF0, 5, 0, 0, 0x44, 0x89, 0xC7, 0x48, 0x39, 0xB9, 0x10, 1, 0, 0];
    /// mov rax,[rcx+108h]; mov rsi,rdi; shl rsi,4; cmp [rax+rsi+8],edx
    const WINDOW_ENTRY: &[u8] = &[0x48, 0x8B, 0x81, 8, 1, 0, 0, 0x48, 0x89, 0xFE, 0x48, 0xC1, 0xE6, 4, 0x39, 0x54, 0x30, 8];
    /// add rax,rsi; mov r15,[rax]; mov qword [rax],0
    const WINDOW_TAKEN: &[u8] = &[0x48, 0x01, 0xF0, 0x4C, 0x8B, 0x38, 0x48, 0xC7, 0, 0, 0, 0, 0];

    fn windows(i: &mut Image) {
        let gone = i.string("window not found");
        i.func("in_window", vec![
            b(&[0x4C, 0x89, 0xCB, 0x4C, 0x8B, 0x74, 0x24, 0x28]), // mov rbx,r9; mov r14,[rsp+28h]
            b(WINDOW_AT), b(WINDOW_ENTRY), b(WINDOW_TAKEN), b(RET)]);
        for name in ["asks", "asks2"] {
            i.func(name, vec![Call("free"), Call("in_window"), Lea(Reg::R8, gone), Call("update"), b(RET)]);
        }
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = Image::default();
        jumps(&mut i);
        windows(&mut i);
        experiments(&mut i);
        change(&mut i);
        i.locate()
    }

    #[test]
    fn finds_all() {
        let r = run(|_| {});
        r.assert_at(JUMP, "jump");
        r.assert_at(SHOW, "jump_to");
        r.assert_at(CLONE, "clone");
        r.assert_at(DROP, "drop");
        r.assert_at(VISIBLE, "gate");
        r.assert_at(OVERRIDE, "override");
        assert_eq!(r.located.constants.get(PAGE), Some(&2));
        r.assert_at(DEFER, "defer");
        assert_eq!(r.located.constants.get(WINDOWS), Some(&0x108));
    }

    #[test]
    fn what_runs_later_is_known_by_its_number() {
        for (what, from, to) in [("another number", DEFER_TAG, &DEFER_TAG.iter().map(|&b| if b == 4 { 5 } else { b }).collect::<Vec<_>>()[..]), ("no vtable", DEFER_START, &DEFER_START[..12])] {
            let r = run(|i| i.replace("defer", b(from), b(to)));
            assert_eq!(r.status(DEFER), Missing, "{what}");
            r.assert_at(JUMP, "jump");
        }
    }

    #[test]
    fn the_windows_are_a_table_of_boxes() {
        for (from, to) in [
            (WINDOW_AT, [&WINDOW_AT[..13], &[0x18]].concat()),       // the length elsewhere
            (WINDOW_ENTRY, [&WINDOW_ENTRY[..13], &[5]].concat()),    // larger entries
            (WINDOW_TAKEN, vec![0x90; WINDOW_TAKEN.len()]),          // not taken out
        ] {
            let r = run(|i| i.replace("in_window", b(from), b(&[&to[..], &from[to.len()..]].concat())));
            assert_eq!(r.located.constants.get(WINDOWS), None);
        }
        assert_eq!(run(|i| ["asks", "asks2"].iter().for_each(|f| i.retarget(f, 1, "free"))).located.constants.get(WINDOWS), None);
    }

    fn no_jump(what: &str, change: impl Fn(&mut Image)) {
        let r = run(change);
        assert_eq!([JUMP, SHOW, CLONE, DROP].map(|role| r.status(role)), [Missing; 4], "{what}");
        r.assert_at(VISIBLE, "gate");
    }

    #[test]
    fn the_jump_is_what_both_editors_call() {
        no_jump("one does not", |i| i.remove_call("edit", "jump"));
        no_jump("no editor", |i| {
            i.remove("edit");
            i.remove("edit2");
        });
        let r = run(|i| {
            let code = i.ops("jump").clone();
            i.func("jump_too", code);
            for editor in ["edit", "edit2"] {
                i.ops(editor).splice(1..1, [b(EDIT_ARGS), Call("jump_too")]);
            }
        });
        assert_eq!(r.status(JUMP), Ambiguous);
    }

    #[test]
    fn the_jump_takes_a_weak_pane_a_channel_and_a_message() {
        // lea rcx,[rdx+18h]
        no_jump("a shorter pane", |i| i.replace("jump", b(FIELDS), b(&[0x48, 0x8D, 0x4A, 0x18, 0x4C, 0x8D, 0x42, 0x28])));
        no_jump("message first", |i| i.replace("jump", b(KEEP), b(&[0x4C, 0x89, 0x45, 0xD0, 0x48, 0x89, 0x4D, 0xD8])));
        no_jump("something else's fields", |i| i.replace("jump", b(FIELDS), b(&[0x48, 0x8D, 0x4E, 0x20, 0x4C, 0x8D, 0x46, 0x28])));
        no_jump("three parameters", |i| i.replace("edit2", b(EDIT_ARGS), b(&[0x48, 0x89, 0xF1, 0x48, 0x89, 0xFA, 0x49, 0x89, 0xC0])));
        no_jump("another view", |i| {
            let text = i.string("discord_desktop_chat::chat::pane::ChatPaneRow_");
            let Some(Lea(_, at)) = i.ops("jump").iter_mut().find(|o| matches!(o, Lea(Reg::R8, _))) else { panic!() };
            *at = text;
        });
    }

    #[test]
    fn the_pane_must_show_the_channel_and_jump_quietly() {
        no_jump("no check", |i| i.ops("on_pane").retain(|o| *o != b(SAME_CHANNEL)));
        no_jump("captures swapped", |i| i.replace("on_pane", b(CHANNEL), b(&[0x49, 0x8B, 0x1C, 0x24]))); // mov rbx,[r12]
        no_jump("another channel", |i| i.replace("on_pane", b(CHANNEL_ARG), b(&[0x48, 0x89, 0xF2]))); // mov rdx,rsi
        no_jump("to the top", |i| i.replace("on_pane", b(NOT_TOP), b(&[0x41, 0xB1, 0x01]))); // mov r9b,1
        no_jump("not quietly", |i| i.replace("on_pane", b(QUIET), b(&[0xC6, 0x44, 0x24, 0x20, 0x00])));
        no_jump("no jump", |i| i.remove_call("on_pane", "jump_to"));
    }

    #[test]
    fn the_jump_must_lead_to_the_workspace() {
        no_jump("another end", |i| i.retarget("ws_call", 0, "update"));
        no_jump("another hand-over", |i| i.replace("jump_to", b(HANDS_OVER), b(&[0x49, 0x89, 0x7E, 0x18, 0x49, 0x89, 0x76, 0x20])));
        no_jump("five parameters", |i| i.ops("jump_to").retain(|o| *o != b(LAST_PARAM)));
    }

    #[test]
    fn weak_references_must_be_as_expected() {
        let changed = |code: &[u8], at: usize| {
            let mut code = code.to_vec();
            code[at] ^= 1;
            b(&code)
        };
        no_jump("clone", |i| i.replace("clone", b(CLONE_CODE), changed(CLONE_CODE, 26)));
        no_jump("drop", |i| i.replace("drop", b(DROP_CODE), changed(DROP_CODE, 13)));
        no_jump("not dropped", |i| i.remove_call("jump", "drop"));
        // mov rcx,[rbp+20h]; add rcx,10h
        no_jump("something else is", |i| i.replace("jump", b(DROP_ARG), b(&[0x48, 0x8B, 0x4D, 0x20, 0x48, 0x83, 0xC1, 0x10])));
    }

    fn no_page(what: &str, change: impl Fn(&mut Image)) {
        let r = run(change);
        assert_eq!(r.status(VISIBLE), Missing, "{what}");
        assert!(!r.located.constants.contains_key(PAGE), "{what}");
        r.assert_at(OVERRIDE, "override");
        r.assert_at(JUMP, "jump");
    }

    #[test]
    fn the_page_is_the_one_with_that_title() {
        no_page("another title", |i| {
            let text = i.string("Experiment!DESKTOP_EXPERIMENTS");
            let titles = i.ops("titles").iter_mut().filter_map(|o| if let Lea(_, at) = o { Some(at) } else { None });
            let [.., name, key] = &mut titles.collect::<Vec<_>>()[..] else { panic!() };
            (**name, **key) = (text, text + 11);
        });
        no_page("the menu asks for another", |i| i.replace("menu", b(ASK), b(&[0xB1, 0x01, 0x48, 0x89, 0xC2])));
        no_page("other flags", |i| i.replace("menu", b(ASK), b(&[0xB1, 0x02, 0x48, 0x89, 0xCA]))); // mov rdx,rcx
        no_page("no answer", |i| i.replace("menu", b(ANSWER), b(&[0x74, 0])));
    }

    #[test]
    fn the_gate_must_start_as_expected() {
        no_page("another bit", |i| {
            let mut code = GATE.to_vec();
            code[8] = 1;
            i.replace("gate", b(GATE), b(&code));
        });
        // jne back to +0Ah, from the end
        no_page("a jump into the hook", |i| {
            let at = size(i.ops("gate"));
            i.ops("gate").push(b(&[0x75, (0x0Ai32 - at as i32 - 2) as u8]));
        });
    }

    #[test]
    fn the_override_is_the_persons_own() {
        let status = |change: fn(&mut Image)| {
            let r = run(change);
            r.assert_at(VISIBLE, "gate");
            r.status(OVERRIDE)
        };
        assert_eq!(status(|i| i.remove("override")), Missing);
        assert_eq!(status(|i| i.replace("override_list", b(FROM_LIST), b(BY_PERSON))), Ambiguous);
        assert_eq!(status(|i| i.retarget("override", 0, "update")), Missing);
        assert_eq!(status(|i| i.replace("override", b(OVERRIDE_END), b(&[0x90, 0x48, 0x83, 0xC4, 0x48, 0x90]))), Missing);
    }
}
