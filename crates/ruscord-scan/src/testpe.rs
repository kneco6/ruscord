//! Builds tiny synthetic PE32+ images for unit tests.

pub const IMAGE_BASE: u64 = 0x1_4000_0000;
const FILE_ALIGN: usize = 0x200;

/// `sections`: (name, rva, raw bytes). `exception_dir`: (rva, size) of `.pdata`.
pub fn build_pe(sections: &[(&str, u32, &[u8])], exception_dir: (u32, u32)) -> Vec<u8> {
    let mut b = vec![0u8; 0x400];
    b[0] = b'M';
    b[1] = b'Z';
    b[0x3C..0x40].copy_from_slice(&0x40u32.to_le_bytes());
    let pe = 0x40;
    b[pe..pe + 4].copy_from_slice(b"PE\0\0");
    let coff = pe + 4;
    b[coff..coff + 2].copy_from_slice(&0x8664u16.to_le_bytes());
    b[coff + 2..coff + 4].copy_from_slice(&(sections.len() as u16).to_le_bytes());
    b[coff + 16..coff + 18].copy_from_slice(&240u16.to_le_bytes());
    let opt = coff + 20;
    b[opt..opt + 2].copy_from_slice(&0x20Bu16.to_le_bytes());
    b[opt + 24..opt + 32].copy_from_slice(&IMAGE_BASE.to_le_bytes());
    b[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());
    let dirs = opt + 112;
    let exc = dirs + 3 * 8;
    b[exc..exc + 4].copy_from_slice(&exception_dir.0.to_le_bytes());
    b[exc + 4..exc + 8].copy_from_slice(&exception_dir.1.to_le_bytes());

    let mut raw_off = 0x400usize;
    let mut raws = Vec::new();
    for (i, (name, rva, data)) in sections.iter().enumerate() {
        let h = opt + 240 + i * 40;
        let mut n = [0u8; 8];
        n[..name.len()].copy_from_slice(name.as_bytes());
        b[h..h + 8].copy_from_slice(&n);
        b[h + 8..h + 12].copy_from_slice(&(data.len() as u32).to_le_bytes());
        b[h + 12..h + 16].copy_from_slice(&rva.to_le_bytes());
        let raw_size = data.len().div_ceil(FILE_ALIGN) * FILE_ALIGN;
        b[h + 16..h + 20].copy_from_slice(&(raw_size as u32).to_le_bytes());
        b[h + 20..h + 24].copy_from_slice(&(raw_off as u32).to_le_bytes());
        b[h + 36..h + 40].copy_from_slice(&0x4000_0040u32.to_le_bytes());
        raws.push((raw_off, *data, raw_size));
        raw_off += raw_size;
    }
    b.resize(raw_off, 0);
    for (off, data, _) in raws {
        b[off..off + data.len()].copy_from_slice(data);
    }
    b
}

/// A `.text` at 0x1000 and `.rdata` at 0x2000, both 16 bytes of zeroes.
pub fn tiny_pe() -> Vec<u8> {
    build_pe(&[(".text", 0x1000, &[0u8; 16]), (".rdata", 0x2000, &[0u8; 16])], (0, 0))
}
