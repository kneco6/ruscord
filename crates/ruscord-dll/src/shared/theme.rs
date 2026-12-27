//! Discord's theme in the form its drawing code passes on.

/// Which of three forms it has, and a pointer.
#[repr(C)]
pub struct Theme {
    form: usize,
    at: usize,
}

/// More than a theme has.
const MAX_COLOR: u32 = 0x1000;

/// Checks a colour's offset from the scanner.
pub fn color_offset(name: &str, offset: u32) -> Result<usize, String> {
    if offset % 4 != 0 || offset >= MAX_COLOR {
        return Err(format!("{name} is not in a theme: {offset:#x}"));
    }
    Ok(offset as usize)
}

impl Theme {
    /// Form 0 is for the address of the colours themselves.
    pub fn new(form: usize, at: usize) -> Theme {
        Theme { form, at }
    }

    /// The colour at this offset, `0xRRGGBBAA`. `None` if this is not a theme
    /// as known.
    ///
    /// # Safety
    ///
    /// It must be a theme of Discord's, and the offset one of the scanner's.
    pub unsafe fn color(&self, offset: usize) -> Option<u32> {
        self.colors().map(|colors| colors.add(offset).cast::<u32>().read())
    }

    /// Where the colours start. `None` as for `color`.
    pub fn colors(&self) -> Option<*const u8> {
        // The scanner checks that Discord's own code has these.
        let start = match self.form {
            0 => 0,
            1 => 0x70,
            2 => 0x10,
            _ => return None,
        };
        (self.at != 0 && self.at % 4 == 0).then_some((self.at + start) as *const u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_form_has_its_colours_elsewhere() {
        let colors: [u32; 40] = std::array::from_fn(|n| n as u32);
        let at = colors.as_ptr() as usize;
        let color = |form, at| unsafe { Theme::new(form, at).color(8) };
        assert_eq!([0, 1, 2].map(|form| color(form, at)), [Some(2), Some(30), Some(6)]);
        assert_eq!([color(3, at), color(0, 0), color(1, at + 1)], [None; 3]);
    }

    #[test]
    fn an_offset_must_be_that_of_a_colour() {
        assert_eq!(color_offset("a", 0x6A0), Ok(0x6A0));
        for odd in [6, 0x1000] {
            assert!(color_offset("theme.a", odd).unwrap_err().contains("theme.a"));
        }
    }
}
