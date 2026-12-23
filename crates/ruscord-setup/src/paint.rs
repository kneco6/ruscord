//! Drawing helpers: GDI for text, GDI+ (part of Windows) for smooth shapes.

use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::GdiPlus::*;
use windows_sys::Win32::UI::WindowsAndMessaging::HICON;

use crate::look::{colorref, wide, Color};

pub fn width(r: &RECT) -> i32 {
    r.right - r.left
}

pub fn height(r: &RECT) -> i32 {
    r.bottom - r.top
}

pub fn inset(r: &RECT, by: i32) -> RECT {
    RECT { left: r.left + by, top: r.top + by, right: r.right - by, bottom: r.bottom - by }
}

/// Draws off screen first, so that nothing flickers.
pub fn buffered(to: HDC, r: &RECT, draw: impl FnOnce(HDC)) {
    unsafe {
        let dc = CreateCompatibleDC(to);
        let bitmap = CreateCompatibleBitmap(to, width(r).max(1), height(r).max(1));
        let old = SelectObject(dc, bitmap);
        SetViewportOrgEx(dc, -r.left, -r.top, null_mut());
        SetBkMode(dc, TRANSPARENT as i32);
        draw(dc);
        BitBlt(to, r.left, r.top, width(r), height(r), dc, r.left, r.top, SRCCOPY);
        SelectObject(dc, old);
        DeleteObject(bitmap);
        DeleteDC(dc);
    }
}

pub fn fill(dc: HDC, r: &RECT, c: Color) {
    unsafe {
        SetDCBrushColor(dc, colorref(c));
        FillRect(dc, r, GetStockObject(DC_BRUSH));
    }
}

pub fn text(dc: HDC, font: HFONT, c: Color, s: &str, r: &RECT, flags: DRAW_TEXT_FORMAT) {
    // Rust gives no usable address for an empty text, and DrawTextW reads it.
    if s.is_empty() {
        return;
    }
    let s: Vec<u16> = s.encode_utf16().collect();
    let mut r = *r;
    unsafe {
        let old = SelectObject(dc, font);
        SetTextColor(dc, colorref(c));
        DrawTextW(dc, s.as_ptr(), s.len() as i32, &mut r, flags);
        SelectObject(dc, old);
    }
}

/// How high `s` gets when it wraps at `width`, and how wide it is on one line.
pub fn measure(font: HFONT, s: &str, width: i32) -> (i32, i32) {
    if s.is_empty() {
        return (0, 0);
    }
    let s: Vec<u16> = s.encode_utf16().collect();
    let mut r = RECT { left: 0, top: 0, right: width, bottom: 0 };
    let mut size = SIZE { cx: 0, cy: 0 };
    unsafe {
        let dc = GetDC(null_mut());
        let old = SelectObject(dc, font);
        DrawTextW(dc, s.as_ptr(), s.len() as i32, &mut r, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
        GetTextExtentPoint32W(dc, s.as_ptr(), s.len() as i32, &mut size);
        SelectObject(dc, old);
        ReleaseDC(null_mut(), dc);
    }
    (r.bottom, size.cx)
}

/// From the top of a line of text to where its letters stand.
pub fn ascent(font: HFONT) -> i32 {
    unsafe {
        let mut m: TEXTMETRICW = std::mem::zeroed();
        let dc = GetDC(null_mut());
        let old = SelectObject(dc, font);
        GetTextMetricsW(dc, &mut m);
        SelectObject(dc, old);
        ReleaseDC(null_mut(), dc);
        m.tmAscent
    }
}

pub struct Font(pub HFONT);

impl Font {
    /// The first of `faces` this Windows has.
    pub fn new(faces: &[&str], px: f32, weight: u32) -> Self {
        let make = |face: &str| unsafe {
            CreateFontW(
                -(px.round() as i32), 0, 0, 0, weight as i32, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32, DEFAULT_QUALITY as u32, DEFAULT_PITCH as u32, wide(face).as_ptr(),
            )
        };
        for face in faces {
            let font = make(face);
            if face_of(font).eq_ignore_ascii_case(face) {
                return Font(font);
            }
            unsafe { DeleteObject(font) };
        }
        Font(make("Segoe UI"))
    }
}

impl Drop for Font {
    fn drop(&mut self) {
        unsafe { DeleteObject(self.0) };
    }
}

fn face_of(font: HFONT) -> String {
    let mut b = [0u16; 64];
    let n = unsafe {
        let dc = GetDC(null_mut());
        let old = SelectObject(dc, font);
        let n = GetTextFaceW(dc, b.len() as i32, b.as_mut_ptr());
        SelectObject(dc, old);
        ReleaseDC(null_mut(), dc);
        n
    };
    String::from_utf16_lossy(&b[..(n as usize).saturating_sub(1)])
}

fn start_gdiplus() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| unsafe {
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 0,
        };
        let mut token = 0;
        GdiplusStartup(&mut token, &input, null_mut());
    });
}

fn argb(c: Color) -> u32 {
    0xFF00_0000 | c
}

/// Smooth shapes. Coordinates are pixel edges.
pub struct Shapes(*mut GpGraphics);

impl Shapes {
    pub fn new(dc: HDC) -> Self {
        start_gdiplus();
        let mut g = null_mut();
        unsafe { GdipCreateFromHDC(dc, &mut g) };
        Self::smooth(g)
    }

    fn smooth(g: *mut GpGraphics) -> Self {
        unsafe {
            GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
            // Pixel edges, not centres, so that whole numbers give sharp sides.
            GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
        }
        Shapes(g)
    }

