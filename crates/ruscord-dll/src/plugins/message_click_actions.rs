//! MessageClickActions: a double-click on a message edits it, or replies to it.
//!
//! Each message row gets one more mouse-down listener, made and stored just
//! like Discord's own. What the click then does is Discord's own code too:
//! the "Edit" and "Reply" buttons of the message.
//!
//! Discord selects the word under a double-click for the whole window at once,
//! and lets the click go on, so both happen, as in the original.

use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_SHIFT};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursor, LoadCursorW, IDC_ARROW, IDC_IBEAM};

use super::options::Opt;
use super::{Origin, Plugin};
use crate::host::Host;
use crate::shared::chat::{self, place, App, Chat, Div, OfRow, PaneRef, Window};

static EDIT: Opt = Opt::switch("edit", "Double Click To Edit", "Double-click your own message to edit it.", true);
static REPLY: Opt = Opt::switch("reply", "Double Click To Reply", "Double-click someone else's message to reply to it.", true);
static ON_TEXT: Opt = Opt::switch("on-text", "Also On Text", "When off, a double-click on text only selects the word.", true);
static MODIFIER: Opt = Opt::switch("modifier", "Require Modifier", "Only while Shift or Ctrl is held down.", false);

pub const MESSAGE_CLICK_ACTIONS: Plugin = Plugin {
    id: "message-click-actions",
    name: "MessageClickActions",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/messageClickActions", &["V (Vendicated)"]),
    description: "Double-click a message to edit it if it is yours, or to reply if it is not. On text this also selects the word. Double-clicks on links and pictures do what they always did.",
    needs: &[
        "messages.wrap_row",
        "messages.row_data",
        "messages.pending",
        "messages.pane_clone",
        "messages.pane_drop",
        "messages.interactivity",
        "messages.alloc",
        "messages.grow",
        "messages.hovered",
        "messages.edit",
        "messages.reply",
        "messages.lookup",
        "messages.find",
        "messages.drop_message",
        "messages.window_state",
        "messages.store",
        "messages.lock",
        "messages.unlock",
        "messages.allowed",
    ],
    notice: None,
    options: &[&EDIT, &REPLY, &ON_TEXT, &MODIFIER],
    start,
    status: Some(status),
};

type Interactivity = unsafe extern "C-unwind" fn(*mut Div) -> *mut u8;
type Alloc = unsafe extern "C-unwind" fn(usize, usize) -> *mut c_void;
type Grow = unsafe extern "C-unwind" fn(*mut Listeners);
type Hovered = unsafe extern "C-unwind" fn(*const c_void, *mut Window) -> bool;

/// What the listener keeps.
#[repr(C)]
struct Clicked {
    pane: PaneRef,
    message: u64,
}

/// Discord's list of mouse-down listeners.
#[repr(C)]
struct Listeners {
    cap: usize,
    ptr: *mut (*mut c_void, *const Vtable),
    len: usize,
}

#[repr(C)]
struct Vtable {
    drop: usize,
    size: usize,
    align: usize,
    calls: [Listener; 3],
}

type Listener = unsafe extern "C-unwind" fn(*const Clicked, *const MouseDown, u8, *const c_void, *mut Window, *mut App);

#[repr(C)]
struct MouseDown {
    position: [f32; 2],
    click_count: usize,
    button: u8,
}

const BUBBLE: u8 = 0;
const LEFT: u8 = 2;

/// Discord's functions, and where things are in its structs.
struct Discord {
    chat: Chat,
    pending: OfRow,
    interactivity: Interactivity,
    alloc: Alloc,
    grow: Grow,
    hovered: Hovered,
    vtable: Vtable,
    mouse_down: usize,
    /// What the pointer is on, if a click there is for nothing else.
    over: fn() -> Option<Over>,
    /// Whether Shift or Ctrl is down.
    modifier: fn() -> bool,
}

/// Null until the start. Never freed.
static DISCORD: AtomicPtr<Discord> = AtomicPtr::new(std::ptr::null_mut());
static EDITS: AtomicUsize = AtomicUsize::new(0);
static REPLIES: AtomicUsize = AtomicUsize::new(0);

fn status() -> String {
    format!("started {} edits and {} replies", EDITS.load(Ordering::Relaxed), REPLIES.load(Ordering::Relaxed))
}

fn vtable(drop: usize) -> Vtable {
    Vtable { drop, size: size_of::<Clicked>(), align: align_of::<Clicked>(), calls: [on_down; 3] }
}

