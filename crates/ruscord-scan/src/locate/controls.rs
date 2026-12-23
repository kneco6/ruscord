//! What the plugin list needs: Discord's settings row with a switch
//! (`kit.switch_row`), the function its clicks end up in (`settings.message`),
//! and three setters the row uses (`kit.on_click`, `kit.cursor_pointer`,
//! `kit.opacity`).

use std::collections::BTreeSet;

use iced_x86::{FlowControl, Instruction, Mnemonic, OpKind, Register};

use super::code::{copies, last_write, store, Call, Code, Store, Value};
use super::kit::Style;
use super::signature::{any_reads, takes, Base, Flow};
use super::{only, Ctx, Pick, Picks};
use crate::report::Status;

const SWITCH_ID: &str = "switch-labels";
/// The type a click on the settings screen sends.
const MESSAGE_TYPE: &str = "discord_desktop_user_settings_view::msg::FrameMsg";

pub(super) const STRINGS: &[&str] = &[SWITCH_ID, MESSAGE_TYPE];

/// Parameters of `kit.switch_row` (id, label, options, checked, disabled,
/// message, its vtable, theme), `settings.message` (this, message, window,
/// app), and `kit.on_click` (element, message, its vtable).
const SWITCH_PARAMS: usize = 8;
const MESSAGE_PARAMS: usize = 4;
const CLICK_PARAMS: usize = 3;
/// The switch's stack parameters by offset from rsp at entry, and size:
/// disabled, the message with its vtable, theme.
const SWITCH_STACK: [(i64, i64); 3] = [(0x28, 1), (0x30, 16), (0x40, 8)];
/// Which parameter of the switch the options are, and the register they come in.
const OPTIONS: Base = Base::Param(2);
const OPTIONS_REG: Register = Register::R8;

/// A field of the switch's options.
struct Field {
    offset: i64,
    size: i64,
    /// What the row compares it with to see that it is not set: how many bytes
    /// of it, and their value.
    unset: Option<(usize, u64)>,
}

const fn field(offset: i64, size: i64, unset: Option<(usize, u64)>) -> Field {
    Field { offset, size, unset }
}

/// The options Ruscord builds. Discord frees what they point to, so a field
/// that moved, or another value for "not set", would corrupt its memory.
const DESCRIPTION: Field = field(0x38, 8, Some((8, 0)));
const TEXT: Field = field(0x40, 8, Some((8, 0)));
const TEXT_LEN: Field = field(0x48, 8, None);
const FIELDS: [Field; 7] = [
    field(0x00, 0x18, Some((1, 0xFF))), // accessible label, a string
    field(0x18, 0x18, Some((1, 0xFF))), // accessible description, a string
    field(0x30, 8, Some((8, 0))),       // element after the label
    DESCRIPTION,                        // description, an element
    TEXT,
    TEXT_LEN,
    field(0x50, 2, Some((2, 0xFFFF))), // icon
];

/// The mouse cursor in the style struct, relative to the field `flex` writes.
const CURSOR_FROM_DISPLAY: i64 = 6;
const CURSOR_POINTER: u64 = 5;
/// The opacity in the style struct, relative to how much an element shrinks.
const OPACITY_FROM_SHRINK: i64 = 8;

pub(super) struct Controls {
    /// The switch row by its string; its options are still to be checked.
    row: Pick<Code>,
    /// Gets a `MESSAGE_TYPE` out of a message of any type.
    downcast: Pick,
    style: Style,
}

pub(super) fn find(cx: &Ctx, style: Style) -> Controls {
    let passes = |c: &Code, ptr: Register, len: Register, text: &str| {
        c.calls().iter().any(|call| cx.passes_str(c.args(call.index), ptr, len, text))
    };
    let rows = cx.functions_using(SWITCH_ID).into_iter();
    let downcasts = cx.functions_using(MESSAGE_TYPE).into_iter();
    Controls {
        row: only(rows.filter(|c| passes(c, Register::RDX, Register::R8, SWITCH_ID))),
        downcast: only(downcasts.filter(|c| passes(c, Register::RCX, Register::RDX, MESSAGE_TYPE)))
            .and_then(|c| if only_reads_fat_pointer(&c) { Ok(c.begin) } else { Err(Status::Missing) }),
        style,
    }
}

impl Controls {
    pub fn callers_of(&self) -> Option<u32> {
        self.downcast.ok()
    }

