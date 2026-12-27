//! CollapsibleUI: buttons and keys that hide the list of servers and the list
//! of channels. With the pointer at its edge, a hidden list opens for as long
//! as the pointer is on it.
//!
//! Discord asks two functions how wide the server list is, and how wide both
//! lists are together. Ours leave out what is hidden. The second one also
//! tells Discord which width to save after dragging the edge; there the real
//! ones are given, so nothing of this is ever saved. The edge itself moves the
//! real width by as much as the pointer or a key does, so with the server list
//! hidden it fits. While the channel list is hidden, the edge can't be moved:
//! nobody would see what they change. The user panel keeps its width and floats
//! over the page: `panel`.

mod panel;

use std::cell::Cell;
use std::ffi::c_void;
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetAncestor, GetClientRect, GetCursorPos, GetWindowThreadProcessId, KillTimer, SetTimer, WindowFromPoint, GA_ROOT};

use super::{Origin, Plugin};
use crate::host::Host;
use crate::log;
use crate::shared::header::{self, Button};
use crate::shared::keys::{self, Shortcut};

pub const COLLAPSIBLE_UI: Plugin = Plugin {
    id: "collapsible-ui",
    name: "CollapsibleUI",
    origin: Origin::better_discord("https://github.com/programmer2514/BetterDiscord-CollapsibleUI", &["programmer2514"]),
    description: "Hides the server list (Alt+S) and the channel list (Alt+C), also with buttons at the top of a channel. Move the pointer to the edge to see a hidden list for a moment. Your user panel then floats over the page, and the buttons of a call show while the pointer is on it. For members and profiles, Discord has its own buttons.",
    needs: &[
        "lists.sidebar_width",
        "lists.sidebar_save",
        "lists.servers_width",
        "lists.sidebar_drag",
        "lists.sidebar_key",
        "lists.servers",
        "read-state.div",
        "messages.keys",
        // As in panel::NEEDS.
        "panel.layout",
        "panel.view",
        "panel.width",
        "panel.part",
        "panel.drop_part",
        "panel.box",
        "panel.div_left",
        "kit.px",
        "lists.div",
        "lists.div_child",
        "lists.div_into",
        // As in header::NEEDS.
        "navigation.toolbar",
        "navigation.toolbar_first",
        "navigation.toolbar_button",
        "navigation.toolbar_element",
        "read-state.div_child",
        "app.notify",
    ],
    notice: None,
    options: &[],
    start,
    status: None,
};

/// The workspace and the app.
type Width = unsafe extern "C-unwind" fn(*const u8, *const u8) -> f32;
/// The workspace and its context.
type Save = unsafe extern "C-unwind" fn(*const u8, *const u8);
/// The edge is grabbed: the edge, where the pointer is, the window, the app.
type Drag = unsafe extern "C-unwind" fn(*const u8, f32, *mut c_void, *mut c_void) -> usize;
/// The edge is moved with a key: the edge, which way, the window, the app.
type Key = unsafe extern "C-unwind" fn(*const u8, u8, *mut c_void, *mut c_void) -> usize;
type ServersWidth = unsafe extern "C-unwind" fn() -> f32;
/// Out, the list, the window and the list's context.
type Servers = unsafe extern "C-unwind" fn(*mut Div, *mut c_void, *mut c_void, *mut c_void) -> *mut Div;
type NewDiv = unsafe extern "C-unwind" fn(*mut Div, *const Location<'static>) -> *mut Div;

/// The scanner reports the server list only if it draws a box of this size.
#[repr(C, align(16))]
struct Div([u64; 0x88 / 8]);

struct List {
    /// Its name in the file.
    name: &'static str,
    hidden: AtomicBool,
    /// Hidden, but open while the pointer is on it.
    peeks: AtomicBool,
}

impl List {
    const fn new(name: &'static str) -> List {
        List { name, hidden: AtomicBool::new(false), peeks: AtomicBool::new(false) }
    }

    fn hidden(&self) -> bool {
        self.hidden.load(Ordering::Relaxed)
    }

    fn peeks(&self) -> bool {
        self.peeks.load(Ordering::Relaxed)
    }

    fn visible(&self) -> bool {
        !self.hidden() || self.peeks() || panel::unknown()
    }
}

static SERVERS: List = List::new("servers");
static CHANNELS: List = List::new("channels");
/// The real widths of the two, as `f32` bits, from the last time Discord asked.
static WIDTHS: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];

