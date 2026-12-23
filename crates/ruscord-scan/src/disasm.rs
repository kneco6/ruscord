//! Decoding whole functions, and finding the functions that use a string.

use std::collections::{BTreeSet, HashSet};
use std::fmt::Write as _;

use iced_x86::{Decoder, DecoderOptions, Formatter, Instruction, IntelFormatter};

pub use crate::pdata::Func;
use crate::pdata::Pdata;
use crate::pe::PeImage;
use crate::strings::{find_bytes, find_str_slots};
use crate::xref::find_rip_refs;

/// The function's bytes, or none if its range is outside the file.
fn code<'a>(pe: &PeImage<'a>, func: Func) -> &'a [u8] {
    let len = func.end.saturating_sub(func.begin) as usize;
    pe.rva_to_off(func.begin).and_then(|off| pe.bytes.get(off..off + len)).unwrap_or(&[])
}

/// Decodes `func` from start to end. Instruction IPs are RVAs.
pub fn decode(pe: &PeImage, func: Func) -> Vec<Instruction> {
    let mut d = Decoder::with_ip(64, code(pe, func), func.begin as u64, DecoderOptions::NONE);
    let mut out = Vec::new();
    while d.can_decode() {
        out.push(d.decode());
    }
    out
}

/// One `rva  bytes  intel-asm` line per instruction of `func`.
pub fn listing(pe: &PeImage, func: Func) -> String {
    let bytes = code(pe, func);
    let mut f = IntelFormatter::new();
    let mut out = String::new();
    for ins in decode(pe, func) {
        let at = (ins.ip() - func.begin as u64) as usize;
        let hex: String = bytes[at..at + ins.len()].iter().map(|b| format!("{b:02x}")).collect();
        let mut asm = String::new();
        f.format(&ins, &mut asm);
        let note = text_at(pe, &ins).map(|t| format!("  ; {t:?}")).unwrap_or_default();
        let _ = writeln!(out, "{:08x}  {hex:<30} {asm}{note}", ins.ip());
    }
    out
}

/// Direct callers of the function starting at `target`: `(insn rva, the
/// calling function)` for every `call rel32` or tail `jmp rel32` in `.text`.
/// Byte scan, so a hit inside another instruction's bytes is possible.
pub fn callers(pe: &PeImage, pdata: &Pdata, target: u32) -> Vec<(u32, Func)> {
    call_sites(pe, &[target]).into_iter().filter_map(|(at, _)| Some((at, pdata.containing(at)?))).collect()
}

/// `(insn rva, target)` of every `call rel32` or `jmp rel32` in `.text` to one
/// of a few `targets`, in one pass. A byte scan, like `callers`.
pub fn call_sites(pe: &PeImage, targets: &[u32]) -> Vec<(u32, u32)> {
    if targets.is_empty() {
        return Vec::new();
    }
    call_sites_where(pe, |t| targets.contains(&t))
}

/// The same for every target that `wanted` accepts.
pub fn call_sites_where(pe: &PeImage, wanted: impl Fn(u32) -> bool) -> Vec<(u32, u32)> {
    let Some(text) = pe.section(".text") else { return Vec::new() };
    let b = pe.section_bytes(text);
    memchr::memchr2_iter(0xE8, 0xE9, b)
        .filter_map(|i| {
            let disp = i32::from_le_bytes(b.get(i + 1..i + 5)?.try_into().ok()?);
            let at = text.rva + i as u32;
            let target = at.wrapping_add(5).wrapping_add_signed(disp);
            wanted(target).then_some((at, target))
        })
        .collect()
}

/// The printable text a RIP-relative operand points at in `.rdata`, if any.
/// Rust strings have no terminator, so it may run on into the next one.
fn text_at(pe: &PeImage, ins: &Instruction) -> Option<String> {
    let rdata = pe.section(".rdata")?;
    let rva = u32::try_from(ins.is_ip_rel_memory_operand().then(|| ins.ip_rel_memory_address())?).ok()?;
    let bytes = pe.section_bytes(rdata).get(rva.checked_sub(rdata.rva)? as usize..)?;
    let s: String = bytes.iter().take(64).take_while(|b| (0x20..0x7F).contains(*b)).map(|&b| b as char).collect();
    (s.len() >= 4).then_some(s)
}

