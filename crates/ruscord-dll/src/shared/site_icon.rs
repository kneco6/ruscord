//! Icons of websites, as an address that Discord's pictures can show. Discord
//! has no reader for `.ico` files, so those become a PNG here.

/// Icons are small; Discord should not have to unpack anything else.
const LARGEST: usize = 256;
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

/// `None` for what is not an icon.
pub fn address(file: &[u8]) -> Option<String> {
    let of = |kind: &str, bytes: &[u8]| format!("data:image/{kind};base64,{}", base64(bytes));
    if file.starts_with(PNG) {
        let side = |at| Some(u32::from_be_bytes(bytes(file, at)?) as usize);
        return (file.get(12..16)? == b"IHDR" && fits(side(16)?, side(20)?)).then(|| of("png", file));
    }
    if file.starts_with(b"BM") {
        let side = |at| Some(i32::from_le_bytes(bytes(file, at)?).unsigned_abs() as usize);
        return fits(side(18)?, side(22)?).then(|| of("bmp", file));
    }
    let picture = largest(file)?;
    if picture.starts_with(PNG) {
        return address(picture);
    }
    let (width, height, pixels) = bitmap(picture)?;
    Some(of("png", &png(width, height, &pixels)))
}

/// A picture that keeps a place free.
pub fn nothing() -> String {
    format!("data:image/png;base64,{}", base64(&png(1, 1, &[0; 4])))
}

fn fits(width: usize, height: usize) -> bool {
    (1..=LARGEST).contains(&width) && (1..=LARGEST).contains(&height)
}

fn bytes<const N: usize>(from: &[u8], at: usize) -> Option<[u8; N]> {
    from.get(at..at.checked_add(N)?)?.try_into().ok()
}

fn word(from: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(bytes(from, at)?) as usize)
}

fn long(from: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(bytes(from, at)?) as usize)
}

/// The largest picture in an `.ico` file.
fn largest(file: &[u8]) -> Option<&[u8]> {
    if file.get(..4)? != [0, 0, 1, 0] {
        return None;
    }
    let entry = |n: usize| {
        let e = file.get(6 + n * 16..)?.get(..16)?;
        // 0 stands for 256.
        let side = |b: u8| if b == 0 { 256 } else { b as usize };
        // TinEye's file ends a little too early.
        let picture = file.get(long(e, 12)?..)?;
        Some((side(e[0]) * side(e[1]), word(e, 6)?, &picture[..picture.len().min(long(e, 8)?)]))
    };
    (0..word(file, 4)?).filter_map(entry).max_by_key(|e| (e.0, e.1)).map(|e| e.2)
}

/// Width, height and RGBA from the bitmap in an `.ico` file: from bottom to
/// top, and below it (so its height is twice as much) one bit per pixel, set
/// where nothing is to be seen.
fn bitmap(b: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    let (header, width, height) = (long(b, 0)?, long(b, 4)?, long(b, 8)? / 2);
    let (bits, packed, used) = (word(b, 14)?, long(b, 16)?, long(b, 32)?);
    if header != 40 || !fits(width, height) || packed != 0 || used > 256 || ![1, 4, 8, 24, 32].contains(&bits) {
        return None;
    }
    let colors = if bits > 8 { used } else if used == 0 { 1 << bits } else { used };
    let row = |bits: usize| (width * bits).div_ceil(32) * 4;
    let palette = b.get(40..40 + colors * 4)?;
    let pixels = b.get(40 + colors * 4..)?;
    let mask = pixels.get(row(bits) * height..)?;
    let hidden = |x: usize, y: usize| mask.get(y * row(1) + x / 8).is_some_and(|m| m >> (7 - x % 8) & 1 == 1);

    let mut out = Vec::with_capacity(width * height * 4);
    for y in (0..height).rev() {
        let line = pixels.get(y * row(bits)..)?.get(..row(bits))?;
        for x in 0..width {
            let color = if bits > 8 {
                &line[x * bits / 8..][..bits / 8]
            } else {
                let index = line[x * bits / 8] >> (8 - bits - x * bits % 8) & (0xFFu8 >> (8 - bits));
                palette.get(index as usize * 4..)?.get(..3)?
            };
            let alpha = match color.get(3) {
                Some(&alpha) => alpha,
                None if hidden(x, y) => 0,
                None => 255,
            };
            out.extend([color[2], color[1], color[0], alpha]);
        }
    }
    // Old files with 32 bits leave the fourth byte empty.
    if bits == 32 && out.iter().skip(3).step_by(4).all(|&a| a == 0) {
        for (n, pixel) in out.chunks_exact_mut(4).enumerate() {
            pixel[3] = if hidden(n % width, height - 1 - n / width) { 0 } else { 255 };
        }
    }
    Some((width, height, out))
}

