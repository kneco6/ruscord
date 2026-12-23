//! Buttons in Discord's title bar, left of the inbox.
//!
//! Discord keeps one place there that it fills only for a few people. There
//! is one hook on it, with every plugin's button in a row. It goes in with the
//! first button, so without one nothing changes.
//!
//! A plugin calls `add` from its `start` and lists `NEEDS` in its `needs`.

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
    "read-state.title_slot",
    "read-state.div",
    "read-state.div_flex",
    "read-state.div_center",
    "read-state.div_child",
    "read-state.div_element",
    "read-state.icon_button",
    "read-state.button_element",
    "app.notify",
];

/// A button. Icons are Discord's own, by name, and must be in `icons` of
/// the plugin's area in the scanner's `locate/plugins`.
pub struct Button {
    /// No other button has it; for example the plugin's id.
    pub id: &'static str,
    pub icon: &'static str,
    pub tooltip: &'static str,
    /// Runs on Discord's UI thread, where it may call Discord's functions. Our
    /// own code in it must not panic.
    pub action: fn(&Click),
}

/// Where a click came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Click {
    pub window: *mut c_void,
    pub app: *mut c_void,
    /// The id of the window's main view. Its account is the one to use.
    pub view: [u32; 2],
}

/// An element of Discord's; the first word is 0 if there is none.
#[repr(C, align(16))]
struct Element([u64; 4]);
#[repr(C, align(16))]
struct Div([u64; 0x11]);
#[repr(C, align(16))]
struct RawButton([u64; BUTTON_WORDS]);
/// The scanner reports a button only if it has this size.
const BUTTON_WORDS: usize = 0x2D8 / 8;

/// What Discord passes on when it draws a view.
#[repr(C)]
pub struct Cx {
    pub app: *mut c_void,
    pub view: [u32; 2],
}

type Loc = *const Location<'static>;
type Slot = unsafe extern "C-unwind" fn(*mut Element, *mut c_void, *mut c_void, *const Cx) -> *mut Element;
type NewDiv = unsafe extern "C-unwind" fn(*mut Div, Loc) -> *mut Div;
type Style = unsafe extern "C-unwind" fn(*mut Div, *mut Div) -> *mut Div;
type Child = unsafe extern "C-unwind" fn(*mut Div, *mut Div, *mut Element) -> *mut Div;
type DivElement = unsafe extern "C-unwind" fn(*mut Element, *mut Div) -> *mut Element;
/// Out, id and its length, icon, label, lit, badge, two options, the app.
type IconButton = unsafe extern "C-unwind" fn(*mut RawButton, *const u8, usize, u16, *mut SmolStr, u8, u8, u32, u32, *mut c_void) -> *mut RawButton;
type ButtonElement = unsafe extern "C-unwind" fn(*mut Element, *mut RawButton, Loc) -> *mut Element;
type Notify = unsafe extern "C-unwind" fn(*mut c_void, u32, u32);

/// Discord's functions. All take over what they are given, but the app.
struct Bar {
    div: NewDiv,
    flex: Style,
    center: Style,
    child: Child,
    div_element: DivElement,
    icon_button: IconButton,
    button_element: ButtonElement,
    notify: Notify,
    /// Which word of a button is its click.
    on_click: usize,
}

struct Shown {
    button: Button,
    icon: u16,
}

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static BAR: OnceLock<Bar> = OnceLock::new();
static BUTTONS: Mutex<Vec<&'static Shown>> = Mutex::new(Vec::new());

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs our own code; a bug in it must not reach Discord.
fn safely<R>(what: &str, f: impl FnOnce() -> Option<R>) -> Option<R> {
    log::safely("title bar", what, f)
}

impl Bar {
    fn load(host: &Host) -> Result<Bar, String> {
        let on_click = host.constant("read-state.on_click")? as usize;
        if on_click % 8 != 0 || on_click / 8 + 2 > BUTTON_WORDS {
            return Err(format!("read-state.on_click is not in a button: {on_click:#x}"));
        }
        // SAFETY: each type is that of its role.
        unsafe {
            Ok(Bar {
                div: host.call("read-state.div")?,
                flex: host.call("read-state.div_flex")?,
                center: host.call("read-state.div_center")?,
                child: host.call("read-state.div_child")?,
                div_element: host.call("read-state.div_element")?,
                icon_button: host.call("read-state.icon_button")?,
                button_element: host.call("read-state.button_element")?,
                notify: host.call("app.notify")?,
                on_click: on_click / 8,
            })
        }
    }