    /// `sites`: every direct call to `callers_of`, among others. `out` already
    /// has the kit.
    pub fn finish(self, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        let message = self.downcast.and_then(|downcast| {
            let callers: BTreeSet<u32> =
                cx.real_sites(sites, downcast).iter().filter_map(|&at| Some(cx.pdata.containing(at)?.begin)).collect();
            only(callers.iter().copied().filter(|&c| handles_messages(cx, c, downcast, &callers)))
        });
        out.functions.insert("settings.message", message);

        let known = |role: &str| out.functions.get(role).copied().and_then(Result::ok);
        let is_switch = |row: &Code| {
            let (Some(id), Some(items_start)) = (known("kit.id"), known("kit.items_start")) else { return false };
            row.calls().iter().any(|c| {
                c.target == id && cx.passes_str(row.args(c.index), Register::RDX, Register::R8, SWITCH_ID)
            }) && takes_switch_parameters(cx, row)
                && uses_options(row, items_start)
        };
        let switch = self.row.as_ref().map_err(|&s| s).and_then(|r| if is_switch(r) { Ok(r.begin) } else { Err(Status::Missing) });

        // The row makes itself clickable: the cursor, then the message.
        let click = self.row.as_ref().map_err(|&s| s).and_then(|row| {
            let deref_mut = self.style.deref_mut.ok_or(Status::Missing)?;
            let calls = row.calls();
            let targets: BTreeSet<u32> = calls.iter().map(|c| c.target).collect();
            let click = only(targets.into_iter().filter(|&t| cx.code(t).is_some_and(|c| sets_click(cx, &c, deref_mut))))?;
            Ok((deref_mut, calls, click))
        });
        let cursor = click.as_ref().map_err(|&s| s).and_then(|(deref_mut, calls, click)| {
            let field = self.style.display.ok_or(Status::Missing)? + CURSOR_FROM_DISPLAY;
            let at = only((0..calls.len()).filter(|&n| calls[n].target == *click))?;
            let before = at.checked_sub(1).map(|n| calls[n].target).and_then(|t| cx.code(t)).ok_or(Status::Missing)?;
            let fits = first_call(&before) == Some(*deref_mut)
                && matches!(before.object_stores()[..], [s] if s.constant() == (field, 1, Some(CURSOR_POINTER)));
            if fits { Ok(before.begin) } else { Err(Status::Missing) }
        });
        // The row dims the label of a switch that is disabled.
        let opacity = self.row.as_ref().map_err(|&s| s).and_then(|row| {
            let deref_mut = self.style.deref_mut.ok_or(Status::Missing)?;
            let flex_none = known("kit.flex_none").and_then(|f| cx.code(f)).ok_or(Status::Missing)?;
            let shrink = flex_none.object_stores().get(1).ok_or(Status::Missing)?.offset;
            let at = shrink + OPACITY_FROM_SHRINK;
            let dims = |c: &&Call| loads_f32(cx, row.args(c.index)).is_some_and(|v| v > 0.0 && v < 1.0);
            let targets: BTreeSet<u32> = row.calls().iter().filter(dims).map(|c| c.target).collect();
            only(targets.into_iter().filter(|&t| {
                cx.code(t).is_some_and(|c| {
                    first_call(&c) == Some(deref_mut)
                        && matches!(c.object_stores()[..], [tag, value]
                            if tag.constant() == (at, 4, Some(1)) && value.constant() == (at + 4, 4, None))
                })
            }))
        });
        out.functions.insert("kit.opacity", opacity);
        out.functions.insert("kit.switch_row", switch);
        out.functions.insert("kit.on_click", click.map(|(_, _, click)| click));
        out.functions.insert("kit.cursor_pointer", cursor);
    }
}

/// The constant that xmm1, a second parameter, holds after `args`.
fn loads_f32(cx: &Ctx, args: &[Instruction]) -> Option<f32> {
    let load = last_write(args, Register::XMM1)?;
    let constant = load.mnemonic() == Mnemonic::Movss && load.is_ip_rel_memory_operand();
    let at = constant.then(|| load.ip_rel_memory_address())?.try_into().ok()?;
    Some(f32::from_le_bytes(cx.bytes(at, 4)?.try_into().ok()?))
}

fn first_call(code: &Code) -> Option<u32> {
    code.calls().first().map(|c| c.target)
}

/// Whether all it takes from its parameter is a pointer and a vtable, and it
/// changes nothing.
fn only_reads_fat_pointer(code: &Code) -> bool {
    Flow::of(code).is_some_and(|flow| {
        let reads: Vec<_> = flow.reads.iter().copied().collect();
        flow.writes.is_empty() && reads == [(Base::Param(0), 0, 8), (Base::Param(0), 8, 8)]
    })
}

