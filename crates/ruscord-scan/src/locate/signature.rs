//! How many parameters a function takes, read off its code. A hook with one
//! parameter too few or too many would corrupt Discord's calls.
//!
//! Every path from the entry is followed. A register parameter is one that some
//! path reads before writing it; a stack parameter is a read above the home
//! space of the caller's frame.

use std::collections::{BTreeMap, BTreeSet};

use iced_x86::{FlowControl, Instruction, InstructionInfoFactory, Mnemonic, OpAccess, OpKind, Register};

use super::code::{last_write, lea_target, store, Code, Value};
use super::Ctx;

/// The integer and the float register of each of the first four parameters.
const INTEGERS: [Register; 4] = [Register::RCX, Register::RDX, Register::R8, Register::R9];
const FLOATS: [Register; 4] = [Register::XMM0, Register::XMM1, Register::XMM2, Register::XMM3];
/// Registers a call does not preserve.
const VOLATILE: [Register; 7] =
    [Register::RAX, Register::RCX, Register::RDX, Register::R8, Register::R9, Register::R10, Register::R11];
/// At entry `[rsp]` is the return address, followed by 32 bytes the function
/// may use to save the register parameters, then the stack parameters.
const HOME: i64 = 0x08;
const STACK_PARAMS: i64 = 0x28;
/// The same place before the call, where the caller puts them.
const STACK_ARGS: i64 = 0x20;
/// How many calls deep to look for a reader of a register that is passed on
/// untouched. Beyond that it does not count as a parameter.
const FORWARD_DEPTH: usize = 3;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Params {
    /// Which of rcx, rdx, r8 and r9 are parameters.
    pub registers: [bool; 4],
    /// Whether any parameter is a float.
    pub floats: bool,
    /// Stack parameters, by their offset from rsp at entry.
    pub stack: BTreeSet<i64>,
}

/// Whether `code` takes exactly `count` parameters, none of them a float.
pub(super) fn takes(cx: &Ctx, code: &Code, count: usize) -> bool {
    Flow::of(code).is_some_and(|flow| flow.takes(cx, count))
}

/// Whether `args`, the instructions that lead up to a call, set exactly
/// `count` parameters. A register that is written and then used up before the
/// call is not an argument.
pub(super) fn passes(args: &[Instruction], count: usize) -> bool {
    let mut info = InstructionInfoFactory::new();
    let mut left_over = |reg: Register| {
        let Some(write) = last_write(args, reg) else { return false };
        let after = args.iter().skip_while(|i| i.ip() <= write.ip());
        !after.into_iter().any(|i| reads(&mut info, i, reg))
    };
    let registers = INTEGERS.iter().enumerate().all(|(n, &reg)| {
        if n < count {
            last_write(args, reg).is_some()
        } else {
            !left_over(reg)
        }
    });
    let stack: BTreeSet<i64> = args
        .iter()
        .filter_map(store)
        .filter(|s| s.base == Register::RSP && s.offset >= STACK_ARGS)
        .map(|s| s.offset & !7)
        .collect();
    registers && !FLOATS.iter().any(|&reg| left_over(reg)) && stack == stack_slots(count, STACK_ARGS)
}

/// Offsets of the parameters after the fourth, when the first is at `start`.
fn stack_slots(count: usize, start: i64) -> BTreeSet<i64> {
    (4..count as i64).map(|n| start + (n - 4) * 8).collect()
}

/// Whether one of `ins` reads `reg` or a part of it.
pub(super) fn any_reads(ins: &[Instruction], reg: Register) -> bool {
    let mut info = InstructionInfoFactory::new();
    ins.iter().any(|i| reads(&mut info, i, reg))
}

fn reads(info: &mut InstructionInfoFactory, ins: &Instruction, reg: Register) -> bool {
    let used = info.info(ins).used_registers();
    used.iter().any(|u| is_read(u.access()) && u.register().full_register() == reg.full_register())
}

fn is_read(access: OpAccess) -> bool {
    matches!(access, OpAccess::Read | OpAccess::CondRead | OpAccess::ReadWrite | OpAccess::ReadCondWrite)
}

