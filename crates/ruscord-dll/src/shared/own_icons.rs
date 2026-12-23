//! Icons that Discord has not.
//!
//! Discord looks up the file of an icon's number and then reads that file, which
//! is in the exe. Ours are files of their own, for all that takes the path of one
//! (`files`), and the history icon also has a number, for all that takes that
//! (`history`). Everything else goes to Discord as before.
//!
//! `history` is optional: without `NEEDS` one of Discord's icons has to do.

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::host::Host;
use crate::log;

/// What is hooked, by scanner role. It also uses `modal.alloc`.
pub const NEEDS: &[&str] = &["lists.icon_path", "own_icons.load"];

/// A clock with an arrow that goes backwards, as a name for `hover_bar`.
pub const HISTORY: &str = "Ruscord.History";

/// A path, and the drawing there. Only its shape counts, the colour comes from
/// where it is drawn.
pub type File = (&'static str, &'static str);

/// A monitor that is not filled, as Discord's own is.
pub const MONITOR: File = (
    "icons/ruscord-monitor.svg",
    r##"<svg xmlns="http://www.w3.org/2000/svg" fill="none" viewBox="0 0 24 24" width="24" height="24"><path fill="#000" fill-rule="evenodd" d="M4 2.5h16a2 2 0 0 1 2 2v11a2 2 0 0 1-2 2h-7v2h4v2H7v-2h4v-2H4a2 2 0 0 1-2-2v-11a2 2 0 0 1 2-2Zm0 2v9h16v-9H4Z" clip-rule="evenodd"/></svg>"##,
);
/// A phone with a smaller screen than Discord's.
pub const PHONE: File = (
    "icons/ruscord-phone.svg",
    r##"<svg xmlns="http://www.w3.org/2000/svg" fill="none" viewBox="0 0 24 24" width="24" height="24"><path fill="#000" fill-rule="evenodd" d="M7 2h10a2 2 0 0 1 2 2v16a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2Zm.5 4v9h9V6h-9Zm4.5 11.2a1.3 1.3 0 1 0 0 2.6 1.3 1.3 0 0 0 0-2.6Z" clip-rule="evenodd"/></svg>"##,
);

/// Far above Discord's, which count up from 0, and not 0xFFFF, "no icon".
const NUMBER: u16 = 0xFF00;
const CLOCK: File = (
    "icons/ruscord-history.svg",
    r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 3.5V8h4.5M3.94 8A9 9 0 1 1 3.06 13M12 7v5l3.5 2"/></svg>"##,
);
const FILES: [File; 3] = [CLOCK, MONITOR, PHONE];

/// The file's name, in two registers. Discord's compiler does it as ours; a
/// test in PinDMs checks that.
pub type Path = unsafe fn(u16) -> (*const u8, usize);
/// Discord's `Vec` of bytes; the first word is -2 for "no such file".
type Contents = [usize; 3];
/// Out, the files, the name.
type Load = unsafe extern "C-unwind" fn(*mut Contents, *const c_void, *const u8, usize) -> *mut Contents;
type Alloc = unsafe extern "C-unwind" fn(usize, usize) -> *mut u8;

static PATH: AtomicUsize = AtomicUsize::new(0);
static LOAD: AtomicUsize = AtomicUsize::new(0);
static ALLOC: AtomicUsize = AtomicUsize::new(0);

/// Makes our files known. Only from a plugin's `start`.
pub fn files(host: &Host) -> Result<(), String> {
    static READY: Mutex<Option<Result<(), String>>> = Mutex::new(None);
    READY.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_with(|| hook_files(host)).clone()
}

/// The number of the history icon. Only from a plugin's `start`.
pub fn history(host: &Host) -> Option<u16> {
    static READY: Mutex<Option<bool>> = Mutex::new(None);
    let mut ready = READY.lock().unwrap_or_else(PoisonError::into_inner);
    let ready = *ready.get_or_insert_with(|| {
        let done = files(host).and_then(|()| hook_numbers(host));
        done.map_err(|e| log::append(&format!("own icons: {e}"))).is_ok()
    });
    ready.then_some(NUMBER)
}

fn hook_files(host: &Host) -> Result<(), String> {
    ALLOC.store(host.get("modal.alloc")?.0, Ordering::Release);
    // SAFETY: the type is that of the role, and plugins start before Discord's
    // own code. The hook stays in.
    unsafe { host.hook("own_icons.load", load as Load as usize, &LOAD) }.map(drop)
}

/// Only after `hook_files`: a number without its file would be no icon.
fn hook_numbers(host: &Host) -> Result<(), String> {
    // SAFETY: as in `hook_files`.
    unsafe { host.hook("lists.icon_path", path as Path as usize, &PATH) }.map(drop)
}

