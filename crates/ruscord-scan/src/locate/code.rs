//! A decoded function and the questions the rules ask about it.

use std::ops::Range;

use iced_x86::{FlowControl, Instruction, Mnemonic, OpKind, Register};

use crate::disasm::decode;
use crate::pdata::{Func, Pdata};
use crate::pe::PeImage;
use super::PROLOGUE_LEN;

/// A leaf without a `.pdata` entry must end within this many bytes.
const LEAF_MAX: u32 = 0x100;
/// Bytes of a hook's jump. It moves every instruction that starts in them.
const JUMP_LEN: u64 = 14;

pub(super) struct Code {
    pub begin: u32,
    pub ins: Vec<Instruction>,
}

/// A direct call: the index of its instruction and where it goes.
#[derive(Clone, Copy)]
pub(super) struct Call {
    pub index: usize,
    pub target: u32,
}

impl Code {
    /// The function that starts at `rva`; `None` if none does. Without a
    /// `.pdata` entry it is a leaf, read up to its first `ret` or `jmp`.
    pub fn at(pe: &PeImage, pdata: &Pdata, rva: u32) -> Option<Code> {
        if let Some(func) = pdata.containing(rva) {
            return (func.begin == rva).then(|| Code { begin: rva, ins: decode(pe, func) });
        }
        let text = pe.section(".text")?;
        let text_end = text.rva + pe.section_bytes(text).len() as u32;
        if !(text.rva..text_end).contains(&rva) {
            return None;
        }
        let end = rva.saturating_add(LEAF_MAX).min(text_end);
        let mut ins = decode(pe, Func { begin: rva, end });
        let last = ins
            .iter()
            .position(|i| matches!(i.flow_control(), FlowControl::Return | FlowControl::UnconditionalBranch))?;
        ins.truncate(last + 1);
        Some(Code { begin: rva, ins })
    }

    /// Index of the instruction that starts at `rva`.
    pub fn index_of(&self, rva: u32) -> Option<usize> {
        self.ins.binary_search_by_key(&(rva as u64), |i| i.ip()).ok()
    }

    /// The addresses a hook may overwrite.
    pub fn prologue(&self) -> Range<u64> {
        self.begin as u64..self.begin as u64 + PROLOGUE_LEN as u64
    }

    /// Whether a branch of the function goes to one of `ips`.
    pub fn jumps_into(&self, ips: &Range<u64>) -> bool {
        let branches = [FlowControl::ConditionalBranch, FlowControl::UnconditionalBranch];
        self.ins.iter().any(|i| branches.contains(&i.flow_control()) && ips.contains(&i.near_branch64()))
    }

    /// Whether a hook can move the first instructions elsewhere: none depends
    /// on its address, and nothing jumps back to them.
    pub fn has_movable_prologue(&self) -> bool {
        self.can_move(self.prologue())
    }

    /// The same for only the instructions that a hook does move, for a short
    /// function with a call right after them.
    pub fn has_movable_start(&self) -> bool {
        self.can_move(self.begin as u64..self.begin as u64 + JUMP_LEN)
    }

    fn can_move(&self, prologue: Range<u64>) -> bool {
        let mut first = self.ins.iter().take_while(|i| prologue.contains(&i.ip()));
        first.all(|i| i.flow_control() == FlowControl::Next && !i.is_ip_rel_memory_operand()) && !self.jumps_into(&prologue)
    }

    pub fn calls(&self) -> Vec<Call> {
        self.ins
            .iter()
            .enumerate()
            .filter(|(_, i)| i.is_call_near())
            .filter_map(|(index, i)| Some(Call { index, target: u32::try_from(i.near_branch64()).ok()? }))
            .collect()
    }

    /// The instructions between the previous call and the one at `index`,
    /// where its arguments are set.
    pub fn args(&self, index: usize) -> &[Instruction] {
        let is_call = |i: &Instruction| matches!(i.flow_control(), FlowControl::Call | FlowControl::IndirectCall);
        let start = self.ins[..index].iter().rposition(is_call).map_or(0, |i| i + 1);
        &self.ins[start..index]
    }