fn is_read_only(access: OpAccess) -> bool {
    matches!(access, OpAccess::None | OpAccess::NoMemAccess | OpAccess::Read | OpAccess::CondRead)
}

fn is_write(access: OpAccess) -> bool {
    matches!(access, OpAccess::Write | OpAccess::ReadWrite)
}

fn is_cond_write(access: OpAccess) -> bool {
    matches!(access, OpAccess::CondWrite | OpAccess::ReadCondWrite)
}

/// Whether `code` reads its `n`th register parameter, or passes it on to a
/// function that does. What cannot be followed counts as no.
fn reads_register(cx: &Ctx, code: &Code, n: usize, depth: usize) -> bool {
    let Some(flow) = Flow::of(code) else { return false };
    flow.params.registers[n]
        || depth > 1
            && flow.forwards.iter().filter(|(_, registers)| registers[n]).any(|&(target, _)| {
                target.and_then(|t| cx.code(t)).is_some_and(|callee| reads_register(cx, &callee, n, depth - 1))
            })
}

/// What a pointer was made from: rsp at entry, or the nth register parameter.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum Base {
    Stack,
    Param(usize),
}

/// A place in memory: base, offset and size.
pub(super) type Memory = (Base, i64, i64);

/// Whether the function at `target` surely does not use its `n`th register
/// parameter.
fn ignores(cx: &Ctx, target: u32, n: usize, depth: usize) -> bool {
    let Some(flow) = cx.code(target).and_then(|code| Flow::of(&code)) else { return false };
    !flow.params.registers[n]
        && flow.forwards.iter().filter(|(_, registers)| registers[n]).all(|&(to, _)| {
            depth > 1 && to.is_some_and(|to| ignores(cx, to, n, depth - 1))
        })
}

/// What is known before an instruction, over all paths that lead to it.
#[derive(Clone, PartialEq)]
struct State {
    /// Which registers may still hold what the caller put there.
    integers: [bool; 4],
    floats: [bool; 4],
    /// Which home slots may hold the register parameter they are meant for.
    homes: [bool; 4],
    /// Registers that hold a known base plus a constant.
    pointers: [Option<(Base, i64)>; 16],
}

impl State {
    fn entry() -> State {
        let mut state = State { integers: [true; 4], floats: [true; 4], homes: [false; 4], pointers: [None; 16] };
        state.pointers[Register::RSP.number()] = Some((Base::Stack, 0));
        for (n, reg) in INTEGERS.into_iter().enumerate() {
            state.pointers[reg.number()] = Some((Base::Param(n), 0));
        }
        state
    }

    /// Adds what another path knows; whether that changed anything.
    fn join(&mut self, other: &State) -> bool {
        let before = self.clone();
        for n in 0..4 {
            self.integers[n] |= other.integers[n];
            self.floats[n] |= other.floats[n];
            self.homes[n] |= other.homes[n];
        }
        for (mine, theirs) in self.pointers.iter_mut().zip(other.pointers) {
            *mine = mine.filter(|_| *mine == theirs);
        }
        *self != before
    }

    fn pointer(&self, reg: Register) -> Option<(Base, i64)> {
        reg.is_gpr64().then(|| self.pointers[reg.number()])?
    }

    /// Where a memory operand without an index is, relative to a known base.
    fn address(&self, ins: &Instruction) -> Option<(Base, i64)> {
        let (base, offset) = self.pointer(ins.memory_base()).filter(|_| ins.memory_index() == Register::None)?;
        Some((base, offset + ins.memory_displacement64() as i64))
    }

    /// The same, only on the stack.
    fn stack_address(&self, ins: &Instruction) -> Option<i64> {
        self.address(ins).and_then(on_stack)
    }

    fn call(&mut self) {
        self.integers = [false; 4];
        self.floats = [false; 4];
        for reg in VOLATILE {
            self.pointers[reg.number()] = None;
        }
    }
}

