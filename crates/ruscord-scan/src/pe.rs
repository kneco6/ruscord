//! Minimal, panic-free PE32+ header parsing.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanError {
    /// Not a Windows x64 PE32+ image; says what was wrong.
    NotPe(&'static str),
    /// A header or section runs past the end of the file; says which.
    Truncated(&'static str),
}

impl fmt::Display for ScanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScanError::NotPe(why) => write!(f, "not a Windows x64 PE file: {why}"),
            ScanError::Truncated(what) => write!(f, "file is truncated: {what}"),
        }
    }
}

impl std::error::Error for ScanError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub name: String,
    pub rva: u32,
    pub vsize: u32,
    pub raw_off: u32,
    pub raw_size: u32,
    pub characteristics: u32,
}

#[derive(Debug)]
pub struct PeImage<'a> {
    pub bytes: &'a [u8],
    pub image_base: u64,
    pub sections: Vec<Section>,
    /// (rva, size) of the exception directory (`.pdata`).
    pub pdata: (u32, u32),
}

fn u16_at(b: &[u8], off: usize, what: &'static str) -> Result<u16, ScanError> {
    b.get(off..off + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
        .ok_or(ScanError::Truncated(what))
}

fn u32_at(b: &[u8], off: usize, what: &'static str) -> Result<u32, ScanError> {
    b.get(off..off + 4)
        .map(|s| u32::from_le_bytes(s.try_into().unwrap()))
        .ok_or(ScanError::Truncated(what))
}

fn u64_at(b: &[u8], off: usize, what: &'static str) -> Result<u64, ScanError> {
    b.get(off..off + 8)
        .map(|s| u64::from_le_bytes(s.try_into().unwrap()))
        .ok_or(ScanError::Truncated(what))
}

impl<'a> PeImage<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, ScanError> {
        if bytes.get(..2) != Some(b"MZ".as_slice()) {
            return Err(ScanError::NotPe("missing MZ signature"));
        }
        let pe = u32_at(bytes, 0x3C, "DOS header")? as usize;
        if bytes.get(pe..pe + 4) != Some(b"PE\0\0".as_slice()) {
            return Err(if bytes.len() < pe + 4 {
                ScanError::Truncated("PE signature")
            } else {
                ScanError::NotPe("missing PE signature")
            });
        }
        let coff = pe + 4;
        if u16_at(bytes, coff, "COFF header")? != 0x8664 {
            return Err(ScanError::NotPe("machine is not x86-64"));
        }
        let nsec = u16_at(bytes, coff + 2, "COFF header")? as usize;
        let opt_size = u16_at(bytes, coff + 16, "COFF header")? as usize;
        let opt = coff + 20;
        if u16_at(bytes, opt, "optional header")? != 0x20B {
            return Err(ScanError::NotPe("not a PE32+ (64-bit) image"));
        }
        let image_base = u64_at(bytes, opt + 24, "optional header")?;
        // Keeps `image_base + rva` (any u32 rva) from overflowing downstream.
        if image_base > u64::MAX - u32::MAX as u64 {
            return Err(ScanError::NotPe("image base too high"));
        }
        let ndirs = u32_at(bytes, opt + 108, "optional header")?;
        let pdata = if ndirs > 3 {
            let d = opt + 112 + 3 * 8;
            (u32_at(bytes, d, "data directories")?, u32_at(bytes, d + 4, "data directories")?)
        } else {
            (0, 0)
        };

        let mut sections = Vec::with_capacity(nsec);
        for i in 0..nsec {
            let h = opt + opt_size + i * 40;
            let raw_name = bytes.get(h..h + 8).ok_or(ScanError::Truncated("section table"))?;
            let end = raw_name.iter().position(|&c| c == 0).unwrap_or(8);
            let s = Section {
                name: String::from_utf8_lossy(&raw_name[..end]).into_owned(),
                vsize: u32_at(bytes, h + 8, "section table")?,
                rva: u32_at(bytes, h + 12, "section table")?,
                raw_size: u32_at(bytes, h + 16, "section table")?,
                raw_off: u32_at(bytes, h + 20, "section table")?,
                characteristics: u32_at(bytes, h + 36, "section table")?,
            };
            // Keeps `rva + offset` inside a section from overflowing u32 downstream.
            if s.rva as u64 + s.vsize.max(s.raw_size) as u64 > u32::MAX as u64 {
                return Err(ScanError::NotPe("section extends past the 4 GiB address space"));
            }
            if s.raw_off as u64 + s.raw_size as u64 > bytes.len() as u64 {
                return Err(ScanError::Truncated("section data runs past end of file"));
            }
            sections.push(s);
        }
        Ok(PeImage { bytes, image_base, sections, pdata })
    }

    pub fn section(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.name == name)
    }

    /// The section's bytes as stored in the file (min of raw and virtual size).
    pub fn section_bytes(&self, s: &Section) -> &'a [u8] {
        let len = s.raw_size.min(if s.vsize == 0 { s.raw_size } else { s.vsize }) as usize;
        let start = s.raw_off as usize;
        &self.bytes[start..start + len]
    }

    pub fn rva_to_off(&self, rva: u32) -> Option<usize> {
        self.sections.iter().find_map(|s| {
            let len = s.raw_size.min(if s.vsize == 0 { s.raw_size } else { s.vsize });
            (rva >= s.rva && rva - s.rva < len).then(|| (s.raw_off + (rva - s.rva)) as usize)
        })
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::testpe::{build_pe, tiny_pe, IMAGE_BASE};

    #[test]
    fn parse_reads_sections() {
        let bytes = tiny_pe();
        let pe = PeImage::parse(&bytes).unwrap();
        assert_eq!(pe.sections.len(), 2);
        assert_eq!(pe.section(".text").unwrap().rva, 0x1000);
        assert_eq!(pe.section(".rdata").unwrap().rva, 0x2000);
        assert_eq!(pe.image_base, IMAGE_BASE);
    }

    #[test]
    fn rva_to_off_maps_inside_section() {
        let bytes = tiny_pe();
        let pe = PeImage::parse(&bytes).unwrap();
        let text = pe.section(".text").unwrap();
        assert_eq!(pe.rva_to_off(0x1004), Some(text.raw_off as usize + 4));
    }

    #[test]
    fn rva_to_off_none_outside() {
        let bytes = tiny_pe();
        let pe = PeImage::parse(&bytes).unwrap();
        assert_eq!(pe.rva_to_off(0x9000), None);
    }

    #[test]
    fn section_bytes_returns_raw_data() {
        let bytes = build_pe(&[(".rdata", 0x2000, b"us-logout")], (0, 0));
        let pe = PeImage::parse(&bytes).unwrap();
        let s = pe.section(".rdata").unwrap();
        assert_eq!(&pe.section_bytes(s)[..9], b"us-logout");
    }

    #[test]
    fn exception_dir_is_read() {
        let bytes = build_pe(&[(".pdata", 0x3000, &[0u8; 24])], (0x3000, 24));
        let pe = PeImage::parse(&bytes).unwrap();
        assert_eq!(pe.pdata, (0x3000, 24));
    }

    #[test]
    fn rejects_non_mz() {
        let mut bytes = vec![0u8; 0x400];
        bytes[..4].copy_from_slice(b"PK\x03\x04");
        assert!(matches!(PeImage::parse(&bytes), Err(ScanError::NotPe(_))));
    }

    #[test]
    fn rejects_truncated_header() {
        let bytes = tiny_pe();
        assert!(matches!(PeImage::parse(&bytes[..0x80]), Err(ScanError::Truncated(_))));
    }

    #[test]
    fn rejects_section_past_eof() {
        let mut bytes = tiny_pe();
        let len = bytes.len();
        bytes.truncate(len - 0x200); // drop .rdata's raw data
        assert!(matches!(PeImage::parse(&bytes), Err(ScanError::Truncated(_))));
    }

    #[test]
    fn rejects_32bit_pe() {
        let mut bytes = tiny_pe();
        let opt = 0x40 + 4 + 20;
        bytes[opt..opt + 2].copy_from_slice(&0x10Bu16.to_le_bytes());
        assert!(matches!(PeImage::parse(&bytes), Err(ScanError::NotPe(_))));
    }

    #[test]
    fn rejects_section_rva_range_past_4gib() {
        // .rdata at rva 0xFFFF_FF80 with 0x200 bytes would wrap a u32 rva.
        let bytes = build_pe(&[(".rdata", 0xFFFF_FF80, &[0u8; 0x200])], (0, 0));
        assert!(matches!(PeImage::parse(&bytes), Err(ScanError::NotPe(_))));
    }

    #[test]
    fn rejects_image_base_that_would_wrap() {
        let mut bytes = tiny_pe();
        let opt = 0x40 + 4 + 20;
        bytes[opt + 24..opt + 32].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(matches!(PeImage::parse(&bytes), Err(ScanError::NotPe(_))));
    }

    #[test]
    fn rejected_overflow_inputs_do_not_reach_scanners() {
        // The xref case from review: .text near the top of the address space.
        let bytes = build_pe(&[(".text", 0xFFFF_FF00, &[0x90u8; 0x200])], (0, 0));
        assert!(PeImage::parse(&bytes).is_err());
    }
}
