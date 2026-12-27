//! A click on the banner in somebody's profile. Discord puts the banner on the
//! page without a listener; it gets one, the way Discord does it with the
//! profile picture there. The address is the one Discord makes while it draws
//! the profile, only larger.
//!
//! Also what "View Banner" in a person's menu does. Discord has no banner at
//! hand there, only in a profile it has loaded. So the banners of the profiles
//! drawn so far are remembered. For anybody else the entry opens the profile,
//! as Discord's own entry does, and the banner once Discord has loaded it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use super::{file, Text, DISCORD, MAX_ADDRESS};
use crate::host::Host;
use crate::log;
use crate::settings::draw::El;
use crate::shared::later;
use crate::shared::menus::{Action, Click, Weak};
use crate::shared::profiles::{self, Whose};

/// What Discord calls the banner's part of the page.
const NAME: &str = "profile-banner-host";
/// As in the original.
const SIZE: u32 = 1024;

/// Out, the profile, theme, window, and the profile's context, which starts
/// with the app.
type Draw = unsafe extern "C-unwind" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void, *const *mut c_void) -> *mut c_void;
/// Out, client, person, the banner's hash and its length, size and kind.
type Address = unsafe extern "C-unwind" fn(*mut Text, *const c_void, u64, *const u8, usize, *mut c_void) -> *mut Text;
/// Out, the part's name, the part, one count of a listener or null, its vtable.
type Put = unsafe extern "C-unwind" fn(*mut c_void, *const Key, El, *const Listener, *const Vtable) -> *mut c_void;
type Plain = unsafe extern "C-unwind" fn(El) -> El;

static DRAW: AtomicUsize = AtomicUsize::new(0);
static ADDRESS: AtomicUsize = AtomicUsize::new(0);
static PUT: AtomicUsize = AtomicUsize::new(0);

/// The start of a part's name.
#[repr(C)]
struct Key {
    kind: u8,
    pad: [u8; 7],
    /// Of the text: whether it is one that is not copied.
    text: u8,
    pad_text: [u8; 7],
    ptr: *const u8,
    len: usize,
}
const KEY_TEXT: u8 = 2;
const NOT_COPIED: u8 = 0x18;

/// Rust's `Rc<dyn Fn>`, counted by Discord. The first count is ours and stays,
/// so nobody frees it.
#[repr(C)]
struct Listener {
    strong: usize,
    weak: usize,
    address: String,
}

type Call = unsafe extern "C-unwind" fn(*const String, *const c_void, *mut c_void, *mut c_void);
#[repr(C)]
struct Vtable {
    drop: usize,
    size: usize,
    align: usize,
    calls: [Call; 3],
}
static VTABLE: Vtable = Vtable { drop: 0, size: size_of::<String>(), align: align_of::<String>(), calls: [clicked; 3] };

struct Discord {
    cursor: Plain,
    clickable: Plain,
    /// In the window: ids of what the pointer is on, and all boxes.
    hits: usize,
    boxes: usize,
}
static KIT: OnceLock<Discord> = OnceLock::new();

/// In a profile that is drawn: whose it is, whether it is loaded, and the
/// pointer to its banner's hash.
struct Person {
    id: usize,
    profile: usize,
    hash: usize,
}
static PERSON: OnceLock<Person> = OnceLock::new();
const NOT_LOADED: u32 = 2;
/// So long after the click the banner still opens by itself.
const PATIENCE: Duration = Duration::from_secs(15);

thread_local! {
    /// By person: the large address, or that there is no banner.
    static KNOWN: RefCell<HashMap<u64, Option<String>>> = RefCell::new(HashMap::new());
    /// Whose banner is to open when the profile is there, and since when.
    static AWAITED: Cell<Option<(u64, Instant)>> = const { Cell::new(None) };
    /// The profile that is being drawn, and the large address of its banner once
    /// Discord has made the small one.
    static DRAWN: RefCell<Option<Option<String>>> = const { RefCell::new(None) };
    /// One for each address, as they are never freed.
    static LISTENERS: RefCell<HashMap<String, *mut Listener>> = RefCell::new(HashMap::new());
}