/// Whether the function at `rva` is the `call_mut` and `call` of the closure
/// that gets the settings screen's messages, and only borrows them.
fn handles_messages(cx: &Ctx, rva: u32, downcast: u32, callers: &BTreeSet<u32>) -> bool {
    // `call_mut` and `call` are the same code; `call_once`, right before them
    // in the vtable, is the other one that reads the message.
    let [call_mut, call] = cx.pointers_to(rva)[..] else { return false };
    let call_once = call_mut.checked_sub(8).and_then(|at| cx.ptr_at(at));
    if call != call_mut + 8 || !call_once.is_some_and(|once| once != rva && callers.contains(&once)) {
        return false;
    }
    let Some(code) = cx.code(rva) else { return false };
    let borrows = code.calls().first().is_some_and(|first| first.target == downcast && hands_over(&code, *first));
    borrows && Flow::of_jump_table(cx, &code).is_some_and(|flow| flow.takes(cx, MESSAGE_PARAMS) && flow.writes.is_empty())
}

/// Whether the second parameter goes to `first`, the first call, and nowhere
/// else: after that call the function does not have it any more.
fn hands_over(code: &Code, first: Call) -> bool {
    let args = &code.ins[..first.index];
    let Some(copy) = last_write(args, Register::RCX).and_then(|i| code.index_of(i.ip() as u32)) else { return false };
    copies(args, Register::RCX, Register::RDX)
        && !any_reads(&args[..copy], Register::RDX)
        && !any_reads(&args[copy + 1..], Register::RDX)
        && !any_reads(&args[copy + 1..], Register::RCX)
}

fn takes_switch_parameters(cx: &Ctx, row: &Code) -> bool {
    Flow::of(row).is_some_and(|flow| {
        let of = |base: Base| flow.reads.iter().filter(move |r| r.0 == base).map(|&(_, at, size)| (at, size));
        // Each read of the options stays inside one field, and all of every
        // field is read.
        let field_of = |at: i64, size: i64| FIELDS.iter().position(|f| f.offset <= at && at + size <= f.offset + f.size);
        let read = |byte: i64| of(OPTIONS).any(|(at, size)| (at..at + size).contains(&byte));
        flow.takes(cx, SWITCH_PARAMS)
            && of(Base::Stack).eq(SWITCH_STACK)
            && of(OPTIONS).all(|(at, size)| field_of(at, size).is_some())
            && FIELDS.iter().all(|f| (f.offset..f.offset + f.size).all(read))
    })
}

/// Whether the row uses each option as Ruscord means it.
fn uses_options(row: &Code, items_start: u32) -> bool {
    let kept = |f: &Field| kept_in(&row.ins, f.offset);
    let checks_unset = FIELDS.iter().all(|f| {
        f.unset.is_none_or(|(size, value)| kept(f).is_some_and(|place| compares(&row.ins, place, size, value).next().is_some()))
    });
    let passes_text = match (kept(&TEXT), kept(&TEXT_LEN)) {
        (Some(Place::Register(ptr)), Some(Place::Register(len))) => row.calls().iter().any(|c| {
            let args = row.args(c.index);
            copies(args, Register::RDX, ptr) && copies(args, Register::R8, len)
        }),
        _ => false,
    };
    // With a description the row is aligned to its top, which tells that
    // element from the one after the label.
    let aligns = kept(&DESCRIPTION).is_some_and(|place| {
        compares(&row.ins, place, 8, 0).any(|at| {
            let skips = row.ins.get(at + 1).is_some_and(|i| i.mnemonic() == Mnemonic::Je);
            skips && row.calls().iter().find(|c| c.index > at).is_some_and(|c| c.target == items_start)
        })
    });
    checks_unset && passes_text && aligns
}

/// Where a function keeps a value.
#[derive(Clone, Copy)]
enum Place {
    Register(Register),
    /// `[base+offset]`
    Stack(Register, i64),
}

/// Where the straight code at the start of the row puts what it loads from the
/// options at `offset`.
fn kept_in(ins: &[Instruction], offset: i64) -> Option<Place> {
    let entry = &ins[..ins.iter().position(|i| i.flow_control() != FlowControl::Next)?];
    let load = entry.iter().position(|i| {
        i.op0_kind() == OpKind::Register && reads_at(i, OPTIONS_REG, offset)
    })?;
    let reg = entry[load].op0_register().full_register();
    for i in &entry[load + 1..] {
        match store(i) {
            Some(s) if s.on_stack() && holds(s.value, reg) => return Some(Place::Stack(s.base, s.offset)),
            _ if last_write(std::slice::from_ref(i), reg).is_some() => return None,
            _ => {}
        }
    }
    Some(Place::Register(reg))
}

/// Whether the second operand of `ins` is `[base+offset]`.
fn reads_at(ins: &Instruction, base: Register, offset: i64) -> bool {
    ins.op1_kind() == OpKind::Memory
        && ins.memory_base() == base
        && ins.memory_index() == Register::None
        && ins.memory_displacement64() as i64 == offset
}

fn holds(value: Value, reg: Register) -> bool {
    matches!(value, Value::Reg(r) if r.full_register() == reg.full_register())
}