/// Without compression.
fn png(width: usize, height: usize, rgba: &[u8]) -> Vec<u8> {
    let lines: Vec<u8> = rgba.chunks_exact(width * 4).flat_map(|line| std::iter::once(&0).chain(line)).copied().collect();
    let mut data = vec![0x78, 0x01];
    let blocks = lines.chunks(0xFFFF);
    let last = blocks.len() - 1;
    for (n, block) in blocks.enumerate() {
        let len = block.len() as u16;
        data.push((n == last) as u8);
        data.extend(len.to_le_bytes());
        data.extend((!len).to_le_bytes());
        data.extend(block);
    }
    let (a, b) = lines.iter().fold((1u32, 0u32), |(a, b), &x| ((a + x as u32) % 65521, (b + a + x as u32) % 65521));
    data.extend((b << 16 | a).to_be_bytes());

    let mut out = PNG.to_vec();
    let mut part = |name: &[u8], data: &[u8]| {
        let named = [name, data].concat();
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(&named);
        out.extend(crc(&named).to_be_bytes());
    };
    let sides = [(width as u32).to_be_bytes(), (height as u32).to_be_bytes()].concat();
    part(b"IHDR", &[&sides[..], &[8, 6, 0, 0, 0]].concat());
    part(b"IDAT", &data);
    part(b"IEND", b"");
    out
}

fn crc(data: &[u8]) -> u32 {
    let bit = |c: u32, _| if c & 1 == 1 { 0xEDB8_8320 ^ c >> 1 } else { c >> 1 };
    !data.iter().fold(!0u32, |c, &b| (0..8).fold(c ^ b as u32, bit))
}