/// All or nothing: without one of them no hook goes in.
pub(super) fn start(host: &Host) -> Result<(), String> {
    for role in ["user-banner.draw", "user-banner.address", "user-banner.host"] {
        host.get(role)?;
    }
    // SAFETY: these are the types of the roles. The hooks stay in, and each
    // does nothing of its own until all are there.
    unsafe {
        let kit = Discord {
            cursor: host.call("kit.cursor_pointer")?,
            clickable: host.call("user-banner.clickable")?,
            hits: host.constant("user-banner.hits")? as usize,
            boxes: host.constant("user-banner.boxes")? as usize,
        };
        let _ = KIT.set(kit);
        host.hook("user-banner.address", address as Address as usize, &ADDRESS)?;
        host.hook("user-banner.host", put as Put as usize, &PUT)?;
        host.hook("user-banner.draw", draw as Draw as usize, &DRAW)?;
    }
    Ok(())
}

/// For the entry in the menu, after `start`.
pub(super) fn start_menu(host: &Host) -> Result<(), String> {
    let at = |name| host.constant(name).map(|at| at as usize);
    let person = Person { id: at("user-banner.person")?, profile: at("user-banner.profile")?, hash: at("user-banner.hash")? };
    profiles::init(host)?;
    let _ = PERSON.set(person);
    Ok(())
}

/// What "View Banner" does for this person, in this server or 0. Nothing if
/// there is no banner, or no way to learn of one.
pub(super) fn action(of: [u64; 2]) -> Option<Action> {
    PERSON.get()?;
    match known(of) {
        Some(Some(_)) => Some(Action::run(open_known, of)),
        Some(None) => None,
        None => profiles::known().then_some(Action::InWorkspace(load, of)),
    }
}

/// The banner for one server is not the one in others.
fn known([user, server]: [u64; 2]) -> Option<Option<String>> {
    let banner = KNOWN.with_borrow(|all| all.get(&user).cloned())?;
    let elsewhere = banner.as_ref().is_some_and(|a| a.contains("/guilds/") && !a.contains(&format!("/guilds/{server}/")));
    (!elsewhere).then_some(banner)
}

fn open_known(click: &Click) {
    if let (Some(Some(address)), Some(d)) = (known(click.data), DISCORD.get()) {
        // SAFETY: a click has the window and the app.
        unsafe { d.open(&address, click) };
    }
}

fn load(click: &Click, workspace: Weak) {
    let [user, server] = click.data;
    AWAITED.set(Some((user, Instant::now())));
    // SAFETY: this is a click in a menu.
    unsafe { profiles::open_from_menu(click, workspace, Whose { user, server: Some(server).filter(|&s| s != 0) }) };
}

/// After a profile was drawn. `address` is the banner's, if it showed one.
unsafe fn learn(view: *const u8, address: Option<String>, window: *mut c_void, app: *mut c_void) {
    let Some(at) = PERSON.get() else { return };
    let word = |at: usize| (view.add(at) as *const u64).read();
    if word(at.profile) as u32 == NOT_LOADED || (address.is_none() && word(at.hash) != 0) {
        return;
    }
    let user = word(at.id);
    KNOWN.with_borrow_mut(|all| all.insert(user, address.clone()));
    let Some((_, since)) = AWAITED.get().filter(|a| a.0 == user) else { return };
    AWAITED.set(None);
    match address {
        Some(_) if since.elapsed() > PATIENCE => {}
        // Not while Discord draws.
        Some(address) => later::after_update(
            window,
            app,
            Box::new(move |window, app| {
                if let Some(d) = DISCORD.get() {
                    d.open(&address, &Click { data: [0; 2], window, app });
                }
            }),
        ),
        None => log::append("view-icons: the profile that was opened has no banner"),
    }
}

/// Puts back what was drawn before, also if Discord's code panics.
struct Before(Option<Option<String>>);

impl Drop for Before {
    fn drop(&mut self) {
        DRAWN.set(self.0.take());
    }
}

unsafe extern "C-unwind" fn draw(out: *mut c_void, view: *mut c_void, theme: *mut c_void, window: *mut c_void, cx: *const *mut c_void) -> *mut c_void {
    let original: Draw = std::mem::transmute(DRAW.load(Ordering::Acquire));
    let _before = Before(DRAWN.replace(Some(None)));
    let drawn = original(out, view, theme, window, cx);
    let _ = catch_unwind(AssertUnwindSafe(|| learn(view as *const u8, DRAWN.take().flatten(), window, *cx)));
    drawn
}

unsafe extern "C-unwind" fn address(out: *mut Text, client: *const c_void, user: u64, hash: *const u8, len: usize, how: *mut c_void) -> *mut Text {
    let original: Address = std::mem::transmute(ADDRESS.load(Ordering::Acquire));
    let given = original(out, client, user, hash, len, how);
    let _ = catch_unwind(AssertUnwindSafe(|| {
        DRAWN.with_borrow_mut(|drawn| {
            let Some(banner) = drawn else { return };
            let text = &*out;
            if text.len <= MAX_ADDRESS {
                *banner = std::str::from_utf8(std::slice::from_raw_parts(text.ptr, text.len)).ok().and_then(large);
            }
        })
    }));
    given
}

