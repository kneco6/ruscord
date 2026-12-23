//! QuickReply: Ctrl+Up and Ctrl+Down choose the message to reply to, with
//! Discord's own "Reply". With Shift they choose the one of the person's own
//! messages to edit, with Discord's own "Edit".
//!
//! "Edit" brings the message into view by itself. After "Reply" the pane's own
//! jump does, which stays where it is if all of the message is in view.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

use super::{Origin, Plugin};
use crate::host::Host;
use crate::shared::chat::{self, place, App, Chat, Div, PaneRef, Window};
use crate::shared::keys::{self, Press, Shortcut};

pub const QUICK_REPLY: Plugin = Plugin {
    id: "quick-reply",
    name: "QuickReply",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/quickReply", &["fawn", "V (Vendicated)", "pylix"]),
    description: "Ctrl+Up replies to the newest message and then to older ones; Ctrl+Down goes back. With Shift you edit your own messages instead; going on to the next one drops changes you did not save. It only reaches messages that are already loaded.",
    needs: &[
        "messages.wrap_row",
        "messages.row_data",
        "messages.pane_clone",
        "messages.pane_drop",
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
        "messages.keys",
        "messages.pending_reply",
        "messages.clear_reply",
        "messages.cancel_edit",
        "messages.focus_text",
        "navigation.show",
    ],
    notice: None,
    options: &[],
    start,
    status: Some(status),
};

/// The app, and then the weak reference to what is being changed.
type Context = [u64; 8];
type PendingReply = unsafe extern "C-unwind" fn(*mut Reply, *const u8, *const Context) -> *mut Reply;
type ClearReply = unsafe extern "C-unwind" fn(*const u8, *const Context);
type CancelEdit = ClearReply;
/// The state of a text box.
type FocusText = unsafe extern "C-unwind" fn(*const u8, *mut Window, *mut App);
/// Pane, its channel, message, whether to the top, whether without a flash.
type Show = unsafe extern "C-unwind" fn(*const u8, u64, u64, u8, u8, *const Context);

/// What the next message replies to. Plain data; the first half word is
/// `NOTHING` if there is none.
#[repr(C)]
struct Reply([u64; 8]);

const NOTHING: u32 = u32::MAX;
/// The word with the message's id.
const MESSAGE: usize = 4;

/// Discord's functions, and where things are in its structs.
struct Discord {
    chat: Chat,
    pending_reply: PendingReply,
    clear_reply: ClearReply,
    cancel_edit: CancelEdit,
    focus_text: FocusText,
    show: Show,
    /// In the window: the id of what has the focus.
    focus: usize,
    /// In a pane: the id of its text box, and in that its focus id.
    text_box: usize,
    text_box_focus: usize,
    /// In a pane: the id of its list. In that: the rows. In a row: its message.
    list: usize,
    rows: usize,
    row_id: usize,
}

static DISCORD: OnceLock<Discord> = OnceLock::new();
static CHOSEN: AtomicUsize = AtomicUsize::new(0);

const UP: Shortcut = Shortcut { key: "up", ctrl: true, alt: false, shift: false };
const DOWN: Shortcut = Shortcut { key: "down", ..UP };
const EDIT_UP: Shortcut = Shortcut { shift: true, ..UP };
const EDIT_DOWN: Shortcut = Shortcut { shift: true, ..DOWN };

#[derive(Clone, Copy, PartialEq)]
enum What {
    Reply,
    Edit,
}

fn status() -> String {
    format!("chose a message {} times", CHOSEN.load(Ordering::Relaxed))
}

/// Chats kept in mind; more are never open at once.
const CHATS: usize = 16;
/// How many messages one key press goes past that it can not choose.
const TRIES: usize = 500;