    /// A row with these buttons, written to `out`.
    ///
    /// # Safety
    ///
    /// Only while Discord draws the title bar of `app`.
    unsafe fn row(&self, out: *mut Element, buttons: &[Drawn], app: *mut c_void) {
        let loc: Loc = Location::caller();
        // Each step moves the box from one to the other.
        let (mut div, mut next) = (Div([0; 0x11]), Div([0; 0x11]));
        (self.div)(&mut div, loc);
        (self.flex)(&mut next, &mut div);
        (self.center)(&mut div, &mut next);
        for b in buttons {
            let mut label = SmolStr::new(b.tooltip);
            let mut button = RawButton([0; BUTTON_WORDS]);
            (self.icon_button)(&mut button, b.id.as_ptr(), b.id.len(), b.icon, &mut label, 0, 0, 0, 0, app);
            // Discord would have to drop one that is there. A new button has none.
            if button.0[self.on_click] == 0 {
                button.0[self.on_click] = b.handler.hand_over();
                button.0[self.on_click + 1] = &raw const CLICKED as u64;
            }
            let mut element = Element([0; 4]);
            (self.button_element)(&mut element, &mut button, loc);
            (self.child)(&mut next, &mut div, &mut element);
            std::mem::swap(&mut div, &mut next);
        }
        (self.div_element)(out, &mut div);
    }
}

impl Shown {
    fn new(host: &Host, button: Button) -> Result<Shown, String> {
        let icon = |name: &str| {
            let key = format!("icon.{name}");
            let number = host.constant(&key)?;
            u16::try_from(number).map_err(|_| format!("{key} is no icon: {number:#x}"))
        };
        Ok(Shown {
            icon: icon(button.icon)?,
            button,
        })
    }

    /// What it looks like now.
    fn drawn(&'static self, cx: &Cx) -> Drawn {
        Drawn { id: self.button.id, icon: self.icon, tooltip: self.button.tooltip, handler: Handler::of(self, cx) }
    }
}

struct Drawn {
    id: &'static str,
    icon: u16,
    tooltip: &'static str,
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
}