fn on_stack((base, offset): (Base, i64)) -> Option<i64> {
    (base == Base::Stack).then_some(offset)
}

/// The home slot at `offset` from rsp at entry.
fn home_slot(offset: i64) -> Option<usize> {
    (HOME..STACK_PARAMS).contains(&offset).then_some(((offset - HOME) / 8) as usize)
}

/// A `jmp` through a table of 32-bit offsets from the table's own start.
struct JumpTable {
    /// Index of the jump, and of the instructions it goes to.
    at: usize,
    targets: BTreeSet<usize>,
}

impl JumpTable {
    /// The table of the only indirect jump in `code`, if that is written as
    /// `lea b,[table]; movsxd r,[b+i*4]; add r,b; jmp r`.
    fn read(cx: &Ctx, code: &Code) -> Option<JumpTable> {
        let mut jumps = (0..code.ins.len()).filter(|&i| code.ins[i].flow_control() == FlowControl::IndirectBranch);
        let (at, None) = (jumps.next()?, jumps.next()) else { return None };
        let [load_table, load_entry, add, jump] = code.ins.get(at.checked_sub(3)?..=at)? else { return None };
        let table = lea_target(load_table)?;
        let (base, reg) = (load_table.op0_register(), jump.op0_register());
        let fits = jump.op0_kind() == OpKind::Register
            && (add.mnemonic(), add.op0_register(), add.op1_register()) == (Mnemonic::Add, reg, base)
            && (load_entry.mnemonic(), load_entry.op0_register()) == (Mnemonic::Movsxd, reg)
            && (load_entry.memory_base(), load_entry.memory_index_scale()) == (base, 4)
            && load_entry.memory_displacement64() == 0;
        // The table's length is not in the code. An entry that is not the start
        // of an instruction here is past its end.
        let target = |n: u32| {
            let entry = cx.bytes(table.checked_add(n * 4)?, 4)?.try_into().ok()?;
            code.index_of(table.wrapping_add_signed(i32::from_le_bytes(entry)))
        };
        let targets: BTreeSet<usize> = (0..).map_while(target).collect();
        (fits && !targets.is_empty()).then_some(JumpTable { at, targets })
    }
}

/// One pass over all paths of a function.
#[derive(Default)]
pub(super) struct Flow {
    params: Params,
    /// Every read through a parameter, and every read of a stack parameter:
    /// base, offset and size. Only what stays in registers is followed.
    pub reads: BTreeSet<Memory>,
    /// Every write but to its own stack; `None` where that is not known.
    pub writes: BTreeSet<Option<Memory>>,
    /// What the memory operand of the instruction at an address is, where that
    /// is the same known place on all paths.
    pub places: BTreeMap<u64, Memory>,
    /// Pointers made from a parameter that it saves, or changes in a way that
    /// is not followed.
    pub kept: BTreeSet<(Base, i64)>,
    /// What rax is when it returns.
    pub returns: BTreeSet<Option<(Base, i64)>>,
    /// Every call or tail jump with a pointer made from a parameter in the nth
    /// parameter register: where it goes, n, and the pointer.
    passed: BTreeSet<(Option<u32>, usize, (Base, i64))>,
    /// Every call or tail jump that a register reaches with the caller's value:
    /// where it goes, if that is known, and which registers.
    forwards: Vec<(Option<u32>, [bool; 4])>,
    /// How many instructions some path leads to.
    reached: usize,
}

impl Flow {
    /// `None` if the stack frame or a jump cannot be followed.
    pub fn of(code: &Code) -> Option<Flow> {
        Flow::walk(code, None, &BTreeMap::new())
    }

    /// The same when it is known whether some conditional branches, given by
    /// their index, are taken.
    pub fn of_known(code: &Code, taken: &BTreeMap<usize, bool>) -> Option<Flow> {
        Flow::walk(code, None, taken)
    }