static WIDTH: AtomicUsize = AtomicUsize::new(0);
static SAVE: AtomicUsize = AtomicUsize::new(0);
static DRAG: AtomicUsize = AtomicUsize::new(0);
static KEY: AtomicUsize = AtomicUsize::new(0);
static SERVERS_WIDTH: AtomicUsize = AtomicUsize::new(0);
static DRAW_SERVERS: AtomicUsize = AtomicUsize::new(0);
static NEW_DIV: OnceLock<NewDiv> = OnceLock::new();

thread_local! {
    static SAVING: Cell<bool> = const { Cell::new(false) };
    /// The timer that looks where the pointer is, while something is hidden.
    static TIMER: Cell<usize> = const { Cell::new(0) };
}

fn start(host: &Host) -> Result<(), String> {
    // SAFETY: the types are those of the functions, and plugins start before
    // Discord's own code. The hooks stay in.
    unsafe {
        let _ = NEW_DIV.set(host.call("read-state.div")?);
        host.hook("lists.sidebar_save", save as Save as usize, &SAVE)?;
        host.hook("lists.sidebar_width", width as Width as usize, &WIDTH)?;
        host.hook("lists.servers_width", servers_width as ServersWidth as usize, &SERVERS_WIDTH)?;
        host.hook("lists.sidebar_drag", drag as Drag as usize, &DRAG)?;
        host.hook("lists.sidebar_key", move_by_key as Key as usize, &KEY)?;
        host.hook("lists.servers", draw_servers as Servers as usize, &DRAW_SERVERS)?;
        panel::start(host)?;
    }
    let button = |id, icon, tooltip, lit, action| header::add(host, Button { id, icon, tooltip, lit: Some(lit), shown: |_| true, action });
    button("ruscord-collapse-servers", "Server", "Server List (Alt+S)", || !SERVERS.hidden(), |_| toggle(&SERVERS))?;
    button("ruscord-collapse-channels", "ChannelList", "Channel List (Alt+C)", || !CHANNELS.hidden(), |_| toggle(&CHANNELS))?;
    let key = |key| Shortcut { key, ctrl: false, alt: true, shift: false };
    keys::on(host, key("s"), |_| pressed(&SERVERS))?;
    keys::on(host, key("c"), |_| pressed(&CHANNELS))?;
    // Last: without all the ways back nothing is ever hidden.
    load(FILE.get_or_init(|| log::home().join("collapsible-ui.json")));
    Ok(())
}

/// The header draws the window again after a click.
fn toggle(list: &List) {
    list.hidden.fetch_xor(true, Ordering::Relaxed);
    list.peeks.store(false, Ordering::Relaxed);
    log::append(&format!("CollapsibleUI: {} switched to {}", list.name, state(list)));
    remember();
}

fn pressed(list: &List) -> bool {
    toggle(list);
    // SAFETY: keys come on the UI thread.
    unsafe { header::redraw() };
    true
}

/// Where it is remembered; nowhere before the plugin has started.
static FILE: OnceLock<PathBuf> = OnceLock::new();

/// What was hidden before the restart.
fn load(file: &Path) {
    let saved: serde_json::Value = std::fs::read(file).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
    for list in [&SERVERS, &CHANNELS] {
        list.hidden.store(saved[list.name] == "hidden", Ordering::Relaxed);
    }
    log::append(&format!("CollapsibleUI: at the start servers are {}, channels {}", state(&SERVERS), state(&CHANNELS)));
}

fn state(list: &List) -> &'static str {
    if list.hidden() { "hidden" } else { "shown" }
}

fn remember() {
    let text = serde_json::json!({ (SERVERS.name): state(&SERVERS), (CHANNELS.name): state(&CHANNELS) }).to_string();
    let Some(file) = FILE.get() else { return };
    if let Err(e) = std::fs::write(file, text) {
        log::append(&format!("CollapsibleUI: not remembered: {e}"));
    }
}

/// How far from the edge the pointer opens a hidden list.
const NEAR: f32 = 15.0;
/// How often it looks, in milliseconds.
const EVERY: u32 = 100;

