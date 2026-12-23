//! Discord's icons as elements, by the name of their file.
//!
//! `needs`: `"presence.icon"`. The scanner knows only the icons that an area
//! asks for: check the constant `icon.<Name>` before you draw one.

use crate::settings::draw::{El, SmolStr};

/// Puts an icon into an element. Moves it out of the pointer.
pub type PutIcon = unsafe extern "C-unwind" fn(El, *mut Icon) -> El;

/// What Discord draws an icon from. An element keeps a copy, so it may be
/// cloned and drawn as often as Discord likes.
#[repr(C)]
pub struct Icon {
    /// Not used: the width is the size.
    width: [u32; 2],
    has_color: u32,
    color: u32,
    file: SmolStr,
    size: f32,
    turned: f32,
    /// As in every icon of Discord's.
    look: u16,
    pad: [u8; 6],
}
const _: () = assert!(size_of::<Icon>() == 0x38);

impl Icon {
    /// `file` is like `icons/Screen.svg`, `color` is `0xRRGGBBAA`.
    pub fn new(file: &'static str, color: u32, size: f32) -> Icon {
        Icon { width: [0; 2], has_color: 1, color, file: SmolStr::new(file), size, turned: 0.0, look: 0x200, pad: [0; 6] }
    }
}