    /// The same for a function with one jump table, which is allowed only after
    /// its first call, with straight code up to there: the register parameters
    /// are gone by then, and a hook's bytes have long ended. Every instruction
    /// must be reached, so that no stack parameter goes unseen.
    pub fn of_jump_table(cx: &Ctx, code: &Code) -> Option<Flow> {
        let table = JumpTable::read(cx, code)?;
        let first = code.ins.iter().position(|i| i.flow_control() != FlowControl::Next)?;
        let after_call = code.ins[first].flow_control() == FlowControl::Call && table.at > first;
        let hooked = code.prologue();
        if !after_call || code.jumps_into(&hooked) || table.targets.iter().any(|&i| hooked.contains(&code.ins[i].ip())) {
            return None;
        }
        Flow::walk(code, Some(&table), &BTreeMap::new()).filter(|flow| flow.reached == code.ins.len())
    }

    /// Whether these are exactly `count` parameters, none of them a float.
    pub fn takes(&self, cx: &Ctx, count: usize) -> bool {
        let registers = [0, 1, 2, 3].map(|i| i < count);
        self.params(cx) == Some(Params { registers, floats: false, stack: stack_slots(count, STACK_PARAMS) })
    }

    /// `None` if an argument goes on to an unknown function.
    pub fn params(&self, cx: &Ctx) -> Option<Params> {
        let mut params = self.params.clone();
        for &(target, registers) in &self.forwards {
            for n in (0..4).filter(|&n| registers[n]) {
                // One that is a parameter anyway needs no look at the callee.
                if !params.registers[n] {
                    params.registers[n] = reads_register(cx, &cx.code(target?)?, n, FORWARD_DEPTH);
                }
            }
        }
        Some(params)
    }

    /// The pointers made from `base` that calls get: where to, in which
    /// parameter register, and their offset. Only a callee that is proven not
    /// to use that parameter is left out.
    pub fn hands_out(&self, cx: &Ctx, base: Base) -> BTreeSet<(Option<u32>, usize, i64)> {
        let given = self.passed.iter().filter(|(_, _, pointer)| pointer.0 == base);
        given
            .filter(|&&(target, n, _)| !target.is_some_and(|t| ignores(cx, t, n, FORWARD_DEPTH)))
            .map(|&(target, n, (_, offset))| (target, n, offset))
            .collect()
    }

    fn walk(code: &Code, table: Option<&JumpTable>, taken: &BTreeMap<usize, bool>) -> Option<Flow> {
        let mut flow = Flow::default();
        let mut info = InstructionInfoFactory::new();
        let mut before: Vec<Option<State>> = vec![None; code.ins.len()];
        *before.first_mut()? = Some(State::entry());
        let mut todo = vec![0];
        while let Some(at) = todo.pop() {
            let ins = &code.ins[at];
            let mut state = before[at].clone()?;
            // A stack pointer nobody can follow would hide stack parameters.
            state.pointer(Register::RSP).and_then(on_stack)?;
            flow.step(&mut info, ins, &mut state);

            let mut next = Vec::new();
            match ins.flow_control() {
                FlowControl::Next => next.push(at + 1),
                FlowControl::Call | FlowControl::IndirectCall => {
                    flow.forward(ins, &state);
                    state.call();
                    next.push(at + 1);
                }
                FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch => {
                    let known = taken.get(&at).copied();
                    if known != Some(false) {
                        match u32::try_from(ins.near_branch64()).ok().and_then(|t| code.index_of(t)) {
                            Some(inside) => next.push(inside),
                            None => flow.forward(ins, &state),
                        }
                    }
                    if ins.flow_control() == FlowControl::ConditionalBranch && known != Some(true) {
                        next.push(at + 1);
                    }
                }
                FlowControl::IndirectBranch => next.extend(&table.filter(|t| t.at == at)?.targets),
                FlowControl::XbeginXabortXend => return None,
                FlowControl::Return => _ = flow.returns.insert(state.pointer(Register::RAX)),
                FlowControl::Exception | FlowControl::Interrupt => {}
            }
            for to in next.into_iter().filter(|&to| to < code.ins.len()) {
                let changed = match &mut before[to] {
                    Some(known) => known.join(&state),
                    unknown => {
                        *unknown = Some(state.clone());
                        true
                    }
                };
                if changed {
                    todo.push(to);
                }
            }
        }
        flow.reached = before.iter().flatten().count();
        let known = code.ins.iter().zip(&before).filter(|(i, _)| i.mnemonic() != Mnemonic::Lea);
        flow.places = known
            .filter_map(|(i, state)| {
                let (base, offset) = state.as_ref()?.address(i)?;
                Some((i.ip(), (base, offset, i.memory_size().size() as i64)))
            })
            .collect();
        Some(flow)
    }

