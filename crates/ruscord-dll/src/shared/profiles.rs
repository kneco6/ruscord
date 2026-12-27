//! Opens somebody's full profile, the way "Profile" in their menu does. A click
//! in one of our dialogs comes without a window, so what opened the dialog says
//! where from, and the profile opens when Discord is done with the click.

use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::OnceLock;

use super::later;
use super::menus::{self, Strong, Weak};
use crate::host::Host;
use crate::log;

/// Where a profile is to open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct From {
    pub window: *mut c_void,
    /// Not counted: the counts it points to are the app's.
    pub workspace: Weak,
}

/// Whose it is, and in which server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Whose {
    pub user: u64,
    pub server: Option<u64>,
}

/// What the menu's row asks for.
#[repr(C)]
struct Request {
    kind: u64,
    server: [u64; 2],
    channel: [u64; 2],
    /// Where it was opened from, for Discord's own statistics.
    places: *const &'static str,
    places_len: usize,
    user: u64,
    flag: u64,
    /// Used by other kinds only.
    unused: [u64; 4],
}

const OF_PROFILE: u64 = 2;
/// Discord's own word for a menu.
static PLACES: [&str; 1] = ["context menu"];

impl Request {
    fn new(whose: Whose) -> Request {
        Request {
            kind: OF_PROFILE,
            server: [whose.server.is_some().into(), whose.server.unwrap_or(0)],
            channel: [0; 2],
            places: PLACES.as_ptr(),
            places_len: PLACES.len(),
            user: whose.user,
            flag: 0,
            unused: [0; 4],
        }
    }
}

struct Discord {
    /// The workspace, the request (moved), the window, where the app is.
    open: unsafe extern "C-unwind" fn(*const Weak, *mut Request, *mut c_void, *const *mut c_void),
    upgrade: unsafe extern "C-unwind" fn(*mut Strong, *const Weak) -> *mut Strong,
    drop: unsafe extern "C-unwind" fn(*mut Strong),
}

static DISCORD: OnceLock<Discord> = OnceLock::new();

/// From the `start` of a plugin. Without it nothing opens.
pub fn init(host: &Host) -> Result<(), String> {
    later::init_after(host)?;
    // SAFETY: the types are those of the roles.
    let new = unsafe {
        Discord { open: host.call("media.open_profile")?, upgrade: host.call("lists.entity_upgrade")?, drop: host.call("lists.entity_drop")? }
    };
    let _ = DISCORD.set(new);
    Ok(())
}

pub fn known() -> bool {
    #[cfg(test)]
    if testing::READY.get() {
        return true;
    }
    DISCORD.get().is_some()
}

/// Opens it as soon as Discord is done with what it does now. If the window or
/// its workspace is gone by then, only the log says so.
///
/// # Safety
///
/// Only on Discord's UI thread, with its app; `from` must come from this app.
pub unsafe fn open_soon(app: *mut c_void, from: From, whose: Whose) {
    #[cfg(test)]
    testing::ASKED.set(Some((app as usize, from, whose)));
    later::after_update(from.window, app, Box::new(move |window, app| if let Some(d) = DISCORD.get() { d.open(window, app, from.workspace, whose) }));
}

/// Opens it at once, as Discord's own entry in the menu does.
///
/// # Safety
///
/// Only in a click on a menu's entry, with what that got.
pub unsafe fn open_from_menu(click: &menus::Click, workspace: Weak, whose: Whose) {
    #[cfg(test)]
    testing::ASKED.set(Some((click.app as usize, From { window: click.window, workspace }, whose)));
    if let Some(d) = DISCORD.get() {
        d.open(click.window, click.app, workspace, whose);
    }
}

impl Discord {
    unsafe fn open(&self, window: *mut c_void, app: *mut c_void, workspace: Weak, whose: Whose) {
        let mut strong = MaybeUninit::<Strong>::uninit();
        (self.upgrade)(strong.as_mut_ptr(), &workspace);
        // Only the id is written if there is none.
        if strong.as_ptr().cast::<u32>().read() == 0 {
            log::append("profiles: none opened, the workspace is gone");
            return;
        }
        (self.drop)(strong.as_mut_ptr());
        // Discord checks itself that this is a workspace.
        (self.open)(&workspace, &mut Request::new(whose), window, &app);
        log::append("profiles: one was asked for");
    }
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        /// The app, and what was asked for.
        pub static ASKED: Cell<Option<(usize, From, Whose)>> = const { Cell::new(None) };
        pub(super) static READY: Cell<bool> = const { Cell::new(false) };
    }

    /// As if `init` had found everything, on this thread.
    pub fn ready() {
        READY.set(true);
    }

    pub const FROM: From = From { window: 0x70 as _, workspace: Weak { entity: [5, 6], counts: 0x77 as _, type_id: [8, 9] } };
}

#[cfg(test)]
mod tests {
    use super::testing::FROM;
    use super::*;
    use std::cell::RefCell;
    use std::mem::{offset_of, size_of};

    thread_local!(static STEPS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) });
    fn step(what: String) {
        STEPS.with_borrow_mut(|s| s.push(what));
    }

    unsafe extern "C-unwind" fn upgrade(out: *mut Strong, weak: *const Weak) -> *mut Strong {
        // Another workspace is gone.
        if *weak == FROM.workspace {
            out.cast::<Weak>().write(*weak);
        } else {
            out.cast::<u32>().write(0);
        }
        step("upgrade".into());
        out
    }
    unsafe extern "C-unwind" fn drop(strong: *mut Strong) {
        assert_eq!(strong.cast::<Weak>().read(), FROM.workspace);
        step("drop".into());
    }
    unsafe extern "C-unwind" fn open(workspace: *const Weak, request: *mut Request, window: *mut c_void, app: *const *mut c_void) {
        let r = &*request;
        assert_eq!((*workspace, window as usize, *app as usize), (FROM.workspace, 0x70, 0x90));
        assert_eq!((r.kind, r.channel, r.flag), (2, [0; 2], 0));
        assert_eq!(std::slice::from_raw_parts(r.places, r.places_len), ["context menu"]);
        step(format!("open {} {:?}", r.user, r.server));
    }

    #[test]
    fn a_request_has_discords_layout() {
        assert_eq!(size_of::<Request>(), 0x68);
        let at = [offset_of!(Request, server), offset_of!(Request, channel), offset_of!(Request, places), offset_of!(Request, places_len), offset_of!(Request, user), offset_of!(Request, flag)];
        assert_eq!(at, [0x08, 0x18, 0x28, 0x30, 0x38, 0x40]);
    }

    #[test]
    fn it_opens_only_while_the_workspace_is_there() {
        let d = Discord { open, upgrade, drop };
        let [window, app] = [0x70, 0x90].map(|at: usize| at as *mut c_void);
        let ask = |workspace, server| unsafe { d.open(window, app, workspace, Whose { user: 4, server }) };
        ask(FROM.workspace, Some(3));
        assert_eq!(STEPS.take(), ["upgrade", "drop", "open 4 [1, 3]"]);
        ask(FROM.workspace, None);
        assert_eq!(STEPS.take().last().unwrap(), "open 4 [0, 0]");
        ask(Weak { entity: [5, 7], ..FROM.workspace }, None);
        assert_eq!(STEPS.take(), ["upgrade"]);
    }
}