/// Which of the two lists, servers and channels, are open because of the
/// pointer: `x` is how far right it is in the window.
fn open_at(x: Option<f32>, hidden: [bool; 2], open: [bool; 2], widths: [f32; 2]) -> [bool; 2] {
    let Some(x) = x.filter(|x| *x >= 0.0) else { return [false; 2] };
    let shown = |n: usize| if !hidden[n] || open[n] { widths[n] } else { 0.0 };
    // The channel list starts where the server list ends.
    let edge = shown(0);
    let channels = hidden[1] && x >= edge && x < edge + if open[1] { widths[1] } else { NEAR };
    // Open as long as the pointer is on the channel list that it opened, too,
    // or that would move away from under the pointer.
    let servers = hidden[0] && x < if open[0] { widths[0] + if channels { widths[1] } else { 0.0 } } else { NEAR };
    [servers, channels && (!servers || open[0])]
}

/// In Discord's window and in its pixels: how far from the left and from the bottom.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Pointer {
    x: f32,
    up: f32,
}

/// Where the pointer is in Discord's window. The outer `None` while a button is
/// held: then something is dragged.
fn pointer() -> Option<Option<Pointer>> {
    // SAFETY: these only look things up.
    unsafe {
        if GetAsyncKeyState(VK_LBUTTON as i32) < 0 {
            return None;
        }
        let mut at = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut at) == 0 {
            return Some(None);
        }
        let window = GetAncestor(WindowFromPoint(at), GA_ROOT);
        // Discord's windows are all on this thread.
        if window.is_null() || GetWindowThreadProcessId(window, std::ptr::null_mut()) != GetCurrentThreadId() {
            return Some(None);
        }
        let dpi = GetDpiForWindow(window);
        if dpi == 0 || ScreenToClient(window, &mut at) == 0 || at.y < 0 {
            return Some(None);
        }
        let mut inside: RECT = std::mem::zeroed();
        if GetClientRect(window, &mut inside) == 0 {
            return Some(None);
        }
        let [x, up] = [at.x, inside.bottom - at.y].map(|n| n as f32 * 96.0 / dpi as f32);
        Some(Some(Pointer { x, up }))
    }
}

/// Opens and closes what is hidden; whether anything changed.
fn look(x: Option<f32>) -> bool {
    let lists = [&SERVERS, &CHANNELS];
    let widths = [0, 1].map(|n: usize| f32::from_bits(WIDTHS[n].load(Ordering::Relaxed)));
    let before = lists.map(List::peeks);
    let now = open_at(x, lists.map(List::hidden), before, widths);
    for (list, open) in lists.into_iter().zip(now) {
        list.peeks.store(open, Ordering::Relaxed);
    }
    before != now
}

/// The same for the panel, which comes first: on the way to its buttons no list
/// opens. Whether the lists changed, and whether the panel did.
fn look_all(at: Option<Pointer>) -> [bool; 2] {
    let panel = panel::look(at);
    [look(at.filter(|_| !panel::open()).map(|at| at.x)), panel]
}

/// Windows calls this from a message loop, so on the UI thread. That may be in the
/// middle of an update of Discord's (see `later`): then it looks the next time.
unsafe extern "system" fn time(_: HWND, _: u32, id: usize, _: u32) {
    if !SERVERS.hidden() && !CHANNELS.hidden() {
        KillTimer(std::ptr::null_mut(), id);
        TIMER.set(0);
    } else if !header::busy() && !panel::busy() {
        let [lists, panel] = pointer().map_or([false; 2], look_all);
        if lists || panel::again() {
            header::redraw();
        }
        if lists || panel {
            panel::redraw();
        }
    }
}

/// Discord draws, so this is the UI thread.
fn keep_looking() {
    if TIMER.get() == 0 && (SERVERS.hidden() || CHANNELS.hidden()) {
        // SAFETY: `time` fits. Without a timer the lists just don't open.
        TIMER.set(unsafe { SetTimer(std::ptr::null_mut(), 0, EVERY, Some(time)) });
    }
}

unsafe fn real_servers_width() -> f32 {
    let original: ServersWidth = std::mem::transmute(SERVERS_WIDTH.load(Ordering::Acquire));
    original()
}

unsafe extern "C-unwind" fn servers_width() -> f32 {
    if SERVERS.visible() || SAVING.get() || panel::drawing() {
        return real_servers_width();
    }
    0.0
}

