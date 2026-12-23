//! Finding anchor strings and Rust `&str` (ptr, len) slots that point at them.

use std::collections::HashMap;

use crate::pe::PeImage;

/// RVAs of every occurrence of `needle` in the named section, in order.
pub fn find_bytes(pe: &PeImage, section: &str, needle: &[u8]) -> Vec<u32> {
    let Some(s) = pe.section(section) else { return Vec::new() };
    memchr::memmem::find_iter(pe.section_bytes(s), needle)
        .map(|off| s.rva + off as u32)
        .collect()
}

/// 16-byte `(ptr, len)` slots in `.rdata`/`.data`, 8-byte aligned, whose `ptr`
/// is `image_base + rva` and `len` is the string's length, for each target.
/// Returns `(slot rva, target rva)`, sorted by slot rva.
pub fn find_str_slots(pe: &PeImage, targets: &[(u32, usize)]) -> Vec<(u32, u32)> {
    let wanted: HashMap<u64, (u32, u64)> = targets
        .iter()
        .map(|&(rva, len)| (pe.image_base + rva as u64, (rva, len as u64)))
        .collect();
    let mut out = Vec::new();
    for name in [".rdata", ".data"] {
        let Some(s) = pe.section(name) else { continue };
        let bytes = pe.section_bytes(s);
        let mut off = 0usize;
        while off + 16 <= bytes.len() {
            let ptr = u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap());
            if let Some(&(rva, len)) = wanted.get(&ptr) {
                let got = u64::from_le_bytes(bytes[off + 8..off + 16].try_into().unwrap());
                if got == len {
                    out.push((s.rva + off as u32, rva));
                }
            }
            off += 8;
        }
    }
    out.sort_unstable();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testpe::{build_pe, IMAGE_BASE};

    #[test]
    fn find_bytes_returns_every_rva() {
        let mut rdata = vec![0u8; 64];
        rdata[4..13].copy_from_slice(b"us-logout");
        rdata[40..49].copy_from_slice(b"us-logout");
        let bytes = build_pe(&[(".rdata", 0x2000, &rdata)], (0, 0));
        let pe = PeImage::parse(&bytes).unwrap();
        assert_eq!(find_bytes(&pe, ".rdata", b"us-logout"), vec![0x2004, 0x2028]);
    }

    #[test]
    fn find_bytes_matches_prefix_of_longer_string() {
        let bytes = build_pe(&[(".rdata", 0x2000, b"xxus-logout-confirm")], (0, 0));
        let pe = PeImage::parse(&bytes).unwrap();
        assert_eq!(find_bytes(&pe, ".rdata", b"us-logout"), vec![0x2002]);
    }

    #[test]
    fn find_bytes_missing_section_is_empty() {
        let bytes = build_pe(&[(".rdata", 0x2000, b"us-logout")], (0, 0));
        let pe = PeImage::parse(&bytes).unwrap();
        assert!(find_bytes(&pe, ".nope", b"us-logout").is_empty());
    }

    fn slot(ptr_rva: u32, len: u64) -> [u8; 16] {
        let mut s = [0u8; 16];
        s[..8].copy_from_slice(&(IMAGE_BASE + ptr_rva as u64).to_le_bytes());
        s[8..].copy_from_slice(&len.to_le_bytes());
        s
    }

    #[test]
    fn find_str_slots_finds_ptr_len_pair() {
        let mut rdata = vec![0u8; 64];
        rdata[..9].copy_from_slice(b"us-logout");
        rdata[32..48].copy_from_slice(&slot(0x2000, 9));
        let bytes = build_pe(&[(".rdata", 0x2000, &rdata)], (0, 0));
        let pe = PeImage::parse(&bytes).unwrap();
        assert_eq!(find_str_slots(&pe, &[(0x2000, 9)]), vec![(0x2020, 0x2000)]);
    }

    #[test]
    fn find_str_slots_searches_data_too() {
        let rdata = b"us-logout".to_vec();
        let data = slot(0x2000, 9).to_vec();
        let bytes = build_pe(&[(".rdata", 0x2000, &rdata), (".data", 0x3000, &data)], (0, 0));
        let pe = PeImage::parse(&bytes).unwrap();
        assert_eq!(find_str_slots(&pe, &[(0x2000, 9)]), vec![(0x3000, 0x2000)]);
    }

    #[test]
    fn find_str_slots_ignores_wrong_len() {
        let mut rdata = vec![0u8; 64];
        rdata[..9].copy_from_slice(b"us-logout");
        rdata[32..48].copy_from_slice(&slot(0x2000, 10));
        let bytes = build_pe(&[(".rdata", 0x2000, &rdata)], (0, 0));
        let pe = PeImage::parse(&bytes).unwrap();
        assert!(find_str_slots(&pe, &[(0x2000, 9)]).is_empty());
    }
}
