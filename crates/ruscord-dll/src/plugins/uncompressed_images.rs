//! UncompressedImages: pictures in the chat come at their own size.

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{Origin, Plugin};
use crate::host::Host;

pub const UNCOMPRESSED_IMAGES: Plugin = Plugin {
    id: "uncompressed-images",
    name: "UncompressedImages",
    origin: Origin::better_discord("https://github.com/Knewest/Uncompressed-Discord-Images", &["Knew"]),
    description: "Loads pictures in the chat in full size instead of a smaller copy. Needs more memory and data. Very large pictures and GIFs stay as they are.",
    needs: &["media.picture_address"],
    notice: None,
    options: &[],
    start,
    status: Some(status),
};

/// The picture's own size.
#[repr(C)]
#[derive(Clone, Copy)]
struct Original {
    known: u8,
    width: u32,
    height: u32,
}

/// What it is shown in. The flags change how it is fitted.
#[repr(C)]
struct Space {
    width: f64,
    height: f64,
    flags: [u8; 2],
}

/// Out, address and its length, original, space, scale, whether to keep the
/// file's format, sizes to choose from, mode, a flag. The last ones are passed
/// on whole, as only a part of each is known to be used.
type PictureAddress = unsafe extern "C-unwind" fn(
    *mut c_void,
    *const u8,
    usize,
    *const Original,
    *const Space,
    f32,
    usize,
    *const c_void,
    usize,
    usize,
) -> *mut c_void;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
/// How many addresses were changed.
static CHANGED: AtomicUsize = AtomicUsize::new(0);

fn status() -> String {
    format!("asked {} times for a picture in full size", CHANGED.load(Ordering::Relaxed))
}

fn start(host: &Host) -> Result<(), String> {
    // SAFETY: plugins start before Discord's own code. The hook stays in.
    unsafe { host.hook("media.picture_address", picture_address as PictureAddress as usize, &ORIGINAL) }.map(|_| ())
}

/// A picture takes 4 bytes a pixel once unpacked, so 64 MB at most.
const MAX_PIXELS: u64 = 16_000_000;
/// Graphics cards have a limit for each side.
const MAX_SIDE: u32 = 8192;
const MAX_ADDRESS: usize = 0x2000;

/// Discord's own servers, with what people sent or linked. The rest, such as
/// profile pictures, is asked for in fixed sizes.
const PLACES: [&str; 4] = [
    "https://media.discordapp.net/attachments/",
    "https://media.discordapp.net/ephemeral-attachments/",
    "https://cdn.discordapp.com/attachments/",
    "https://cdn.discordapp.com/ephemeral-attachments/",
];
/// `https://images-ext-1.discordapp.net/external/...`
const LINKED: (&str, &str) = ("https://images-ext-", ".discordapp.net/external/");

#[derive(PartialEq, Clone, Copy, Debug)]
enum Kind {
    Jpeg,
    /// Discord changes the format, for PNG without loss.
    Other,
}

fn kind(address: &str) -> Option<Kind> {
    let path = address.split(['?', '#']).next()?;
    let linked = || path.strip_prefix(LINKED.0)?.split_once('.').map(|(n, _)| n.len() + LINKED.0.len());
    let ours = PLACES.iter().any(|p| path.starts_with(p)) || linked().is_some_and(|at| path[at..].starts_with(LINKED.1));
    let ending = path.rsplit_once('/')?.1.rsplit_once('.')?.1.to_ascii_lowercase();
    match ending.as_str() {
        _ if !ours => None,
        "jpg" | "jpeg" => Some(Kind::Jpeg),
        "png" | "webp" => Some(Kind::Other),
        _ => None,
    }
}

fn fits(o: &Original) -> bool {
    let sides = [o.width, o.height];
    o.known == 1 && sides.iter().all(|s| (1..=MAX_SIDE).contains(s)) && u64::from(o.width) * u64::from(o.height) <= MAX_PIXELS
}

/// The parameter with its byte set to `to`.
fn with_byte(whole: usize, to: u8) -> usize {
    whole & !0xFF | usize::from(to)
}

/// In modes 0 and 1 a kept format adds nothing else to a JPEG's address, as
/// long as the mode is 0: 1 would ask for a moving picture.
const LAST_PLAIN_MODE: u8 = 1;