/// Both lists together.
unsafe extern "C-unwind" fn width(workspace: *const u8, app: *const u8) -> f32 {
    let original: Width = std::mem::transmute(WIDTH.load(Ordering::Acquire));
    let both = original(workspace, app);
    if SAVING.get() || panel::drawing() {
        return both;
    }
    let servers = real_servers_width();
    let channels = (both - servers).max(0.0);
    for (at, width) in WIDTHS.iter().zip([servers, channels]) {
        at.store(width.to_bits(), Ordering::Relaxed);
    }
    keep_looking();
    match (SERVERS.visible(), CHANNELS.visible()) {
        (true, true) => both,
        (true, false) => servers,
        (false, true) => channels,
        (false, false) => 0.0,
    }
}

unsafe extern "C-unwind" fn save(workspace: *const u8, cx: *const u8) {
    /// Discord may panic through us.
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            SAVING.set(false);
        }
    }
    SAVING.set(true);
    let _done = Done;
    let original: Save = std::mem::transmute(SAVE.load(Ordering::Acquire));
    original(workspace, cx);
}

/// Without a start there is no drag, so nothing changes and nothing is saved.
unsafe extern "C-unwind" fn drag(edge: *const u8, x: f32, window: *mut c_void, app: *mut c_void) -> usize {
    if !CHANNELS.visible() {
        return 0;
    }
    let original: Drag = std::mem::transmute(DRAG.load(Ordering::Acquire));
    original(edge, x, window, app)
}

unsafe extern "C-unwind" fn move_by_key(edge: *const u8, way: u8, window: *mut c_void, app: *mut c_void) -> usize {
    if !CHANNELS.visible() {
        return 0;
    }
    let original: Key = std::mem::transmute(KEY.load(Ordering::Acquire));
    original(edge, way, window, app)
}

