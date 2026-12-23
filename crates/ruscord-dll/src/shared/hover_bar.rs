//! Buttons in the bar that Discord shows at the right of a message under the
//! pointer. They are Discord's own buttons, left of "Add Reaction".
//!
//! Discord knows its buttons by a message's id and an action's number, and
//! hands both on when one is clicked. Ruscord's have the id with a mark that no
//! real id has, and are caught before Discord looks at them.
//!
//! A plugin calls `add` from its `start` and lists `NEEDS` in its `needs`.

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use super::chat::{self, App, Lookup, PaneRef, Window};
use super::own_icons;
use crate::host::Host;
use crate::log;
use crate::settings::draw::SmolStr;

/// What `add` uses of Discord, by scanner role.
pub const NEEDS: &[&str] = &["messages.bar_button", "messages.bar_add", "messages.bar_react", "messages.bar_press", "messages.lookup"];

/// A button. Icons are Discord's own, by name, and must be in `icons` of
/// the plugin's area in the scanner's `locate/plugins`. `own_icons::HISTORY` is
/// Ruscord's, with Discord's "Clock" in its place if it cannot be had.
pub struct Button {
    /// No other button has it; for example the plugin's id.
    pub id: &'static str,
    pub icon: &'static str,
    pub tooltip: &'static str,
    /// Whether this message gets the button. It runs for every message that
    /// Discord draws, so it must be quick.
    pub shows: fn(&Message) -> bool,
    /// Runs on Discord's UI thread, where it may call Discord's functions. Our
    /// own code in it must not panic.
    pub action: fn(&Click),
}

/// What is known of a message while its bar is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Message {
    pub id: u64,
    /// Whether the person may reply to it, and so write in the channel. Also
    /// true for their own messages, where Discord shows "Edit" instead.
    pub may_reply: bool,
}

/// A click. The chat was still there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Click {
    pub message: u64,
    /// The id of the chat's pane, for `chat::entity`.
    pub pane: [u32; 2],
    pub window: *mut Window,
    pub app: *mut App,
}

/// An element of Discord's.
type Node = c_void;

/// What the buttons of one bar share. Discord only looks at it while it makes
/// one.
#[repr(C)]
struct Context {
    model: *const u8,
    theme: *const c_void,
    message: *const u64,
    /// The action whose window is open now; its button is lit.
    open: *const u8,
}

const NOTHING_OPEN: u8 = 0xFF;
/// Ids count milliseconds since 2015 above bit 22, so this one stays free.
const MARK: u64 = 1 << 63;
/// The scanner checks that all of these are numbers of Discord's actions.
const ACTIONS: std::ops::RangeInclusive<u8> = 2..=7;

/// Context, name and its length, icon, text, action, danger, whether it can be
/// clicked. It takes over the text.
type NewButton = unsafe extern "C-unwind" fn(*const Context, *const u8, usize, u16, *mut SmolStr, u8, u8, u8) -> *mut Node;
/// Parent and child, both taken over; the parent comes back.
type Add = unsafe extern "C-unwind" fn(*mut Node, *mut Node) -> *mut Node;
/// The bar, whether to add the button, the context; the bar comes back.
type React = unsafe extern "C-unwind" fn(*mut Node, *const u8, *const *const Context) -> *mut Node;
/// Chat, action, message, the button's place, window, app.
type Press = unsafe extern "C-unwind" fn(*const PaneRef, u8, u64, *const [f32; 4], *mut Window, *mut App);

struct Bar {
    button: NewButton,
    add: Add,
    lookup: Lookup,
    /// Where the model has `may_reply`.
    may_reply: usize,
}

struct Shown {
    button: Button,
    icon: u16,
    action: u8,
}

static BAR: OnceLock<Bar> = OnceLock::new();
static BUTTONS: Mutex<Vec<&'static Shown>> = Mutex::new(Vec::new());
static REACT: AtomicUsize = AtomicUsize::new(0);
static PRESS: AtomicUsize = AtomicUsize::new(0);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs our own code; a bug in it must not reach Discord.
fn safely<R>(what: &str, f: impl FnOnce() -> Option<R>) -> Option<R> {
    log::safely("hover bar", what, f)
}

impl Bar {
    fn load(host: &Host) -> Result<Bar, String> {
        // SAFETY: each type is that of its role.
        unsafe {
            Ok(Bar {
                button: host.call("messages.bar_button")?,
                add: host.call("messages.bar_add")?,
                lookup: host.call("messages.lookup")?,
                may_reply: match host.constant("messages.bar_reply")? {
                    at if at < 0x100 => at as usize,
                    at => return Err(format!("messages.bar_reply is not in a bar: {at:#x}")),
                },
            })
        }
    }
}

