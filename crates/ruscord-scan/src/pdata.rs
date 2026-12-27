//! Function bounds from the `.pdata` exception directory (RUNTIME_FUNCTION).

use crate::pe::{PeImage, ScanError};

/// A function's code range: `begin` inclusive, `end` exclusive (RVAs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Func {
    pub begin: u32,
    pub end: u32,
}

pub struct Pdata {
    entries: Vec<Func>,
}

impl Pdata {
    /// Reads the 12-byte RUNTIME_FUNCTION records of the exception directory.
    /// Chained (split) entries are kept as separate ranges.
    pub fn parse(pe: &PeImage) -> Result<Self, ScanError> {
        let (rva, size) = pe.pdata;
        if size == 0 {
            return Ok(Pdata { entries: Vec::new() });
        }
        if size % 12 != 0 {
            return Err(ScanError::Truncated("exception directory size is not a multiple of 12"));
        }
        let start = pe.rva_to_off(rva).ok_or(ScanError::Truncated("exception directory"))?;
        let raw = pe
            .bytes
            .get(start..start + size as usize)
            .ok_or(ScanError::Truncated("exception directory"))?;
        let mut entries: Vec<Func> = raw
            .chunks_exact(12)
            .map(|c| Func {
                begin: u32::from_le_bytes(c[0..4].try_into().unwrap()),
                end: u32::from_le_bytes(c[4..8].try_into().unwrap()),
            })
            .filter(|f| f.end > f.begin)
            .collect();
        entries.sort_unstable_by_key(|f| f.begin);
        Ok(Pdata { entries })
    }

    /// The entry whose range holds `rva`, or `None` (e.g. a leaf function).
    pub fn containing(&self, rva: u32) -> Option<Func> {
        let idx = self.entries.partition_point(|f| f.begin <= rva);
        let f = *self.entries.get(idx.checked_sub(1)?)?;
        (rva < f.end).then_some(f)
    }

    /// Every entry, by address.
    pub fn iter(&self) -> impl Iterator<Item = Func> + '_ {
        self.entries.iter().copied()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testpe::build_pe;

    fn pdata_bytes(funcs: &[(u32, u32)]) -> Vec<u8> {
        let mut v = Vec::new();
        for &(b, e) in funcs {
            v.extend_from_slice(&b.to_le_bytes());
            v.extend_from_slice(&e.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
        }
        v
    }

    fn pe_with(funcs: &[(u32, u32)]) -> Vec<u8> {
        let p = pdata_bytes(funcs);
        build_pe(&[(".pdata", 0x3000, &p)], (0x3000, p.len() as u32))
    }

    #[test]
    fn containing_finds_func() {
        let bytes = pe_with(&[(0x1000, 0x1050), (0x1060, 0x10A0)]);
        let pd = Pdata::parse(&PeImage::parse(&bytes).unwrap()).unwrap();
        assert_eq!(pd.containing(0x1065), Some(Func { begin: 0x1060, end: 0x10A0 }));
        assert_eq!(pd.containing(0x1000), Some(Func { begin: 0x1000, end: 0x1050 }));
        assert_eq!(pd.len(), 2);
    }

    #[test]
    fn containing_none_in_gap() {
        let bytes = pe_with(&[(0x1000, 0x1050), (0x1060, 0x10A0)]);
        let pd = Pdata::parse(&PeImage::parse(&bytes).unwrap()).unwrap();
        assert_eq!(pd.containing(0x1055), None);
        assert_eq!(pd.containing(0x1050), None); // end is exclusive
    }

    #[test]
    fn containing_none_before_first() {
        let bytes = pe_with(&[(0x1000, 0x1050)]);
        let pd = Pdata::parse(&PeImage::parse(&bytes).unwrap()).unwrap();
        assert_eq!(pd.containing(0x0FFF), None);
    }

    #[test]
    fn parse_sorts_unsorted_entries() {
        let bytes = pe_with(&[(0x1060, 0x10A0), (0x1000, 0x1050)]);
        let pd = Pdata::parse(&PeImage::parse(&bytes).unwrap()).unwrap();
        assert_eq!(pd.containing(0x1001), Some(Func { begin: 0x1000, end: 0x1050 }));
    }

    #[test]
    fn parse_rejects_misaligned_size() {
        let p = pdata_bytes(&[(0x1000, 0x1050), (0x1060, 0x10A0)]);
        let bytes = build_pe(&[(".pdata", 0x3000, &p)], (0x3000, 13));
        assert!(matches!(
            Pdata::parse(&PeImage::parse(&bytes).unwrap()),
            Err(ScanError::Truncated(_))
        ));
    }

    #[test]
    fn parse_rejects_dir_outside_file() {
        let bytes = build_pe(&[(".pdata", 0x3000, &[0u8; 12])], (0x9000, 12));
        assert!(matches!(
            Pdata::parse(&PeImage::parse(&bytes).unwrap()),
            Err(ScanError::Truncated(_))
        ));
    }

    #[test]
    fn empty_dir_is_empty() {
        let bytes = build_pe(&[(".text", 0x1000, &[0u8; 4])], (0, 0));
        let pd = Pdata::parse(&PeImage::parse(&bytes).unwrap()).unwrap();
        assert_eq!(pd.len(), 0);
        assert_eq!(pd.containing(0x1000), None);
    }
}
