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

/// The controller, without the shape `$gap` if there is one, and `$more` on top.
macro_rules! controller {
    () => {
        controller!(@ "", "", "")
    };
    ($gap:literal, $more:literal) => {
        controller!(@
            concat!(r##"<mask id="gap" maskUnits="userSpaceOnUse" x="0" y="0" width="24" height="24"><path fill="#fff" d="M0 0h24v24H0Z"/><path fill="#000" d=""##, $gap, r##""/></mask>"##),
            r##" mask="url(#gap)""##,
            $more
        )
    };
    (@ $mask:expr, $masked:literal, $more:literal) => {
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24">"##,
            $mask,
            r##"<path fill="#000""##,
            $masked,
            r##" d="M3.06 20.4q-1.53 0-2.37-1.065T.06 16.74l1.26-9q.27-1.8 1.605-2.97T6.06 3.6h11.88q1.8 0 3.135 1.17t1.605 2.97l1.26 9q.21 1.53-.63 2.595T20.94 20.4q-.63 0-1.17-.225T18.78 19.5l-2.7-2.7H7.92l-2.7 2.7q-.45.45-.99.675t-1.17.225Zm14.94-7.2q.51 0 .855-.345T19.2 12q0-.51-.345-.855T18 10.8q-.51 0-.855.345T16.8 12q0 .51.345 .855T18 13.2Zm-2.4-3.6q.51 0 .855-.345T16.8 8.4q0-.51-.345-.855T15.6 7.2q-.51 0-.855.345T14.4 8.4q0 .51.345 .855T15.6 9.6ZM6.9 13.2h1.8v-2.1h2.1v-1.8h-2.1v-2.1h-1.8v2.1h-2.1v1.8h2.1v2.1Z"/>"##,
            $more,
            "</svg>"
        )
    };
}

/// Far above Discord's, which count up from 0, and not 0xFFFF, "no icon".
const NUMBER: u16 = 0xFF00;
const CLOCK: File = (
    "icons/ruscord-history.svg",
    r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 3.5V8h4.5M3.94 8A9 9 0 1 1 3.06 13M12 7v5l3.5 2"/></svg>"##,
);

