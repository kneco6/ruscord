//! Colours and fonts that follow the person's Windows settings.

use std::ptr::null_mut;

use windows_sys::Win32::Graphics::Gdi::{
    GetSysColor, COLOR_BTNFACE, COLOR_BTNTEXT, COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW,
    COLOR_WINDOWTEXT,
};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD};
use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST,
};

/// 0xRRGGBB
pub type Color = u32;

/// Windows' own blue: the shades it uses in light and in dark mode.
pub const BLUE: (Color, Color) = (0x005FB8, 0x60CDFF);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fill {
    pub normal: Color,
    pub hot: Color,
    pub pressed: Color,
    pub border: Color,
    pub text: Color,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colors {
    pub dark: bool,
    pub back: Color,
    pub card: Color,
    pub border: Color,
    pub text: Color,
    /// Less important, still readable.
    pub quiet: Color,
    pub good: Color,
    pub attention: Color,
    pub off: Color,
    pub button: Fill,
    pub primary: Fill,
    pub disabled: Fill,
}

impl Colors {
    /// `accent` is the shade for light and for dark mode.
    pub fn new(dark: bool, accent: (Color, Color)) -> Self {
        let flat = |c, border, text| Fill { normal: c, hot: c, pressed: c, border, text };
        if dark {
            Colors {
                dark,
                back: 0x202020,
                card: 0x2B2B2B,
                border: 0x3A3A3A,
                text: 0xF7F7F7,
                quiet: 0xC5C5C5,
                good: 0x6CCB5F,
                attention: 0xF2C037,
                off: 0x8A8A8A,
                button: Fill { normal: 0x373737, hot: 0x404040, pressed: 0x303030, border: 0x484848, text: 0xF7F7F7 },
                primary: primary(accent.1, 0x202020),
                disabled: flat(0x292929, 0x333333, 0x7A7A7A),
            }
        } else {
            Colors {
                dark,
                back: 0xF3F3F3,
                card: 0xFCFCFC,
                border: 0xE1E1E1,
                text: 0x1B1B1B,
                quiet: 0x5C5C5C,
                good: 0x0F7B0F,
                attention: 0xB35F00,
                off: 0x8A8A8A,
                button: Fill { normal: 0xFDFDFD, hot: 0xF7F7F7, pressed: 0xEFEFEF, border: 0xCFCFCF, text: 0x1B1B1B },
                primary: primary(accent.0, 0xF3F3F3),
                disabled: flat(0xF0F0F0, 0xE3E3E3, 0x9A9A9A),
            }
        }
    }

    /// Only the colours the person chose for high contrast.
    fn high_contrast() -> Self {
        let sys = |i| from_colorref(unsafe { GetSysColor(i) });
        let (back, text, face) = (sys(COLOR_WINDOW), sys(COLOR_WINDOWTEXT), sys(COLOR_BTNFACE));
        let mark = Fill {
            normal: sys(COLOR_HIGHLIGHT),
            hot: sys(COLOR_HIGHLIGHT),
            pressed: sys(COLOR_HIGHLIGHT),
            border: text,
            text: sys(COLOR_HIGHLIGHTTEXT),
        };
        let button = Fill { normal: face, border: sys(COLOR_BTNTEXT), text: sys(COLOR_BTNTEXT), ..mark };
        let gray = sys(COLOR_GRAYTEXT);
        Colors {
            dark: luminance(back) < 0.2,
            back,
            card: back,
            border: text,
            text,
            quiet: text,
            good: text,
            attention: text,
            off: gray,
            button: Fill { hot: face, pressed: face, ..button },
            primary: mark,
            disabled: Fill { normal: face, hot: face, pressed: face, border: gray, text: gray },
        }
    }

    pub fn of_windows() -> Self {
        if high_contrast_on() {
            return Self::high_contrast();
        }
        let light = dword(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "AppsUseLightTheme");
        Self::new(light == Some(0), accent().unwrap_or(BLUE))
    }
}

fn primary(accent: Color, back: Color) -> Fill {
    let text = if contrast(accent, 0xFFFFFF) >= contrast(accent, 0) { 0xFFFFFF } else { 0 };
    Fill { normal: accent, hot: mix(accent, back, 0.1), pressed: mix(accent, back, 0.2), border: accent, text }
}

/// The accent shades Windows' own apps use: "dark 1" on light, "light 2" on dark.
fn accent() -> Option<(Color, Color)> {
    // Eight colours as RGBA: light 3, 2, 1, the accent itself, dark 1, 2, 3, and an unrelated one.
    let mut b = [0u8; 32];
    let key = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent";
    let n = value(key, "AccentPalette", RRF_RT_REG_BINARY, &mut b)?;
    let shade = |i: usize| (b[i * 4] as u32) << 16 | (b[i * 4 + 1] as u32) << 8 | b[i * 4 + 2] as u32;
    (n == b.len()).then(|| (shade(4), shade(1)))
}

/// "Text size" in Windows' accessibility settings, 1.0 to 2.25.
pub fn text_scale() -> f32 {
    let percent = dword(r"Software\Microsoft\Accessibility", "TextScaleFactor").unwrap_or(100);
    percent.clamp(100, 225) as f32 / 100.0
}

/// Whether the person has animations on.
pub fn animations() -> bool {
    let mut on = 1i32;
    unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut on).cast(), 0) };
    on != 0
}