/// Discord's function that names an icon's file, hooked or not yet.
pub fn discords_path(host: &Host) -> Result<Path, String> {
    match PATH.load(Ordering::Acquire) {
        // SAFETY: the type is that of the role.
        0 => unsafe { host.call("lists.icon_path") },
        original => Ok(unsafe { std::mem::transmute::<usize, Path>(original) }),
    }
}

unsafe fn path(icon: u16) -> (*const u8, usize) {
    if icon == NUMBER {
        return (CLOCK.0.as_ptr(), CLOCK.0.len());
    }
    let original: Path = std::mem::transmute(PATH.load(Ordering::Acquire));
    original(icon)
}

/// May run on any thread.
unsafe extern "C-unwind" fn load(out: *mut Contents, files: *const c_void, name: *const u8, len: usize) -> *mut Contents {
    let ours = FILES.iter().find(|f| f.0.len() == len && !name.is_null() && std::slice::from_raw_parts(name, len) == f.0.as_bytes());
    if let Some((_, svg)) = ours {
        // Discord frees it.
        let alloc: Alloc = std::mem::transmute(ALLOC.load(Ordering::Acquire));
        let copy = alloc(svg.len(), 1);
        if !copy.is_null() {
            copy.copy_from_nonoverlapping(svg.as_ptr(), svg.len());
            out.write([svg.len(), copy as usize, svg.len()]);
            return out;
        }
    }
    let original: Load = std::mem::transmute(LOAD.load(Ordering::Acquire));
    original(out, files, name, len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use crate::shared::heap;

    unsafe extern "C-unwind" fn alloc(size: usize, align: usize) -> *mut u8 {
        heap::alloc(size, align)
    }

    #[test]
    fn only_our_icon_is_ours() {
        // mov rax,alloc; jmp rax
        let to_alloc = [&[0x48, 0xB8][..], &(alloc as Alloc as usize).to_le_bytes(), &[0xFF, 0xE0]].concat();
        let roles: [(&str, &[u8]); 3] = [
            // movzx eax,cx; lea rdx,[rax+2]; inc rax
            ("lists.icon_path", &[0x0F, 0xB7, 0xC1, 0x48, 0x8D, 0x50, 2, 0x48, 0xFF, 0xC0]),
            // mov qword [rcx],-2; mov rax,rcx
            ("own_icons.load", &[0x48, 0xC7, 0x01, 0xFE, 0xFF, 0xFF, 0xFF, 0x48, 0x89, 0xC8]),
            ("modal.alloc", &to_alloc),
        ];
        for gone in 0..roles.len() {
            let rest: Vec<_> = roles.iter().enumerate().filter(|(n, _)| *n != gone).map(|(_, r)| *r).collect();
            let (report, base) = image(&rest);
            let whole = || unsafe { *(base as *const [u8; 96]) };
            let before = whole();
            let host = Host { report: &report, base };
            if gone == 0 {
                assert!(hook_numbers(&host).unwrap_err().contains(roles[gone].0));
            } else {
                assert!(hook_files(&host).unwrap_err().contains(roles[gone].0));
            }
            assert_eq!(whole(), before);
        }

        let (report, base) = image(&roles);
        let host = Host { report: &report, base };
        assert_eq!(discords_path(&host).unwrap() as usize, base, "not hooked yet");
        hook_files(&host).unwrap();
        hook_numbers(&host).unwrap();
        let (path, load): (Path, Load) = unsafe { (std::mem::transmute(base), std::mem::transmute(base + 32)) };
        let of = |path: Path, icon| unsafe { path(icon) };
        assert_eq!(of(path, 136), (137 as *const u8, 138));
        assert_eq!(of(path, 0xFFFF), (0x1_0000 as *const u8, 0x1_0001));
        assert_eq!(of(discords_path(&host).unwrap(), NUMBER), (0xFF01 as *const u8, 0xFF02), "Discord's own, although hooked");

        let read = |name: *const u8, len| {
            let mut out: Contents = [9; 3];
            assert!(std::ptr::eq(unsafe { load(&mut out, std::ptr::null(), name, len) }, &out));
            out
        };
        for other in ["icons/Clock.svg", "icons/ruscord-monitor.sv", "icons/ruscord-history.svgs", ""] {
            assert_eq!(read(other.as_ptr(), other.len()), [-2isize as usize, 9, 9], "{other}");
        }
        let numbered = of(path, NUMBER);
        let named = [CLOCK, MONITOR, PHONE].map(|(name, svg)| ((name.as_ptr(), name.len()), svg));
        for ((name, len), svg) in [(numbered, CLOCK.1)].into_iter().chain(named) {
            let read = read(name, len);
            assert_eq!(unsafe { std::slice::from_raw_parts(read[1] as *const u8, read[2]) }, svg.as_bytes());
            assert!(svg.starts_with("<svg ") && svg.ends_with("</svg>"));
            unsafe { heap::drop_string(read.as_ptr().cast()) };
        }
        assert_eq!(heap::left(), 0);
    }
}