fn discords_icon(host: &Host, name: &str) -> Result<u16, String> {
    let key = format!("icon.{name}");
    let number = host.constant(&key)?;
    u16::try_from(number).map_err(|_| format!("{key} is no icon: {number:#x}"))
}

/// Adds a button, to the right of those before it. Only from a plugin's
/// `start`.
pub fn add(host: &Host, button: Button) -> Result<(), String> {
    let icon = match button.icon {
        own_icons::HISTORY => own_icons::history(host).map_or_else(|| discords_icon(host, "Clock"), Ok)?,
        name => discords_icon(host, name)?,
    };
    let action = ACTIONS.into_iter().nth(lock(&BUTTONS).len()).ok_or("too many buttons for messages")?;
    if BAR.get().is_none() {
        let bar = Bar::load(host)?;
        // SAFETY: plugins start before Discord's own code. The hooks stay in,
        // and until there is a button they change nothing. Clicks come first:
        // without that hook there must be no button.
        unsafe {
            host.hook("messages.bar_press", press as Press as usize, &PRESS)?;
            host.hook("messages.bar_react", react as React as usize, &REACT)?;
        }
        let _ = BAR.set(bar);
    }
    lock(&BUTTONS).push(Box::leak(Box::new(Shown { button, icon, action })));
    Ok(())
}

/// Discord adds "Add Reaction" to a bar, or would if the person might react.
unsafe extern "C-unwind" fn react(parent: *mut Node, show: *const u8, context: *const *const Context) -> *mut Node {
    let ours = safely("the buttons", || {
        let (bar, theirs) = (BAR.get()?, unsafe { context.as_ref()?.as_ref()? });
        let message = Message { id: unsafe { *theirs.message.as_ref()? }, may_reply: unsafe { *theirs.model.add(bar.may_reply) } == 1 };
        if message.id == 0 || message.id & MARK != 0 {
            return None;
        }
        let buttons: Vec<&Shown> = lock(&BUTTONS).iter().copied().filter(|b| (b.button.shows)(&message)).collect();
        Some((bar, theirs, message.id | MARK, buttons))
    });
    let mut parent = parent;
    if let Some((bar, theirs, message, buttons)) = ours {
        let context = Context { model: theirs.model, theme: theirs.theme, message: &message, open: &NOTHING_OPEN };
        for Shown { button, icon, action } in buttons {
            // A static text, so there is nothing to free.
            let mut label = SmolStr::new(button.tooltip);
            let child = (bar.button)(&context, button.id.as_ptr(), button.id.len(), *icon, &mut label, *action, 0, 1);
            parent = (bar.add)(parent, child);
        }
    }
    let original: React = std::mem::transmute(REACT.load(Ordering::Acquire));
    original(parent, show, context)
}

