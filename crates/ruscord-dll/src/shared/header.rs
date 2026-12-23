//! Buttons in the header of a channel, left of Discord's own there.
//!
//! ```ignore
//! needs: header::NEEDS,
//! header::add(host, Button {
//!     id: "my-plugin", icon: "Server", tooltip: "Server List (Alt+S)",
//!     lit: Some(|| OPEN.load(Ordering::Relaxed)), // None: never lit
//!     shown: |channel| true,
//!     action: |click| ..,
//! })?;
//! ```
//!
//! They are made by the function that makes Discord's, so they look and behave
//! the same. Discord has such a header only in channels, not on the friends
//! page and the like. Two hooks for all plugins; they go in with the first
//! button, so without one nothing changes.

use std::cell::Cell;
use std::ffi::c_void;
use std::panic::Location;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use crate::host::Host;
use crate::log;
use crate::settings::draw::SmolStr;
use crate::shared::later;

/// What `add` uses of Discord, by scanner role.
pub const NEEDS: &[&str] = &[
    "navigation.toolbar",
    "navigation.toolbar_first",
    "navigation.toolbar_button",
    "navigation.toolbar_element",
    "read-state.div_child",
    "app.notify",
];

/// A button. The functions run on Discord's UI thread; `lit` and `shown` for
/// every draw, so they only look something up.
pub struct Button {
    /// No other button has it.
    pub id: &'static str,
    /// One of Discord's icons by name, which must be in `icons` of the
    /// plugin's area in the scanner's `locate/plugins`.
    pub icon: &'static str,
    pub tooltip: &'static str,
    /// For a button that switches something on and off: whether it is on.
    pub lit: Option<fn() -> bool>,
    /// Whether this channel's header has the button.
    pub shown: fn(channel: u64) -> bool,
    /// May call Discord's functions. The header is drawn again afterwards.
    pub action: fn(&Click),
}

/// Where a click came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Click {
    pub app: *mut c_void,
    /// The id of the window's main view.
    pub view: [u32; 2],
    pub channel: u64,
}

/// An element of Discord's.
#[repr(C, align(16))]
struct Element([u64; 4]);
/// The scanner reports the toolbar only if both have these sizes.
#[repr(C, align(16))]
struct Div([u64; 0x88 / 8]);
#[repr(C, align(16))]
struct RawButton([u64; BUTTON_WORDS]);
const BUTTON_WORDS: usize = 0x6F8 / 8;

/// What Discord passes on when it draws a view.
#[repr(C)]
struct Cx {
    app: *mut c_void,
    view: [u32; 2],
}

/// In `lit` for a button that is no switch.
const NO_SWITCH: u8 = 2;

type Loc = *const Location<'static>;
/// Out, the workspace, whether there is a channel and which, the menu's state,
/// the window and the workspace's context.
type Toolbar = unsafe extern "C-unwind" fn(*mut Element, *mut c_void, usize, u64, *mut c_void, *mut c_void, *const Cx) -> *mut Element;
/// Puts Discord's first button into the row: out, the row, what it looks at.
type First = unsafe extern "C-unwind" fn(*mut Div, *mut Div, *mut c_void) -> *mut Div;
/// Out, id and its length, icon, label, lit, disabled, the app.
type MakeButton = unsafe extern "C-unwind" fn(*mut RawButton, *const u8, usize, u16, *mut SmolStr, u8, u8, *mut c_void) -> *mut RawButton;
type ButtonElement = unsafe extern "C-unwind" fn(*mut Element, *mut RawButton, Loc) -> *mut Element;
type Child = unsafe extern "C-unwind" fn(*mut Div, *mut Div, *mut Element) -> *mut Div;
type Notify = unsafe extern "C-unwind" fn(*mut c_void, u32, u32);

/// Discord's functions. All take over what they are given, but the app.
struct Discord {
    button: MakeButton,
    element: ButtonElement,
    child: Child,
    notify: Notify,
    /// Which word of a button is its click.
    on_click: usize,
}

struct Shown {
    button: Button,
    icon: u16,
}

static TOOLBAR: AtomicUsize = AtomicUsize::new(0);
static FIRST: AtomicUsize = AtomicUsize::new(0);
static DISCORD: OnceLock<Discord> = OnceLock::new();
static BUTTONS: Mutex<Vec<&'static Shown>> = Mutex::new(Vec::new());
/// The app and the view of the header that was drawn last.
static LAST: Mutex<Option<(usize, [u32; 2])>> = Mutex::new(None);