impl Handler {
    /// The one for this button in this view. It is never freed: there are only
    /// as many as main windows were opened.
    fn of(shown: &'static Shown, cx: &Cx) -> &'static Handler {
        static ALL: Mutex<Vec<&'static Handler>> = Mutex::new(Vec::new());
        let mut all = lock(&ALL);
        let known = all.iter().copied().find(|h| std::ptr::eq(h.data.shown, shown) && h.data.view == cx.view);
        let handler = known.unwrap_or_else(|| {
            // The first count is ours and is never given up, so Discord never
            // gets to free memory that its allocator does not know.
            let data = HandlerData { shown, view: cx.view, app: AtomicUsize::new(0) };
            let new = Box::leak(Box::new(Handler { strong: AtomicU64::new(1), weak: AtomicU64::new(1), data }));
            all.push(new);
            new
        });
        handler.data.app.store(cx.app as usize, Ordering::Relaxed);
        handler
    }

    /// One more count, for a button of Discord's that takes it over.
    fn hand_over(&'static self) -> u64 {
        self.strong.fetch_add(1, Ordering::Relaxed);
        self as *const Handler as u64
    }
}

type OnClick = unsafe extern "C-unwind" fn(*const HandlerData, *mut c_void, *mut c_void, *mut c_void, *mut c_void);

/// The vtable of `dyn Fn`; the data is never dropped.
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

unsafe extern "C-unwind" fn clicked(data: *const HandlerData, _: *mut c_void, _: *mut c_void, window: *mut c_void, app: *mut c_void) {
    let run = safely("a click", || {
        let data = unsafe { data.as_ref() }?;
        // Discord has one app. If this is another one, our idea of the
        // parameters is wrong.
        if app.is_null() || app as usize != data.app.load(Ordering::Relaxed) {
            log::append("title bar: a click was ignored, because it did not come as expected");
            return None;
        }
        Some((BAR.get()?.notify, data.shown, Click { window, app, view: data.view }))
    });
    let Some((notify, shown, click)) = run else { return };
    (shown.button.action)(&click);
    notify(click.app, click.view[0], click.view[1]);
}

/// Adds a button, to the right of those before it. Only from a plugin's
/// `start`.
pub fn add(host: &Host, button: Button) -> Result<(), String> {
    let shown = Shown::new(host, button)?;
    if BAR.get().is_none() {
        let bar = Bar::load(host)?;
        later::init(host);
        // SAFETY: plugins start before Discord's own code. The hook stays in,
        // and until there is a button it changes nothing.
        unsafe { host.hook("read-state.title_slot", slot as Slot as usize, &ORIGINAL) }?;
        let _ = BAR.set(bar);
    }
    lock(&BUTTONS).push(Box::leak(Box::new(shown)));
    Ok(())
}

static SOON: Mutex<Vec<fn(&Click)>> = Mutex::new(Vec::new());

/// Runs `action` once, as if a button was clicked, right after Discord draws
/// its title bar the next time. It does so whenever something in the window
/// changes. From any thread; the plugin also needs `later::init_after`.
pub fn soon(action: fn(&Click)) {
    lock(&SOON).push(action);
}

/// What waits for a drawing, if this one has a window and an app for it.
unsafe fn wishes(window: *mut c_void, cx: *const Cx) -> Option<(Vec<fn(&Click)>, *mut c_void, [u32; 2])> {
    let cx = cx.as_ref().filter(|cx| !cx.app.is_null() && !window.is_null())?;
    Some((std::mem::take(&mut *lock(&SOON)), cx.app, cx.view))
}

/// Discord asks here, for every draw of the title bar, what goes into the
/// place it leaves for a few people.
unsafe extern "C-unwind" fn slot(out: *mut Element, view: *mut c_void, window: *mut c_void, cx: *const Cx) -> *mut Element {
    let original: Slot = std::mem::transmute(ORIGINAL.load(Ordering::Acquire));
    let result = original(out, view, window, cx);
    if let Some((actions, app, view)) = safely("what comes soon", || unsafe { wishes(window, cx) }) {
        for action in actions {
            later::after_update(window, app, Box::new(move |window, app| action(&Click { window, app, view })));
        }
    }
    let row = safely("the buttons", || {
        let (out, cx) = unsafe { (out.as_ref()?, cx.as_ref()?) };
        // Discord uses the place itself.
        if out.0[0] != 0 || cx.app.is_null() {
            return None;
        }
        let buttons: Vec<Drawn> = lock(&BUTTONS).iter().map(|b| b.drawn(cx)).collect();
        (!buttons.is_empty()).then_some((BAR.get()?, buttons, cx.app))
    });
    if let Some((bar, buttons, app)) = row {
        bar.row(out, &buttons, app);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use std::cell::{Cell, RefCell};

    /// The buttons and the original belong to one test at a time.
    static ONE: Mutex<()> = Mutex::new(());
    const APP: *mut c_void = 0xA44 as *mut c_void;
    const ON_CLICK: usize = 0x278 / 8;

    thread_local! {
        static CALLS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        /// What Discord's own renderer puts in the slot.
        static DISCORDS: Cell<u64> = const { Cell::new(0) };
        static FRESH: Cell<u64> = const { Cell::new(0) };
        /// The click of each button that became an element.
        static CLICKS: RefCell<Vec<[u64; 2]>> = const { RefCell::new(Vec::new()) };
        static ACTED: RefCell<Vec<Click>> = const { RefCell::new(Vec::new()) };
    }

    fn call(what: impl Into<String>) {
        CALLS.with_borrow_mut(|c| c.push(what.into()));
    }

    fn calls() -> Vec<String> {
        CALLS.take()
    }

    unsafe extern "C-unwind" fn discord(out: *mut Element, view: *mut c_void, window: *mut c_void, cx: *const Cx) -> *mut Element {
        assert_eq!((view as usize, window as usize, (*cx).app), (1, 2, APP));
        (*out).0[0] = DISCORDS.get();
        out
    }

    unsafe extern "C-unwind" fn div(out: *mut Div, loc: Loc) -> *mut Div {
        assert!((*loc).file().ends_with("titlebar.rs"));
        (*out).0 = [0; 0x11];
        call("div");
        out
    }

    /// Moves the div; one that was moved away must not be used again.
    unsafe fn moved(out: *mut Div, from: *mut Div) {
        assert_ne!(out, from);
        assert_ne!((*from).0[0], u64::MAX, "used after it was moved");
        (*out).0 = (*from).0;
        (*from).0 = [u64::MAX; 0x11];
    }

    unsafe extern "C-unwind" fn flex(out: *mut Div, from: *mut Div) -> *mut Div {
        moved(out, from);
        call("flex");
        out
    }

    unsafe extern "C-unwind" fn center(out: *mut Div, from: *mut Div) -> *mut Div {
        moved(out, from);
        call("center");
        out
    }

    unsafe extern "C-unwind" fn child(out: *mut Div, from: *mut Div, element: *mut Element) -> *mut Div {
        moved(out, from);
        (*out).0[0] += 1;
        call(format!("child {}", (*element).0[0]));
        out
    }

    unsafe extern "C-unwind" fn div_element(out: *mut Element, from: *mut Div) -> *mut Element {
        assert_ne!((*from).0[0], u64::MAX);
        (*out).0 = [100 + (*from).0[0], 0, 0, 0];
        call("element");
        out
    }

    unsafe extern "C-unwind" fn icon_button(out: *mut RawButton, id: *const u8, id_len: usize, icon: u16, label: *mut SmolStr, lit: u8, badge: u8, a: u32, b: u32, app: *mut c_void) -> *mut RawButton {
        assert_eq!((badge, a, b, app), (0, 0, 0, APP));
        let text = |ptr, len| std::str::from_utf8(std::slice::from_raw_parts(ptr, len)).unwrap().to_string();
        let [tag, ptr, len] = std::mem::transmute_copy::<SmolStr, [usize; 3]>(&*label);
        assert_eq!(tag as u8, 0x18);
        call(format!("button {} {icon} '{}' {lit}", text(id, id_len), text(ptr as *const u8, len)));
        (*out).0 = [7; BUTTON_WORDS];
        (*out).0[ON_CLICK] = FRESH.get();
        out
    }

    unsafe extern "C-unwind" fn button_element(out: *mut Element, button: *mut RawButton, _loc: Loc) -> *mut Element {
        let n = CLICKS.with_borrow_mut(|c| {
            c.push([(*button).0[ON_CLICK], (*button).0[ON_CLICK + 1]]);
            c.len() as u64
        });
        (*out).0 = [n, 0, 0, 0];
        out
    }

    unsafe extern "C-unwind" fn notify(app: *mut c_void, a: u32, b: u32) {
        assert_eq!(app, APP);
        call(format!("redraw {a} {b}"));
    }

    fn set_up(buttons: Vec<Button>) -> MutexGuard<'static, ()> {
        let one = lock(&ONE);
        BAR.get_or_init(|| Bar { div, flex, center, child, div_element, icon_button, button_element, notify, on_click: ON_CLICK });
        ORIGINAL.store(discord as Slot as usize, Ordering::Release);
        let shown = buttons.into_iter().map(|button| &*Box::leak(Box::new(Shown { button, icon: 5 })));
        *lock(&BUTTONS) = shown.collect();
        one
    }

    fn button(id: &'static str) -> Button {
        Button { id, icon: "A", tooltip: "Do it", action: |c| ACTED.with_borrow_mut(|a| a.push(*c)) }
    }

    /// Draws the title bar of view (3, 4); what is in the slot then.
    fn draw() -> u64 {
        CLICKS.take();
        let mut out = Element([9; 4]);
        let at = &raw mut out;
        assert_eq!(unsafe { slot(at, 1 as _, 2 as _, &Cx { app: APP, view: [3, 4] }) }, at);
        out.0[0]
    }

    /// Clicks the nth button as Discord does: through the closure's vtable.
    fn click(n: usize, app: *mut c_void) {
        let [rc, vtable] = CLICKS.with_borrow(|c| c[n]);
        type Call = unsafe extern "C-unwind" fn(usize, usize, usize, usize, *mut c_void);
        unsafe {
            let [drop, size, align] = *(vtable as *const [usize; 3]);
            assert_eq!((drop, align), (0, 8), "nothing to drop");
            assert!(size > 0);
            let call: Call = *((vtable as usize + 0x28) as *const Call);
            // The data of an Rc is behind its two counts.
            call(rc as usize + 0x10, 0xBAD, 0xBAD, 0xBAD, app);
        }
    }

    fn strong(n: usize) -> u64 {
        unsafe { *(CLICKS.with_borrow(|c| c[n][0]) as *const u64) }
    }

    #[test]
    fn all_buttons_are_in_one_row() {
        let _one = set_up(vec![button("one"), button("two")]);
        assert_eq!(draw(), 102, "a box with two children");
        let want = ["div", "flex", "center", "button one 5 'Do it' 0", "child 1", "button two 5 'Do it' 0", "child 2", "element"];
        assert_eq!(calls(), want);
    }

    #[test]
    fn nothing_changes_without_a_button_or_if_discord_uses_the_place() {
        let _one = set_up(vec![]);
        assert_eq!(draw(), 0);
        *lock(&BUTTONS) = vec![];
        drop(_one);
        let _one = set_up(vec![button("one")]);
        DISCORDS.set(55);
        assert_eq!(draw(), 55);
        DISCORDS.set(0);
        assert_eq!(calls(), [""; 0]);
    }

    #[test]
    fn a_click_runs_the_action_with_the_view_it_was_drawn_in() {
        let _one = set_up(vec![button("one"), button("two")]);
        draw();
        calls();
        click(1, APP);
        assert_eq!(ACTED.take(), [Click { window: 0xBAD as _, app: APP, view: [3, 4] }]);
        assert_eq!(calls(), ["redraw 3 4"]);
        // Not the app it was drawn with: then the arguments are not what we think.
        click(1, 0xBAD as _);
        assert_eq!(ACTED.take(), []);
        assert_eq!(calls(), [""; 0]);
    }

    /// `later` tests that it runs, and not while Discord draws.
    #[test]
    fn what_comes_soon_is_handed_on_once_by_the_next_drawing() {
        let _one = set_up(vec![]);
        soon(|_| panic!("while Discord draws"));
        let mut out = Element([9; 4]);
        let no_app = Cx { app: std::ptr::null_mut(), view: [3, 4] };
        assert!(unsafe { wishes(std::ptr::null_mut(), &Cx { app: APP, view: [3, 4] }) }.is_none());
        assert!(unsafe { wishes(2 as _, &no_app) }.is_none());
        assert_eq!(lock(&SOON).len(), 1, "kept for a drawing that can use it");
        unsafe { slot(&mut out, 1 as _, 2 as _, &Cx { app: APP, view: [3, 4] }) };
        assert!(lock(&SOON).is_empty());
    }

    #[test]
    fn discord_never_frees_a_click() {
        let _one = set_up(vec![button("one")]);
        draw();
        let first = CLICKS.with_borrow(|c| c[0]);
        assert_eq!(strong(0), 2);
        draw();
        assert_eq!(CLICKS.with_borrow(|c| c[0]), first, "one for each button and view");
        assert_eq!(strong(0), 3);
    }

    #[test]
    fn a_button_that_already_has_a_click_keeps_it() {
        let _one = set_up(vec![button("one")]);
        FRESH.set(0x1234);
        assert_eq!(draw(), 101);
        FRESH.set(0);
        assert_eq!(CLICKS.with_borrow(|c| c[0]), [0x1234, 7]);
    }

    /// `mov rax, rcx`: returns its first parameter, as all but `notify` do.
    const FIRST: &[u8] = &[0x48, 0x89, 0xC8];

    #[test]
    fn discords_functions_are_checked_before_use() {
        let code: Vec<(&str, &[u8])> = NEEDS.iter().map(|role| (*role, FIRST)).collect();
        for missing in 0..NEEDS.len() {
            let mut some = code.clone();
            some.remove(missing);
            if NEEDS[missing] == "read-state.title_slot" {
                continue; // looked up when it is hooked
            }
            let (mut report, base) = image(&some);
            report.constants.insert("read-state.on_click".into(), 0x278);
            let e = Bar::load(&Host { report: &report, base }).err().unwrap();
            assert!(e.contains(NEEDS[missing]), "{e}");
        }
        for at in [None, Some(0x2D0), Some(0x27C)] {
            let (mut report, base) = image(&code);
            report.constants.extend(at.map(|at| ("read-state.on_click".to_string(), at)));
            assert!(Bar::load(&Host { report: &report, base }).err().unwrap().contains("on_click"));
        }
        let (mut report, base) = image(&code);
        report.constants.insert("read-state.on_click".into(), 0x278);
        assert_eq!(Bar::load(&Host { report: &report, base }).unwrap().on_click, ON_CLICK);
    }

    #[test]
    fn a_button_without_its_icons_is_not_added() {
        let _one = set_up(vec![]);
        let (mut report, base) = image(&[]);
        report.constants.insert("icon.A".into(), 5);
        assert_eq!(Shown::new(&Host { report: &report, base }, button("one")).unwrap().icon, 5);
        report.constants.insert("icon.A".into(), 0x1_0000);
        assert!(Shown::new(&Host { report: &report, base }, button("one")).err().unwrap().contains("icon.A"));
        report.constants.remove("icon.A");
        assert!(Shown::new(&Host { report: &report, base }, button("one")).err().unwrap().contains("icon.A"));
    }
}