fn high_contrast_on() -> bool {
    let size = size_of::<HIGHCONTRASTW>() as u32;
    let mut hc = HIGHCONTRASTW { cbSize: size, dwFlags: 0, lpszDefaultScheme: null_mut() };
    let ok = unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, size, (&raw mut hc).cast(), 0) };
    ok != 0 && hc.dwFlags & HCF_HIGHCONTRASTON != 0
}

fn dword(key: &str, name: &str) -> Option<u32> {
    let mut b = [0u8; 4];
    value(key, name, RRF_RT_REG_DWORD, &mut b).map(|_| u32::from_le_bytes(b))
}

fn value(key: &str, name: &str, kind: u32, out: &mut [u8]) -> Option<usize> {
    let (key, name, mut n) = (wide(key), wide(name), out.len() as u32);
    let to = out.as_mut_ptr().cast();
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), kind, null_mut(), to, &mut n) };
    (r == 0).then_some(n as usize)
}

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// GDI wants blue and red swapped.
pub(crate) fn colorref(c: Color) -> u32 {
    (c & 0xFF) << 16 | c & 0xFF00 | c >> 16 & 0xFF
}

fn from_colorref(c: u32) -> Color {
    colorref(c)
}

fn mix(a: Color, b: Color, part: f32) -> Color {
    [16, 8, 0].iter().fold(0, |c, s| {
        let (x, y) = ((a >> s & 0xFF) as f32, (b >> s & 0xFF) as f32);
        c | ((x + (y - x) * part).round() as u32) << s
    })
}

fn luminance(c: Color) -> f32 {
    let part = |s: u32| {
        let v = (c >> s & 0xFF) as f32 / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * part(16) + 0.7152 * part(8) + 0.0722 * part(0)
}

/// As in the web's accessibility rules: 4.5 and more is readable.
fn contrast(a: Color, b: Color) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_readable_in_both_modes() {
        assert!((contrast(0, 0xFFFFFF) - 21.0).abs() < 0.01);
        for dark in [false, true] {
            let c = Colors::new(dark, BLUE);
            for (text, on) in [(c.text, c.back), (c.text, c.card), (c.quiet, c.back), (c.quiet, c.card), (c.button.text, c.button.hot)] {
                assert!(contrast(text, on) >= 4.5, "dark {dark}: {text:06X} on {on:06X}");
            }
            for mark in [c.good, c.attention, c.off] {
                assert!(contrast(mark, c.card) >= 3.0, "dark {dark}: {mark:06X}");
            }
        }
    }

    #[test]
    fn any_accent_gets_a_readable_label() {
        for accent in [0xFFFF00, 0x000080, 0x808080, 0xFF8C00, 0xFFFFFF, 0] {
            for dark in [false, true] {
                let p = Colors::new(dark, (accent, accent)).primary;
                assert!(contrast(p.text, p.normal) >= 4.5, "{accent:06X}");
            }
        }
    }

    #[test]
    fn colours_convert_to_gdi_and_mix() {
        assert_eq!(colorref(0x112233), 0x332211);
        assert_eq!((mix(0x000000, 0xFFFFFF, 0.0), mix(0x204060, 0x000000, 0.5)), (0, 0x102030));
    }
}