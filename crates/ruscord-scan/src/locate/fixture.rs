//! Synthetic images for the rule tests: named functions made of raw bytes,
//! calls and address loads, laid out and linked by `Image::build`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::pdata::Pdata;
use crate::pe::PeImage;
use crate::testpe::{build_pe, IMAGE_BASE};

use super::signature::{Flow, Params};
use super::code::Code;
use super::{locate, Ctx, FunctionReport, Located};
use crate::xref::StringRefs;

const TEXT: u32 = 0x1000;
const RDATA: u32 = 0x10_0000;
const PDATA: u32 = 0x20_0000;

#[derive(Clone, PartialEq, Debug)]
pub enum Op {
    B(Vec<u8>),
    Call(&'static str),
    Jmp(&'static str),
    /// `lea reg, [rip -> rva]`
    Lea(Reg, u32),
    /// `lea reg, [rip -> function]`
    LeaFn(Reg, &'static str),
    /// Any instruction that ends with `[rip -> rva]`, given up to there.
    Rip(&'static [u8], u32),
}

impl Op {
    pub fn size(&self) -> u32 {
        match self {
            Op::B(b) => b.len() as u32,
            Op::Call(_) | Op::Jmp(_) => 5,
            Op::Lea(..) | Op::LeaFn(..) => 7,
            Op::Rip(start, _) => start.len() as u32 + 4,
        }
    }
}

pub fn size(ops: &[Op]) -> u32 {
    ops.iter().map(Op::size).sum()
}

/// REX and modrm of the RIP-relative `lea` for each register.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Reg {
    Rax,
    Rcx,
    Rdx,
    R8,
    R9,
    R13,
}

pub fn b(bytes: &[u8]) -> Op {
    Op::B(bytes.to_vec())
}

/// `op` followed by a 32-bit little-endian value, then `tail`.
pub fn with32(op: &[u8], value: u32, tail: &[u8]) -> Op {
    Op::B([op, &value.to_le_bytes(), tail].concat())
}

/// A row builder: writes every field of a sidebar row, with the click vtable
/// at `vtable`.
pub fn row_builder(vtable: u32) -> Vec<Op> {
    vec![
        b(&[0x0F, 0x11, 0x46, 0x08]),                 // movups [rsi+8],xmm0
        b(&[0x0F, 0x11, 0x46, 0x20]),                 // movups [rsi+20h],xmm0
        with32(&[0x66, 0x44, 0x89, 0x86], 0xA0, &[]), // mov [rsi+0A0h],r8w
        b(&[0x4C, 0x89, 0x46, 0x60]),                 // mov [rsi+60h],r8
        with32(&[0x88, 0x96], 0xA2, &[]),             // mov [rsi+0A2h],dl
        with32(&[0x88, 0x8E], 0xA3, &[]),             // mov [rsi+0A3h],cl
        b(&[0x4C, 0x89, 0x46, 0x70]),                 // mov [rsi+70h],r8
        b(&[0xC7, 0x06, 0, 0, 0, 0]),                 // mov dword [rsi],0
        with32(&[0x4C, 0x89, 0x86], 0x90, &[]),       // mov [rsi+90h],r8
        b(&[0x0F, 0x11, 0x46, 0x38]),                 // movups [rsi+38h],xmm0
        with32(&[0xC6, 0x86], 0xA4, &[2]),            // mov byte [rsi+0A4h],2
        b(&[0x48, 0x89, 0x46, 0x50]),                 // mov [rsi+50h],rax
        Op::Lea(Reg::Rax, vtable),
        b(&[0x48, 0x89, 0x46, 0x58]), // mov [rsi+58h],rax
        b(&[0xC3]),
    ]
}

#[derive(Default)]
pub struct Image {
    funcs: BTreeMap<&'static str, (Vec<Op>, bool)>,
    rdata: Vec<u8>,
    /// Function pointers in `.rdata`: (rva, function).
    pointers: Vec<(u32, &'static str)>,
    /// Jump table entries: (rva, table, function, offset in it).
    jumps: Vec<(u32, u32, &'static str, u32)>,
}

impl Image {
    pub fn func(&mut self, name: &'static str, ops: Vec<Op>) {
        self.funcs.insert(name, (ops, true));
    }

    /// A function without a `.pdata` entry.
    pub fn leaf(&mut self, name: &'static str, ops: Vec<Op>) {
        self.funcs.insert(name, (ops, false));
    }

    pub fn remove(&mut self, name: &str) {
        self.funcs.remove(name).unwrap();
    }

    pub fn ops(&mut self, name: &str) -> &mut Vec<Op> {
        &mut self.funcs.get_mut(name).unwrap().0
    }

    /// Replaces the only `old` in `name` with `new`.
    pub fn replace(&mut self, name: &str, old: Op, new: Op) {
        let ops = self.ops(name);
        assert_eq!(ops.iter().filter(|o| **o == old).count(), 1, "{old:?} in {name}");
        *ops.iter_mut().find(|o| **o == old).unwrap() = new;
    }

    pub fn remove_call(&mut self, name: &str, callee: &'static str) {
        self.ops(name).retain(|op| *op != Op::Call(callee));
    }

    /// Replaces the `nth` call in `name`.
    pub fn retarget(&mut self, name: &str, nth: usize, to: &'static str) {
        *self.ops(name).iter_mut().filter(|o| matches!(o, Op::Call(_))).nth(nth).unwrap() = Op::Call(to);
    }

    pub fn string(&mut self, text: &str) -> u32 {
        let rva = RDATA + self.rdata.len() as u32;
        self.rdata.extend_from_slice(text.as_bytes());
        self.rdata.resize(self.rdata.len().next_multiple_of(16), 0);
        rva
    }

    /// A vtable with the given `(offset, function)` slots.
    pub fn vtable(&mut self, slots: &[(u32, &'static str)]) -> u32 {
        let rva = RDATA + self.rdata.len() as u32;
        self.rdata.resize(self.rdata.len() + 0x40, 0);
        self.pointers.extend(slots.iter().map(|&(off, f)| (rva + off, f)));
        rva
    }

    /// Puts a pointer to the function at `rva`.
    pub fn point(&mut self, rva: u32, function: &'static str) {
        self.pointers.push((rva, function));
    }

    /// The vtable of a boxed value: `vtable` with its size and alignment.
    pub fn box_vtable(&mut self, size: u64, align: u64, slots: &[(u32, &'static str)]) -> u32 {
        let rva = self.vtable(slots);
        let at = (rva - RDATA) as usize;
        self.rdata[at + 8..at + 16].copy_from_slice(&size.to_le_bytes());
        self.rdata[at + 16..at + 24].copy_from_slice(&align.to_le_bytes());
        rva
    }

    /// Makes every `.rdata` pointer to `from` one to `to`.
    pub fn retarget_pointers(&mut self, from: &str, to: &'static str) {
        self.pointers.iter_mut().filter(|(_, f)| *f == from).for_each(|(_, f)| *f = to);
    }

    /// A jump table to the given offsets in functions.
    pub fn jump_table(&mut self, targets: &[(&'static str, u32)]) -> u32 {
        let table = RDATA + self.rdata.len() as u32;
        self.jumps.extend((0..).zip(targets).map(|(n, &(f, off))| (table + n * 4, table, f, off)));
        // The zeros behind the last entry are not a target.
        self.rdata.resize((self.rdata.len() + targets.len() * 4 + 4).next_multiple_of(16), 0);
        table
    }

    /// Eight-byte values, among them the ones `pointer` makes.
    pub fn words(&mut self, words: &[u64]) -> u32 {
        let rva = RDATA + self.rdata.len() as u32;
        self.rdata.extend(words.iter().flat_map(|w| w.to_le_bytes()));
        self.rdata.resize(self.rdata.len().next_multiple_of(16), 0);
        rva
    }

    pub fn pointer(rva: u32) -> u64 {
        IMAGE_BASE + rva as u64
    }

    /// An array of `stride`-byte entries that start with a `&str`.
    pub fn str_table(&mut self, stride: usize, texts: &[String]) -> u32 {
        let slots: Vec<(u64, u64)> =
            texts.iter().map(|t| (IMAGE_BASE + self.string(t) as u64, t.len() as u64)).collect();
        let rva = RDATA + self.rdata.len() as u32;
        for (ptr, len) in slots {
            let end = self.rdata.len() + stride;
            self.rdata.extend_from_slice(&ptr.to_le_bytes());
            self.rdata.extend_from_slice(&len.to_le_bytes());
            self.rdata.resize(end, 0);
        }
        rva
    }

    fn build(&self) -> (Vec<u8>, HashMap<&'static str, u32>) {
        let mut at = TEXT;
        let mut spans = HashMap::new();
        for (name, (ops, _)) in &self.funcs {
            let size = size(ops);
            spans.insert(*name, (at, at + size));
            at = (at + size + 1).next_multiple_of(16);
        }
        let mut text = vec![0xCCu8; (at - TEXT) as usize];
        let mut pdata = Vec::new();
        for (name, (ops, listed)) in &self.funcs {
            let (begin, end) = spans[name];
            if *listed {
                pdata.extend([begin, end, 0].into_iter().flat_map(u32::to_le_bytes));
            }
            let mut at = begin;
            for op in ops {
                let next = at + op.size();
                let to = |n: &str| spans.get(n).unwrap_or_else(|| panic!("no function {n}")).0.wrapping_sub(next);
                let bytes = match op {
                    Op::B(b) => b.clone(),
                    Op::Call(n) => [&[0xE8][..], &to(n).to_le_bytes()].concat(),
                    Op::Jmp(n) => [&[0xE9][..], &to(n).to_le_bytes()].concat(),
                    Op::Rip(start, rva) => [start, &rva.wrapping_sub(next).to_le_bytes()[..]].concat(),
                    Op::Lea(reg, _) | Op::LeaFn(reg, _) => {
                        let disp = match op {
                            Op::Lea(_, rva) => rva.wrapping_sub(next),
                            Op::LeaFn(_, n) => to(n),
                            _ => unreachable!(),
                        };
                        let (rex, modrm) = match reg {
                            Reg::Rax => (0x48, 0x05),
                            Reg::Rcx => (0x48, 0x0D),
                            Reg::Rdx => (0x48, 0x15),
                            Reg::R8 => (0x4C, 0x05),
                            Reg::R9 => (0x4C, 0x0D),
                            Reg::R13 => (0x4C, 0x2D),
                        };
                        [&[rex, 0x8D, modrm][..], &disp.to_le_bytes()].concat()
                    }
                };
                let off = (at - TEXT) as usize;
                text[off..off + bytes.len()].copy_from_slice(&bytes);
                at = next;
            }
        }
        let mut rdata = self.rdata.clone();
        rdata.resize(rdata.len().max(16), 0);
        for (rva, name) in &self.pointers {
            let off = (rva - RDATA) as usize;
            rdata[off..off + 8].copy_from_slice(&(IMAGE_BASE + spans[name].0 as u64).to_le_bytes());
        }
        for (rva, table, name, offset) in &self.jumps {
            let off = (rva - RDATA) as usize;
            let entry = (spans[name].0 + offset).wrapping_sub(*table);
            rdata[off..off + 4].copy_from_slice(&entry.to_le_bytes());
        }
        let pe = build_pe(
            &[(".text", TEXT, &text), (".rdata", RDATA, &rdata), (".pdata", PDATA, &pdata)],
            (PDATA, pdata.len() as u32),
        );
        (pe, spans.into_iter().map(|(n, (begin, _))| (n, begin)).collect())
    }

    pub fn locate(&self) -> Run {
        let (bytes, rvas) = self.build();
        let pe = PeImage::parse(&bytes).unwrap();
        let pdata = Pdata::parse(&pe).unwrap();
        Run { located: locate(&pe, &pdata), rvas }
    }

    /// What `signature` makes of the function `name`.
    pub fn params(&self, name: &str) -> Option<Params> {
        self.flow(name, |_, code| Flow::of(code))
    }

    /// The same with its jump table allowed.
    pub fn params_of_jump_table(&self, name: &str) -> Option<Params> {
        self.flow(name, Flow::of_jump_table)
    }

    /// For a rule that needs more than the image: what it says about it, given
    /// where the functions are.
    pub fn ask<R>(&self, rule: impl Fn(&Ctx, &HashMap<&'static str, u32>) -> R) -> R {
        let (bytes, rvas) = self.build();
        let pe = PeImage::parse(&bytes).unwrap();
        let pdata = Pdata::parse(&pe).unwrap();
        let refs = StringRefs::collect(&pe, &BTreeSet::new());
        rule(&Ctx { pe: &pe, pdata: &pdata, refs: &refs }, &rvas)
    }

    fn flow(&self, name: &str, read: impl Fn(&Ctx, &Code) -> Option<Flow>) -> Option<Params> {
        let (bytes, rvas) = self.build();
        let pe = PeImage::parse(&bytes).unwrap();
        let pdata = Pdata::parse(&pe).unwrap();
        let refs = StringRefs::collect(&pe, &BTreeSet::new());
        let cx = Ctx { pe: &pe, pdata: &pdata, refs: &refs };
        read(&cx, &cx.code(rvas[name]).unwrap())?.params(&cx)
    }
}

/// A finished `locate`, and where the fixture put its functions.
pub struct Run {
    pub located: Located,
    pub rvas: HashMap<&'static str, u32>,
}

impl Run {
    pub fn get(&self, role: &str) -> &FunctionReport {
        self.located.functions.iter().find(|f| f.name == role).unwrap_or_else(|| panic!("no report for {role}"))
    }

    pub fn status(&self, role: &str) -> crate::report::Status {
        self.get(role).status
    }

    /// Asserts that `role` is found at the fixture function `name`.
    pub fn assert_at(&self, role: &str, name: &str) {
        assert_eq!(self.get(role).rva, Some(self.rvas[name]), "{role}: {:?}", self.get(role));
    }
}
