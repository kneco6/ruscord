//! Keyboard shortcuts. A plugin asks for one in its `start`:
//!
//! ```ignore
//! needs: keys::NEEDS,
//! keys::on(host, Shortcut { key: "up", ctrl: true, alt: false, shift: false }, |press| { ..; true })?;
//! ```
//!
//! The function runs on Discord's UI thread when the shortcut is pressed in
//! one of its windows, wherever the focus is. If it returns true, Discord does
//! not see the key. Pointers in the press are only good until it returns.
//! Discord's own functions of this kind come first, for example the one that
//! records a new shortcut in the settings. Other keys are never kept or logged.

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::host::Host;
use crate::log;
use crate::mem::read_live;
use crate::shared::chat::place;

pub const NEEDS: &[&str] = &["messages.keys"];

/// A key and exactly the modifiers that must be down with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shortcut {
    /// As Discord calls it: "up", "enter", "f5", "a".
    pub key: &'static str,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Press {
    pub window: *mut c_void,
    pub app: *mut c_void,
}

pub type Act = fn(&Press) -> bool;

/// What Discord shows its interceptors.
#[repr(C)]
struct Shown {
    key: Text,
    typed: [usize; 3],
    /// Ctrl, Alt, Shift, the Windows key and Fn.
    modifiers: [u8; 5],
    contexts: [usize; 3],
    action: [usize; 2],
    flags: [u8; 2],
    window: *mut c_void,
    app: *mut c_void,
}

const _: () = assert!(std::mem::offset_of!(Shown, modifiers) == 0x30 && std::mem::offset_of!(Shown, flags) == 0x60 && size_of::<Shown>() == 0x78);

/// Discord's `String`.
#[repr(C)]
struct Text {
    cap: usize,
    ptr: *const u8,
    len: usize,
}

type Show = unsafe extern "C-unwind" fn(*const *const c_void, *const Shown) -> usize;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
/// In the app: the list of interceptors, and whether the key goes on. Set
/// before the hook goes in.
static LIST: AtomicUsize = AtomicUsize::new(0);
static GOES_ON: AtomicUsize = AtomicUsize::new(0);
static WANTED: Mutex<Vec<(Shortcut, Act)>> = Mutex::new(Vec::new());

fn wanted() -> MutexGuard<'static, Vec<(Shortcut, Act)>> {
    WANTED.lock().unwrap_or_else(PoisonError::into_inner)
}

static HOOKED: Mutex<bool> = Mutex::new(false);

/// Runs `act` for each press of `shortcut`. If several want the same one, the
/// first that returns true gets it. Only from a plugin's `start`.
pub fn on(host: &Host, shortcut: Shortcut, act: Act) -> Result<(), String> {
    let (list, goes_on) = (place(host, "messages.key_list")?, place(host, "messages.key_goes_on")?);
    let mut hooked = HOOKED.lock().unwrap_or_else(PoisonError::into_inner);
    if !*hooked {
        LIST.store(list, Ordering::Release);
        GOES_ON.store(goes_on, Ordering::Release);
        // SAFETY: plugins start before Discord's own code. The hook stays in.
        let _ = unsafe { host.hook("messages.keys", show as Show as usize, &ORIGINAL) }?;
        *hooked = true;
    }
    wanted().push((shortcut, act));
    Ok(())
}

/// Discord shows a key to the functions in `list`, and frees what it showed.
unsafe extern "C-unwind" fn show(list: *const *const c_void, shown: *const Shown) -> usize {
    let press = Press { window: (*shown).window, app: (*shown).app };
    // A second list only watches keys after they were used.
    let intercepts = press.app.cast::<u8>().add(LIST.load(Ordering::Acquire)).cast::<*const c_void>().read() == *list;
    let acts = if intercepts { asked_for(&*shown) } else { Vec::new() };
    let original: Show = std::mem::transmute(ORIGINAL.load(Ordering::Acquire));
    let done = original(list, shown);
    if acts.is_empty() {
        return done;
    }
    let goes_on = press.app.cast::<u8>().add(GOES_ON.load(Ordering::Acquire));
    let took = |act: &Act| {
        catch_unwind(AssertUnwindSafe(|| act(&press))).unwrap_or_else(|_| {
            log::append("keys: a shortcut panicked");
            false
        })
    };
    if goes_on.read() == 1 && acts.iter().any(took) {
        goes_on.write(0);
    }
    done
}

/// The functions that want this key.
fn asked_for(shown: &Shown) -> Vec<Act> {
    let [ctrl, alt, shift, windows, _] = shown.modifiers.map(|m| m != 0);
    let wanted = wanted();
    let same = wanted.iter().filter(|(s, _)| !windows && (s.ctrl, s.alt, s.shift) == (ctrl, alt, shift) && s.key.len() == shown.key.len);
    same.filter(|(s, _)| read_live(shown.key.ptr as usize, s.key.len()).as_deref() == Some(s.key.as_bytes())).map(|w| w.1).collect()
}

/// For the tests of plugins.
#[cfg(test)]
pub mod testing {
    use super::*;

    pub static ONE: Mutex<()> = Mutex::new(());