    fn forward(&mut self, ins: &Instruction, state: &State) {
        let direct = ins.op0_kind() == OpKind::NearBranch64;
        let target = direct.then(|| u32::try_from(ins.near_branch64()).ok()).flatten();
        self.forwards.push((target, state.integers));
        let pointers = INTEGERS.iter().enumerate().filter_map(|(n, &reg)| Some((n, state.pointer(reg)?)));
        self.passed.extend(pointers.filter(|(_, p)| p.0 != Base::Stack).map(|(n, p)| (target, n, p)));
    }

    /// Notes what `ins` reads, and changes `state` to what holds after it.
    fn step(&mut self, info: &mut InstructionInfoFactory, ins: &Instruction, state: &mut State) {
        let used = info.info(ins);
        let accesses = |reg: Register, wanted: fn(OpAccess) -> bool| {
            used.used_registers().iter().any(|u| wanted(u.access()) && u.register().full_register() == reg.full_register())
        };

        // `mov [home slot n], parameter n` only saves it.
        let saved = store(ins).and_then(|s| {
            let slot = state.stack_address(ins).and_then(home_slot)?;
            let whole = s.value == Value::Reg(INTEGERS[slot]);
            (whole && state.integers[slot]).then_some(slot)
        });
        for n in 0..4 {
            self.params.registers[n] |= state.integers[n] && saved != Some(n) && accesses(INTEGERS[n], is_read);
            self.params.floats |= state.floats[n] && accesses(FLOATS[n], is_read);
        }

        let mut read_at = |state: &State, start: i64, size: i64| {
            for slot in (start & !7..start + size).step_by(8) {
                if slot >= STACK_PARAMS {
                    self.params.stack.insert(slot);
                } else if let Some(n) = home_slot(slot).filter(|&n| state.homes[n]) {
                    self.params.registers[n] = true;
                }
            }
        };
        for memory in used.used_memory() {
            let known = state.pointer(memory.base()).filter(|_| memory.index() == Register::None);
            let size = memory.memory_size().size().max(1) as i64;
            let place = known.map(|(base, offset)| (base, offset + memory.displacement() as i64, size));
            if !is_read_only(memory.access()) && place.is_none_or(|p| p.0 != Base::Stack) {
                self.writes.insert(place);
            }
            let Some((base, start, size)) = place else { continue };
            if is_read(memory.access()) && (base != Base::Stack || start >= STACK_PARAMS) {
                self.reads.insert((base, start, size));
            }
            if base != Base::Stack {
                continue;
            }
            if is_read(memory.access()) {
                read_at(state, start, size);
            }
            if is_write(memory.access()) {
                for slot in (start & !7..start + size).step_by(8).filter_map(home_slot) {
                    state.homes[slot] = saved == Some(slot);
                }
            }
        }
        // An address that is not the frame pointer goes to someone who reads there.
        let address = state.stack_address(ins).filter(|_| ins.mnemonic() == Mnemonic::Lea);
        if let Some(address) = address.filter(|_| !matches!(ins.op0_register(), Register::RBP | Register::RSP)) {
            read_at(state, address, 1);
        }

        for n in 0..4 {
            state.integers[n] &= !accesses(INTEGERS[n], is_write);
            state.floats[n] &= !accesses(FLOATS[n], is_write);
        }
        let moved = moved_pointer(ins, state);
        if moved.is_none() && !matches!(ins.mnemonic(), Mnemonic::Cmp | Mnemonic::Test) {
            self.kept.extend(used_pointers(ins, state).filter(|p| p.0 != Base::Stack));
        }
        for (n, value) in state.pointers.iter_mut().enumerate() {
            let reg = Register::RAX + n as u32;
            if accesses(reg, is_write) || accesses(reg, is_cond_write) {
                *value = moved.filter(|&(to, _)| to == reg).map(|(_, pointer)| pointer);
            }
        }
    }
}