/// Someone clicked a button in the bar of a message in a chat, or went to it
/// with Tab and pressed Enter or Space. Discord sends itself the same for all
/// of these and keeps the key from the text box. Only `place` can differ: it is
/// at the pointer, without a size, if Discord does not know where the button is.
unsafe extern "C-unwind" fn press(chat: *const PaneRef, action: u8, message: u64, place: *const [f32; 4], window: *mut Window, app: *mut App) {
    if message & MARK == 0 {
        let original: Press = std::mem::transmute(PRESS.load(Ordering::Acquire));
        return original(chat, action, message, place, window, app);
    }
    let run = safely("a click", || {
        let (bar, pane) = (BAR.get()?, unsafe { chat.as_ref()? }.id);
        let button = lock(&BUTTONS).iter().copied().find(|b| b.action == action)?;
        let there = !window.is_null() && !app.is_null() && unsafe { chat::entity(bar.lookup, app, pane) }.is_some();
        there.then_some((button.button.action, Click { message: message & !MARK, pane, window, app }))
    });
    if let Some((run, click)) = run {
        run(&click);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use crate::shared::chat::testing::{did, lookup, take, APP, PANE_ID, WINDOW, WORLD};
    use std::cell::{Cell, RefCell};

    /// The buttons belong to one test at a time.
    static ONE: Mutex<()> = Mutex::new(());
    const MAY_REPLY: usize = 0x67;
    const THEME: *const c_void = 0x7E as _;
    const MESSAGE: u64 = 1_580_000_000_000_000_000;

    /// An element: every one must end up in another, and only once.
    struct Element {
        taken: Cell<bool>,
        children: RefCell<Vec<String>>,
    }

    thread_local!(static MADE: Cell<i32> = const { Cell::new(0) });

    fn element(child: Option<String>) -> *mut Node {
        MADE.set(MADE.get() + 1);
        Box::into_raw(Box::new(Element { taken: Cell::new(false), children: RefCell::new(child.into_iter().collect()) })).cast()
    }

    unsafe extern "C-unwind" fn button(context: *const Context, name: *const u8, len: usize, icon: u16, label: *mut SmolStr, action: u8, danger: u8, enabled: u8) -> *mut Node {
        let text = |ptr, len| std::str::from_utf8(std::slice::from_raw_parts(ptr, len)).unwrap().to_string();
        // Tag 18h: a static text, which Discord neither counts nor frees.
        let [tag, ptr, text_len] = std::mem::transmute_copy::<SmolStr, [usize; 3]>(&*label);
        assert_eq!((tag as u8, danger, enabled, (*context).theme), (0x18, 0, 1, THEME));
        assert_eq!((*(*context).message, *(*context).open), (MESSAGE | 1 << 63, 0xFF));
        assert_eq!(*(*context).model, 0xAA);
        element(Some(format!("{} {icon} '{}' {action}", text(name, len), text(ptr as *const u8, text_len))))
    }

    unsafe extern "C-unwind" fn add_child(parent: *mut Node, child: *mut Node) -> *mut Node {
        let child = Box::from_raw(child.cast::<Element>());
        MADE.set(MADE.get() - 1);
        let parent_ref = &*parent.cast::<Element>();
        assert!(!parent_ref.taken.get());
        parent_ref.children.borrow_mut().extend(child.children.take());
        parent
    }

    unsafe extern "C-unwind" fn discords_react(parent: *mut Node, show: *const u8, context: *const *const Context) -> *mut Node {
        assert_eq!(*(**context).message, MESSAGE, "Discord's own context is as it was");
        if *show == 1 { add_child(parent, element(Some("react".into()))) } else { parent }
    }

    unsafe extern "C-unwind" fn discords_press(chat: *const PaneRef, action: u8, message: u64, place: *const [f32; 4], window: *mut Window, app: *mut App) {
        assert_eq!(((*chat).id, *place, window, app), (PANE_ID, [1.0; 4], WINDOW, APP));
        did(format!("Discord's {action} on {message}"));
    }

    fn set_up(buttons: Vec<Button>) -> MutexGuard<'static, ()> {
        let one = lock(&ONE);
        BAR.get_or_init(|| Bar { button, add: add_child, lookup, may_reply: MAY_REPLY });
        REACT.store(discords_react as React as usize, Ordering::Release);
        PRESS.store(discords_press as Press as usize, Ordering::Release);
        *lock(&BUTTONS) = buttons.into_iter().zip(ACTIONS).map(|(button, action)| &*Box::leak(Box::new(Shown { button, icon: 38, action }))).collect();
        one
    }

    fn clicked(c: &Click) {
        assert_eq!((c.pane, c.window, c.app), (PANE_ID, WINDOW, APP));
        did(format!("clicked on {}", c.message));
    }

    const FIRST: Button = Button { id: "first", icon: "At", tooltip: "Do it", shows: |m| m.may_reply, action: clicked };
    const SECOND: Button = Button { id: "second", icon: "At", tooltip: "Again", shows: |_| true, action: |_| did("the second") };

    /// What is in the bar of a message, from left to right.
    fn draw(may_reply: u8, may_react: u8, message: u64) -> Vec<String> {
        let mut model = [0u8; 0x90];
        (model[0], model[MAY_REPLY]) = (0xAA, may_reply);
        let context = Context { model: model.as_ptr(), theme: THEME, message: &message, open: &5 };
        let bar = element(None);
        let same = unsafe { react(bar, &may_react, &(&raw const context)) };
        assert_eq!(same, bar);
        let bar = unsafe { Box::from_raw(bar.cast::<Element>()) };
        assert_eq!(MADE.replace(0), 1, "every element was given away once");
        bar.children.take()
    }

    fn click(chat: [u32; 2], action: u8, message: u64, window: *mut Window, app: *mut App) {
        unsafe { press(&PaneRef { id: chat, rest: [5; 7] }, action, message, &[1.0; 4], window, app) }
    }

    #[test]
    fn buttons_come_before_discords() {
        let _one = set_up(vec![FIRST, SECOND]);
        assert_eq!(draw(1, 1, MESSAGE), ["first 38 'Do it' 2", "second 38 'Again' 3", "react"]);
        assert_eq!(draw(1, 0, MESSAGE), ["first 38 'Do it' 2", "second 38 'Again' 3"]);
        assert_eq!(draw(0, 1, MESSAGE), ["second 38 'Again' 3", "react"], "each says for which messages");
        assert_eq!(draw(9, 1, MESSAGE), ["second 38 'Again' 3", "react"], "that is no yes");
    }

    #[test]
    fn a_plugin_that_panics_changes_nothing() {
        let _one = set_up(vec![FIRST, Button { shows: |_| panic!(), ..SECOND }]);
        assert_eq!(draw(1, 1, MESSAGE), ["react"]);
    }

    #[test]
    fn a_click_goes_to_its_button_with_the_real_id() {
        let _one = set_up(vec![FIRST, SECOND]);
        click(PANE_ID, 2, MESSAGE | MARK, WINDOW, APP);
        click(PANE_ID, 3, MESSAGE | MARK, WINDOW, APP);
        assert_eq!(take(), [format!("clicked on {MESSAGE}"), "the second".into()]);
    }

    #[test]
    fn enter_and_space_are_clicks_wherever_the_button_is() {
        let _one = set_up(vec![FIRST]);
        for place in [[640.0, 300.0, 0.0, 0.0], [0.0; 4]] {
            unsafe { press(&PaneRef { id: PANE_ID, rest: [5; 7] }, 2, MESSAGE | MARK, &place, WINDOW, APP) };
            assert_eq!(take(), [format!("clicked on {MESSAGE}")]);
        }
        unsafe { press(&PaneRef { id: PANE_ID, rest: [5; 7] }, 2, MESSAGE | MARK, std::ptr::null(), WINDOW, APP) };
        assert_eq!(take(), [format!("clicked on {MESSAGE}")], "the place is not even read");
    }

    #[test]
    fn discords_clicks_go_to_discord() {
        let _one = set_up(vec![FIRST]);
        click(PANE_ID, 2, MESSAGE, WINDOW, APP);
        assert_eq!(take(), [format!("Discord's 2 on {MESSAGE}")]);
    }

    #[test]
    fn a_marked_id_never_reaches_discord() {
        let _one = set_up(vec![FIRST]);
        click(PANE_ID, 3, MESSAGE | MARK, WINDOW, APP); // no such button
        click(PANE_ID, 2, MESSAGE | MARK, std::ptr::null_mut(), APP);
        click(PANE_ID, 2, MESSAGE | MARK, WINDOW, std::ptr::null_mut());
        unsafe { press(std::ptr::null(), 2, MESSAGE | MARK, &[1.0; 4], WINDOW, APP) };
        WORLD.with_borrow_mut(|w| w.alive = false);
        click(PANE_ID, 2, MESSAGE | MARK, WINDOW, APP); // the chat is gone
        assert_eq!(take(), [""; 0]);
    }

    #[test]
    fn adding_needs_everything() {
        let _one = set_up(vec![]);
        let roles: Vec<(&str, &[u8])> = NEEDS.iter().map(|r| (*r, &[0x48, 0x89, 0xC8][..])).collect();
        for missing in ["messages.bar_button", "messages.bar_add", "messages.lookup"] {
            let (mut report, base) = image(&roles.iter().copied().filter(|r| r.0 != missing).collect::<Vec<_>>());
            report.constants.insert("messages.bar_reply".into(), 0x67);
            assert!(Bar::load(&Host { report: &report, base }).err().unwrap().contains(missing));
        }
        let (mut report, base) = image(&roles);
        for at in [None, Some(0x100)] {
            report.constants.extend(at.map(|at| ("messages.bar_reply".to_string(), at)));
            assert!(Bar::load(&Host { report: &report, base }).err().unwrap().contains("bar_reply"));
        }
        assert!(add(&Host { report: &report, base }, FIRST).unwrap_err().contains("icon.At"));
        report.constants.insert("icon.At".into(), 0x1_0000);
        assert!(add(&Host { report: &report, base }, FIRST).unwrap_err().contains("icon.At"));
        assert!(add(&Host { report: &report, base }, Button { icon: own_icons::HISTORY, ..FIRST }).unwrap_err().contains("icon.Clock"), "in its place");
        report.constants.insert("icon.At".into(), 38);
        let host = Host { report: &report, base };
        for _ in ACTIONS {
            add(&host, FIRST).unwrap();
        }
        assert!(add(&host, FIRST).unwrap_err().contains("too many"));
    }
}