/// The instructions that compare the first `size` bytes at `place` with
/// `value`, in place or right after loading them.
fn compares(ins: &[Instruction], place: Place, size: usize, value: u64) -> impl Iterator<Item = usize> + '_ {
    let mask = u64::MAX >> (64 - 8 * size as u32);
    (0..ins.len()).filter(move |&at| {
        let i = &ins[at];
        let constant = match i.mnemonic() {
            Mnemonic::Cmp => i.try_immediate(1).ok(),
            Mnemonic::Test if i.op0_kind() == OpKind::Register && i.op0_register() == i.op1_register() => Some(0),
            _ => None,
        };
        if constant.map(|c| c & mask) != Some(value) {
            return false;
        }
        if i.op0_kind() == OpKind::Memory {
            return matches!(place, Place::Stack(base, offset) if i.memory_size().size() == size
                && i.memory_base() == base
                && i.memory_index() == Register::None
                && i.memory_displacement64() as i64 == offset);
        }
        let reg = i.op0_register();
        reg.size() == size
            && match place {
                Place::Register(kept) => reg.full_register() == kept,
                Place::Stack(base, offset) => at.checked_sub(1).map(|n| &ins[n]).is_some_and(|load| {
                    load.op0_kind() == OpKind::Register
                        && load.op0_register().full_register() == reg.full_register()
                        && load.memory_size().size() == size
                        && reads_at(load, base, offset)
                }),
            }
    })
}

/// A setter that keeps its second and third parameter, the message and its
/// vtable, in two neighbouring fields.
fn sets_click(cx: &Ctx, code: &Code, deref_mut: u32) -> bool {
    let stores: Vec<Store> = code.object_stores().into_iter().filter(|s| matches!(s.value, Value::Reg(_))).collect();
    let [message, vtable] = stores[..] else { return false };
    first_call(code) == Some(deref_mut)
        && (message.size, vtable.size) == (8, 8)
        && vtable.offset == message.offset + 8
        && stores_parameter(code, &message, Register::RDX)
        && stores_parameter(code, &vtable, Register::R8)
        && takes(cx, code, CLICK_PARAMS)
}