/// The known pointers `ins` uses as a value, not to reach memory.
fn used_pointers<'a>(ins: &'a Instruction, state: &'a State) -> impl Iterator<Item = (Base, i64)> + 'a {
    // The first operand is only written, unless it is all there is.
    let first = if ins.op_count() == 1 { 0 } else { 1 };
    let operands = (first..ins.op_count()).filter(|&n| ins.op_kind(n) == OpKind::Register).map(|n| ins.op_register(n));
    let indexed = [ins.memory_base(), ins.memory_index()].into_iter().filter(|_| ins.mnemonic() == Mnemonic::Lea);
    operands.chain(indexed).filter_map(|reg| state.pointer(reg.full_register()))
}

/// The register `ins` makes a known pointer, and where it points.
fn moved_pointer(ins: &Instruction, state: &State) -> Option<(Register, (Base, i64))> {
    let pushed = match ins.flow_control() {
        // Its return address is gone again when it returns.
        FlowControl::Call | FlowControl::IndirectCall => Some(0),
        _ => Some(ins.stack_pointer_increment()).filter(|&n| n != 0),
    };
    if let Some(pushed) = pushed {
        return Some((Register::RSP, moved(state.pointer(Register::RSP)?, pushed as i64)));
    }
    if ins.op0_kind() != OpKind::Register {
        return None;
    }
    let to = ins.op0_register();
    let constant = || ins.try_immediate(1).ok().map(|v| v as i64);
    let pointer = match ins.mnemonic() {
        Mnemonic::Mov if ins.op1_kind() == OpKind::Register => state.pointer(ins.op1_register())?,
        Mnemonic::Lea => state.address(ins)?,
        Mnemonic::Add => moved(state.pointer(to)?, constant()?),
        Mnemonic::Sub => moved(state.pointer(to)?, -constant()?),
        _ => return None,
    };
    Some((to, pointer))
}

fn moved((base, offset): (Base, i64), by: i64) -> (Base, i64) {
    (base, offset + by)
}

#[cfg(test)]
mod tests {
    use super::super::fixture::{b, Image, Op, Reg};
    use super::Params;
    use Op::{Call, Jmp, Lea};

    const RET: &[u8] = &[0xC3];

    /// The parameters of a function made of `ops`. It can call `none` (reads
    /// nothing), `reads_r9`, and `passes_on` (calls `reads_r9`).
    fn params(ops: Vec<Op>) -> Option<Params> {
        let mut i = Image::default();
        i.func("f", ops);
        i.func("none", vec![b(RET)]);
        i.func("reads_r9", vec![b(&[0x4C, 0x89, 0xC8, 0xC3])]); // mov rax, r9
        i.func("passes_on", vec![b(&[0x48, 0x83, 0xEC, 0x28]), Call("reads_r9"), b(&[0x48, 0x83, 0xC4, 0x28, 0xC3])]);
        i.params("f")
    }

    fn found(registers: [bool; 4], stack: &[i64]) -> Option<Params> {
        Some(Params { registers, floats: false, stack: stack.iter().copied().collect() })
    }

    const NONE: [bool; 4] = [false; 4];
    const R9: [bool; 4] = [false, false, false, true];