thread_local! {
    /// The header that is being drawn, until its first button.
    static DRAWN: Cell<Option<Click>> = const { Cell::new(None) };
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs our own code; a bug in it must not reach Discord.
fn safely<R>(what: &str, f: impl FnOnce() -> Option<R>) -> Option<R> {
    log::safely("channel header", what, f)
}

impl Discord {
    fn load(host: &Host) -> Result<Discord, String> {
        let on_click = host.constant("navigation.toolbar_click")? as usize;
        if on_click % 8 != 0 || on_click / 8 + 2 > BUTTON_WORDS {
            return Err(format!("navigation.toolbar_click is not in a button: {on_click:#x}"));
        }
        // SAFETY: each type is that of its role.
        unsafe {
            Ok(Discord {
                button: host.call("navigation.toolbar_button")?,
                element: host.call("navigation.toolbar_element")?,
                child: host.call("read-state.div_child")?,
                notify: host.call("app.notify")?,
                on_click: on_click / 8,
            })
        }
    }

    /// Moves the row out of `row`, puts the buttons in and gives it back.
    ///
    /// # Safety
    ///
    /// Only while Discord draws the header of `app`, and with at least one
    /// button. `row` is used up.
    unsafe fn fill(&self, row: *mut Div, buttons: &[Drawn], app: *mut c_void) -> Div {
        let mut div = Div([0; 0x88 / 8]);
        let mut from = row;
        for b in buttons {
            let mut label = SmolStr::new(b.shown.button.tooltip);
            let mut button = RawButton([0; BUTTON_WORDS]);
            let id = b.shown.button.id;
            (self.button)(&mut button, id.as_ptr(), id.len(), b.shown.icon, &mut label, b.lit, 0, app);
            // Discord would have to drop one that is there. A new button has none.
            if button.0[self.on_click] == 0 {
                button.0[self.on_click] = b.handler.hand_over();
                button.0[self.on_click + 1] = &raw const CLICKED as u64;
            }
            let mut element = Element([0; 4]);
            (self.element)(&mut element, &mut button, Location::caller());
            let mut next = Div([0; 0x88 / 8]);
            (self.child)(&mut next, from, &mut element);
            div = next;
            from = &mut div;
        }
        div
    }
}

/// A button as it is now.
struct Drawn {
    shown: &'static Shown,
    lit: u8,
    handler: &'static Handler,
}

/// A button's click: Rust's `RcBox` as Discord's build lays it out, then ours.
#[repr(C)]
struct Handler {
    /// Discord counts without atomics, on its UI thread, where we count too.
    strong: AtomicU64,
    weak: AtomicU64,
    data: HandlerData,
}

struct HandlerData {
    shown: &'static Shown,
    view: [u32; 2],
    app: AtomicUsize,
    /// A view shows one channel at a time: the last one drawn.
    channel: AtomicU64,
}

impl Handler {
    /// The one for this button in this view. It is never freed: there are only
    /// as many as main windows were opened.
    fn of(shown: &'static Shown, at: &Click) -> &'static Handler {
        static ALL: Mutex<Vec<&'static Handler>> = Mutex::new(Vec::new());
        let mut all = lock(&ALL);
        let known = all.iter().copied().find(|h| std::ptr::eq(h.data.shown, shown) && h.data.view == at.view);
        let handler = known.unwrap_or_else(|| {
            // The first count is ours and is never given up, so Discord never
            // gets to free memory that its allocator does not know.
            let data = HandlerData { shown, view: at.view, app: AtomicUsize::new(0), channel: AtomicU64::new(0) };
            let new = Box::leak(Box::new(Handler { strong: AtomicU64::new(1), weak: AtomicU64::new(1), data }));
            all.push(new);
            new
        });
        handler.data.app.store(at.app as usize, Ordering::Relaxed);
        handler.data.channel.store(at.channel, Ordering::Relaxed);
        handler
    }

    /// One more count, for a button of Discord's that takes it over.
    fn hand_over(&'static self) -> u64 {
        self.strong.fetch_add(1, Ordering::Relaxed);
        self as *const Handler as u64
    }
}

type OnClick = unsafe extern "C-unwind" fn(*const HandlerData, *mut c_void, *mut c_void, *mut c_void);

/// The vtable of `dyn Fn(&ClickEvent, &mut Window, &mut App)`; the data is
/// never dropped.
#[repr(C)]
struct ClickVtable {
    drop: usize,
    size: usize,
    align: usize,
    call_once: OnClick,
    call_mut: OnClick,
    call: OnClick,
}

static CLICKED: ClickVtable =
    ClickVtable { drop: 0, size: size_of::<HandlerData>(), align: 8, call_once: clicked, call_mut: clicked, call: clicked };

unsafe extern "C-unwind" fn clicked(data: *const HandlerData, _event: *mut c_void, _window: *mut c_void, app: *mut c_void) {
    let run = safely("a click", || {
        let data = unsafe { data.as_ref() }?;
        // Discord has one app. If this is another one, our idea of the
        // parameters is wrong.
        if app.is_null() || app as usize != data.app.load(Ordering::Relaxed) {
            log::append("channel header: a click was ignored, because it did not come as expected");
            return None;
        }
        let click = Click { app, view: data.view, channel: data.channel.load(Ordering::Relaxed) };
        Some((DISCORD.get()?.notify, data.shown, click))
    });
    let Some((notify, shown, click)) = run else { return };
    (shown.button.action)(&click);
    notify(click.app, click.view[0], click.view[1]);
}

/// Draws the main view again whose header was drawn last. For what changes
/// without a click, for example by a key. Does nothing before the first header.
///
/// # Safety
///
/// Only on Discord's UI thread, where Discord itself could be called.
pub unsafe fn redraw() {
    let Some((app, view)) = *lock(&LAST) else { return };
    if let Some(discord) = DISCORD.get() {
        (discord.notify)(app as *mut c_void, view[0], view[1]);
    }
}

/// Whether a timer must not call `redraw` now.
///
/// # Safety
///
/// Only on Discord's UI thread.
pub unsafe fn busy() -> bool {
    let last = *lock(&LAST);
    last.is_some_and(|(app, _)| later::busy(app as *mut c_void))
}

/// Adds a button, to the right of those before it. Only from a plugin's
/// `start`.
pub fn add(host: &Host, button: Button) -> Result<(), String> {
    let key = format!("icon.{}", button.icon);
    let number = host.constant(&key)?;
    let icon = u16::try_from(number).map_err(|_| format!("{key} is no icon: {number:#x}"))?;
    watch(host)?;
    lock(&BUTTONS).push(Box::leak(Box::new(Shown { button, icon })));
    Ok(())
}

/// Makes `app` and `redraw` work without a button. Only from a plugin's
/// `start`.
pub fn watch(host: &Host) -> Result<(), String> {
    if DISCORD.get().is_none() {
        let discord = Discord::load(host)?;
        // SAFETY: plugins start before Discord's own code. The hooks stay in,
        // and until there is a button they change nothing.
        unsafe {
            host.hook("navigation.toolbar", toolbar as Toolbar as usize, &TOOLBAR)?;
            host.hook("navigation.toolbar_first", first as First as usize, &FIRST)?;
        }
        later::init(host);
        let _ = DISCORD.set(discord);
    }
    Ok(())
}

/// Discord's app, once a header was drawn.
pub fn app() -> Option<*mut c_void> {
    lock(&LAST).map(|(app, _)| app as *mut c_void)
}

/// Discord makes the buttons of a header, in a channel or without one.
unsafe extern "C-unwind" fn toolbar(out: *mut Element, workspace: *mut c_void, has_channel: usize, channel: u64, menu: *mut c_void, window: *mut c_void, cx: *const Cx) -> *mut Element {
    /// Discord may panic through us.
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            DRAWN.set(None);
        }
    }
    let _done = Done;
    DRAWN.set(safely("the header", || {
        let cx = unsafe { cx.as_ref() }?;
        if has_channel != 1 || channel == 0 || cx.app.is_null() {
            return None;
        }
        *lock(&LAST) = Some((cx.app as usize, cx.view));
        Some(Click { app: cx.app, view: cx.view, channel })
    }));
    let original: Toolbar = std::mem::transmute(TOOLBAR.load(Ordering::Acquire));
    original(out, workspace, has_channel, channel, menu, window, cx)
}