    fn path(&self, p: *mut GpPath, fill: Option<Color>, line: Option<(Color, f32)>) {
        unsafe {
            if let Some(c) = fill {
                let mut b = null_mut();
                GdipCreateSolidFill(argb(c), &mut b);
                GdipFillPath(self.0, b.cast(), p);
                GdipDeleteBrush(b.cast());
            }
            if let Some((c, w)) = line {
                let mut pen = null_mut();
                GdipCreatePen1(argb(c), w, UnitPixel, &mut pen);
                GdipDrawPath(self.0, pen, p);
                GdipDeletePen(pen);
            }
            GdipDeletePath(p);
        }
    }

    /// A rounded box. The line lies inside `r`.
    pub fn round(&self, r: &RECT, radius: f32, fill: Option<Color>, line: Option<(Color, f32)>) {
        let half = line.map_or(0.0, |(_, w)| w / 2.0);
        let (x, y) = (r.left as f32 + half, r.top as f32 + half);
        let (w, h) = (width(r) as f32 - 2.0 * half, height(r) as f32 - 2.0 * half);
        let d = ((radius - half) * 2.0).min(h).min(w).max(0.1);
        let mut p = null_mut();
        unsafe {
            GdipCreatePath(FillModeAlternate, &mut p);
            GdipAddPathArc(p, x, y, d, d, 180.0, 90.0);
            GdipAddPathArc(p, x + w - d, y, d, d, 270.0, 90.0);
            GdipAddPathArc(p, x + w - d, y + h - d, d, d, 0.0, 90.0);
            GdipAddPathArc(p, x, y + h - d, d, d, 90.0, 90.0);
            GdipClosePathFigure(p);
        }
        self.path(p, fill, line);
    }

    pub fn dot(&self, x: f32, y: f32, d: f32, c: Color) {
        let mut p = null_mut();
        unsafe {
            GdipCreatePath(FillModeAlternate, &mut p);
            GdipAddPathEllipse(p, x, y, d, d);
        }
        self.path(p, Some(c), None);
    }

    /// One letter in the middle of `r`.
    fn letter(&self, s: &str, r: &RECT, em: f32, c: Color) {
        unsafe {
            let (mut p, mut family, mut format) = (null_mut(), null_mut(), null_mut());
            GdipCreatePath(FillModeAlternate, &mut p);
            GdipCreateFontFamilyFromName(wide("Segoe UI").as_ptr(), null_mut(), &mut family);
            GdipCreateStringFormat(0, 0, &mut format);
            GdipSetStringFormatAlign(format, StringAlignmentCenter);
            GdipSetStringFormatLineAlign(format, StringAlignmentCenter);
            let at = RectF { X: r.left as f32, Y: r.top as f32, Width: width(r) as f32, Height: height(r) as f32 };
            GdipAddPathString(p, wide(s).as_ptr(), -1, family, FontStyleBold, em, &at, format);
            GdipDeleteStringFormat(format);
            GdipDeleteFontFamily(family);
            self.path(p, Some(c), None);
        }
    }
}

impl Drop for Shapes {
    fn drop(&mut self) {
        unsafe { GdipDeleteGraphics(self.0) };
    }
}

/// A plain "R" for the title bar and the taskbar.
pub fn icon(size: i32) -> HICON {
    const ARGB32: i32 = 0x0026_200A;
    start_gdiplus();
    let (mut bitmap, mut g, mut icon) = (null_mut(), null_mut(), null_mut());
    unsafe {
        GdipCreateBitmapFromScan0(size, size, 0, ARGB32, null(), &mut bitmap);
        GdipGetImageGraphicsContext(bitmap.cast(), &mut g);
        let s = Shapes::smooth(g);
        let all = RECT { left: 0, top: 0, right: size, bottom: size };
        s.round(&all, size as f32 * 0.22, Some(0xC2410C), None);
        s.letter("R", &all, size as f32 * 0.72, 0xFFFFFF);
        drop(s);
        GdipCreateHICONFromBitmap(bitmap, &mut icon);
        GdipDisposeImage(bitmap.cast());
    }
    icon
}

/// Saves a bitmap as a PNG file.
pub fn save_png(bitmap: HBITMAP, path: &std::path::Path) -> Result<(), String> {
    const PNG: windows_sys::core::GUID = windows_sys::core::GUID::from_u128(0x557cf406_1a04_11d3_9a73_0000f81ef32e);
    start_gdiplus();
    let mut image = null_mut();
    let status = unsafe {
        GdipCreateBitmapFromHBITMAP(bitmap, null_mut(), &mut image);
        let status = GdipSaveImageToFile(image.cast(), wide(&path.to_string_lossy()).as_ptr(), &PNG, null());
        GdipDisposeImage(image.cast());
        status
    };
    if status == Ok { Result::Ok(()) } else { Err(format!("{}: GDI+ error {status}", path.display())) }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_text_draws_nothing() {
        let r = RECT { left: 0, top: 0, right: 50, bottom: 20 };
        let font = Font::new(&["Segoe UI"], 14.0, 400);
        let screen = unsafe { GetDC(null_mut()) };
        let dc = unsafe { CreateCompatibleDC(screen) };
        for flags in [DT_SINGLELINE | DT_CENTER | DT_VCENTER, DT_WORDBREAK | DT_NOPREFIX, DT_SINGLELINE | DT_HIDEPREFIX] {
            text(dc, font.0, 0, "", &r, flags);
        }
        assert_eq!(measure(font.0, "", 50).1, 0);
        unsafe {
            DeleteDC(dc);
            ReleaseDC(null_mut(), screen);
        }
    }
}