/// Functions that reference `text` (in `.rdata`) directly or through a
/// `&str` slot. Deduplicated and sorted by start.
pub fn funcs_referencing(pe: &PeImage, pdata: &Pdata, text: &str) -> Vec<Func> {
    let strings = find_bytes(pe, ".rdata", text.as_bytes());
    let slots: Vec<(u32, usize)> = strings.iter().map(|&r| (r, text.len())).collect();
    let mut targets: HashSet<u32> = strings.iter().copied().collect();
    targets.extend(find_str_slots(pe, &slots).into_iter().map(|(slot, _)| slot));
    let found: BTreeSet<(u32, u32)> = find_rip_refs(pe, &targets)
        .into_iter()
        .filter_map(|(insn, _)| pdata.containing(insn))
        .map(|f| (f.begin, f.end))
        .collect();
    found.into_iter().map(|(begin, end)| Func { begin, end }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdata::Pdata;
    use crate::pe::PeImage;
    use crate::testpe::{build_pe, IMAGE_BASE};

    fn pdata_of(funcs: &[(u32, u32)]) -> Vec<u8> {
        funcs
            .iter()
            .flat_map(|&(b, e)| [b.to_le_bytes(), e.to_le_bytes(), 0u32.to_le_bytes()].concat())
            .collect()
    }

    fn lea_rcx(code: &mut [u8], at: usize, target: u32) {
        let disp = (target as i64 - (0x1000 + at as i64 + 7)) as i32;
        code[at..at + 3].copy_from_slice(&[0x48, 0x8D, 0x0D]);
        code[at + 3..at + 7].copy_from_slice(&disp.to_le_bytes());
    }

    #[test]
    fn decode_reads_one_function() {
        let mut text = vec![0xCCu8; 0x10];
        lea_rcx(&mut text, 0, 0x2000);
        text[7] = 0xC3;
        let pdata = pdata_of(&[(0x1000, 0x1008)]);
        let bytes = build_pe(
            &[(".text", 0x1000, &text), (".rdata", 0x2000, b"us-logout"), (".pdata", 0x3000, &pdata)],
            (0x3000, pdata.len() as u32),
        );
        let pe = PeImage::parse(&bytes).unwrap();
        let ins = decode(&pe, Func { begin: 0x1000, end: 0x1008 });
        assert_eq!(ins.len(), 2);
        assert_eq!(ins[0].ip(), 0x1000);
        assert_eq!(ins[0].memory_displacement64(), 0x2000);
        assert_eq!(ins[1].mnemonic(), iced_x86::Mnemonic::Ret);
        assert!(listing(&pe, Func { begin: 0x1000, end: 0x1008 }).lines().count() == 2);
    }

    #[test]
    fn callers_finds_direct_calls_and_tail_jumps() {
        let mut text = vec![0x90u8; 0x60];
        let mut rel = |at: usize, op: u8, target: u32| {
            text[at] = op;
            text[at + 1..at + 5].copy_from_slice(&((target as i64 - (0x1000 + at as i64 + 5)) as i32).to_le_bytes());
        };
        rel(0x04, 0xE8, 0x1040); // call from fn 1
        rel(0x24, 0xE9, 0x1040); // tail jump from fn 2
        rel(0x2A, 0xE8, 0x1041); // not the start of fn 3
        let pdata = pdata_of(&[(0x1000, 0x1020), (0x1020, 0x1040), (0x1040, 0x1060)]);
        let bytes = build_pe(&[(".text", 0x1000, &text), (".pdata", 0x3000, &pdata)], (0x3000, pdata.len() as u32));
        let pe = PeImage::parse(&bytes).unwrap();
        let pd = Pdata::parse(&pe).unwrap();
        assert_eq!(
            callers(&pe, &pd, 0x1040),
            vec![(0x1004, Func { begin: 0x1000, end: 0x1020 }), (0x1024, Func { begin: 0x1020, end: 0x1040 })]
        );
    }

    #[test]
    fn listing_shows_the_string_a_lea_points_at() {
        let mut text = vec![0xCCu8; 0x10];
        lea_rcx(&mut text, 0, 0x2000);
        text[7] = 0xC3;
        let bytes = build_pe(&[(".text", 0x1000, &text), (".rdata", 0x2000, b"us-logout\0")], (0, 0));
        let pe = PeImage::parse(&bytes).unwrap();
        let l = listing(&pe, Func { begin: 0x1000, end: 0x1008 });
        assert!(l.contains("; \"us-logout\""), "{l}");
    }

    #[test]
    fn funcs_referencing_finds_direct_and_slot_refs() {
        let mut rdata = vec![0u8; 32];
        rdata[..9].copy_from_slice(b"us-logout");
        rdata[16..24].copy_from_slice(&(IMAGE_BASE + 0x2000).to_le_bytes());
        rdata[24..32].copy_from_slice(&9u64.to_le_bytes());
        let mut text = vec![0x90u8; 0x40];
        lea_rcx(&mut text, 0x04, 0x2000); // the bytes, in fn 1
        lea_rcx(&mut text, 0x24, 0x2010); // the &str slot, in fn 2
        lea_rcx(&mut text, 0x2C, 0x2000); // a second ref in fn 2
        let pdata = pdata_of(&[(0x1000, 0x1020), (0x1020, 0x1040)]);
        let bytes = build_pe(
            &[(".text", 0x1000, &text), (".rdata", 0x2000, &rdata), (".pdata", 0x3000, &pdata)],
            (0x3000, pdata.len() as u32),
        );
        let pe = PeImage::parse(&bytes).unwrap();
        let pd = Pdata::parse(&pe).unwrap();
        assert_eq!(
            funcs_referencing(&pe, &pd, "us-logout"),
            vec![Func { begin: 0x1000, end: 0x1020 }, Func { begin: 0x1020, end: 0x1040 }]
        );
        assert!(funcs_referencing(&pe, &pd, "not-there").is_empty());
    }
}