fn start(host: &Host) -> Result<(), String> {
    // SAFETY: the types are those of the roles, from Discord's own code.
    let discord = unsafe {
        Discord {
            chat: Chat::find(host)?,
            pending_reply: host.call("messages.pending_reply")?,
            clear_reply: host.call("messages.clear_reply")?,
            cancel_edit: host.call("messages.cancel_edit")?,
            focus_text: host.call("messages.focus_text")?,
            show: host.call("navigation.show")?,
            focus: place(host, "messages.focus")?,
            text_box: place(host, "messages.text_box")?,
            text_box_focus: place(host, "messages.text_box_focus")?,
            list: place(host, "messages.list")?,
            rows: place(host, "messages.rows")?,
            row_id: place(host, "messages.row_id")?,
        }
    };
    DISCORD.get_or_init(|| discord);
    chat::on_row(host, on_row)?;
    keys::on(host, UP, |press| on_key(press, What::Reply, true))?;
    keys::on(host, DOWN, |press| on_key(press, What::Reply, false))?;
    keys::on(host, EDIT_UP, |press| on_key(press, What::Edit, true))?;
    keys::on(host, EDIT_DOWN, |press| on_key(press, What::Edit, false))
}

unsafe fn on_row(_: *mut Div, row_cx: *const c_void, _: u64) {
    if let Some(d) = DISCORD.get() {
        d.remember(row_cx);
    }
}

fn on_key(press: &Press, what: What, up: bool) -> bool {
    // SAFETY: `keys` gives the window and the app of the key, on their thread.
    DISCORD.get().is_some_and(|d| unsafe { d.step(press.window.cast(), press.window, press.app, what, up) })
}

thread_local! {
    /// The chats whose messages were drawn, the latest one last. Discord's weak
    /// references: they do not keep a chat open.
    static SEEN: RefCell<Vec<Box<PaneRef>>> = const { RefCell::new(Vec::new()) };
    /// The chat whose text box had the focus at the last key press, and its
    /// window. The next key goes there too: an edit has a text box of its own.
    static LAST: Cell<([u32; 2], *mut Window)> = const { Cell::new(([0; 2], std::ptr::null_mut())) };
}

impl Discord {
    /// Remembers the chat of a row.
    unsafe fn remember(&self, row_cx: *const c_void) {
        let pane = self.chat.pane_of(row_cx);
        let id = (*pane).id;
        let known = SEEN.with_borrow_mut(|seen| {
            let at = seen.iter().rposition(|p| p.id == id);
            if let Some(at) = at.filter(|at| at + 1 < seen.len()) {
                let latest = seen.remove(at);
                seen.push(latest);
            }
            at.is_some()
        });
        if known {
            return;
        }
        let mut copy = Box::new(MaybeUninit::<PaneRef>::uninit());
        (self.chat.pane_clone)(copy.as_mut_ptr(), pane);
        let copy = copy.assume_init();
        let oldest = SEEN.with_borrow_mut(|seen| {
            seen.push(copy);
            (seen.len() > CHATS).then(|| seen.remove(0))
        });
        oldest.into_iter().for_each(|p| self.forget(p));
    }

    unsafe fn forget(&self, mut pane: Box<PaneRef>) {
        (self.chat.pane_drop)(&mut *pane);
    }

    /// The chat whose text box has this focus. Forgets the ones that are gone.
    unsafe fn focused(&self, app: *mut App, focus: [u32; 2]) -> Option<(*const PaneRef, *const u8)> {
        // Nothing is borrowed while Discord's code runs. The boxes stay where
        // they are, and only this thread changes the list.
        let seen: Vec<*const PaneRef> = SEEN.with_borrow(|seen| seen.iter().rev().map(|p| &**p as *const PaneRef).collect());
        let mut found = None;
        for pane in seen {
            let Some(state) = self.chat.entity(app, (*pane).id) else {
                let gone = SEEN.with_borrow_mut(|seen| seen.iter().position(|p| std::ptr::eq(&**p, pane)).map(|at| seen.remove(at)));
                gone.into_iter().for_each(|p| self.forget(p));
                continue;
            };
            let text_box = self.chat.entity(app, state.add(self.text_box).cast::<[u32; 2]>().read());
            if found.is_none() && text_box.is_some_and(|t| t.add(self.text_box_focus).cast::<[u32; 2]>().read() == focus) {
                found = Some((pane, state));
            }
        }
        found
    }