/// The controller of Vencord's GameActivityToggle.
pub const CONTROLLER: File = ("icons/ruscord-controller.svg", controller!());
/// The same, crossed out.
pub const CONTROLLER_OFF: File = (
    "icons/ruscord-controller-off.svg",
    controller!("M23.27 4.73 19.27 .73 -.27 20.27 3.73 24.27Z", r##"<path fill="#000" d="M22.7 2.7a1 1 0 0 0-1.4-1.4l-20 20a1 1 0 1 0 1.4 1.4Z"/>"##),
);
/// In the older style line and controller have colours of their own, so they
/// are two drawings: this one has a gap for the line.
pub const CONTROLLER_GAP: File = ("icons/ruscord-controller-gap.svg", controller!("M23.27 4.54 19.46.73 .73 19.46 4.54 23.27 23.27 4.54Z", ""));
pub const CONTROLLER_LINE: File = (
    "icons/ruscord-controller-line.svg",
    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24"><path fill="#000" d="M23 2.27 21.73 1 1 21.73 2.27 23 23 2.27Z"/></svg>"##,
);

/// The buttons of Vencord's player, which has them from Google's older
/// Material icons.
macro_rules! button {
    ($name:literal, $path:literal) => {
        button!($name, $path, "")
    };
    ($name:literal, $path:literal, $more:literal) => {
        (
            concat!("icons/ruscord-", $name, ".svg"),
            concat!(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24"><path fill="#000" d=""##, $path, r##""/>"##, $more, "</svg>"),
        )
    };
}
pub const PLAY: File = button!("play", "M8 6.82v10.36c0 .79.87 1.27 1.54.84l8.14-5.18c.62-.39.62-1.29 0-1.69L9.54 5.98C8.87 5.55 8 6.03 8 6.82z");
pub const PAUSE: File = button!("pause", "M8 19c1.1 0 2-.9 2-2V7c0-1.1-.9-2-2-2s-2 .9-2 2v10c0 1.1.9 2 2 2zm6-12v10c0 1.1.9 2 2 2s2-.9 2-2V7c0-1.1-.9-2-2-2s-2 .9-2 2z");
pub const PREVIOUS: File = button!("previous", "M7 6c.55 0 1 .45 1 1v10c0 .55-.45 1-1 1s-1-.45-1-1V7c0-.55.45-1 1-1zm3.66 6.82l5.77 4.07c.66.47 1.58-.01 1.58-.82V7.93c0-.81-.91-1.28-1.58-.82l-5.77 4.07c-.57.4-.57 1.24 0 1.64z");
pub const NEXT: File = button!("next", "M7.58 16.89l5.77-4.07c.56-.4.56-1.24 0-1.63L7.58 7.11C6.91 6.65 6 7.12 6 7.93v8.14c0 .81.91 1.28 1.58.82zM16 7v10c0 .55.45 1 1 1s1-.45 1-1V7c0-.55-.45-1-1-1s-1 .45-1 1z");
pub const REPEAT: File = button!("repeat", "M7 7h10v1.79c0 .45.54.67.85.35l2.79-2.79c.2-.2.2-.51 0-.71l-2.79-2.79c-.31-.31-.85-.09-.85.36V5H6c-.55 0-1 .45-1 1v4c0 .55.45 1 1 1s1-.45 1-1V7zm10 10H7v-1.79c0-.45-.54-.67-.85-.35l-2.79 2.79c-.2.2-.2.51 0 .71l2.79 2.79c.31.31.85.09.85-.36V19h11c.55 0 1-.45 1-1v-4c0-.55-.45-1-1-1s-1 .45-1 1v3z");
/// The same with a 1 in its middle, for one song over and over.
pub const REPEAT_ONE: File = button!(
    "repeat-one",
    "M7 7h10v1.79c0 .45.54.67.85.35l2.79-2.79c.2-.2.2-.51 0-.71l-2.79-2.79c-.31-.31-.85-.09-.85.36V5H6c-.55 0-1 .45-1 1v4c0 .55.45 1 1 1s1-.45 1-1V7zm10 10H7v-1.79c0-.45-.54-.67-.85-.35l-2.79 2.79c-.2.2-.2.51 0 .71l2.79 2.79c.31.31.85.09.85-.36V19h11c.55 0 1-.45 1-1v-4c0-.55-.45-1-1-1s-1 .45-1 1v3z",
    r##"<path fill="#000" d="M12.9 9v6h-1.3v-4.5l-1.3.45V9.85L12.7 9Z"/>"##
);
pub const SHUFFLE: File = button!("shuffle", "M10.59 9.17L6.12 4.7c-.39-.39-1.02-.39-1.41 0-.39.39-.39 1.02 0 1.41l4.46 4.46 1.42-1.4zm4.76-4.32l1.19 1.19L4.7 17.88c-.39.39-.39 1.02 0 1.41.39.39 1.02.39 1.41 0L17.96 7.46l1.19 1.19c.31.31.85.09.85-.36V4.5c0-.28-.22-.5-.5-.5h-3.79c-.45 0-.67.54-.36.85zm-.52 8.56l-1.41 1.41 3.13 3.13-1.2 1.2c-.31.31-.09.85.36.85h3.79c.28 0 .5-.22.5-.5v-3.79c0-.45-.54-.67-.85-.35l-1.19 1.19-3.13-3.14z");

const FILES: [File; 14] = [CLOCK, MONITOR, PHONE, CONTROLLER, CONTROLLER_OFF, CONTROLLER_GAP, CONTROLLER_LINE, PLAY, PAUSE, PREVIOUS, NEXT, REPEAT, REPEAT_ONE, SHUFFLE];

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
        let named = FILES.map(|(name, svg)| ((name.as_ptr(), name.len()), svg));
        for ((name, len), svg) in [(numbered, CLOCK.1)].into_iter().chain(named) {
            let read = read(name, len);
            assert_eq!(unsafe { std::slice::from_raw_parts(read[1] as *const u8, read[2]) }, svg.as_bytes());
            assert!(svg.starts_with("<svg ") && svg.ends_with("</svg>"));
            unsafe { heap::drop_string(read.as_ptr().cast()) };
        }
        assert_eq!(heap::left(), 0);
    }
}