/// The same banner in full size, and moving if it can.
fn large(address: &str) -> Option<String> {
    let path = address.split(['?', '#']).next()?;
    let (stem, _) = path.rsplit_once('.')?;
    let (folder, hash) = stem.rsplit_once('/')?;
    let of_banner = folder.rsplit_once('/').is_some_and(|(before, _)| before.ends_with("/banners")) || folder.ends_with("/banners");
    let large = if hash.starts_with("a_") { format!("{stem}.webp?size={SIZE}&animated=true") } else { format!("{path}?size={SIZE}") };
    (of_banner && file(&large).is_some()).then_some(large)
}

unsafe extern "C-unwind" fn put(out: *mut c_void, key: *const Key, el: El, listener: *const Listener, vtable: *const Vtable) -> *mut c_void {
    let original: Put = std::mem::transmute(PUT.load(Ordering::Acquire));
    let ours = catch_unwind(AssertUnwindSafe(|| if listener.is_null() && is_banner(&*key) { DRAWN.with_borrow(|d| d.clone().flatten()).map(count) } else { None }));
    let (Ok(Some(ours)), Some(kit)) = (ours, KIT.get()) else { return original(out, key, el, listener, vtable) };
    let el = (kit.clickable)((kit.cursor)(el));
    original(out, key, el, ours, &VTABLE)
}

unsafe fn is_banner(key: &Key) -> bool {
    key.kind == KEY_TEXT && key.text == NOT_COPIED && key.len == NAME.len() && std::slice::from_raw_parts(key.ptr, key.len) == NAME.as_bytes()
}

/// One more count of the listener for this address.
fn count(address: String) -> *const Listener {
    LISTENERS.with_borrow_mut(|all| {
        let new = || Box::into_raw(Box::new(Listener { strong: 1, weak: 1, address: address.clone() }));
        let listener = *all.entry(address.clone()).or_insert_with(new);
        // SAFETY: it is never freed, and only this thread counts.
        unsafe { (*listener).strong += 1 };
        listener as *const Listener
    })
}

/// What lies on the banner and has a click of its own is smaller than this.
const SMALLEST: (f32, f32) = (200.0, 80.0);
/// More are not in one place; it only keeps a wrong number from doing harm.
const MANY: usize = 0x10_0000;
/// How many ids the window's list has room for in itself.
const INLINE: usize = 8;

#[repr(C)]
struct Shown {
    id: u64,
    at: [f32; 2],
    size: [f32; 2],
    rest: [u64; 3],
}

/// The size of the topmost thing that the pointer is on. Discord tells the
/// banner about a click on the picture or a button over it too.
unsafe fn topmost(kit: &Discord, window: *const u8) -> Option<(f32, f32)> {
    let hits = window.add(kit.hits) as *const u64;
    let (room, count) = (*hits.add(INLINE) as usize, *hits.add(INLINE + 1) as usize);
    let ids = if room > INLINE { *hits as *const u64 } else { hits };
    let boxes = window.add(kit.boxes) as *const usize;
    let (all, len) = (*boxes as *const Shown, *boxes.add(1));
    if count == 0 || len == 0 || len > MANY {
        return None;
    }
    let id = *ids;
    let found = std::slice::from_raw_parts(all, len).iter().find(|b| b.id == id)?;
    Some((found.size[0], found.size[1]))
}

unsafe extern "C-unwind" fn clicked(address: *const String, _message: *const c_void, window: *mut c_void, app: *mut c_void) {
    static TOLD: AtomicBool = AtomicBool::new(false);
    let go = catch_unwind(AssertUnwindSafe(|| {
        let (kit, d) = KIT.get().zip(DISCORD.get())?;
        let on = topmost(kit, window as *const u8);
        let on_banner = on.is_some_and(|(w, h)| w >= SMALLEST.0 && h >= SMALLEST.1);
        if !TOLD.swap(true, Ordering::Relaxed) {
            log::append(&format!("view-icons: first click on a banner, on top is {on:?}"));
        }
        on_banner.then_some(d)
    }));
    if let Ok(Some(d)) = go {
        d.open(&*address, &Click { data: [0; 2], window, app });
    }
}

#[cfg(test)]
mod tests;