    #[test]
    fn a_register_counts_only_if_read_before_written() {
        assert_eq!(params(vec![b(&[0x49, 0x89, 0xC9, 0x4C, 0x89, 0xC8]), b(RET)]), found([true, false, false, false], &[])); // mov r9,rcx; mov rax,r9
        assert_eq!(params(vec![b(&[0x45, 0x31, 0xC9, 0x44, 0x89, 0xC8]), b(RET)]), found(NONE, &[])); // xor r9d,r9d; mov eax,r9d
        assert_eq!(params(vec![b(&[0x0F, 0xB6, 0xC2]), b(RET)]), found([false, true, false, false], &[])); // movzx eax,dl
        // After a call the register holds nothing the caller passed.
        assert_eq!(params(vec![Call("none"), b(&[0x4C, 0x89, 0xC8]), b(RET)]), found(NONE, &[]));
    }

    #[test]
    fn one_path_that_reads_is_enough() {
        // test eax,eax; je +3; xor r9d,r9d; mov rax,r9; ret
        assert_eq!(params(vec![b(&[0x85, 0xC0, 0x74, 3, 0x45, 0x31, 0xC9, 0x4C, 0x89, 0xC8, 0xC3])]), found(R9, &[]));
        // jmp +3; mov rax,r9 (never reached); ret
        assert_eq!(params(vec![b(&[0xEB, 3, 0x4C, 0x89, 0xC8, 0xC3])]), found(NONE, &[]));
    }

    #[test]
    fn float_arguments_are_noticed() {
        let p = params(vec![b(&[0x0F, 0x28, 0xC3, 0xC3])]).unwrap(); // movaps xmm0,xmm3
        assert!(p.floats);
        let p = params(vec![b(&[0x0F, 0x57, 0xDB, 0x0F, 0x28, 0xC3, 0xC3])]).unwrap(); // xorps xmm3,xmm3; movaps xmm0,xmm3
        assert!(!p.floats);
    }

    #[test]
    fn an_argument_passed_on_untouched_counts() {
        for callee in ["reads_r9", "passes_on"] {
            assert_eq!(params(vec![Call(callee), b(RET)]), found(R9, &[]), "{callee}");
            assert_eq!(params(vec![Jmp(callee)]), found(R9, &[]), "{callee}");
        }
        assert_eq!(params(vec![Jmp("none")]), found(NONE, &[]));
        // call rax: what it reads is unknown.
        assert_eq!(params(vec![b(&[0xFF, 0xD0]), b(RET)]), None);
    }

    #[test]
    fn stack_arguments_are_found_through_the_frame() {
        // push rbp; push rbx; sub rsp,48h; lea rbp,[rsp+40h]: rbp = entry-18h
        let frame = b(&[0x55, 0x53, 0x48, 0x83, 0xEC, 0x48, 0x48, 0x8D, 0x6C, 0x24, 0x40]);
        let end = b(&[0x48, 0x83, 0xC4, 0x48, 0x5B, 0x5D, 0xC3]);
        let with = |body: &[u8]| params(vec![frame.clone(), b(body), end.clone()]);
        assert_eq!(with(&[0x48, 0x8B, 0x45, 0x40]), found(NONE, &[0x28])); // mov rax,[rbp+40h]
        assert_eq!(with(&[0x8A, 0x84, 0x24, 0x88, 0, 0, 0]), found(NONE, &[0x30])); // mov al,[rsp+88h]
        assert_eq!(with(&[0x48, 0x8D, 0x45, 0x40]), found(NONE, &[0x28])); // lea rax,[rbp+40h]
        assert_eq!(with(&[0x48, 0x8B, 0x45, 0xF0]), found(NONE, &[])); // a local
        // mov rax,rsp; mov rax,[rax+80h]
        assert_eq!(with(&[0x48, 0x89, 0xE0, 0x48, 0x8B, 0x80, 0x80, 0, 0, 0]), found(NONE, &[0x28]));
    }

    #[test]
    fn home_space_is_not_a_parameter_unless_read_back() {
        // mov [rsp+8],rbx; mov [rsp+20h],r9; mov rbx,[rsp+8]; ret
        let saves = [0x48, 0x89, 0x5C, 0x24, 8, 0x4C, 0x89, 0x4C, 0x24, 0x20, 0x48, 0x8B, 0x5C, 0x24, 8];
        assert_eq!(params(vec![b(&saves), b(RET)]), found(NONE, &[]));
        // ... mov rax,[rsp+20h]
        assert_eq!(params(vec![b(&saves), b(&[0x48, 0x8B, 0x44, 0x24, 0x20]), b(RET)]), found(R9, &[]));
    }