#[allow(clippy::too_many_arguments)]
unsafe extern "C-unwind" fn picture_address(
    out: *mut c_void,
    address: *const u8,
    len: usize,
    size: *const Original,
    space: *const Space,
    scale: f32,
    keep: usize,
    sizes: *const c_void,
    mode: usize,
    flag: usize,
) -> *mut c_void {
    let original: PictureAddress = std::mem::transmute(ORIGINAL.load(Ordering::Acquire));
    let kind = if fits(&*size) && len <= MAX_ADDRESS {
        let address = std::slice::from_raw_parts(address, len);
        // A bug of ours must not reach Discord.
        std::panic::catch_unwind(|| std::str::from_utf8(address).ok().and_then(kind)).ok().flatten()
    } else {
        None
    };
    let Some(kind) = kind else {
        return original(out, address, len, size, space, scale, keep, sizes, mode, flag);
    };
    CHANGED.fetch_add(1, Ordering::Relaxed);
    // Shown in its own size, it needs no smaller copy.
    let space = Space { width: (*size).width.into(), height: (*size).height.into(), flags: [0; 2] };
    let (keep, mode) = match kind {
        Kind::Jpeg if mode as u8 <= LAST_PLAIN_MODE => (with_byte(keep, 1), with_byte(mode, 0)),
        _ => (keep, mode),
    };
    original(out, address, len, size, &space, 1.0, keep, sizes, mode, flag)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::mem::offset_of;

    type Seen = (f64, f64, [u8; 2], f32, usize, usize);
    thread_local!(static SEEN: RefCell<Option<Seen>> = const { RefCell::new(None) });

    #[rustfmt::skip]
    unsafe extern "C-unwind" fn discord(out: *mut c_void, address: *const u8, len: usize, size: *const Original, space: *const Space, scale: f32, keep: usize, sizes: *const c_void, mode: usize, flag: usize) -> *mut c_void {
        assert!(!address.is_null() && len > 0 && !size.is_null());
        assert_eq!((out as usize, sizes as usize, flag), (1, 2, 0xAA01), "all else is passed on as it came");
        let s = &*space;
        SEEN.set(Some((s.width, s.height, s.flags, scale, keep, mode)));
        out
    }

    const JPG: &str = "https://media.discordapp.net/attachments/1/2/photo.JPG?ex=1&is=2";
    const PNG: &str = "https://images-ext-1.discordapp.net/external/abc/https/x.org/a.png";

    /// Discord wants it in 400 x 300 at scale 1.5.
    fn ask(address: &str, size: Original, mode: usize) -> Seen {
        ORIGINAL.store(discord as PictureAddress as usize, Ordering::Release);
        let space = Space { width: 400.0, height: 300.0, flags: [1, 0] };
        let out = unsafe { picture_address(1 as *mut c_void, address.as_ptr(), address.len(), &size, &space, 1.5, 0xBB00, 2 as *const c_void, mode, 0xAA01) };
        assert_eq!(out as usize, 1);
        SEEN.take().unwrap()
    }
    const fn size(width: u32, height: u32) -> Original {
        Original { known: 1, width, height }
    }
    const fn same(mode: usize) -> Seen {
        (400.0, 300.0, [1, 0], 1.5, 0xBB00, mode)
    }

    #[test]
    fn layouts_are_those_of_discord() {
        assert_eq!((offset_of!(Original, width), offset_of!(Original, height)), (4, 8));
        assert_eq!((offset_of!(Space, height), offset_of!(Space, flags)), (8, 0x10));
    }

    #[test]
    fn pictures_come_in_their_own_size() {
        let full = |keep, mode| (4000.0, 3000.0, [0, 0], 1.0, keep, mode);
        // A JPEG also stays the file it is.
        assert_eq!(ask(JPG, size(4000, 3000), 0xCC01), full(0xBB01, 0xCC00));
        assert_eq!(ask(JPG, size(4000, 3000), 0xCC00), full(0xBB01, 0xCC00));
        assert_eq!(ask(JPG, size(4000, 3000), 0xCC02), full(0xBB00, 0xCC02));
        assert_eq!(ask(PNG, size(4000, 3000), 0xCC01), full(0xBB00, 0xCC01));
    }

    #[test]
    fn everything_else_stays_as_it_is() {
        for (what, address, size) in [
            ("unknown size", JPG, Original { known: 0, width: 10, height: 10 }),
            ("no size", JPG, size(0, 10)),
            ("too many pixels", JPG, size(8000, 8000)),
            ("too long", PNG, size(9000, 100)),
            ("moving", "https://media.discordapp.net/attachments/1/2/a.gif", size(10, 10)),
            ("a profile picture", "https://cdn.discordapp.com/avatars/1/a.png", size(10, 10)),
            ("another server", "https://images-ext-1.example.org/external/a/a.png", size(10, 10)),
            ("a host that only starts alike", "https://images-ext-1.discordapp.net.example.org/external/a.png", size(10, 10)),
            ("no ending", "https://media.discordapp.net/attachments/1/2/a", size(10, 10)),
        ] {
            assert_eq!(ask(address, size, 1), same(1), "{what}");
        }
    }
}