/// Whether what `to` stores is the parameter `reg`, saved on the stack before.
fn stores_parameter(code: &Code, to: &Store, reg: Register) -> bool {
    let (Value::Reg(value), Some(at)) = (to.value, code.index_of(to.ip as u32)) else { return false };
    last_write(&code.ins[..at], value).filter(|i| i.op1_kind() == OpKind::Memory).is_some_and(|load| {
        code.ins.iter().filter_map(store).any(|s| {
            s.on_stack() && reads_at(load, s.base, s.offset) && s.size == 8 && s.value == Value::Reg(reg)
        })
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::super::kit::tests::{byte, image as kit_image, setter, DISPLAY};
    use super::super::ROLES;
    use super::STRINGS;
    use crate::report::Status::{self, Ambiguous, Found, Missing};
    use Op::{Call, Lea};

    const RET: &[u8] = &[0xC3];
    const NAMES: [(&str, &str); 4] = [
        ("kit.switch_row", "switch_row"),
        ("settings.message", "message"),
        ("kit.on_click", "on_click"),
        ("kit.cursor_pointer", "cursor_pointer"),
    ];

    /// Every load from the options: r8 is the pointer, rbp-based slots keep them.
    const LABEL: &[u8] = &[0x41, 0x0F, 0x10, 0x00, 0x0F, 0x29, 0x45, 0x00, 0x49, 0x8B, 0x40, 0x10]; // [r8], 24 bytes
    const DESC: &[u8] = &[0x41, 0x0F, 0x10, 0x40, 0x18, 0x0F, 0x29, 0x45, 0x10, 0x49, 0x8B, 0x40, 0x28]; // [r8+18h], 24
    const AFTER: &[u8] = &[0x49, 0x8B, 0x40, 0x30, 0x48, 0x89, 0x45, 0xF8]; // [r8+30h] to [rbp-8]
    const DESCRIPTION: &[u8] = &[0x49, 0x8B, 0x40, 0x38, 0x48, 0x89, 0x45, 0xF0]; // [r8+38h] to [rbp-10h]
    const TEXT: &[u8] = &[0x49, 0x8B, 0x78, 0x40, 0x49, 0x8B, 0x58, 0x48]; // rdi=[r8+40h], rbx=[r8+48h]
    const ICON: &[u8] = &[0x45, 0x0F, 0xB7, 0x60, 0x50]; // movzx r12d,word [r8+50h]
    /// The checks for `None` of the label, desc, after, text and icon.
    const NO_LABEL: &[u8] = &[0x0F, 0xB6, 0x45, 0x00, 0x3C, 0xFF];
    const NO_DESC: &[u8] = &[0x0F, 0xB6, 0x45, 0x10, 0x3C, 0xFF];
    const NO_AFTER: &[u8] = &[0x48, 0x83, 0x7D, 0xF8, 0];
    const NO_TEXT: &[u8] = &[0x48, 0x85, 0xFF];
    const NO_ICON: &[u8] = &[0x66, 0x41, 0x83, 0xFC, 0xFF];
    /// mov rdx,rdi; mov r8,rbx
    const TEXT_ARGS: &[u8] = &[0x48, 0x89, 0xFA, 0x49, 0x89, 0xD8];
    /// cmp qword [rbp-10h],0; je +5 (over the next call)
    const IF_DESCRIPTION: &[u8] = &[0x48, 0x83, 0x7D, 0xF0, 0, 0x74, 5];
    /// mov r14d,r9d; mov [rbp+28h],rdx; cmp byte [rcx],19h
    const REGISTERS: &[u8] = &[0x45, 0x89, 0xCE, 0x48, 0x89, 0x55, 0x28, 0x80, 0x39, 0x19];
    const DISABLED: &[u8] = &[0x44, 0x0F, 0xB6, 0x7D, 0x70]; // movzx r15d,byte [rbp+70h]: 5th
    const MESSAGE: &[u8] = &[0x0F, 0x10, 0x45, 0x78]; // movups xmm0,[rbp+78h]: 6th and 7th
    const THEME: &[u8] = &[0x48, 0x8B, 0xB5, 0x88, 0, 0, 0]; // mov rsi,[rbp+88h]: 8th
    const TO_RCX: &[u8] = &[0x48, 0x89, 0xC1];

    const LOAD_XMM1: &[u8] = &[0xF3, 0x0F, 0x10, 0x0D]; // movss xmm1,[rip+..]

    /// `[off] = Some(xmm6)`; the fixture's `flex_none` has shrink at 60h.
    fn some_f32(off: u32) -> Vec<Op> {
        setter(vec![with32(&[0xC7, 0x80], off, &[1, 0, 0, 0]), with32(&[0xF3, 0x0F, 0x11, 0xB0], off + 4, &[])])
    }

    fn switch_row(anchor: u32, half: u32) -> Vec<Op> {
        vec![
            b(&[0x55, 0x48, 0x81, 0xEC, 0xC0, 0, 0, 0, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0, 0, 0]), // rbp = entry-48h
            b(REGISTERS),
            b(MESSAGE),
            b(LABEL),
            b(DESC),
            b(AFTER),
            b(DESCRIPTION),
            b(TEXT),
            b(ICON),
            b(NO_LABEL),
            b(NO_DESC),
            b(NO_AFTER),
            b(NO_TEXT),
            b(NO_ICON),
            b(TEXT_ARGS),
            Call("smol_new"),
            b(DISABLED),
            b(THEME),
            Lea(Reg::Rdx, anchor),
            b(&[0x41, 0xB8, 0x0D, 0, 0, 0]), // mov r8d,0Dh
            Call("id"),
            b(TO_RCX),
            Call("cursor_pointer"),
            b(TO_RCX),
            Call("on_click"),
            b(IF_DESCRIPTION),
            Call("items_start"),
            Call("items_center"),
            Op::Rip(LOAD_XMM1, half),
            Call("opacity"),
            b(&[0x48, 0x81, 0xC4, 0xC0, 0, 0, 0, 0x5D, 0xC3]),
        ]
    }

    /// mov [rbp-28h],rcx; mov [rbp-18h],rdx; mov [rbp-30h],r8; lea rcx,[rbp-28h]
    const CLICK_SAVES: &[u8] =
        &[0x48, 0x89, 0x4D, 0xD8, 0x48, 0x89, 0x55, 0xE8, 0x4C, 0x89, 0x45, 0xD0, 0x48, 0x8D, 0x4D, 0xD8];
    /// mov rax,[rbp-18h]; mov [rcx+50h],rax; mov rax,[rbp-30h]; mov [rcx+58h],rax
    const CLICK_STORES: &[u8] = &[0x48, 0x8B, 0x45, 0xE8, 0x48, 0x89, 0x41, 0x50, 0x48, 0x8B, 0x45, 0xD0, 0x48, 0x89, 0x41, 0x58];

    fn on_click() -> Vec<Op> {
        vec![b(CLICK_SAVES), Call("deref_mut"), b(&[0x48, 0xFF, 0x08]), b(CLICK_STORES), b(RET)] // dec qword [rax]
    }

    const KEEP_WINDOW: &[u8] = &[0x4C, 0x89, 0xC7]; // mov rdi,r8
    const PASS_MESSAGE: &[u8] = &[0x48, 0x89, 0xD1]; // mov rcx,rdx
    const LAST_CASE: &[u8] = &[0x8A, 0x40, 1, 0x90]; // mov al,[rax+1]; nop

    /// Its cases are at 0x29 and 0x2F.
    fn message(table: u32) -> Vec<Op> {
        vec![
            b(&[0x53, 0x48, 0x83, 0xEC, 0x40, 0x4C, 0x89, 0xCE]), // push rbx; sub rsp,40h; mov rsi,r9
            b(KEEP_WINDOW),
            b(&[0x48, 0x89, 0xCB]), // mov rbx,rcx
            b(PASS_MESSAGE),
            Call("downcast"),
            b(&[0x0F, 0xB6, 0x08]), // movzx ecx,byte [rax]
            Lea(Reg::Rdx, table),
            b(&[0x48, 0x63, 0x0C, 0x8A, 0x48, 0x01, 0xD1, 0xFF, 0xE1]), // movsxd rcx,[rdx+rcx*4]; add rcx,rdx; jmp rcx
            b(&[0x48, 0x8B, 0x40, 0x08, 0xEB, 4]),                      // mov rax,[rax+8]; jmp +4
            b(LAST_CASE),
            b(&[0x48, 0x89, 0x5C, 0x24, 0x20, 0x48, 0x89, 0xF9, 0x48, 0x89, 0xF2]), // [rsp+20h]=rbx; rcx=rdi; rdx=rsi
            Call("other"),
            b(&[0x48, 0x83, 0xC4, 0x40, 0x5B, 0xC3]),
        ]
    }

    const FAT_POINTER: &[u8] = &[0x48, 0x8B, 0x01, 0x48, 0x8B, 0x51, 0x08]; // mov rax,[rcx]; mov rdx,[rcx+8]

    pub(in crate::locate) fn image() -> Image {
        let mut i = kit_image();
        let anchor = i.string("switch-labelstyping-dots");
        let type_name = i.string(STRINGS[1]);
        let half = i.words(&[0.5f32.to_bits() as u64]);
        i.func("switch_row", switch_row(anchor, half));
        i.func("opacity", some_f32(0x68));
        i.func("on_click", on_click());
        i.func("cursor_pointer", setter(vec![byte(DISPLAY + 6, 5)]));
        i.func("labels_too", vec![Lea(Reg::Rdx, anchor), Call("other"), b(RET)]);

        i.func("downcast", vec![b(FAT_POINTER), Lea(Reg::Rcx, type_name), b(&[0xBA, 0x31, 0, 0, 0]), Call("other"), b(RET)]);
        let table = i.jump_table(&[("message", 0x29), ("message", 0x2F)]);
        i.func("message", message(table));
        i.func("message_once", vec![b(PASS_MESSAGE), Call("downcast"), b(RET)]);
        i.vtable(&[(0x18, "message_once"), (0x20, "message"), (0x28, "message")]);
        i
    }

    fn statuses(r: &Run) -> [Status; 4] {
        // Whatever happens here, the kit is not touched.
        for role in ROLES.iter().filter(|r| **r != "kit.opacity" && NAMES.iter().all(|(name, _)| name != *r)) {
            assert_eq!(r.status(role), kit_image().locate().status(role), "{role}");
        }
        NAMES.map(|(role, _)| r.status(role))
    }

    fn after(change: impl Fn(&mut Image)) -> [Status; 4] {
        let mut i = image();
        change(&mut i);
        statuses(&i.locate())
    }

    #[test]
    fn finds_every_control() {
        let r = image().locate();
        for (role, name) in NAMES {
            r.assert_at(role, name);
        }
        assert_eq!(r.status("kit.id"), Found);
        assert_eq!(statuses(&r), [Found; 4]);
    }

    #[test]
    fn nothing_there_is_missing_and_leaves_the_rest() {
        assert_eq!(statuses(&kit_image().locate()), [Missing; 4]);
    }

    #[test]
    fn a_second_candidate_is_ambiguous() {
        let copy = |i: &mut Image, from: &str, to: &'static str| {
            let ops = i.ops(from).clone();
            i.func(to, ops);
        };
        assert_eq!(after(|i| copy(i, "switch_row", "switch_row2")), [Ambiguous, Found, Ambiguous, Ambiguous]);
        assert_eq!(after(|i| copy(i, "downcast", "downcast2")), [Found, Ambiguous, Found, Found]);
        assert_eq!(
            after(|i| {
                copy(i, "on_click", "on_click2");
                i.ops("switch_row").insert(24, Call("on_click2"));
            }),
            [Found, Found, Ambiguous, Ambiguous]
        );
        let second_handler = after(|i| {
            let table = i.jump_table(&[("message2", 0x29), ("message2", 0x2F)]);
            i.func("message2", message(table));
            i.vtable(&[(0x18, "message_once"), (0x20, "message2"), (0x28, "message2")]);
        });
        // Its `call_once` is in two vtables: which one is the screen's?
        assert_eq!(second_handler, [Found, Ambiguous, Found, Found]);
    }

    /// `change`d switch rows, which must not be called.
    fn assert_switch_missing(what: &str, change: impl Fn(&mut Image)) {
        assert_eq!(after(change), [Missing, Found, Found, Found], "{what}");
    }

    #[test]
    fn switch_row_needs_its_eight_parameters() {
        for (what, old) in [("disabled", DISABLED), ("message", MESSAGE), ("theme", THEME)] {
            assert_switch_missing(what, |i| i.replace("switch_row", b(old), b(&[0x90])));
        }
        assert_switch_missing("checked", |i| i.replace("switch_row", b(REGISTERS), b(&REGISTERS[3..])));
        assert_switch_missing("a ninth", |i| {
            i.ops("switch_row").insert(3, b(&[0x48, 0x8B, 0x85, 0x90, 0, 0, 0])); // mov rax,[rbp+90h]
        });
        assert_switch_missing("theme before the message", |i| {
            i.replace("switch_row", b(MESSAGE), b(&[0x48, 0x8B, 0x45, 0x78])); // mov rax,[rbp+78h]
            i.replace("switch_row", b(THEME), b(&[0x0F, 0x10, 0x85, 0x80, 0, 0, 0])); // movups xmm0,[rbp+80h]
        });
    }

    #[test]
    fn switch_row_gives_its_string_to_kit_id() {
        assert_switch_missing("another function", |i| i.replace("switch_row", Call("id"), Call("other")));
    }

    #[test]
    fn switch_options_must_be_laid_out_as_known() {
        for (what, old, new) in [
            ("label shorter", LABEL, &LABEL[..8]),
            ("desc shorter", DESC, &DESC[..9]),
            ("after gone", AFTER, &[0x90][..]),
            ("description gone", DESCRIPTION, &[0x90]),
            ("text shorter", TEXT, &TEXT[..4]),
            ("icon gone", ICON, &[0x90]),
            ("icon wider", ICON, &[0x45, 0x8B, 0x60, 0x50]),              // mov r12d,[r8+50h]
            ("icon moved", ICON, &[0x45, 0x0F, 0xB7, 0x60, 0x58]),        // [r8+58h]
            ("a field across two", AFTER, &[0x41, 0x0F, 0x10, 0x40, 0x30]), // movups xmm0,[r8+30h]
            ("label tag", NO_LABEL, &[0x0F, 0xB6, 0x45, 0x00, 0x3C, 0xFE]),
            ("desc tag", NO_DESC, &[0x0F, 0xB6, 0x45, 0x10, 0x3C, 0xFE]),
            ("after never null", NO_AFTER, &[0x90]),
            ("text never null", NO_TEXT, &[0x90]),
            ("icon tag", NO_ICON, &[0x66, 0x41, 0x83, 0xFC, 0]),
            ("text and length swapped", TEXT_ARGS, &[0x49, 0x89, 0xF8, 0x48, 0x89, 0xDA]), // mov r8,rdi; mov rdx,rbx
            // cmp qword [rbp-10h],0; cmp qword [rbp-8],0; je +5
            ("after decides the alignment", IF_DESCRIPTION, &[0x48, 0x83, 0x7D, 0xF0, 0, 0x48, 0x83, 0x7D, 0xF8, 0, 0x74, 5]),
        ] {
            assert_switch_missing(what, |i| i.replace("switch_row", b(old), b(new)));
        }
        assert_switch_missing("a new field", |i| {
            i.ops("switch_row").insert(3, b(&[0x49, 0x8B, 0x40, 0x58])); // mov rax,[r8+58h]
        });
    }

    fn assert_message_missing(what: &str, change: impl Fn(&mut Image)) {
        assert_eq!(after(change), [Found, Missing, Found, Found], "{what}");
    }

    #[test]
    fn message_needs_its_four_parameters() {
        assert_message_missing("three", |i| i.replace("message", b(KEEP_WINDOW), b(&[0x0F, 0x1F, 0])));
        // Room for one more instruction behind the table: mov al,[rsp+70h]
        assert_message_missing("a fifth", |i| i.replace("message", b(LAST_CASE), b(&[0x8A, 0x44, 0x24, 0x70])));
        assert_message_missing("a jump into the hooked bytes", |i| {
            let table = i.jump_table(&[("message", 0x29), ("message", 0x2F), ("message", 0x0B)]);
            i.func("message", message(table));
        });
    }

    #[test]
    fn message_must_only_borrow_the_message() {
        // It keeps the pointer, or changes what the message holds.
        assert_message_missing("kept", |i| {
            let table = i.jump_table(&[("message", 0x2C), ("message", 0x32)]);
            i.func("message", message(table));
            i.replace("message", b(PASS_MESSAGE), b(&[0x49, 0x89, 0xD6, 0x48, 0x89, 0xD1])); // mov r14,rdx first
        });
        assert_message_missing("written", |i| i.replace("message", b(LAST_CASE), b(&[0x48, 0xFF, 0x08, 0x90]))); // dec qword [rax]
        assert_message_missing("written by the downcast", |i| i.ops("downcast").insert(1, b(&[0x48, 0xFF, 0x08])));
        assert_message_missing("not a fat pointer", |i| i.replace("downcast", b(FAT_POINTER), b(&FAT_POINTER[..3])));
    }

    #[test]
    fn message_is_the_repeated_entry_of_its_vtable() {
        assert_message_missing("no vtable", |i| i.retarget_pointers("message", "other"));
        assert_message_missing("in a second vtable", |i| {
            i.vtable(&[(0x20, "message")]);
        });
        assert_message_missing("not neighbours", |i| {
            i.retarget_pointers("message", "other");
            i.vtable(&[(0x18, "message_once"), (0x20, "message"), (0x30, "message")]);
        });
        assert_message_missing("call_once does not downcast", |i| i.replace("message_once", Call("downcast"), Call("other")));
        assert_message_missing("another type", |i| i.replace("downcast", b(&[0xBA, 0x31, 0, 0, 0]), b(&[0xBA, 0x32, 0, 0, 0])));
    }

    #[test]
    fn on_click_stores_the_message_and_its_vtable() {
        // Which saved parameter goes to the first and to the second field.
        let stores = |first: u8, second: u8| {
            let mut bytes = CLICK_STORES.to_vec();
            (bytes[3], bytes[11]) = (first, second);
            bytes
        };
        for (what, old, new) in [
            ("swapped", CLICK_STORES, &stores(0xD0, 0xE8)[..]),
            ("message twice", CLICK_STORES, &stores(0xE8, 0xE8)),
            ("vtable twice", CLICK_STORES, &stores(0xD0, 0xD0)),
            ("one store", CLICK_STORES, &CLICK_STORES[..8]),
            ("no message", CLICK_SAVES, &[0x48, 0x89, 0x4D, 0xD8, 0x4C, 0x89, 0x45, 0xD0]),
        ] {
            let got = after(|i| i.replace("on_click", b(old), b(new)));
            assert_eq!(got, [Found, Found, Missing, Missing], "{what}");
        }
        let got = after(|i| i.ops("on_click").insert(0, b(&[0x4C, 0x89, 0xC8]))); // mov rax,r9
        assert_eq!(got, [Found, Found, Missing, Missing]);
        let got = after(|i| i.replace("on_click", Call("deref_mut"), Call("other")));
        assert_eq!(got, [Found, Found, Missing, Missing]);
    }

    #[test]
    fn opacity_is_what_dims_a_disabled_switch() {
        let status = |change: &dyn Fn(&mut Image)| {
            let mut i = image();
            change(&mut i);
            let r = i.locate();
            assert_eq!(statuses(&r), [Found; 4]);
            r.status("kit.opacity")
        };
        image().locate().assert_at("kit.opacity", "opacity");
        assert_eq!(status(&|i| i.func("opacity", some_f32(0x60))), Missing, "that is how much it shrinks");
        assert_eq!(status(&|i| i.remove_call("switch_row", "opacity")), Missing);
        assert_eq!(status(&|i| i.replace("opacity", Call("deref_mut"), Call("other"))), Missing);
        for value in [0.0f32, 1.0, 16.0] {
            let to = |i: &mut Image| {
                let value = i.words(&[value.to_bits() as u64]);
                *i.ops("switch_row").iter_mut().find(|o| matches!(o, Op::Rip(..))).unwrap() = Op::Rip(LOAD_XMM1, value);
            };
            assert_eq!(status(&to), Missing, "{value} dims nothing");
        }
        // Without `flex_none` its place in the style is not known.
        let mut i = image();
        i.remove("flex_none");
        assert_eq!(i.locate().status("kit.opacity"), Missing);
    }

    #[test]
    fn cursor_pointer_is_the_call_before_on_click() {
        for (what, field, value) in [("another field", 7, 5), ("another cursor", 6, 4)] {
            let got = after(|i| i.func("cursor_pointer", setter(vec![byte(DISPLAY + field, value)])));
            assert_eq!(got, [Found, Found, Found, Missing], "{what}");
        }
        let got = after(|i| i.replace("cursor_pointer", Call("deref_mut"), Call("other")));
        assert_eq!(got, [Found, Found, Found, Missing]);
        let got = after(|i| i.ops("switch_row").insert(23, Call("other")));
        assert_eq!(got, [Found, Found, Found, Missing]);
    }
}