    /// Where the instruction at `index` jumps, if it leaves the function for good.
    pub fn tail_jump(&self, index: usize) -> Option<u32> {
        let jump = self.ins.get(index).filter(|i| i.is_jmp_short_or_near())?;
        let inside = self.begin as u64..self.ins.last()?.next_ip();
        u32::try_from(jump.near_branch64()).ok().filter(|&t| !inside.contains(&(t as u64)))
    }

    /// Writes through a pointer other than the stack: what a setter changes.
    pub fn object_stores(&self) -> Vec<Store> {
        self.ins.iter().filter_map(store).filter(|s| !s.on_stack()).collect()
    }
}

/// The last instruction in `ins` that writes `reg` or a part of it.
pub(super) fn last_write(ins: &[Instruction], reg: Register) -> Option<&Instruction> {
    ins.iter().rev().find(|i| {
        i.op0_kind() == OpKind::Register
            && i.op0_register().full_register() == reg.full_register()
            && !matches!(i.mnemonic(), Mnemonic::Cmp | Mnemonic::Test | Mnemonic::Push)
    })
}

/// Whether `reg` holds the constant `value` after `ins`.
pub(super) fn sets(ins: &[Instruction], reg: Register, value: u64) -> bool {
    last_write(ins, reg).is_some_and(|i| i.mnemonic() == Mnemonic::Mov && i.try_immediate(1).ok() == Some(value))
}

/// Whether `reg` holds a copy of `from` after `ins`.
pub(super) fn copies(ins: &[Instruction], reg: Register, from: Register) -> bool {
    last_write(ins, reg).is_some_and(|i| {
        matches!(i.mnemonic(), Mnemonic::Mov | Mnemonic::Movaps)
            && i.op1_kind() == OpKind::Register
            && i.op1_register().full_register() == from.full_register()
    })
}

/// The address `ins` loads if it is a RIP-relative `lea`.
pub(super) fn lea_target(ins: &Instruction) -> Option<u32> {
    (ins.mnemonic() == Mnemonic::Lea && ins.is_ip_rel_memory_operand())
        .then(|| u32::try_from(ins.ip_rel_memory_address()).ok())?
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Value {
    Imm(u64),
    Reg(Register),
    Other,
}

/// A write to `[base+offset]`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Store {
    pub ip: u64,
    pub base: Register,
    pub offset: i64,
    pub size: usize,
    pub value: Value,
}

impl Store {
    /// Discord's code keeps rbp as the frame pointer.
    pub fn on_stack(&self) -> bool {
        matches!(self.base, Register::RSP | Register::RBP)
    }

    /// `(offset, size, constant)`, to compare a whole setter at once.
    pub fn constant(&self) -> (i64, usize, Option<u64>) {
        (self.offset, self.size, if let Value::Imm(v) = self.value { Some(v) } else { None })
    }
}

pub(super) fn store(ins: &Instruction) -> Option<Store> {
    use Mnemonic::{Bt, Cmp, Nop, Test};
    let writes = ins.op0_kind() == OpKind::Memory
        && ins.flow_control() == FlowControl::Next
        && !matches!(ins.mnemonic(), Bt | Cmp | Nop | Test | Mnemonic::Push);
    writes.then(|| Store {
        ip: ins.ip(),
        base: ins.memory_base(),
        offset: ins.memory_displacement64() as i64,
        size: ins.memory_size().size(),
        value: match (ins.op_count(), ins.op1_kind()) {
            (2, OpKind::Register) => Value::Reg(ins.op1_register()),
            (2, _) if ins.mnemonic() == Mnemonic::Mov => ins.try_immediate(1).map_or(Value::Other, Value::Imm),
            _ => Value::Other,
        },
    })
}

/// Whether one of `ins` stores the constant `value`, `size` bytes wide, on the
/// stack: at `[rsp+offset]` if an offset is given, else anywhere.
pub(super) fn stacks(ins: &[Instruction], offset: Option<i64>, size: usize, value: u64) -> bool {
    ins.iter().filter_map(store).any(|s| {
        s.on_stack()
            && offset.is_none_or(|o| s.base == Register::RSP && s.offset == o)
            && s.size == size
            && s.value == Value::Imm(value)
    })
}