fn start(host: &Host) -> Result<(), String> {
    let chat = Chat::find(host)?;
    // SAFETY: the types are those of the roles, from Discord's own code.
    let discord = unsafe {
        Discord {
            pending: host.call("messages.pending")?,
            interactivity: host.call("messages.interactivity")?,
            alloc: host.call("messages.alloc")?,
            grow: host.call("messages.grow")?,
            hovered: host.call("messages.hovered")?,
            vtable: vtable(chat.pane_drop as usize),
            mouse_down: place(host, "messages.mouse_down")?,
            over,
            modifier,
            chat,
        }
    };
    DISCORD.store(Box::into_raw(Box::new(discord)), Ordering::Release);
    chat::on_row(host, on_row)
}

fn discord() -> Option<&'static Discord> {
    // SAFETY: null, or a box that is never freed.
    unsafe { DISCORD.load(Ordering::Acquire).as_ref() }
}

// Nothing of ours below can panic: no indexing, no arithmetic that overflows,
// no allocation. A panic of Discord's own passes through, as it does in the
// functions that Discord uses the same way.

unsafe fn on_row(row: *mut Div, row_cx: *const c_void, message: u64) {
    if let Some(d) = discord() {
        d.listen(row, row_cx, message);
    }
}

impl Discord {
    /// Adds our listener to a row, in memory that Discord then owns.
    unsafe fn listen(&'static self, row: *mut Div, row_cx: *const c_void, message: u64) {
        if (self.pending)(row_cx) != 0 {
            return;
        }
        let pane = self.chat.pane_of(row_cx);
        let clicked: *mut Clicked = (self.alloc)(size_of::<Clicked>(), align_of::<Clicked>()).cast();
        if clicked.is_null() {
            return;
        }
        (self.chat.pane_clone)(&raw mut (*clicked).pane, pane);
        (&raw mut (*clicked).message).write(message);
        let list: *mut Listeners = (self.interactivity)(row).add(self.mouse_down).cast();
        if (*list).len == (*list).cap {
            (self.grow)(list);
        }
        (*list).ptr.add((*list).len).write((clicked.cast(), &self.vtable));
        (*list).len += 1;
    }

