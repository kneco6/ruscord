//! Draws a view again a moment later: while Discord draws, it ignores such a
//! wish. And runs something in a window as soon as Discord is done with what it
//! does now.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::time::Duration;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

use crate::host::Host;
use crate::log;

/// Discord's `app.notify`: the app and the id of the view.
pub type Notify = unsafe extern "C-unwind" fn(*mut c_void, u32, u32);

/// Long enough for Discord to finish what it is doing.
pub const SOON: Duration = Duration::from_millis(50);

/// Where the app counts its running updates.
static UPDATES: OnceLock<usize> = OnceLock::new();

struct Waiting {
    timer: usize,
    notify: Notify,
    app: *mut c_void,
    view: [u32; 2],
    updates: Option<usize>,
}

thread_local! {
    static WAITING: RefCell<Vec<Waiting>> = const { RefCell::new(Vec::new()) };
}

/// From a plugin's `start`. Without it `notify_after` cannot tell whether
/// Discord is busy.
pub fn init(host: &Host) {
    if let Ok(at) = host.constant("app.pending_updates") {
        let _ = UPDATES.set(at as usize);
    }
}

/// Whether `app` is in the middle of an update, which a timer can interrupt: see
/// `time_over`.
///
/// # Safety
///
/// Only on Discord's UI thread, with its app.
pub unsafe fn busy(app: *mut c_void) -> bool {
    updating(app, UPDATES.get().copied())
}

unsafe fn updating(app: *mut c_void, updates: Option<usize>) -> bool {
    updates.is_some_and(|at| app.byte_add(at).cast::<usize>().read() != 0)
}

/// Only on Discord's UI thread, with its app. Does nothing if Windows has no
/// timer left; then the view is drawn again whenever Discord does it.
pub fn notify_after(time: Duration, notify: Notify, app: *mut c_void, view: [u32; 2]) {
    start(time, Waiting { timer: 0, notify, app, view, updates: UPDATES.get().copied() });
}

fn start(time: Duration, mut waiting: Waiting) {
    waiting.timer = unsafe { SetTimer(std::ptr::null_mut(), 0, time.as_millis() as u32, Some(time_over)) };
    if waiting.timer != 0 {
        WAITING.with_borrow_mut(|w| w.push(waiting));
    }
}

/// Windows calls this from a message loop, so on the UI thread. Mostly it is
/// Discord's own loop, and nothing else runs. But moving a window, dragging or
/// a dialog have a loop of their own, which Discord may have started in the
/// middle of an update of the app. Then this waits on.
unsafe extern "system" fn time_over(_: HWND, _: u32, timer: usize, _: u32) {
    KillTimer(std::ptr::null_mut(), timer);
    let due = WAITING.with_borrow_mut(|w| w.iter().position(|t| t.timer == timer).map(|at| w.swap_remove(at)));
    let Some(due) = due else { return };
    if updating(due.app, due.updates) {
        start(SOON, due);
    } else {
        (due.notify)(due.app, due.view[0], due.view[1]);
    }
}

/// What `after_update` uses of Discord.
pub const NEEDS: &[&str] = &["app.defer"];

/// The window and the app.
pub type Run = Box<dyn FnOnce(*mut c_void, *mut c_void)>;
/// The app, a box and its vtable: runs that after the app's running update.
type Defer = unsafe extern "C-unwind" fn(*mut c_void, *mut c_void, *const Vtable);

/// Of a `dyn FnOnce`.
#[repr(C)]
struct Vtable {
    drop: usize,
    size: usize,
    align: usize,
    call: unsafe extern "C-unwind" fn(*mut c_void, *mut c_void),
}

/// The box is empty, so Discord has nothing to free.
static CALLS_DUE: Vtable = Vtable { drop: 0, size: 0, align: 8, call: due };

struct Discord {
    defer: Defer,
    /// Where the app has its windows.
    windows: usize,
}

static DISCORD: OnceLock<Discord> = OnceLock::new();

thread_local! {
    /// The window of each, the oldest first, as Discord runs them.
    static DUE: RefCell<VecDeque<(*mut c_void, Run)>> = const { RefCell::new(VecDeque::new()) };
}

/// From the `start` of a plugin that uses `after_update` or `titlebar::soon`.
pub fn init_after(host: &Host) -> Result<(), String> {
    // SAFETY: the type is that of the role.
    let new = unsafe { Discord { defer: host.call("app.defer")?, windows: host.constant("app.windows")? as usize } };
    let _ = DISCORD.set(new);
    Ok(())
}

/// Runs `run` once Discord has finished the update it is in, for example this
/// drawing, unless the window is closed by then. Nothing of Discord's is
/// borrowed any more then.
///
/// # Safety
///
/// Only on Discord's UI thread, with the window and the app that it has just
/// given.
pub unsafe fn after_update(window: *mut c_void, app: *mut c_void, run: Run) {
    #[cfg(test)]
    let Some(run) = testing::held(window, app, run) else { return };
    let Some(d) = DISCORD.get() else { return };
    DUE.with_borrow_mut(|all| all.push_back((window, run)));
    (d.defer)(app, std::ptr::dangling_mut::<u64>().cast(), &CALLS_DUE);
}

