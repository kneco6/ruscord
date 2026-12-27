//! The parts of the panel at the bottom left that stand above the name and the
//! buttons, such as a call. Discord makes them all with one function, which
//! belongs to this piece: one plugin leaves parts out, and another adds one.

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use crate::host::Host;

/// What `init` hooks.
pub const NEEDS: &[&str] = &["panel.part"];

/// There is none if the first word says so.
#[repr(C)]
pub struct Part(pub [usize; 0x168 / 8]);
pub const NO_PART: usize = usize::MAX;

/// Out, its name and how long that is, the element, which it takes over.
type Make = unsafe extern "C-unwind" fn(*mut Part, *const u8, usize, *mut c_void) -> *mut Part;
/// Changes a part that Discord, or a plugin, has just made. With its name.
pub type Change = unsafe fn(*mut Part, &[u8]);

static MAKE: AtomicUsize = AtomicUsize::new(0);
static CHANGE: OnceLock<Change> = OnceLock::new();

/// Only from a plugin's `start`; any number of plugins may call it.
pub fn init(host: &Host) -> Result<(), String> {
    static DONE: Mutex<Option<Result<(), String>>> = Mutex::new(None);
    let mut done = DONE.lock().unwrap_or_else(PoisonError::into_inner);
    // SAFETY: the type is that of the role, and plugins start before Discord's
    // own code. The hook stays in.
    done.get_or_insert_with(|| unsafe { host.hook("panel.part", make as Make as usize, &MAKE) }.map(drop)).clone()
}

/// For one plugin.
pub fn change(change: Change) {
    let _ = CHANGE.set(change);
}

/// A part with this name. It takes over the element, gpui's `AnyElement`.
///
/// # Safety
///
/// After `init`, only while Discord draws the panel, with an element that
/// nobody else has.
pub unsafe extern "C-unwind" fn make(out: *mut Part, name: *const u8, len: usize, element: *mut c_void) -> *mut Part {
    let original: Make = std::mem::transmute(MAKE.load(Ordering::Acquire));
    let made = original(out, name, len, element);
    if let Some(change) = CHANGE.get().filter(|_| !name.is_null() && (*out).0[0] != NO_PART) {
        change(out, std::slice::from_raw_parts(name, len));
    }
    made
}

#[cfg(test)]
pub(crate) fn set(make: unsafe extern "C-unwind" fn(*mut Part, *const u8, usize, *mut c_void) -> *mut Part) {
    MAKE.store(make as Make as usize, Ordering::Release);
}