    /// push rbx; sub rsp,20h; mov rbx,rcx; call none; then a jump table with
    /// two cases that start at 0x20 and 0x22, and `end` after both.
    fn jump_table(targets: &[(&'static str, u32)], end: &[u8]) -> Image {
        let mut i = Image::default();
        let table = i.jump_table(targets);
        i.func("none", vec![b(RET)]);
        i.func(
            "f",
            vec![
                b(&[0x53, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x89, 0xCB]),
                Call("none"),
                b(&[0x0F, 0xB6, 0x03]), // movzx eax,byte [rbx]
                Lea(Reg::Rdx, table),
                b(&[0x48, 0x63, 0x04, 0x82]), // movsxd rax,[rdx+rax*4]
                b(&[0x48, 0x01, 0xD0]),       // add rax,rdx
                b(&[0xFF, 0xE0]),             // jmp rax
                b(&[0xEB, 2, 0x31, 0xC0]),    // jmp +2; xor eax,eax
                b(end),
                b(&[0x48, 0x83, 0xC4, 0x20, 0x5B, 0xC3]),
            ],
        );
        i
    }

    #[test]
    fn a_jump_table_is_followed_only_when_asked() {
        let rcx = [true, false, false, false];
        let i = jump_table(&[("f", 0x20), ("f", 0x22)], &[]);
        assert_eq!(i.params("f"), None);
        assert_eq!(i.params_of_jump_table("f"), found(rcx, &[]));
        // A stack parameter behind the table: mov rax,[rsp+50h]
        let i = jump_table(&[("f", 0x20), ("f", 0x22)], &[0x48, 0x8B, 0x44, 0x24, 0x50]);
        assert_eq!(i.params_of_jump_table("f"), found(rcx, &[0x28]));
    }

    #[test]
    fn a_doubtful_jump_table_gives_no_answer() {
        // Leads into the bytes a hook replaces.
        assert_eq!(jump_table(&[("f", 0x20), ("f", 0x22), ("f", 5)], &[]).params_of_jump_table("f"), None);
        // Nothing leads to the second case.
        assert_eq!(jump_table(&[("f", 0x20)], &[]).params_of_jump_table("f"), None);
        assert_eq!(jump_table(&[("none", 0)], &[]).params_of_jump_table("f"), None);
        for (old, new) in [
            (Call("none"), b(&[0x0F, 0x1F, 0x44, 0, 0])),                         // nop: no call before the table
            (Call("none"), b(&[0x74, 0, 0x0F, 0x1F, 0])),                         // je +0; nop
            (b(&[0x48, 0x01, 0xD0]), b(&[0x48, 0x29, 0xD0])),                     // sub rax,rdx
            (b(&[0x48, 0x63, 0x04, 0x82]), b(&[0x48, 0x63, 0x04, 0x42])),         // [rdx+rax*2]
        ] {
            let mut i = jump_table(&[("f", 0x20), ("f", 0x22)], &[]);
            i.replace("f", old, new.clone());
            assert_eq!(i.params_of_jump_table("f"), None, "{new:?}");
        }
        // A branch before the call; everything behind it is two bytes later.
        let mut i = jump_table(&[("f", 0x22), ("f", 0x24)], &[]);
        i.ops("f").insert(1, b(&[0x74, 0]));
        assert_eq!(i.params_of_jump_table("f"), None);
    }

    #[test]
    fn an_unknown_frame_gives_no_answer() {
        assert_eq!(params(vec![b(&[0x48, 0x29, 0xC4]), b(RET)]), None); // sub rsp,rax
        assert_eq!(params(vec![b(&[0x48, 0x83, 0xE4, 0xF0]), b(RET)]), None); // and rsp,-16
        assert_eq!(params(vec![b(&[0xFF, 0xE0])]), None); // jmp rax
    }
}