unsafe extern "C-unwind" fn due(_: *mut c_void, app: *mut c_void) {
    let Some((window, run)) = DUE.with_borrow_mut(VecDeque::pop_front) else { return };
    if DISCORD.get().is_some_and(|d| is_open(app.byte_add(d.windows).cast(), window)) {
        run(window, app);
    } else {
        log::append("later: not done, the window is gone");
    }
}

/// Whether the window is in the app's table: a box and a version for each. The
/// box is 0 while Discord itself uses the window.
unsafe fn is_open(table: *const (*const [*mut c_void; 2], usize), window: *mut c_void) -> bool {
    let (first, len) = table.read();
    !window.is_null() && !first.is_null() && (0..len).any(|n| (*first.add(n))[0] == window)
}

#[cfg(test)]
pub mod testing {
    use super::*;

    type Held = Vec<(*mut c_void, *mut c_void, Run)>;
    thread_local!(static HELD: RefCell<Option<Held>> = const { RefCell::new(None) });

    pub(super) fn held(window: *mut c_void, app: *mut c_void, run: Run) -> Option<Run> {
        HELD.with_borrow_mut(|held| match held {
            Some(all) => {
                all.push((window, app, run));
                None
            }
            None => Some(run),
        })
    }

    /// Runs what was asked for on this thread, and says in which window and
    /// app. From the first call on it is kept for the next one.
    pub fn run_due() -> Vec<(usize, usize)> {
        let all = HELD.replace(Some(Vec::new())).unwrap_or_default();
        let ran = |(window, app, run): (*mut c_void, *mut c_void, Run)| {
            run(window, app);
            (window as usize, app as usize)
        };
        all.into_iter().map(ran).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, MSG};

    thread_local! {
        static CALLED: Cell<Option<(usize, [u32; 2])>> = const { Cell::new(None) };
    }

    unsafe extern "C-unwind" fn notify(app: *mut c_void, index: u32, version: u32) {
        assert_eq!(CALLED.replace(Some((app as usize, [index, version]))), None, "only once");
    }

    /// One message of the loop: here only timers.
    fn next_message() {
        let mut message: MSG = unsafe { std::mem::zeroed() };
        unsafe {
            assert!(GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0);
            DispatchMessageW(&message);
        }
    }

    fn waiting() -> usize {
        WAITING.with_borrow(Vec::len)
    }

    #[test]
    fn it_calls_once_and_not_right_away() {
        start(Duration::from_millis(1), Waiting { timer: 0, notify, app: 0x55 as *mut c_void, view: [1, 2], updates: None });
        assert_eq!(CALLED.get(), None);
        next_message();
        assert_eq!((CALLED.get(), waiting()), (Some((0x55, [1, 2])), 0));
    }

    /// Discord's list of what to run later: box and vtable.
    static LATER: std::sync::Mutex<Vec<[usize; 2]>> = std::sync::Mutex::new(Vec::new());

    unsafe extern "C-unwind" fn defer(app: *mut c_void, data: *mut c_void, vtable: *const Vtable) {
        assert!(!app.is_null());
        LATER.lock().unwrap().push([data as usize, vtable as usize]);
    }

    #[test]
    fn it_runs_after_the_update_if_the_window_is_still_open() {
        thread_local!(static RAN: RefCell<Vec<(usize, usize, u8)>> = const { RefCell::new(Vec::new()) });
        DISCORD.get_or_init(|| Discord { defer, windows: 8 });
        // The first window is in use, the third one is open.
        let windows = [[0usize, 1], [0x70, 1], [0x90, 3]];
        let app = [0usize, windows.as_ptr() as usize, windows.len()];
        let ptr = app.as_ptr() as *mut c_void;
        for (window, n) in [(0x90, 1), (0x80, 2), (0, 3), (0x70, 4)] {
            unsafe { after_update(window as *mut c_void, ptr, Box::new(move |w, a| RAN.with_borrow_mut(|r| r.push((w as usize, a as usize, n))))) };
        }
        assert!(RAN.with_borrow(Vec::is_empty), "not yet");
        for [data, vtable] in std::mem::take(&mut *LATER.lock().unwrap()) {
            let vtable = unsafe { &*(vtable as *const Vtable) };
            assert_eq!((vtable.drop, vtable.size, vtable.align, std::mem::offset_of!(Vtable, call)), (0, 0, 8, 0x18));
            unsafe { (vtable.call)(data as *mut c_void, ptr) };
        }
        assert_eq!(RAN.take(), [(0x90, ptr as usize, 1), (0x70, ptr as usize, 4)]);
    }

    #[test]
    fn it_waits_while_discord_updates_its_app() {
        let app = [Cell::new(7usize), Cell::new(1)];
        let ptr = app.as_ptr() as *mut c_void;
        start(Duration::from_millis(1), Waiting { timer: 0, notify, app: ptr, view: [3, 4], updates: Some(8) });
        next_message();
        next_message();
        assert_eq!((CALLED.get(), waiting()), (None, 1), "still busy");
        app[1].set(0);
        next_message();
        assert_eq!((CALLED.get(), waiting()), (Some((ptr as usize, [3, 4])), 0));
    }
}