/// A list without width would still draw what sticks out of it.
unsafe extern "C-unwind" fn draw_servers(out: *mut Div, list: *mut c_void, window: *mut c_void, cx: *mut c_void) -> *mut Div {
    if let (false, Some(new_div)) = (SERVERS.visible(), NEW_DIV.get()) {
        return new_div(out, Location::caller());
    }
    let original: Servers = std::mem::transmute(DRAW_SERVERS.load(Ordering::Acquire));
    original(out, list, window, cx)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard, PoisonError};

    pub(super) const WORKSPACE: *const u8 = 0x10 as *const u8;
    pub(super) const APP: *const u8 = 0x20 as *const u8;
    static ONE: Mutex<()> = Mutex::new(());

    thread_local! {
        static SAVED: Cell<[f32; 2]> = const { Cell::new([0.0; 2]) };
        /// What Discord's edge keeps: the width, and since when it is dragged.
        static EDGE: Cell<(f32, Option<(f32, f32)>)> = const { Cell::new((375.0, None)) };
    }

    unsafe extern "C-unwind" fn discord_drag(edge: *const u8, x: f32, window: *mut c_void, app: *mut c_void) -> usize {
        assert_eq!((edge, window as usize, app as usize), (WORKSPACE, 2, 3));
        EDGE.set((EDGE.get().0, Some((x, EDGE.get().0))));
        0
    }
    unsafe extern "C-unwind" fn discord_key(edge: *const u8, way: u8, window: *mut c_void, app: *mut c_void) -> usize {
        assert_eq!((edge, window as usize, app as usize), (WORKSPACE, 2, 3));
        EDGE.set((EDGE.get().0 + if way == 1 { 10.0 } else { -10.0 }, None));
        0
    }

    /// Grabs the edge at `from`, moves it to `to` and lets go, as Discord does.
    fn drag_edge(from: f32, to: f32) {
        unsafe { drag(WORKSPACE, from, 2 as _, 3 as _) };
        if let (_, Some((x, width))) = EDGE.get() {
            EDGE.set((to - x + width, None));
            unsafe { save(WORKSPACE, APP) };
        }
    }

    unsafe extern "C-unwind" fn discord_width(workspace: *const u8, app: *const u8) -> f32 {
        assert_eq!((workspace, app), (WORKSPACE, APP));
        EDGE.get().0
    }
    unsafe extern "C-unwind" fn discord_save(workspace: *const u8, cx: *const u8) {
        SAVED.set([width(workspace, cx), servers_width()]);
        if workspace != WORKSPACE {
            panic!("on purpose");
        }
    }
    unsafe extern "C-unwind" fn discord_servers_width() -> f32 {
        72.0
    }
    unsafe extern "C-unwind" fn discord_servers(out: *mut Div, _: *mut c_void, _: *mut c_void, _: *mut c_void) -> *mut Div {
        (*out).0[0] = 1;
        out
    }
    unsafe extern "C-unwind" fn new_div(out: *mut Div, _: *const Location<'static>) -> *mut Div {
        (*out).0[0] = 2;
        out
    }

    /// For tests elsewhere that use the panel's parts, too.
    pub(in crate::plugins) fn one() -> MutexGuard<'static, ()> {
        ONE.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn set_up() -> MutexGuard<'static, ()> {
        let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        // The person's own file stays as it is.
        FILE.get_or_init(|| std::env::temp_dir().join(format!("ruscord-collapsible-ui-{}.json", std::process::id())));
        NEW_DIV.get_or_init(|| new_div);
        WIDTH.store(discord_width as Width as usize, Ordering::Release);
        SAVE.store(discord_save as Save as usize, Ordering::Release);
        DRAG.store(discord_drag as Drag as usize, Ordering::Release);
        KEY.store(discord_key as Key as usize, Ordering::Release);
        SERVERS_WIDTH.store(discord_servers_width as ServersWidth as usize, Ordering::Release);
        DRAW_SERVERS.store(discord_servers as Servers as usize, Ordering::Release);
        for list in [&SERVERS, &CHANNELS] {
            list.hidden.store(false, Ordering::Relaxed);
            list.peeks.store(false, Ordering::Relaxed);
        }
        panel::tests::float(0.0, 0.0);
        one
    }

    /// Both lists together, the servers, and who draws those.
    fn now() -> (f32, f32, u64) {
        let mut out = Div([0; 17]);
        unsafe {
            assert_eq!(draw_servers(&mut out, 1 as _, 2 as _, 3 as _), &raw mut out);
            (width(WORKSPACE, APP), servers_width(), out.0[0])
        }
    }

    #[test]
    fn hides_each_list_and_never_saves_that() {
        let _one = set_up();
        assert_eq!(now(), (375.0, 72.0, 1), "shown at first");
        toggle(&CHANNELS);
        assert_eq!(now(), (72.0, 72.0, 1));
        toggle(&SERVERS);
        assert_eq!(now(), (0.0, 0.0, 2), "an empty box instead of the servers");
        unsafe { save(WORKSPACE, APP) };
        assert_eq!(SAVED.get(), [375.0, 72.0], "the real ones");
        assert!(std::panic::catch_unwind(|| unsafe { save(APP, APP) }).is_err());
        assert_eq!(now(), (0.0, 0.0, 2), "no longer saving");
        toggle(&CHANNELS);
        assert_eq!(now(), (303.0, 0.0, 2));
        toggle(&SERVERS);
        assert_eq!(now(), (375.0, 72.0, 1));
    }

    #[test]
    fn the_edge_follows_the_pointer_without_the_servers() {
        let _one = set_up();
        toggle(&SERVERS);
        assert_eq!(now().0, 303.0);
        drag_edge(303.0, 340.0);
        assert_eq!(now().0, 340.0, "where the pointer is");
        assert_eq!(SAVED.get(), [412.0, 72.0], "with the servers");
        toggle(&SERVERS);
        assert_eq!(now().0, 412.0);
    }

    #[test]
    fn the_edge_of_a_hidden_list_cannot_be_moved() {
        let _one = set_up();
        toggle(&CHANNELS);
        let keys = || [0, 1, 1].map(|way| unsafe { move_by_key(WORKSPACE, way, 2 as _, 3 as _) });
        drag_edge(72.0, 340.0);
        keys();
        assert_eq!((EDGE.get(), SAVED.get()), ((375.0, None), [0.0; 2]), "neither changed nor saved");
        CHANNELS.peeks.store(true, Ordering::Relaxed);
        drag_edge(375.0, 385.0);
        assert_eq!(SAVED.get(), [385.0, 72.0], "one can see it");
        toggle(&CHANNELS);
        keys();
        assert_eq!(now().0, 395.0);
    }

    #[test]
    fn what_is_hidden_is_remembered() {
        let _one = set_up();
        let file = FILE.get().unwrap();
        toggle(&SERVERS);
        SERVERS.hidden.store(false, Ordering::Relaxed);
        load(file);
        assert_eq!((SERVERS.hidden(), CHANNELS.hidden()), (true, false));
        for bad in ["", "[1]", "{\"servers\":1,\"channels\":null}"] {
            std::fs::write(file, bad).unwrap();
            SERVERS.hidden.store(true, Ordering::Relaxed);
            load(file);
            assert!(!SERVERS.hidden(), "{bad}");
        }
        std::fs::remove_file(file).unwrap();
        load(file);
        assert!(!SERVERS.hidden());
    }

    const W: [f32; 2] = [72.0, 303.0];

    #[test]
    fn a_hidden_list_opens_at_its_edge_and_closes_when_the_pointer_leaves() {
        let only_channels = |x, open| open_at(Some(x), [false, true], [false, open], W)[1];
        assert!(!only_channels(71.0, false), "on the servers");
        assert!(only_channels(72.0, false) && only_channels(86.0, false));
        assert!(!only_channels(87.0, false));
        assert!(only_channels(370.0, true) && !only_channels(375.0, true) && !only_channels(71.0, true));

        let only_servers = |x, open| open_at(Some(x), [true, false], [open, false], W);
        assert_eq!(only_servers(14.0, false), [true, false]);
        assert_eq!(only_servers(15.0, false), [false; 2]);
        assert_eq!(only_servers(71.0, true), [true, false]);
        assert_eq!(only_servers(72.0, true), [false; 2]);
    }

    #[test]
    fn with_both_hidden_the_servers_come_first() {
        let both = |x, open| open_at(Some(x), [true; 2], open, W);
        assert_eq!(both(3.0, [false; 2]), [true, false]);
        assert_eq!(both(40.0, [true, false]), [true, false]);
        assert_eq!(both(75.0, [true, false]), [true, true], "at the edge of the open servers");
        assert_eq!(both(200.0, [true, true]), [true, true], "the servers stay, so nothing moves");
        assert_eq!(both(400.0, [true, true]), [false; 2]);
        assert_eq!(both(100.0, [true, false]), [false; 2]);
    }

    #[test]
    fn nothing_opens_that_is_shown_or_without_the_pointer() {
        assert_eq!(open_at(Some(3.0), [false; 2], [false; 2], W), [false; 2]);
        assert_eq!(open_at(None, [true; 2], [true; 2], W), [false; 2]);
        assert_eq!(open_at(Some(-1.0), [true; 2], [false; 2], W), [false; 2]);
    }

    #[test]
    fn an_open_list_has_its_width_again() {
        let _one = set_up();
        toggle(&CHANNELS);
        now();
        assert!(look(Some(75.0)));
        assert_eq!(now(), (375.0, 72.0, 1));
        assert!(!look(Some(200.0)), "nothing new");
        assert!(look(None));
        assert_eq!(now(), (72.0, 72.0, 1));
        look(Some(75.0));
        toggle(&CHANNELS);
        assert!(!CHANNELS.peeks(), "shown for good");
        assert_eq!(now(), (375.0, 72.0, 1));
    }

    #[test]
    fn on_the_panel_no_list_opens() {
        let _one = set_up();
        toggle(&CHANNELS);
        now();
        let at = |x, up| Some(Pointer { x, up });
        panel::tests::float(400.0, 60.0);
        assert_eq!(look_all(at(75.0, 30.0)), [false, true]);
        assert!(panel::open() && !CHANNELS.peeks());
        assert_eq!(look_all(at(75.0, 61.0)), [false; 2], "above it for a moment");
        assert_eq!(look_all(at(75.0, 61.0)), [true, true], "above it");
        assert!(!panel::open() && CHANNELS.peeks());
        assert_eq!(look_all(at(75.0, 30.0)), [false; 2], "an open list stays");
        assert_eq!(look_all(None), [true, false]);
    }

    #[test]
    fn the_timer_runs_only_while_something_is_hidden() {
        let _one = set_up();
        now();
        assert_eq!(TIMER.get(), 0);
        toggle(&CHANNELS);
        now();
        let id = TIMER.get();
        assert_ne!(id, 0);
        now();
        assert_eq!(TIMER.get(), id, "just one");
        toggle(&CHANNELS);
        unsafe { time(std::ptr::null_mut(), 0, id, 0) };
        assert_eq!(TIMER.get(), 0);
    }

    #[test]
    fn it_needs_all_of_the_header_the_keys_and_the_panel() {
        for role in header::NEEDS.iter().chain(keys::NEEDS).chain(&panel::NEEDS) {
            assert!(COLLAPSIBLE_UI.needs.contains(role), "{role}");
        }
    }
}