    /// The chat that a key press in this window is for.
    unsafe fn chosen(&self, app: *mut App, focus: [u32; 2], window: *mut Window) -> Option<(*const PaneRef, *const u8)> {
        let focused = self.focused(app, focus).filter(|_| focus[0] != 0);
        if let Some((pane, _)) = focused {
            LAST.set(((*pane).id, window));
            return focused;
        }
        let (id, _) = Some(LAST.get()).filter(|last| last.1 == window)?;
        let pane = SEEN.with_borrow(|seen| seen.iter().find(|p| p.id == id).map(|p| &**p as *const PaneRef))?;
        Some((pane, self.chat.entity(app, id)?))
    }

    /// The message next to `from`: the closest older one, or newer one. The
    /// newest if there is no `from`. Ids grow with time.
    unsafe fn next(&self, app: *mut App, pane: *const u8, from: Option<u64>, up: bool) -> Option<u64> {
        let list = self.chat.entity(app, pane.add(self.list).cast::<[u32; 2]>().read())?;
        let (rows, count) = list.add(self.rows).cast::<(*const *const u8, usize)>().read();
        let ids = (0..count).map(|n| rows.add(n).read().add(self.row_id).cast::<u64>().read());
        match (from, up) {
            (None, _) => ids.max(),
            (Some(from), true) => ids.filter(|&id| id < from).max(),
            (Some(from), false) => ids.filter(|&id| id > from).min(),
        }
    }

    /// One key press. False if it changed nothing: then Discord gets the key.
    unsafe fn step(&self, focus_in: *const u8, window: *mut Window, app: *mut App, what: What, up: bool) -> bool {
        let focus = focus_in.add(self.focus).cast::<[u32; 2]>().read();
        let Some((pane_ref, pane)) = self.chosen(app, focus, window) else { return false };

        let mut cx: Context = [app as u64; 8];
        cx[1..].copy_from_slice(&pane_ref.cast::<[u64; 7]>().read());
        let mut at = match what {
            What::Reply => self.replies_to(pane, &cx),
            What::Edit => self.chat.edited(pane),
        };
        if at.is_none() && (!up || what == What::Edit && self.chat.is_editing(pane)) {
            return false;
        }
        for _ in 0..TRIES {
            let Some(next) = self.next(app, pane, at, up) else {
                match what {
                    _ if up => {}
                    What::Reply => (self.clear_reply)(pane, &cx),
                    What::Edit => self.end_edit(pane, &cx, window, app),
                }
                return !up;
            };
            let may = self.chat.may(pane, next, window, app);
            if may.is_some_and(|may| if what == What::Edit { may.edit } else { may.reply }) {
                return self.choose(&*pane_ref, &cx, next, window, app, what);
            }
            at = Some(next);
        }
        false
    }

    /// The message that the next one replies to.
    unsafe fn replies_to(&self, pane: *const u8, cx: &Context) -> Option<u64> {
        let mut reply = Reply([u64::MAX; 8]);
        (self.pending_reply)(&mut reply, pane, cx);
        (reply.0[0] as u32 != NOTHING).then_some(reply.0[MESSAGE])
    }

    unsafe fn choose(&self, pane: &PaneRef, cx: &Context, message: u64, window: *mut Window, app: *mut App, what: What) -> bool {
        let done = match what {
            What::Reply => self.chat.reply(pane, message, window, app),
            What::Edit => self.chat.edit(pane, message, window, app),
        };
        if !done {
            return false;
        }
        CHOSEN.fetch_add(1, Ordering::Relaxed);
        if what == What::Reply {
            self.bring_into_view(pane.id, cx, message, app);
        }
        true
    }

    /// Discord's own jump, as after an edit was saved: it does not flash.
    unsafe fn bring_into_view(&self, pane: [u32; 2], cx: &Context, message: u64, app: *mut App) {
        let Some(pane) = self.chat.entity(app, pane) else { return };
        // The pane starts with its channel, if it has one.
        let (some, channel) = pane.cast::<(u64, u64)>().read();
        if some == 1 {
            (self.show)(pane, channel, message, 0, 1, cx);
        }
    }

