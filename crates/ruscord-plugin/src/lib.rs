//! For writing custom plugins for Ruscord. `docs/custom-plugins.md` tells how to
//! build and install one.
//!
//! ```
//! use ruscord_plugin::Host;
//!
//! ruscord_plugin::export!(start);
//!
//! fn start(host: &Host) -> Result<(), String> {
//!     host.log("hello");
//!     Ok(())
//! }
//! ```

pub mod abi;

use std::any::Any;
use std::marker::PhantomData;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

use abi::{RuscordHost, INTERFACE, PANICKED, WRONG_HOST};

/// Exports the function that Ruscord calls. `start` is a
/// `fn(&Host) -> Result<(), String>`; it runs once, on Discord's main thread,
/// before any of Discord's own code. An error or a panic is written to the log,
/// and the hooks are taken out again.
#[macro_export]
macro_rules! export {
    ($start:path) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn ruscord_plugin_start(host: *const $crate::abi::RuscordHost) -> i32 {
            // SAFETY: Ruscord gives its table.
            unsafe { $crate::run(host, $start) }
        }
    };
}

/// Ruscord, while the plugin starts. It cannot be kept for later or given to
/// another thread, because its functions only work now. [`log`] works always.
pub struct Host<'a> {
    table: &'a RuscordHost,
    /// Not for other threads.
    here: PhantomData<*const ()>,
}

/// Ruscord's table, for [`log`]. It stays until Discord ends.
static TABLE: AtomicPtr<RuscordHost> = AtomicPtr::new(std::ptr::null_mut());

/// Writes a line to Ruscord's log, with the plugin's id before it. From any
/// thread. Before the start it does nothing.
pub fn log(text: &str) {
    // SAFETY: only `run` sets it, and Ruscord keeps the table.
    if let Some(table) = unsafe { TABLE.load(Ordering::Acquire).as_ref() } {
        unsafe { (table.log)(table, text.as_ptr(), text.len()) };
    }
}

impl Host<'_> {
    /// Address of the Discord function with this role, if it is the one that the
    /// scan saw.
    pub fn address(&self, role: &str) -> Result<usize, String> {
        match unsafe { (self.table.find)(self.table, role.as_ptr(), role.len()) } {
            0 => Err(self.error()),
            address => Ok(address),
        }
    }

    /// The Discord function with this role, to call it.
    ///
    /// # Safety
    ///
    /// `F` must be the function pointer type of `role`.
    pub unsafe fn function<F: Copy>(&self, role: &str) -> Result<F, String> {
        const { assert!(size_of::<F>() == size_of::<usize>()) };
        self.address(role).map(|a| unsafe { std::mem::transmute_copy(&a) })
    }

    /// A number that the scan found, such as the place of a field.
    pub fn constant(&self, name: &str) -> Result<u32, String> {
        let mut out = 0;
        match unsafe { (self.table.constant)(self.table, name.as_ptr(), name.len(), &mut out) } {
            0 => Ok(out),
            _ => Err(self.error()),
        }
    }

    /// Makes the Discord function with this role jump to `detour`, which finds
    /// the original in `original`.
    ///
    /// # Safety
    ///
    /// `F` must be the function pointer type of `role`, best as an
    /// `extern "C-unwind"`. No panic of the plugin may leave `detour`: see
    /// [`safely`]. Use an `Original` of its own for each hook.
    pub unsafe fn hook<F: Copy>(&self, role: &str, detour: F, original: &'static Original<F>) -> Result<(), String> {
        const { assert!(size_of::<F>() == size_of::<usize>()) };
        let detour = unsafe { std::mem::transmute_copy(&detour) };
        match unsafe { (self.table.hook)(self.table, role.as_ptr(), role.len(), detour, &original.address) } {
            0 => Ok(()),
            _ => Err(self.error()),
        }
    }

    pub fn log(&self, text: &str) {
        unsafe { (self.table.log)(self.table, text.as_ptr(), text.len()) };
    }

    fn error(&self) -> String {
        let mut text = vec![0; 1000];
        let len = unsafe { (self.table.last_error)(self.table, text.as_mut_ptr(), text.len()) };
        text.truncate(len);
        String::from_utf8_lossy(&text).into_owned()
    }
}

/// Leads to the original of a hooked function. A `static`, one for each hook.
pub struct Original<F> {
    address: AtomicUsize,
    kind: PhantomData<F>,
}

impl<F: Copy> Original<F> {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Original<F> {
        Original { address: AtomicUsize::new(0), kind: PhantomData }
    }

    /// `None` until the hook is in. In the detour it is always there.
    pub fn get(&self) -> Option<F> {
        const { assert!(size_of::<F>() == size_of::<usize>()) };
        match self.address.load(Ordering::Acquire) {
            0 => None,
            // SAFETY: only `Host::hook` sets it, for a function of this type.
            address => Some(unsafe { std::mem::transmute_copy(&address) }),
        }
    }
}

/// Runs the plugin's own code in a detour. A panic is written to the log and
/// gives `None`; if it left the detour, Discord would end. Don't call the
/// original in here, or its panics are caught too.
pub fn safely<R>(what: &str, f: impl FnOnce() -> R) -> Option<R> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|why| log(&format!("{what} panicked: {}", said(&*why)))).ok()
}

/// What a panic said.
fn said(why: &(dyn Any + Send)) -> &str {
    why.downcast_ref::<String>().map(String::as_str).or(why.downcast_ref::<&str>().copied()).unwrap_or("no text")
}