    /// For a test that starts something with keys: nothing is hooked yet, and
    /// no other test uses them at the same time.
    pub fn no_keys() -> MutexGuard<'static, ()> {
        let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        *HOOKED.lock().unwrap_or_else(PoisonError::into_inner) = false;
        wanted().clear();
        one
    }

    pub fn shortcuts() -> Vec<Shortcut> {
        wanted().iter().map(|w| w.0).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::testing::no_keys;
    use super::*;
    use crate::host::testing::image;
    use std::cell::{Cell, RefCell};

    const LIST_AT: usize = 0x20;
    const GOES_ON_AT: usize = 0x28;
    const UP: Shortcut = Shortcut { key: "up", ctrl: true, alt: false, shift: false };

    thread_local! {
        static DID: RefCell<Vec<&'static str>> = const { RefCell::new(vec![]) };
        /// Discord's own interceptor stops the key.
        static STOPS: Cell<bool> = const { Cell::new(false) };
        static HANDLES: Cell<bool> = const { Cell::new(true) };
    }

    fn did(what: &'static str) {
        DID.with_borrow_mut(|d| d.push(what));
    }

    unsafe extern "C-unwind" fn original(_: *const *const c_void, shown: *const Shown) -> usize {
        did("discord");
        if STOPS.get() {
            *(*shown).app.cast::<u8>().add(GOES_ON_AT) = 0;
        }
        7
    }

    fn act(press: &Press) -> bool {
        assert!(wanted_is_free(), "no lock while a plugin runs");
        assert_eq!(press.window as usize, 0x6000);
        did("plugin");
        HANDLES.get()
    }

    fn wanted_is_free() -> bool {
        WANTED.try_lock().is_ok()
    }

    fn set_up(wants: &[(Shortcut, Act)]) -> MutexGuard<'static, ()> {
        let one = no_keys();
        ORIGINAL.store(original as Show as usize, Ordering::Release);
        LIST.store(LIST_AT, Ordering::Release);
        GOES_ON.store(GOES_ON_AT, Ordering::Release);
        *wanted() = wants.to_vec();
        STOPS.set(false);
        HANDLES.set(true);
        one
    }

    /// Shows a key. Says who saw it, and whether it goes on.
    fn press(key: &str, modifiers: [u8; 5], to_interceptors: bool) -> (Vec<&'static str>, bool) {
        let mut app = [0usize; 8];
        app[LIST_AT / 8] = 0xA000;
        app[GOES_ON_AT / 8] = 1;
        let shown = Shown {
            key: Text { cap: key.len(), ptr: key.as_ptr(), len: key.len() },
            typed: [0; 3],
            modifiers,
            contexts: [0; 3],
            action: [0; 2],
            flags: [0; 2],
            window: 0x6000 as _,
            app: app.as_mut_ptr().cast(),
        };
        let list = if to_interceptors { 0xA000 } else { 0xB000 } as *const c_void;
        assert_eq!(unsafe { show(&list, &shown) }, 7);
        (DID.take(), app[GOES_ON_AT / 8] == 1)
    }

    const CTRL: [u8; 5] = [1, 0, 0, 0, 0];

    #[test]
    fn a_shortcut_runs_after_discords_own_and_stops_the_key() {
        let _one = set_up(&[(UP, act)]);
        assert_eq!(press("up", CTRL, true), (vec!["discord", "plugin"], false));
        HANDLES.set(false);
        assert_eq!(press("up", CTRL, true), (vec!["discord", "plugin"], true), "the plugin did not want it");
    }

    #[test]
    fn discord_can_keep_a_key_for_itself() {
        let _one = set_up(&[(UP, act)]);
        STOPS.set(true);
        assert_eq!(press("up", CTRL, true), (vec!["discord"], false));
    }

    #[test]
    fn other_keys_and_modifiers_go_on() {
        let _one = set_up(&[(UP, act)]);
        for (key, modifiers) in [("down", CTRL), ("u", CTRL), ("", CTRL), ("up", [0; 5]), ("up", [1, 1, 0, 0, 0]), ("up", [1, 0, 1, 0, 0]), ("up", [1, 0, 0, 1, 0])] {
            assert_eq!(press(key, modifiers, true), (vec!["discord"], true), "{key} {modifiers:?}");
        }
        assert_eq!(press("up", CTRL, false), (vec!["discord"], true), "that list only watches");
    }

    #[test]
    fn the_first_that_wants_a_key_gets_it() {
        let second: Act = |_| {
            did("second");
            true
        };
        let _one = set_up(&[(UP, act), (UP, second)]);
        assert_eq!(press("up", CTRL, true).0, ["discord", "plugin"]);
        HANDLES.set(false);
        assert_eq!(press("up", CTRL, true), (vec!["discord", "plugin", "second"], false));
    }

    #[test]
    fn a_panic_leaves_the_key_alone() {
        let _one = set_up(&[(UP, |_| panic!("on purpose"))]);
        assert_eq!(press("up", CTRL, true), (vec!["discord"], true));
    }

    #[test]
    fn on_hooks_once() {
        let _one = set_up(&[]);
        ORIGINAL.store(0, Ordering::Release);
        let (mut report, base) = image(&[("messages.keys", &[])]);
        let hooked = || unsafe { *(base as *const u8) } == 0xFF;
        assert!(on(&Host { report: &report, base }, UP, act).unwrap_err().contains("messages.key_list"));
        assert!(!hooked() && wanted().is_empty());
        report.constants.extend([("messages.key_list", LIST_AT as u32), ("messages.key_goes_on", GOES_ON_AT as u32)].map(|(n, v)| (n.to_string(), v)));
        let host = Host { report: &report, base };
        on(&host, UP, act).unwrap();
        assert!(hooked());
        on(&host, Shortcut { key: "down", ..UP }, act).unwrap();
        assert_eq!((LIST.load(Ordering::Acquire), GOES_ON.load(Ordering::Acquire)), (LIST_AT, GOES_ON_AT));
        assert_eq!(wanted().iter().map(|w| w.0.key).collect::<Vec<_>>(), ["up", "down"]);
    }
}