    /// Drops the edit, and with it the text box that has the focus.
    unsafe fn end_edit(&self, pane: *const u8, cx: &Context, window: *mut Window, app: *mut App) {
        (self.cancel_edit)(pane, cx);
        let text_box = pane.add(self.text_box).cast::<[u32; 2]>().read();
        if let Some(text_box) = self.chat.entity(app, text_box) {
            (self.focus_text)(text_box, window, app);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use crate::shared::chat::testing::*;
    use crate::shared::keys::testing::{no_keys, shortcuts};
    use std::cell::Cell;

    const FOCUS: usize = 0x18;
    const TEXT_BOX: usize = 0x40;
    const TEXT_BOX_FOCUS: usize = 0x20;
    const LIST: usize = 0x48;
    const ROWS: usize = 0x18;
    const ROW_ID: usize = 0x28;
    const FOCUSED: [u32; 2] = [21, 5];
    const TEXT_BOX_ID: [u32; 2] = [31, 1];
    const LIST_ID: [u32; 2] = [32, 1];

    const CHANNEL: u64 = 900;
    const EDIT_FOCUS: [u32; 2] = [23, 1];

    thread_local!(static PENDING: Cell<Option<u64>> = const { Cell::new(None) });

    fn check(pane: *const u8, cx: *const Context) {
        let cx = unsafe { &*cx };
        assert_eq!(pane, WORLD.with_borrow(|w| w.pane.as_ptr().cast()));
        assert_eq!(cx[..3], [APP as u64, 7 | 3 << 32, 5]);
    }
    unsafe extern "C-unwind" fn pending_reply(out: *mut Reply, pane: *const u8, cx: *const Context) -> *mut Reply {
        check(pane, cx);
        // Discord leaves the rest as it is.
        (*out).0 = [0xDEAD; 8];
        match PENDING.get() {
            Some(id) => ((*out).0[0], (*out).0[MESSAGE]) = (2, id),
            None => (*out).0[0] = u64::MAX,
        }
        out
    }
    unsafe extern "C-unwind" fn clear_reply(pane: *const u8, cx: *const Context) {
        check(pane, cx);
        did("clear");
    }
    unsafe extern "C-unwind" fn cancel_edit(pane: *const u8, cx: *const Context) {
        check(pane, cx);
        did("cancel");
    }
    unsafe extern "C-unwind" fn focus_text(text_box: *const u8, window: *mut Window, app: *mut App) {
        assert_eq!((text_box.add(TEXT_BOX_FOCUS).cast::<[u32; 2]>().read(), window, app), (FOCUSED, WINDOW, APP));
        did("focus");
    }
    unsafe extern "C-unwind" fn show(pane: *const u8, channel: u64, message: u64, top: u8, quiet: u8, cx: *const Context) {
        check(pane, cx);
        assert_eq!((channel, top, quiet), (CHANNEL, 0, 1));
        did(format!("show {message}"));
    }

    fn fakes() -> Discord {
        Discord { chat: chat(), pending_reply, clear_reply, cancel_edit, focus_text, show, focus: FOCUS, text_box: TEXT_BOX, text_box_focus: TEXT_BOX_FOCUS, list: LIST, rows: ROWS, row_id: ROW_ID }
    }

    fn word([id, generation]: [u32; 2]) -> usize {
        id as usize | (generation as usize) << 32
    }

    /// A chat with these messages, drawn once, and its text box in use. Presses
    /// a key and says whether it was used, and what Discord had to do.
    fn press(up: bool, messages: &[u64], pending: Option<u64>, focus: [u32; 2]) -> (bool, Vec<String>) {
        PENDING.set(pending);
        press_for(What::Reply, up, messages, focus)
    }

    /// The same with Shift.
    fn edit(up: bool, messages: &[u64], open: Option<u64>, focus: [u32; 2]) -> (bool, Vec<String>) {
        // The id stays there after an edit.
        WORLD.with_borrow_mut(|w| (w.editing, w.edited) = (open.is_some() as u32, open.unwrap_or(77)));
        press_for(What::Edit, up, messages, focus)
    }

    fn press_for(what: What, up: bool, messages: &[u64], focus: [u32; 2]) -> (bool, Vec<String>) {
        let d = fakes();
        let rows: Vec<[u64; 6]> = messages.iter().map(|&id| [0, 0, 0, 0, 0, id]).collect();
        let pointers: Vec<*const [u64; 6]> = rows.iter().map(|r| r as *const _).collect();
        let list = [0, 0, 0, pointers.as_ptr() as usize, pointers.len()];
        let mut text_box = [0usize; 8];
        text_box[TEXT_BOX_FOCUS / 8] = word(FOCUSED);
        WORLD.with_borrow_mut(|w| {
            w.pane[1] = CHANNEL as usize;
            w.pane[TEXT_BOX / 8] = word(TEXT_BOX_ID);
            w.pane[LIST / 8] = word(LIST_ID);
            w.entities = vec![(TEXT_BOX_ID, text_box.as_ptr().cast()), (LIST_ID, list.as_ptr().cast())];
        });
        // The window is only read.
        let mut window = [0usize; 8];
        window[FOCUS / 8] = word(focus);
        let used = unsafe {
            let row = row_in(PANE_ID);
            d.remember(&row as *const RowData as _);
            take();
            d.step(window.as_ptr().cast(), WINDOW, APP, what, up)
        };
        (used, take())
    }

    /// The last thing Discord did, if it did anything.
    fn last(up: bool, messages: &[u64], pending: Option<u64>) -> Option<String> {
        let (used, did) = press(up, messages, pending, FOCUSED);
        assert!(used);
        did.last().cloned()
    }

    #[test]
    fn up_goes_from_the_newest_message_to_the_oldest() {
        let messages = [40, 10, 30, 20];
        let (used, did) = press(true, &messages, None, FOCUSED);
        assert!(used);
        assert_eq!(did[did.len() - 2..], ["reply 40", "show 40"], "and it is brought into view");
        assert_eq!(last(true, &messages, Some(40)).unwrap(), "show 30");
        assert_eq!(last(true, &messages, Some(25)).unwrap(), "show 20", "that one is not loaded any more");
        assert!(!press(true, &messages, Some(10), FOCUSED).0, "nothing is older, so Discord gets the key");
        assert_eq!(press(true, &[], None, FOCUSED), (false, vec![]), "no message is loaded");
    }

    #[test]
    fn down_goes_back_and_ends_without_a_reply() {
        let messages = [40, 10, 30, 20];
        assert_eq!(last(false, &messages, Some(10)).unwrap(), "show 20");
        assert_eq!(last(false, &messages, Some(40)).unwrap(), "clear");
        assert_eq!(press(false, &messages, None, FOCUSED), (false, vec![]), "Discord gets the key");
    }

    #[test]
    fn messages_without_reply_are_left_out() {
        WORLD.with_borrow_mut(|w| w.may = |id| (true, id == 10 || id == 40));
        assert_eq!(last(true, &[10, 20, 30, 40], Some(40)).unwrap(), "show 10");
        assert_eq!(last(false, &[10, 20, 30, 40], Some(10)).unwrap(), "show 40");
        WORLD.with_borrow_mut(|w| w.may = |_| (true, false));
        let (used, did) = press(true, &(1..=1000).collect::<Vec<_>>(), None, FOCUSED);
        assert!(!used && !did.iter().any(|d| d.starts_with("reply")));
        assert_eq!(did.iter().filter(|d| d.starts_with("find")).count(), TRIES, "it gives up at some point");
    }

    #[test]
    fn elsewhere_the_keys_belong_to_discord() {
        assert_eq!(press(true, &[1], None, [22, 5]), (false, vec![]), "something else has the focus");
        assert_eq!(press(true, &[1], None, [0, 0]), (false, vec![]), "nothing has it");
        WORLD.with_borrow_mut(|w| w.alive = false);
        assert_eq!(press(true, &[1], None, FOCUSED).0, false, "the chat is closed");
    }

    #[test]
    fn a_failed_reply_is_not_counted() {
        let before = CHOSEN.load(Ordering::Relaxed);
        WORLD.with_borrow_mut(|w| w.act_fails = true);
        assert_eq!(press(true, &[1], None, FOCUSED), (false, ["find 1", "lock", "unlock", "drop message", "reply 1"].map(String::from).to_vec()));
        assert!(CHOSEN.load(Ordering::Relaxed) >= before);
    }

    #[test]
    fn with_shift_own_messages_are_edited() {
        WORLD.with_borrow_mut(|w| w.may = |id| (id % 20 == 0, true));
        let messages = [40, 10, 30, 20];
        let last = |up: bool, open: Option<u64>| edit(up, &messages, open, FOCUSED).1.last().cloned();
        assert_eq!(last(true, None).unwrap(), "edit 40", "Discord brings it into view");
        assert_eq!(last(true, Some(40)).unwrap(), "edit 20", "30 is someone else's");
        assert_eq!(last(false, Some(20)).unwrap(), "edit 40");
        assert!(!edit(true, &messages, Some(20), FOCUSED).0);
        assert!(!edit(false, &messages, None, FOCUSED).0, "nothing is being edited");
    }

    #[test]
    fn past_the_newest_the_edit_ends_and_the_text_box_gets_the_focus() {
        assert_eq!(edit(false, &[10, 20], Some(20), FOCUSED), (true, vec!["cancel".into(), "focus".into()]));
    }

    #[test]
    fn an_edit_that_is_being_changed_is_left_alone() {
        WORLD.with_borrow_mut(|w| w.borrow = -1);
        assert_eq!(edit(true, &[10, 20], Some(20), FOCUSED), (false, vec![]));
    }

    #[test]
    fn later_keys_go_to_the_same_chat_wherever_the_focus_is() {
        assert_eq!(edit(true, &[10, 20], None, EDIT_FOCUS), (false, vec![]), "no chat yet");
        assert_eq!(edit(true, &[10, 20], None, FOCUSED).1.last().unwrap(), "edit 20");
        assert_eq!(edit(true, &[10, 20], Some(20), EDIT_FOCUS).1.last().unwrap(), "edit 10");
        assert_eq!(press(true, &[10, 20], None, [0, 0]).1.last().unwrap(), "show 20");
        LAST.set((PANE_ID, 0x99 as _));
        assert_eq!(press(true, &[10, 20], None, EDIT_FOCUS), (false, vec![]), "that is another window");
        LAST.set((PANE_ID, WINDOW));
        WORLD.with_borrow_mut(|w| w.alive = false);
        assert!(!press(true, &[10, 20], None, EDIT_FOCUS).0, "the chat is closed");
    }

    #[test]
    fn without_a_channel_nothing_scrolls() {
        WORLD.with_borrow_mut(|w| w.pane[0] = 0);
        assert_eq!(last(true, &[1], None).unwrap(), "reply 1");
    }

    #[test]
    fn chats_are_remembered_once_and_dropped_when_gone() {
        let d = fakes();
        let see = |id: u32| {
            let row = row_in([id, 1]);
            unsafe { d.remember(&row as *const RowData as _) };
            take()
        };
        assert_eq!(see(50), ["clone"]);
        assert_eq!(see(50), [""; 0]);
        for id in 51..50 + CHATS as u32 {
            assert_eq!(see(id), ["clone"]);
        }
        assert_eq!(see(50), [""; 0], "still there");
        assert_eq!(see(90), ["clone", "drop pane 51"], "the one not drawn for longest goes");
        // None of them is open any more.
        assert_eq!(unsafe { d.focused(APP, FOCUSED) }.map(|_| ()), None);
        assert_eq!(take().len(), CHATS);
        assert_eq!(see(50), ["clone"]);
    }

    #[test]
    fn start_asks_for_rows_and_all_keys() {
        let (_rows, _keys) = (no_rows(), no_keys());
        let functions: Vec<(&str, &[u8])> = QUICK_REPLY.needs.iter().map(|&n| (n, &[][..])).collect();
        let (mut report, base) = image(&functions);
        let all = ["pane", "chat", "editing", "key_list", "key_goes_on", "focus", "text_box", "text_box_focus", "list", "rows"];
        report.constants.extend(all.map(|n| (format!("messages.{n}"), 8)));
        let first = |role: &str| unsafe { *((base + 32 * QUICK_REPLY.needs.iter().position(|n| *n == role).unwrap()) as *const u8) };
        assert!(start(&Host { report: &report, base }).unwrap_err().contains("messages.row_id"));
        assert_eq!((first("messages.wrap_row"), first("messages.keys")), (0x90, 0x90));
        report.constants.insert("messages.row_id".into(), 8);
        start(&Host { report: &report, base }).unwrap();
        assert_eq!((first("messages.wrap_row"), first("messages.keys")), (0xFF, 0xFF));
        assert_eq!(shortcuts(), [UP, DOWN, EDIT_UP, EDIT_DOWN]);
    }
}