/// The row is made and still has no button.
unsafe extern "C-unwind" fn first(out: *mut Div, row: *mut Div, looks_at: *mut c_void) -> *mut Div {
    let original: First = std::mem::transmute(FIRST.load(Ordering::Acquire));
    let drawn = safely("the buttons", || {
        let at = DRAWN.take()?;
        let all = lock(&BUTTONS).clone();
        let shown = all.into_iter().filter(|s| (s.button.shown)(at.channel));
        let drawn = shown.map(|s| Drawn { shown: s, lit: s.button.lit.map_or(NO_SWITCH, |lit| lit() as u8), handler: Handler::of(s, &at) });
        let drawn: Vec<Drawn> = drawn.collect();
        (!drawn.is_empty() && !row.is_null()).then_some((DISCORD.get()?, drawn, at.app))
    });
    match drawn {
        Some((discord, buttons, app)) => original(out, &mut discord.fill(row, &buttons, app), looks_at),
        None => original(out, row, looks_at),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use std::cell::RefCell;
    use std::sync::atomic::AtomicBool;

    /// The buttons and the originals belong to one test at a time.
    static ONE: Mutex<()> = Mutex::new(());
    const APP: *mut c_void = 0xA44 as *mut c_void;
    const ON_CLICK: usize = 0x6B0 / 8;
    const MOVED: u64 = u64::MAX;
    static LIT: AtomicBool = AtomicBool::new(false);

    thread_local! {
        static CALLS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        static FRESH: Cell<u64> = const { Cell::new(0) };
        static PANICS: Cell<bool> = const { Cell::new(false) };
        /// The click of each button that became an element.
        static CLICKS: RefCell<Vec<[u64; 2]>> = const { RefCell::new(Vec::new()) };
        static ACTED: RefCell<Vec<Click>> = const { RefCell::new(Vec::new()) };
    }

    fn call(what: impl Into<String>) {
        CALLS.with_borrow_mut(|c| c.push(what.into()));
    }

    /// Discord's: makes a row, and its first button only in a channel.
    unsafe extern "C-unwind" fn discords_toolbar(out: *mut Element, workspace: *mut c_void, has_channel: usize, channel: u64, menu: *mut c_void, window: *mut c_void, cx: *const Cx) -> *mut Element {
        assert_eq!((workspace as usize, menu as usize, window as usize, (*cx).app), (1, 2, 3, APP));
        if PANICS.get() {
            panic!("on purpose");
        }
        if has_channel == 1 {
            let (mut row, mut next) = (Div([0; 17]), Div([0; 17]));
            row.0[16] = channel;
            assert_eq!(first(&mut next, &mut row, 4 as _), &raw mut next);
            assert_eq!(row.0[0], MOVED, "Discord does not drop the row again");
            (*out).0[0] = next.0[0];
        }
        out
    }

    unsafe fn moved(out: *mut Div, from: *mut Div) {
        assert_ne!((*from).0[0], MOVED, "used after it was moved");
        (*out).0 = (*from).0;
        (*from).0[0] = MOVED;
    }

    unsafe extern "C-unwind" fn discords_first(out: *mut Div, row: *mut Div, looks_at: *mut c_void) -> *mut Div {
        assert_eq!(looks_at as usize, 4);
        moved(out, row);
        call(format!("discord after {} in {}", (*out).0[0], (*out).0[16]));
        out
    }

    unsafe extern "C-unwind" fn make(out: *mut RawButton, id: *const u8, id_len: usize, icon: u16, label: *mut SmolStr, lit: u8, disabled: u8, app: *mut c_void) -> *mut RawButton {
        assert_eq!((disabled, app), (0, APP));
        let text = |ptr, len| std::str::from_utf8(std::slice::from_raw_parts(ptr, len)).unwrap().to_string();
        let [tag, ptr, len] = std::mem::transmute_copy::<SmolStr, [usize; 3]>(&*label);
        assert_eq!(tag as u8, 0x18, "a text that nobody frees");
        call(format!("{} {icon} '{}' {lit}", text(id, id_len), text(ptr as *const u8, len)));
        (*out).0 = [7; BUTTON_WORDS];
        (*out).0[ON_CLICK] = FRESH.get();
        out
    }

    unsafe extern "C-unwind" fn element(out: *mut Element, button: *mut RawButton, loc: Loc) -> *mut Element {
        assert!((*loc).file().ends_with("header.rs"));
        CLICKS.with_borrow_mut(|c| c.push([(*button).0[ON_CLICK], (*button).0[ON_CLICK + 1]]));
        (*out).0 = [55, 0, 0, 0];
        out
    }

    unsafe extern "C-unwind" fn child(out: *mut Div, from: *mut Div, element: *mut Element) -> *mut Div {
        assert_ne!(out, from);
        moved(out, from);
        assert_eq!((*element).0[0], 55, "each element once");
        (*element).0[0] = MOVED;
        (*out).0[0] += 1;
        out
    }

    unsafe extern "C-unwind" fn notify(app: *mut c_void, a: u32, b: u32) {
        assert_eq!(app, APP);
        call(format!("redraw {a} {b}"));
    }

    fn set_up(buttons: Vec<Button>) -> MutexGuard<'static, ()> {
        let one = lock(&ONE);
        DISCORD.get_or_init(|| Discord { button: make, element, child, notify, on_click: ON_CLICK });
        TOOLBAR.store(discords_toolbar as Toolbar as usize, Ordering::Release);
        FIRST.store(discords_first as First as usize, Ordering::Release);
        *lock(&BUTTONS) = buttons.into_iter().map(|button| &*Box::leak(Box::new(Shown { button, icon: 5 }))).collect();
        *lock(&LAST) = None;
        one
    }

    fn button(id: &'static str) -> Button {
        Button { id, icon: "A", tooltip: "Do it", lit: None, shown: |_| true, action: |c| ACTED.with_borrow_mut(|a| a.push(*c)) }
    }

    fn draw_in(view: [u32; 2], has_channel: usize, channel: u64) -> u64 {
        CLICKS.take();
        let mut out = Element([0; 4]);
        let at = &raw mut out;
        assert_eq!(unsafe { toolbar(at, 1 as _, has_channel, channel, 2 as _, 3 as _, &Cx { app: APP, view }) }, at);
        out.0[0]
    }

    fn draw(channel: u64) -> u64 {
        draw_in([3, 4], 1, channel)
    }

    /// Clicks the nth button as Discord does: through the closure's vtable.
    fn click(n: usize, app: *mut c_void) {
        let [rc, vtable] = CLICKS.with_borrow(|c| c[n]);
        type Call = unsafe extern "C-unwind" fn(usize, usize, usize, *mut c_void);
        unsafe {
            let [drop, size, align] = *(vtable as *const [usize; 3]);
            assert_eq!((drop, align), (0, 8), "nothing to drop");
            assert!(size > 0);
            let call: Call = *((vtable as usize + 0x28) as *const Call);
            // The data of an Rc is behind its two counts.
            call(rc as usize + 0x10, 0xBAD, 0xBAD, app);
        }
    }

    #[test]
    fn the_buttons_come_first_in_discords_row() {
        let _one = set_up(vec![button("one"), Button { lit: Some(|| LIT.load(Ordering::Relaxed)), ..button("two") }]);
        LIT.store(true, Ordering::Relaxed);
        assert_eq!(draw(600), 2);
        assert_eq!(CALLS.take(), ["one 5 'Do it' 2", "two 5 'Do it' 1", "discord after 2 in 600"]);
        LIT.store(false, Ordering::Relaxed);
        draw(600);
        assert_eq!(CALLS.take()[1], "two 5 'Do it' 0");
    }

    #[test]
    fn nothing_changes_without_a_button_or_a_channel() {
        let _one = set_up(vec![]);
        assert_eq!(draw(600), 0);
        assert_eq!(CALLS.take(), ["discord after 0 in 600"]);
        drop(_one);
        let _one = set_up(vec![button("one"), Button { shown: |channel| channel != 600, ..button("two") }]);
        assert_eq!(draw_in([3, 4], 0, 600), 0);
        assert_eq!(CALLS.take(), [""; 0]);
        assert_eq!((draw(600), draw(601)), (1, 2));
        // Outside of a header.
        CALLS.take();
        let (mut row, mut out) = (Div([0; 17]), Div([0; 17]));
        unsafe { first(&mut out, &mut row, 4 as _) };
        assert_eq!(CALLS.take(), ["discord after 0 in 0"]);
    }

    #[test]
    fn a_click_has_the_view_and_channel_it_was_drawn_in() {
        let _one = set_up(vec![button("one"), button("two")]);
        draw(600);
        draw(601);
        CALLS.take();
        click(1, APP);
        assert_eq!(ACTED.take(), [Click { app: APP, view: [3, 4], channel: 601 }]);
        assert_eq!(CALLS.take(), ["redraw 3 4"]);
        click(1, 0xBAD as _);
        assert_eq!((ACTED.take(), CALLS.take()), (vec![], vec![]), "not the app it was drawn with");
    }

    #[test]
    fn discord_never_frees_a_click() {
        let _one = set_up(vec![button("one")]);
        draw(600);
        let first = CLICKS.with_borrow(|c| c[0]);
        let count = || unsafe { &*(first[0] as *const AtomicU64) };
        assert_eq!(count().load(Ordering::Relaxed), 2);
        for _ in 0..50 {
            draw(601);
            assert_eq!(CLICKS.with_borrow(|c| c[0]), first, "one for each button and view");
        }
        assert_eq!(count().load(Ordering::Relaxed), 52);
        // Discord drops every button it was given.
        count().fetch_sub(51, Ordering::Relaxed);
        assert_eq!(count().load(Ordering::Relaxed), 1);
        click(0, APP);
        assert_eq!(ACTED.take().len(), 1, "still there");
        draw_in([5, 6], 1, 601);
        assert_ne!(CLICKS.with_borrow(|c| c[0]), first, "another window has its own");
        CALLS.take();
    }

    #[test]
    fn a_button_that_already_has_a_click_keeps_it() {
        let _one = set_up(vec![button("one")]);
        FRESH.set(0x1234);
        draw(600);
        FRESH.set(0);
        assert_eq!(CLICKS.with_borrow(|c| c[0]), [0x1234, 7]);
    }

    #[test]
    fn a_panic_of_ours_or_discords_changes_nothing_else() {
        let _one = set_up(vec![Button { shown: |_| panic!("on purpose"), ..button("one") }]);
        assert_eq!(draw(600), 0, "Discord's own are there");
        PANICS.set(true);
        assert!(std::panic::catch_unwind(|| draw(600)).is_err());
        PANICS.set(false);
        assert_eq!(DRAWN.take(), None);
        CALLS.take();
    }

    #[test]
    fn redraws_the_view_of_the_last_header() {
        let _one = set_up(vec![]);
        unsafe { redraw() };
        assert_eq!(CALLS.take(), [""; 0], "none yet");
        draw_in([8, 9], 1, 600);
        CALLS.take();
        unsafe { redraw() };
        assert_eq!(CALLS.take(), ["redraw 8 9"]);
    }

    /// `mov rax, rcx`
    const FIRST_PARAMETER: &[u8] = &[0x48, 0x89, 0xC8];

    #[test]
    fn discords_functions_are_checked_before_use() {
        let code: Vec<(&str, &[u8])> = NEEDS.iter().map(|role| (*role, FIRST_PARAMETER)).collect();
        for missing in 2..NEEDS.len() {
            let mut some = code.clone();
            some.remove(missing);
            let (mut report, base) = image(&some);
            report.constants.insert("navigation.toolbar_click".into(), 0x6B0);
            let e = Discord::load(&Host { report: &report, base }).err().unwrap();
            assert!(e.contains(NEEDS[missing]), "{e}");
        }
        for at in [None, Some(0x6F0), Some(0x6B4)] {
            let (mut report, base) = image(&code);
            report.constants.extend(at.map(|at| ("navigation.toolbar_click".to_string(), at)));
            assert!(Discord::load(&Host { report: &report, base }).err().unwrap().contains("toolbar_click"));
        }
    }

    #[test]
    fn a_button_without_its_icon_is_not_added() {
        let _one = set_up(vec![]);
        let (mut report, base) = image(&[]);
        assert!(add(&Host { report: &report, base }, button("one")).unwrap_err().contains("icon.A"));
        report.constants.insert("icon.A".into(), 0x1_0000);
        assert!(add(&Host { report: &report, base }, button("one")).unwrap_err().contains("icon.A"));
        assert!(lock(&BUTTONS).is_empty());
    }
}