pub fn base64(data: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for three in data.chunks(3) {
        let all = three.iter().chain(&[0, 0]).take(3).fold(0u32, |n, &b| n << 8 | b as u32);
        for n in 0..4 {
            out.push(if n > three.len() { '=' } else { LETTERS[(all >> (18 - 6 * n) & 63) as usize] as char });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file with these pictures: width, height, bits and the bytes.
    fn ico(pictures: &[(u8, u8, u16, Vec<u8>)]) -> Vec<u8> {
        let mut out = vec![0, 0, 1, 0, pictures.len() as u8, 0];
        let mut at = 6 + 16 * pictures.len() as u32;
        for (width, height, bits, data) in pictures {
            out.extend([*width, *height, 0, 0, 1, 0]);
            out.extend(bits.to_le_bytes());
            out.extend((data.len() as u32).to_le_bytes());
            out.extend(at.to_le_bytes());
            at += data.len() as u32;
        }
        pictures.iter().for_each(|p| out.extend(&p.3));
        out
    }

    fn dib(width: u32, height: u32, bits: u16, rest: &[u8]) -> Vec<u8> {
        let mut out = [40, width, height * 2].map(u32::to_le_bytes).concat();
        out.extend([1, 0]);
        out.extend(bits.to_le_bytes());
        out.extend([0; 24]);
        out.extend(rest);
        out
    }

    #[test]
    fn a_text_as_in_the_standard() {
        for (data, text) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg==")] {
            assert_eq!(base64(data.as_bytes()), text);
        }
        assert_eq!(base64(&[0xFB, 0xFF]), "+/8=");
    }

    #[test]
    fn a_png_as_in_the_standard() {
        assert_eq!(crc(b"IEND"), 0xAE42_6082);
        let all = png(1, 1, &[1, 2, 3, 4]);
        assert_eq!(all[..33], *b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89");
        // One last block of 5 bytes, and their sum.
        assert_eq!(all[33..57], b"\0\0\0\x10IDAT\x78\x01\x01\x05\0\xfa\xff\0\x01\x02\x03\x04\0\x19\0\x0b"[..]);
        assert!(all.ends_with(b"\0\0\0\0IEND\xae\x42\x60\x82"));
        let large = png(256, 256, &vec![7; 256 * 256 * 4]);
        assert_eq!(large.len(), 8 + 25 + 12 + 12 + 6 + 5 * 5 + 256 * (256 * 4 + 1));
    }

    #[test]
    fn pictures_that_discord_reads_stay_as_they_are() {
        let picture = png(2, 3, &[9; 24]);
        assert_eq!(address(&picture), Some(format!("data:image/png;base64,{}", base64(&picture))));
        assert_eq!(address(&ico(&[(2, 3, 32, picture.clone())])), address(&picture));
        let mut bmp = b"BM".to_vec();
        bmp.extend([0; 12]);
        bmp.extend([40u32, 16, 16].map(u32::to_le_bytes).concat());
        assert_eq!(address(&bmp), Some(format!("data:image/bmp;base64,{}", base64(&bmp))));
        bmp[19] = 9;
        assert_eq!(address(&bmp), None, "too wide");
        assert_eq!(address(&png(257, 1, &[0; 257 * 4])), None);
    }

    #[test]
    fn an_icon_is_turned_the_right_way_round() {
        // Blue, green, red and alpha; the lower line comes first.
        let four = dib(2, 2, 32, &[3, 2, 1, 255, 6, 5, 4, 128, 9, 8, 7, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(bitmap(&four), Some((2, 2, vec![7, 8, 9, 255, 0, 0, 0, 0, 1, 2, 3, 255, 4, 5, 6, 128])));
        // Three bytes a pixel, a line to 4 bytes; the right one is masked.
        let three = dib(2, 1, 24, &[3, 2, 1, 6, 5, 4, 0, 0, 0x40, 0, 0, 0]);
        assert_eq!(bitmap(&three), Some((2, 1, vec![1, 2, 3, 255, 4, 5, 6, 0])));
        // The same if the fourth byte is not used.
        let empty = dib(2, 1, 32, &[3, 2, 1, 0, 6, 5, 4, 0, 0x40, 0, 0, 0]);
        assert_eq!(bitmap(&empty), Some((2, 1, vec![1, 2, 3, 255, 4, 5, 6, 0])));
        for bits in [1u16, 4, 8] {
            let mut rest = vec![0; 4 << bits];
            rest[4..7].copy_from_slice(&[3, 2, 1]);
            rest.extend(match bits { 1 => [0x40, 0, 0, 0], 4 => [0x01, 0, 0, 0], _ => [0, 1, 0, 0] });
            rest.extend([0x80, 0, 0, 0]);
            assert_eq!(bitmap(&dib(2, 1, bits, &rest)), Some((2, 1, vec![0, 0, 0, 0, 1, 2, 3, 255])), "{bits}");
        }
    }

    #[test]
    fn the_largest_picture_is_taken() {
        let small = dib(1, 1, 32, &[0, 0, 0, 255, 0, 0, 0, 0]);
        let large = dib(2, 1, 32, &[3, 2, 1, 255, 3, 2, 1, 255, 0, 0, 0, 0]);
        let expected = format!("data:image/png;base64,{}", base64(&png(2, 1, &[1, 2, 3, 255, 1, 2, 3, 255])));
        assert_eq!(address(&ico(&[(1, 1, 32, small.clone()), (2, 1, 32, large.clone()), (1, 1, 32, small)])), Some(expected));
    }

    #[test]
    fn the_end_of_the_mask_may_be_missing() {
        let mut file = ico(&[(1, 1, 32, dib(1, 1, 32, &[3, 2, 1, 255, 0, 0, 0, 0]))]);
        let whole = address(&file);
        assert!(whole.is_some());
        file.truncate(file.len() - 2);
        assert_eq!(address(&file), whole);
    }

    #[test]
    fn a_broken_file_is_no_icon() {
        let good = ico(&[(2, 1, 8, dib(2, 1, 8, &[&[0; 1024][..], &[0, 1, 0, 0, 0, 0, 0, 0]].concat()))]);
        assert!(address(&good).is_some());
        for len in 0..good.len() - 8 {
            assert_eq!(address(&good[..len]), None, "{len}");
        }
        // Whatever one byte is, nothing panics.
        for at in 0..70 {
            for to in [0, 1, 0x7F, 0x80, 0xFF] {
                let mut bad = good.clone();
                bad[at] = to;
                address(&bad);
            }
        }
        for other in [&b""[..], b"<html></html>", b"GIF89a", PNG] {
            assert_eq!(address(other), None);
        }
    }

    #[test]
    fn a_place_can_be_kept_free() {
        assert!(nothing().starts_with("data:image/png;base64,iVBORw0KGgo"));
    }

    /// The seven real ones: `RUSCORD_TEST_ICONS` is a folder with them.
    #[test]
    fn real_icons() {
        let Some(folder) = std::env::var_os("RUSCORD_TEST_ICONS") else { return };
        for file in std::fs::read_dir(folder).unwrap().map(|f| f.unwrap().path()) {
            let made = address(&std::fs::read(&file).unwrap()).unwrap_or_else(|| panic!("{file:?}"));
            println!("{:?} {}", file.file_name().unwrap(), made);
        }
    }
}
