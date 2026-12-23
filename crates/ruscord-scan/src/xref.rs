//! Finding RIP-relative LEA/MOV instructions that point at given RVAs.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::pe::PeImage;
use crate::strings::{find_bytes, find_str_slots};

/// Where a set of strings is and the code that loads them, from one pass over
/// the image, so that every user of the scan shares it.
pub struct StringRefs {
    strings: BTreeMap<&'static str, Vec<u32>>,
    /// `(slot rva, string rva)` of every `&str` slot, sorted by slot.
    pub slots: Vec<(u32, u32)>,
    /// `(insn rva, string or slot rva)` of every load, sorted by insn.
    pub refs: Vec<(u32, u32)>,
}

impl StringRefs {
    pub fn collect(pe: &PeImage, texts: &BTreeSet<&'static str>) -> Self {
        let strings: BTreeMap<&'static str, Vec<u32>> =
            texts.iter().map(|&t| (t, find_bytes(pe, ".rdata", t.as_bytes()))).collect();
        let slot_targets: Vec<(u32, usize)> =
            strings.iter().flat_map(|(t, rvas)| rvas.iter().map(|&r| (r, t.len()))).collect();
        let slots = find_str_slots(pe, &slot_targets);
        let mut targets: HashSet<u32> = strings.values().flatten().copied().collect();
        targets.extend(slots.iter().map(|&(slot, _)| slot));
        let refs = find_rip_refs(pe, &targets);
        StringRefs { strings, slots, refs }
    }

    /// RVAs of `text` in `.rdata`; none if it was not collected.
    pub fn strings(&self, text: &str) -> &[u32] {
        self.strings.get(text).map_or(&[], Vec::as_slice)
    }
}

/// Byte-scans `.text` for `REX.W (8D|8B) modrm disp32` with RIP-relative
/// addressing (`modrm & 0xC7 == 0x05`) whose target RVA is in `targets`.
/// Every offset is tried (no instruction boundaries), so callers must
/// validate hits. Returns `(insn rva, target rva)` sorted by insn rva.
pub fn find_rip_refs(pe: &PeImage, targets: &HashSet<u32>) -> Vec<(u32, u32)> {
    let Some(text) = pe.section(".text") else { return Vec::new() };
    let b = pe.section_bytes(text);
    let mut out = Vec::new();
    if b.len() < 7 {
        return out;
    }
    for i in 0..=b.len() - 7 {
        let op = b[i + 1];
        if (op != 0x8D && op != 0x8B) || b[i] & 0xF8 != 0x48 || b[i + 2] & 0xC7 != 0x05 {
            continue;
        }
        let disp = i32::from_le_bytes([b[i + 3], b[i + 4], b[i + 5], b[i + 6]]) as i64;
        let next = text.rva as i64 + i as i64 + 7;
        let target = next + disp;
        if (0..=u32::MAX as i64).contains(&target) && targets.contains(&(target as u32)) {
            out.push((text.rva + i as u32, target as u32));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testpe::build_pe;

    /// `.text` at 0x1000 holding `code`; an empty `.rdata` at 0x2000.
    fn pe_with_text(code: &[u8]) -> Vec<u8> {
        build_pe(&[(".text", 0x1000, code), (".rdata", 0x2000, &[0u8; 16])], (0, 0))
    }

    /// 7-byte `REX op modrm disp32` at text offset `at`, aimed at `target`.
    fn insn(code: &mut [u8], at: usize, rex: u8, op: u8, modrm: u8, target: u32) {
        let next = 0x1000 + at as i64 + 7;
        let disp = (target as i64 - next) as i32;
        code[at..at + 3].copy_from_slice(&[rex, op, modrm]);
        code[at + 3..at + 7].copy_from_slice(&disp.to_le_bytes());
    }

    fn targets(rvas: &[u32]) -> HashSet<u32> {
        rvas.iter().copied().collect()
    }

    #[test]
    fn finds_lea_rax() {
        let mut code = vec![0x90u8; 32];
        insn(&mut code, 4, 0x48, 0x8D, 0x05, 0x2008);
        let bytes = pe_with_text(&code);
        let pe = PeImage::parse(&bytes).unwrap();
        assert_eq!(find_rip_refs(&pe, &targets(&[0x2008])), vec![(0x1004, 0x2008)]);
    }

    #[test]
    fn finds_lea_r8() {
        let mut code = vec![0x90u8; 32];
        insn(&mut code, 0, 0x4C, 0x8D, 0x05, 0x2000);
        let bytes = pe_with_text(&code);
        let pe = PeImage::parse(&bytes).unwrap();
        assert_eq!(find_rip_refs(&pe, &targets(&[0x2000])), vec![(0x1000, 0x2000)]);
    }

    #[test]
    fn finds_mov_rcx() {
        let mut code = vec![0x90u8; 32];
        insn(&mut code, 10, 0x48, 0x8B, 0x0D, 0x2004);
        let bytes = pe_with_text(&code);
        let pe = PeImage::parse(&bytes).unwrap();
        assert_eq!(find_rip_refs(&pe, &targets(&[0x2004])), vec![(0x100A, 0x2004)]);
    }

    #[test]
    fn ignores_other_targets() {
        let mut code = vec![0x90u8; 32];
        insn(&mut code, 0, 0x48, 0x8D, 0x05, 0x2004);
        let bytes = pe_with_text(&code);
        let pe = PeImage::parse(&bytes).unwrap();
        assert!(find_rip_refs(&pe, &targets(&[0x2000])).is_empty());
    }

    #[test]
    fn ignores_non_rip_modrm() {
        // lea rax, [rsp] = 48 8D 04 24, padded
        let mut code = vec![0x90u8; 32];
        code[0..4].copy_from_slice(&[0x48, 0x8D, 0x04, 0x24]);
        let bytes = pe_with_text(&code);
        let pe = PeImage::parse(&bytes).unwrap();
        assert!(find_rip_refs(&pe, &targets(&[0x2000, 0x1004 + 0x9090_9090u32])).is_empty());
    }

    #[test]
    fn skips_truncated_tail() {
        let mut code = vec![0x90u8; 16];
        code[11..14].copy_from_slice(&[0x48, 0x8D, 0x05]); // only 5 bytes left
        let bytes = pe_with_text(&code);
        let pe = PeImage::parse(&bytes).unwrap();
        assert!(find_rip_refs(&pe, &targets(&[0x2000])).is_empty());
    }

    #[test]
    fn results_sorted_by_insn() {
        let mut code = vec![0x90u8; 32];
        insn(&mut code, 20, 0x48, 0x8D, 0x05, 0x2000);
        insn(&mut code, 2, 0x48, 0x8D, 0x15, 0x2004);
        let bytes = pe_with_text(&code);
        let pe = PeImage::parse(&bytes).unwrap();
        assert_eq!(
            find_rip_refs(&pe, &targets(&[0x2000, 0x2004])),
            vec![(0x1002, 0x2004), (0x1014, 0x2000)]
        );
    }
}