    /// What a double-click on this message does, if anything.
    unsafe fn choose(&self, clicked: &Clicked, window: *mut Window, app: *mut App) -> Option<Choice> {
        let pane = self.chat.entity(app, clicked.pane.id)?;
        if self.chat.is_editing(pane) {
            return None;
        }
        let may = self.chat.may(pane, clicked.message, window, app)?;
        if may.edit {
            EDIT.on().then_some(Choice::Edit)
        } else {
            (may.reply && REPLY.on()).then_some(Choice::Reply)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Over {
    Nothing,
    Text,
}

enum Choice {
    Edit,
    Reply,
}

/// A mouse button goes down somewhere in the window. Runs for every row.
unsafe extern "C-unwind" fn on_down(clicked: *const Clicked, event: *const MouseDown, phase: u8, hitbox: *const c_void, window: *mut Window, app: *mut App) {
    if phase != BUBBLE || (*event).button != LEFT || (*event).click_count != 2 {
        return;
    }
    let Some(d) = discord().filter(|d| (d.hovered)(hitbox, window)) else { return };
    // Links, pictures and buttons have another pointer. They get the click
    // too, and it must not mean two things.
    let Some(over) = (d.over)() else { return };
    if over == Over::Text && !ON_TEXT.on() || MODIFIER.on() && !(d.modifier)() {
        return;
    }
    let clicked = &*clicked;
    let (done, count) = match d.choose(clicked, window, app) {
        Some(Choice::Edit) => (d.chat.edit(&clicked.pane, clicked.message, window, app), &EDITS),
        Some(Choice::Reply) => (d.chat.reply(&clicked.pane, clicked.message, window, app), &REPLIES),
        None => return,
    };
    if done {
        count.fetch_add(1, Ordering::Relaxed);
    }
}

/// From the pointer: the plain arrow, or the bar that text has. Discord uses
/// those of Windows, and each is the same object everywhere.
fn over() -> Option<Over> {
    // SAFETY: neither call takes memory from us.
    unsafe {
        let now = GetCursor();
        let is = |name| !now.is_null() && now == LoadCursorW(std::ptr::null_mut(), name);
        if is(IDC_ARROW) { Some(Over::Nothing) } else { is(IDC_IBEAM).then_some(Over::Text) }
    }
}

fn modifier() -> bool {
    // SAFETY: takes no memory. The highest bit is set while the key is down.
    [VK_SHIFT, VK_CONTROL].iter().any(|&key| unsafe { GetKeyState(key as i32) } < 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use crate::shared::chat::testing::*;
    use std::cell::Cell;
    use std::sync::{Mutex, MutexGuard, PoisonError};

    /// The statics belong to one test at a time.
    static ONE: Mutex<()> = Mutex::new(());

    const ID: u64 = 1_000_000_000_000_000_001;
    const LIST: usize = 0x198;

    thread_local! {
        static PENDING: Cell<bool> = const { Cell::new(false) };
        static HOVERED: Cell<bool> = const { Cell::new(true) };
        static OVER: Cell<Option<Over>> = const { Cell::new(None) };
        static HELD: Cell<bool> = const { Cell::new(false) };
    }

    /// An element: its listeners at `LIST`.
    #[repr(C)]
    struct Element {
        before: [u8; LIST],
        listeners: Listeners,
    }

    const HITBOX: *const c_void = 0x7000 as _;

    unsafe extern "C-unwind" fn pending(_: *const c_void) -> usize {
        PENDING.get() as usize
    }
    unsafe extern "C-unwind" fn interactivity(div: *mut Div) -> *mut u8 {
        div.cast()
    }
    unsafe extern "C-unwind" fn alloc(size: usize, align: usize) -> *mut c_void {
        did(format!("alloc {size:#x} {align}"));
        std::alloc::alloc(std::alloc::Layout::from_size_align(size, align).unwrap()).cast()
    }
    unsafe extern "C-unwind" fn no_memory(_: usize, _: usize) -> *mut c_void {
        std::ptr::null_mut()
    }
    unsafe extern "C-unwind" fn grow(list: *mut Listeners) {
        did("grow");
        let l = &mut *list;
        let mut bigger = Vec::with_capacity(l.cap + 4);
        for n in 0..l.len {
            bigger.push(l.ptr.add(n).read());
        }
        let mut bigger = std::mem::ManuallyDrop::new(bigger);
        (l.cap, l.ptr) = (bigger.capacity(), bigger.as_mut_ptr());
    }
    unsafe extern "C-unwind" fn hovered(hitbox: *const c_void, window: *mut Window) -> bool {
        assert_eq!((hitbox, window), (HITBOX, WINDOW));
        HOVERED.get()
    }
    fn fakes() -> Discord {
        Discord {
            chat: chat(),
            pending,
            interactivity,
            alloc,
            grow,
            hovered,
            vtable: vtable(0xD40F),
            mouse_down: LIST,
            over: || OVER.get(),
            modifier: || HELD.get(),
        }
    }

    fn set_up(change: impl FnOnce(&mut Discord)) -> MutexGuard<'static, ()> {
        let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        let mut d = fakes();
        change(&mut d);
        DISCORD.store(Box::into_raw(Box::new(d)), Ordering::Release);
        WORLD.set(World::new());
        for (what, at_first) in [(&PENDING, false), (&HOVERED, true), (&HELD, false)] {
            what.set(at_first);
        }
        OVER.set(Some(Over::Nothing));
        for opt in MESSAGE_CLICK_ACTIONS.options {
            opt.set_json(&(opt.key != "modifier").into());
        }
        one
    }

    /// Draws a row on an element with room for `room` listeners.
    fn draw(room: usize) -> Element {
        let row = row_in(PANE_ID);
        let mut list = std::mem::ManuallyDrop::new(Vec::with_capacity(room));
        let mut e = Element { before: [0; LIST], listeners: Listeners { cap: room, ptr: list.as_mut_ptr(), len: 0 } };
        unsafe { on_row(&mut e as *mut Element as _, &row as *const RowData as _, ID) };
        e
    }

    #[test]
    fn every_row_gets_a_listener() {
        let _one = set_up(|_| {});
        for room in [0, 3] {
            let e = draw(room);
            let grows = ["grow"].iter().filter(|_| room == 0);
            let expected: Vec<&str> = ["alloc 0x48 8", "clone"].iter().chain(grows).copied().collect();
            assert_eq!(take(), expected);
            assert_eq!(e.listeners.len, 1);
            let (data, vtable) = unsafe { e.listeners.ptr.read() };
            let (clicked, vtable) = unsafe { (&*(data as *const Clicked), &*vtable) };
            assert_eq!((clicked.pane.id, clicked.pane.rest, clicked.message), (PANE_ID, [5; 7], ID));
            // Discord frees it with its own function for such a pair.
            assert_eq!((vtable.drop, vtable.size, vtable.align), (0xD40F, 0x48, 8));
        }
    }

    #[test]
    fn listeners_that_are_there_stay() {
        let _one = set_up(|_| {});
        let mut e = draw(0);
        let first = unsafe { e.listeners.ptr.read() };
        let row = row_in(PANE_ID);
        let at = &mut e as *mut Element as *mut Div;
        for _ in 0..8 {
            unsafe { on_row(at, &row as *const RowData as _, ID) };
        }
        assert_eq!((e.listeners.len, unsafe { e.listeners.ptr.read() }.0), (9, first.0));
    }

    #[test]
    fn rows_without_a_message_stay_as_they_are() {
        let _one = set_up(|_| {});
        PENDING.set(true);
        assert_eq!(draw(1).listeners.len, 0, "it is still being sent");
        assert_eq!(take(), [""; 0]);
    }

    #[test]
    fn no_memory_means_no_listener() {
        let _one = set_up(|d| d.alloc = no_memory);
        assert_eq!(draw(1).listeners.len, 0);
    }

    #[test]
    fn before_the_start_rows_stay_as_they_are() {
        let _one = set_up(|_| {});
        DISCORD.store(std::ptr::null_mut(), Ordering::Release);
        assert_eq!(draw(1).listeners.len, 0);
    }

    const DOUBLE: MouseDown = MouseDown { position: [1.0, 2.0], click_count: 2, button: LEFT };

    /// Clicks on a drawn row. Says what that did.
    fn click(event: &MouseDown, phase: u8, change: impl FnOnce(&mut World)) -> Vec<String> {
        let e = draw(1);
        WORLD.with_borrow_mut(|w| {
            *w = World::new();
            change(w);
        });
        assert_eq!(e.listeners.len, 1);
        let (data, vtable) = unsafe { e.listeners.ptr.read() };
        for listener in unsafe { (*vtable).calls } {
            take();
            unsafe { listener(data.cast(), event, phase, HITBOX, WINDOW, APP) };
        }
        take()
    }

    fn double_click(change: impl FnOnce(&mut World)) -> Vec<String> {
        click(&DOUBLE, BUBBLE, change)
    }

    #[test]
    fn a_double_click_edits_or_replies() {
        let _one = set_up(|_| {});
        // The message is copied and freed, and nothing is locked when it acts.
        let first = ["find 1000000000000000001", "lock", "unlock", "drop message"];
        let then = |last: &'static str| [&first[..], &[last]].concat();
        let (edits, replies) = (EDITS.load(Ordering::Relaxed), REPLIES.load(Ordering::Relaxed));
        assert_eq!(double_click(|w| w.may = |_| (true, true)), then("edit 1000000000000000001"));
        assert_eq!(double_click(|w| w.may = |_| (true, false)), then("edit 1000000000000000001"));
        assert_eq!(double_click(|w| w.may = |_| (false, true)), then("reply 1000000000000000001"));
        assert_eq!(double_click(|w| w.may = |_| (false, false)), first);
        // `click` calls all three slots.
        assert_eq!((EDITS.load(Ordering::Relaxed) - edits, REPLIES.load(Ordering::Relaxed) - replies), (6, 3));
        assert_eq!(status(), format!("started {} edits and {} replies", edits + 6, replies + 3));
    }

    #[test]
    fn other_clicks_do_nothing() {
        let _one = set_up(|_| {});
        for (what, event) in [
            ("single", MouseDown { click_count: 1, ..DOUBLE }),
            ("triple", MouseDown { click_count: 3, ..DOUBLE }),
            ("right", MouseDown { button: 3, ..DOUBLE }),
            ("middle", MouseDown { button: 4, ..DOUBLE }),
            ("back", MouseDown { button: 0, ..DOUBLE }),
        ] {
            assert_eq!(click(&event, BUBBLE, |_| {}), [""; 0], "{what}");
        }
        assert_eq!(click(&DOUBLE, 1, |_| {}), [""; 0], "on its way down");
        HOVERED.set(false);
        assert_eq!(double_click(|_| {}), [""; 0], "elsewhere");
    }

    #[test]
    fn links_and_pictures_have_another_pointer() {
        let _one = set_up(|_| {});
        OVER.set(None);
        assert_eq!(double_click(|_| {}), [""; 0]);
    }

    #[test]
    fn text_counts_unless_the_person_wants_only_the_word() {
        let _one = set_up(|_| {});
        OVER.set(Some(Over::Text));
        assert!(!double_click(|_| {}).is_empty());
        ON_TEXT.set_json(&false.into());
        assert_eq!(double_click(|_| {}), [""; 0]);
        OVER.set(Some(Over::Nothing));
        assert!(!double_click(|_| {}).is_empty());
    }

    #[test]
    fn each_action_can_be_off() {
        let _one = set_up(|_| {});
        let acts = |may| {
            let last = double_click(|w| w.may = may).pop().unwrap();
            last.starts_with("edit") || last.starts_with("reply")
        };
        EDIT.set_json(&false.into());
        assert!(!acts(|_| (true, true)), "no reply to oneself instead");
        assert!(acts(|_| (false, true)));
        EDIT.set_json(&true.into());
        REPLY.set_json(&false.into());
        assert!(acts(|_| (true, true)) && !acts(|_| (false, true)));
    }

    #[test]
    fn a_modifier_can_be_required() {
        let _one = set_up(|_| {});
        MODIFIER.set_json(&true.into());
        assert_eq!(double_click(|_| {}), [""; 0]);
        HELD.set(true);
        assert!(!double_click(|_| {}).is_empty());
    }

    #[test]
    fn a_message_or_chat_that_is_gone_does_nothing() {
        let _one = set_up(|_| {});
        assert_eq!(double_click(|w| w.alive = false), [""; 0]);
        // Without a message there is nothing to free.
        assert_eq!(double_click(|w| w.found = false), ["find 1000000000000000001"]);
    }

    #[test]
    fn an_open_edit_is_never_lost() {
        let _one = set_up(|_| {});
        assert_eq!(double_click(|w| w.editing = 1), [""; 0]);
        assert_eq!(double_click(|w| w.borrow = -1), [""; 0], "it is being changed right now");
        assert!(!double_click(|w| w.borrow = 1).is_empty(), "others may be reading");
    }

    #[test]
    fn an_error_is_not_counted() {
        let _one = set_up(|_| {});
        let before = status();
        assert_eq!(double_click(|w| w.act_fails = true).last().unwrap(), "edit 1000000000000000001");
        assert_eq!(status(), before);
    }

    #[test]
    fn the_pointer_is_compared_with_those_of_windows() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SetCursor, IDC_HAND};
        let with = |name| unsafe {
            SetCursor(if name == std::ptr::null() { std::ptr::null_mut() } else { LoadCursorW(std::ptr::null_mut(), name) });
            over()
        };
        assert_eq!((with(IDC_ARROW), with(IDC_IBEAM)), (Some(Over::Nothing), Some(Over::Text)));
        assert_eq!((with(IDC_HAND), with(std::ptr::null())), (None, None), "a link, and hidden");
    }

    #[test]
    fn start_needs_every_function_and_place() {
        let _one = set_up(|_| {});
        let _rows = no_rows();
        let functions: Vec<(&str, &[u8])> = MESSAGE_CLICK_ACTIONS.needs.iter().map(|&n| (n, &[][..])).collect();
        let places = [("messages.pane", 0x108), ("messages.mouse_down", 0x198), ("messages.chat", 0x1AC8), ("messages.editing", 0x1CB8)];
        let report = |change: &dyn Fn(&mut ruscord_scan::report::ScanReport)| {
            let (mut report, base) = image(&functions);
            report.constants.extend(places.map(|(n, v)| (n.to_string(), v)));
            change(&mut report);
            (report, base)
        };
        let first = |base: usize| unsafe { *(base as *const u8) };
        for (name, _) in places {
            for bad in [None, Some(0x10_0000), Some(0x19B)] {
                let (report, base) = report(&|r| {
                    r.constants.remove(name);
                    r.constants.extend(bad.map(|b| (name.to_string(), b)));
                });
                let e = start(&Host { report: &report, base }).unwrap_err();
                assert!(e.contains(name), "{e}");
                assert_eq!(first(base), 0x90, "not hooked");
            }
        }
        let (report, base) = report(&|_| {});
        start(&Host { report: &report, base }).unwrap();
        assert_eq!(first(base), 0xFF, "hooked");
        let d = discord().unwrap();
        assert_eq!(d.mouse_down, 0x198);
        let at = |role: &str| base + 32 * MESSAGE_CLICK_ACTIONS.needs.iter().position(|n| *n == role).unwrap();
        assert_eq!(d.hovered as usize, at("messages.hovered"));
        assert_eq!(d.vtable.drop, at("messages.pane_drop"));
    }
}