/// For [`export!`].
///
/// # Safety
///
/// `host` must be the table that Ruscord gave.
#[doc(hidden)]
pub unsafe fn run(host: *const RuscordHost, start: fn(&Host) -> Result<(), String>) -> i32 {
    // The two numbers come first in every version. Nothing else is read before
    // they are right.
    let head = host.cast::<[u32; 2]>();
    if head.is_null() {
        return WRONG_HOST;
    }
    let [size, interface] = unsafe { *head };
    if interface != INTERFACE || (size as usize) < size_of::<RuscordHost>() {
        return WRONG_HOST;
    }
    TABLE.store(host.cast_mut(), Ordering::Release);
    let host = Host { table: unsafe { &*host }, here: PhantomData };
    match catch_unwind(AssertUnwindSafe(|| start(&host))) {
        Ok(Ok(())) => 0,
        Ok(Err(why)) => {
            host.log(&why);
            1
        }
        Err(why) => {
            host.log(&format!("panicked: {}", said(&*why)));
            PANICKED
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::ffi::c_void;

    thread_local!(static SAID: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) });

    unsafe fn text(at: *const u8, len: usize) -> String {
        unsafe { String::from_utf8(std::slice::from_raw_parts(at, len).to_vec()).unwrap() }
    }
    unsafe extern "C" fn find(_: *const RuscordHost, role: *const u8, len: usize) -> usize {
        if unsafe { text(role, len) } == "there" { 0x1234 } else { 0 }
    }
    unsafe extern "C" fn constant(_: *const RuscordHost, name: *const u8, len: usize, out: *mut u32) -> i32 {
        if unsafe { text(name, len) } != "there" {
            return 1;
        }
        unsafe { *out = 7 };
        0
    }
    unsafe extern "C" fn hook(_: *const RuscordHost, _: *const u8, _: usize, detour: *const c_void, original: *const AtomicUsize) -> i32 {
        // The original of this one is the detour itself.
        unsafe { &*original }.store(detour as usize, Ordering::Release);
        0
    }
    unsafe extern "C" fn write(_: *const RuscordHost, at: *const u8, len: usize) {
        SAID.with_borrow_mut(|s| s.push(unsafe { text(at, len) }));
    }
    unsafe extern "C" fn last_error(_: *const RuscordHost, buffer: *mut u8, room: usize) -> usize {
        const WHY: &[u8] = b"it is gone";
        unsafe { std::ptr::copy_nonoverlapping(WHY.as_ptr(), buffer, WHY.len().min(room)) };
        WHY.len()
    }

    const FAKE: RuscordHost = RuscordHost { size: size_of::<RuscordHost>() as u32, interface: INTERFACE, find, constant, hook, log: write, last_error };

    fn started(table: RuscordHost, start: fn(&Host) -> Result<(), String>) -> (i32, Vec<String>) {
        // As in Ruscord, it stays.
        let code = unsafe { run(Box::leak(Box::new(table)), start) };
        (code, SAID.take())
    }

    #[test]
    fn the_table_never_changes_for_one_number() {
        use std::mem::offset_of;
        assert_eq!((INTERFACE, size_of::<RuscordHost>()), (1, 48));
        let first = [offset_of!(RuscordHost, size), offset_of!(RuscordHost, interface), offset_of!(RuscordHost, find), offset_of!(RuscordHost, constant)];
        assert_eq!(first, [0, 4, 8, 16]);
        assert_eq!([offset_of!(RuscordHost, hook), offset_of!(RuscordHost, log), offset_of!(RuscordHost, last_error)], [24, 32, 40]);
    }

    #[test]
    fn a_start_uses_the_table() {
        fn twice(n: u32) -> u32 {
            n * 2
        }
        static ORIGINAL: Original<fn(u32) -> u32> = Original::new();
        let (code, said) = started(FAKE, |host| {
            assert_eq!(host.address("there"), Ok(0x1234));
            assert_eq!(host.address("other"), Err("it is gone".into()));
            assert_eq!((host.constant("there"), host.constant("other")), (Ok(7), Err("it is gone".into())));
            assert!(ORIGINAL.get().is_none());
            unsafe { host.hook("there", twice as fn(u32) -> u32, &ORIGINAL) }?;
            assert_eq!(ORIGINAL.get().unwrap()(4), 8);
            host.log("one");
            log("two");
            Ok(())
        });
        assert_eq!((code, said), (0, vec!["one".into(), "two".into()]));
    }

    #[test]
    fn errors_and_panics_are_logged_and_stay_inside() {
        assert_eq!(started(FAKE, |_| Err("no luck".into())), (1, vec!["no luck".into()]));
        assert_eq!(started(FAKE, |_| panic!("on purpose")), (PANICKED, vec!["panicked: on purpose".into()]));
        let (code, said) = started(FAKE, |_| {
            assert_eq!(safely("the click", || 5), Some(5));
            assert_eq!(safely("the click", || panic!("number {}", 3)), None::<()>);
            Ok(())
        });
        assert_eq!((code, said), (0, vec!["the click panicked: number 3".into()]));
    }

    #[test]
    fn another_table_is_not_used() {
        let never: fn(&Host) -> Result<(), String> = |_| unreachable!();
        assert_eq!(unsafe { run(std::ptr::null(), never) }, WRONG_HOST);
        assert_eq!(started(RuscordHost { interface: 2, ..FAKE }, never), (WRONG_HOST, vec![]));
        assert_eq!(started(RuscordHost { size: 40, ..FAKE }, never), (WRONG_HOST, vec![]));
        assert_eq!(started(RuscordHost { size: 400, ..FAKE }, |_| Ok(())).0, 0, "a longer one is newer");
    }
}
