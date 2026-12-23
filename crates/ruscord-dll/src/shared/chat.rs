//! What plugins need to work with the messages of a chat: a call for each row
//! that Discord draws, what the person may do with a message, and Discord's
//! own "Edit" and "Reply". Everything here is for Discord's UI thread.

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::host::Host;

/// What a plugin lists in its `needs` for `Chat::find` and `on_row`.
pub const NEEDS: &[&str] = &[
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
];

pub type App = c_void;
pub type Window = c_void;
pub type Div = c_void;

type WrapRow = unsafe extern "C-unwind" fn(*mut Div, *mut Div, *const c_void, u64, usize, usize, usize) -> *mut Div;
pub type OfRow = unsafe extern "C-unwind" fn(*const c_void) -> usize;
pub type ClonePane = unsafe extern "C-unwind" fn(*mut PaneRef, *const PaneRef);
pub type DropPane = unsafe extern "C-unwind" fn(*mut PaneRef);
/// Returns 0, or an error object.
type Act = unsafe extern "C-unwind" fn(*const PaneRef, *const *mut App, *const u64, *mut Window) -> usize;
pub type Lookup = unsafe extern "C-unwind" fn(*mut u8, u32, u32) -> *const u8;
type Find = unsafe extern "C-unwind" fn(*mut Message, *const u8, u64, *mut App);
type DropMessage = unsafe extern "C-unwind" fn(*mut Message);
type WindowState = unsafe extern "C-unwind" fn(*mut Window, *mut App) -> *const c_void;
type Store = unsafe extern "C-unwind" fn(*const c_void) -> *const c_void;
type Lock = unsafe extern "C-unwind" fn(*mut Guard, *const c_void, *const Location);
type Unlock = unsafe extern "C-unwind" fn(*mut Guard);
type Allowed = unsafe extern "C-unwind" fn(*mut Flags, *const u8, *const Message);

/// Two weak references to the chat a row is in. The first starts with its id.
#[repr(C)]
pub struct PaneRef {
    pub id: [u32; 2],
    pub rest: [u64; 7],
}

/// Discord's copy of a message; the first half word is 2 if there is none.
#[repr(C, align(16))]
struct Message([u32; 0x2B0 / 4]);

const NO_MESSAGE: u32 = 2;

/// What the person may do with a message, one byte for each.
#[repr(C, align(8))]
struct Flags([u8; 0x18]);

const MAY_EDIT: usize = 3;
const MAY_REPLY: usize = 4;

/// Larger than Discord's, which starts with a pointer to what it locks.
#[repr(C)]
struct Guard([usize; 8]);

/// A `&'static core::panic::Location`, for Discord's message if the lock fails.
#[repr(C)]
struct Location {
    file: *const u8,
    len: usize,
    line: u32,
    col: u32,
}

/// `Location` only points to text that never changes.
unsafe impl Sync for Location {}

static HERE: Location = Location { file: "ruscord".as_ptr(), len: "ruscord".len(), line: 1, col: 1 };

/// In the app: its map of entities. In a chat's state: its borrow count. In a
/// lock: what it protects. The scanner checks all three.
const ENTITIES: usize = 0x28;
const BORROWS: usize = 0x10;
const LOCKED: usize = 0x10;

/// Far beyond what Discord's structs hold.
const MAX_OFFSET: u32 = 0x1_0000;

/// The scanner's constant `name`, if it can be the offset of a field.
pub fn place(host: &Host, name: &str) -> Result<usize, String> {
    match host.constant(name)? {
        at if at < MAX_OFFSET && at % 4 == 0 => Ok(at as usize),
        at => Err(format!("{name} is not possible: {at:#x}")),
    }
}

/// Where a message has its author, and where that has the id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthorAt {
    author: usize,
    id: usize,
}

impl AuthorAt {
    pub fn find(host: &Host) -> Result<AuthorAt, String> {
        let (author, id) = (place(host, "messages.author")?, place(host, "messages.author_id")?);
        if author % 8 != 0 || author + 8 > size_of::<Message>() {
            return Err(format!("messages.author is not in a message: {author:#x}"));
        }
        Ok(AuthorAt { author, id })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct May {
    pub edit: bool,
    pub reply: bool,
}

/// Discord's functions for messages, and where things are in its structs.
pub struct Chat {
    row_data: OfRow,
    pub pane_clone: ClonePane,
    pub pane_drop: DropPane,
    edit: Act,
    reply: Act,
    lookup: Lookup,
    find: Find,
    drop_message: DropMessage,
    window_state: WindowState,
    store: Store,
    lock: Lock,
    unlock: Unlock,
    allowed: Allowed,
    pane: usize,
    chat: usize,
    editing: usize,
}

/// Something of Discord's by its id, if it is still there and nobody is
/// changing it. `lookup` is "messages.lookup".
pub unsafe fn entity(lookup: Lookup, app: *mut App, [id, generation]: [u32; 2]) -> Option<*const u8> {
    let found = lookup(app.cast::<u8>().add(ENTITIES), id, generation);
    (!found.is_null()).then_some(found)
}

impl Chat {
    pub fn find(host: &Host) -> Result<Chat, String> {
        // SAFETY: the types are those of the roles, from Discord's own code.
        unsafe {
            Ok(Chat {
                row_data: host.call("messages.row_data")?,
                pane_clone: host.call("messages.pane_clone")?,
                pane_drop: host.call("messages.pane_drop")?,
                edit: host.call("messages.edit")?,
                reply: host.call("messages.reply")?,
                lookup: host.call("messages.lookup")?,
                find: host.call("messages.find")?,
                drop_message: host.call("messages.drop_message")?,
                window_state: host.call("messages.window_state")?,
                store: host.call("messages.store")?,
                lock: host.call("messages.lock")?,
                unlock: host.call("messages.unlock")?,
                allowed: host.call("messages.allowed")?,
                pane: place(host, "messages.pane")?,
                chat: place(host, "messages.chat")?,
                editing: place(host, "messages.editing")?,
            })
        }
    }

    /// The chat that a row is in.
    pub unsafe fn pane_of(&self, row_cx: *const c_void) -> *const PaneRef {
        ((self.row_data)(row_cx) + self.pane) as *const PaneRef
    }

    /// Something of Discord's by its id, if it is still there.
    pub unsafe fn entity(&self, app: *mut App, id: [u32; 2]) -> Option<*const u8> {
        entity(self.lookup, app, id)
    }

    /// Whether a message in this chat is being edited, or that is not clear
    /// right now. To start another edit would throw away what is typed there.
    pub unsafe fn is_editing(&self, pane: *const u8) -> bool {
        let chat = pane.add(self.chat).cast::<*const u8>().read();
        chat.is_null() || chat.add(BORROWS).cast::<isize>().read() < 0 || chat.add(self.editing).cast::<u32>().read() != 0
    }

    /// The message that is being edited, if there is one and that is clear.
    pub unsafe fn edited(&self, pane: *const u8) -> Option<u64> {
        let chat = pane.add(self.chat).cast::<*const u8>().read();
        let open = !chat.is_null() && chat.add(BORROWS).cast::<isize>().read() >= 0 && chat.add(self.editing).cast::<u32>().read() != 0;
        // The scanner checks that the id is right before the edit's text box.
        open.then(|| chat.add(self.editing - 8).cast::<u64>().read())
    }

    /// What the person may do with a message, if it is loaded in this chat.
    pub unsafe fn may(&self, pane: *const u8, message: u64, window: *mut Window, app: *mut App) -> Option<May> {
        let mut copy = Message([NO_MESSAGE; 0x2B0 / 4]);
        (self.find)(&mut copy, pane, message, app);
        if copy.0[0] == NO_MESSAGE {
            return None;
        }
        let mut flags = Flags([0; 0x18]);
        let mut guard = Guard([0; 8]);
        (self.lock)(&mut guard, self.client(window, app), &HERE);
        (self.allowed)(&mut flags, (guard.0[0] as *const u8).add(LOCKED), &copy);
        (self.unlock)(&mut guard);
        (self.drop_message)(&mut copy);
        Some(May { edit: flags.0[MAY_EDIT] == 1, reply: flags.0[MAY_REPLY] == 1 })
    }

    /// Who wrote a message, if it is loaded in this chat.
    pub unsafe fn author(&self, at: AuthorAt, pane: *const u8, message: u64, app: *mut App) -> Option<u64> {
        let mut copy = Message([NO_MESSAGE; 0x2B0 / 4]);
        (self.find)(&mut copy, pane, message, app);
        if copy.0[0] == NO_MESSAGE {
            return None;
        }
        let author = (&raw const copy).cast::<u8>().add(at.author).cast::<*const u8>().read();
        // Read it before the copy goes, which may be the last to hold it.
        let id = (!author.is_null()).then(|| author.add(at.id).cast::<u64>().read());
        (self.drop_message)(&mut copy);
        id.filter(|&id| id != 0)
    }

    /// The window's connection to Discord, as Discord's functions take it.
    pub unsafe fn client(&self, window: *mut Window, app: *mut App) -> *const c_void {
        (self.store)((self.window_state)(window, app))
    }

    /// Discord's "Edit". Only after `may` and `is_editing`.
    pub unsafe fn edit(&self, pane: *const PaneRef, message: u64, window: *mut Window, app: *mut App) -> bool {
        // An error means that the chat is gone, right after it was there. That
        // small object is not freed.
        (self.edit)(pane, &app, &message, window) == 0
    }

    /// Discord's "Reply", without a mention while Shift is down. Only after `may`.
    pub unsafe fn reply(&self, pane: *const PaneRef, message: u64, window: *mut Window, app: *mut App) -> bool {
        (self.reply)(pane, &app, &message, window) == 0
    }
}

/// Gets the finished row, its data and the message's id. It runs for every row
/// of every frame, so it must be quick, and it must not panic.
pub type OnRow = unsafe fn(row: *mut Div, row_cx: *const c_void, message: u64);

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
/// Function pointers, 0 where there is none. Only a start adds some.
static ON_ROW: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];

static HOOKED: Mutex<bool> = Mutex::new(false);

/// Runs `f` for each message row that Discord draws. Only from a plugin's
/// `start`.
pub fn on_row(host: &Host, f: OnRow) -> Result<(), String> {
    let mut hooked = HOOKED.lock().unwrap_or_else(PoisonError::into_inner);
    let free = ON_ROW.iter().find(|slot| slot.load(Ordering::Acquire) == 0).ok_or("too many plugins for message rows")?;
    if !*hooked {
        // SAFETY: plugins start before Discord's own code. The hook stays in.
        let _ = unsafe { host.hook("messages.wrap_row", wrap_row as WrapRow as usize, &ORIGINAL) }?;
        *hooked = true;
    }
    free.store(f as usize, Ordering::Release);
    Ok(())
}

/// Discord finishes a message row: `out` is what it makes of `row`. A panic of
/// Discord's own passes through, as it does without us.
unsafe extern "C-unwind" fn wrap_row(out: *mut Div, row: *mut Div, row_cx: *const c_void, id: u64, p5: usize, p6: usize, p7: usize) -> *mut Div {
    let original: WrapRow = std::mem::transmute(ORIGINAL.load(Ordering::Acquire));
    let done = original(out, row, row_cx, id, p5, p6, p7);
    for slot in &ON_ROW {
        if let f @ 1.. = slot.load(Ordering::Acquire) {
            std::mem::transmute::<usize, OnRow>(f)(done, row_cx, id);
        }
    }
    done
}

/// Discord, as far as these functions go. For the tests of plugins too.
#[cfg(test)]
pub mod testing {
    use super::*;
    use std::cell::RefCell;
    use std::sync::MutexGuard;

    /// For a test that starts something with rows: nothing is hooked yet, and
    /// no other test starts one at the same time.
    pub fn no_rows() -> MutexGuard<'static, ()> {
        static ONE: Mutex<()> = Mutex::new(());
        let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        *HOOKED.lock().unwrap_or_else(PoisonError::into_inner) = false;
        ON_ROW.iter().for_each(|f| f.store(0, Ordering::Release));
        one
    }

    pub const PANE: usize = 0x108;
    pub const AUTHOR: AuthorAt = AuthorAt { author: 0x1D0, id: 0x10 };
    /// What Discord's functions get as the client.
    pub const CLIENT: *const c_void = (STATE + 0x20) as _;
    const CHAT: usize = 0x20;
    const EDITING: usize = 0x30;
    pub const APP: *mut App = 0x5000 as _;
    pub const WINDOW: *mut Window = 0x6000 as _;
    const STATE: usize = 0x8000;
    pub const PANE_ID: [u32; 2] = [7, 3];

    pub struct World {
        pub did: Vec<String>,
        pub alive: bool,
        pub found: bool,
        /// Whether a message may be edited and replied to.
        pub may: fn(u64) -> (bool, bool),
        /// The chat's borrow count, and the first half word of its text box.
        pub borrow: isize,
        pub editing: u32,
        /// The message in that text box.
        pub edited: u64,
        pub act_fails: bool,
        /// Other things with an id.
        pub entities: Vec<([u32; 2], *const u8)>,
        /// Memory of the pane and its chat.
        pub pane: Box<[usize; 64]>,
        chat: Box<[usize; 16]>,
        asked: u64,
        /// The author of every message; its id is at `AUTHOR.id`.
        pub author: Box<[u64; 4]>,
    }

    thread_local!(pub static WORLD: RefCell<World> = RefCell::new(World::new()));

    impl World {
        pub fn new() -> World {
            World {
                did: vec![],
                alive: true,
                found: true,
                may: |_| (true, true),
                borrow: 0,
                editing: 0,
                edited: 0,
                act_fails: false,
                entities: vec![],
                // It starts with its channel: 1 if there is one, and the id.
                pane: Box::new(std::array::from_fn(|n| (n == 0) as usize)),
                chat: Box::new([0; 16]),
                asked: 0,
                author: Box::new([0, 0, 11, 0]),
            }
        }
    }

    pub fn did(what: impl Into<String>) {
        WORLD.with_borrow_mut(|w| w.did.push(what.into()));
    }

    pub fn take() -> Vec<String> {
        WORLD.with_borrow_mut(|w| std::mem::take(&mut w.did))
    }

    fn see<R>(f: impl FnOnce(&World) -> R) -> R {
        WORLD.with_borrow(f)
    }

    /// A row's data, with the pane in it.
    #[repr(C)]
    pub struct RowData {
        before: [u8; PANE],
        pane: PaneRef,
    }

    pub fn row_in(id: [u32; 2]) -> RowData {
        RowData { before: [0; PANE], pane: PaneRef { id, rest: [5; 7] } }
    }

    unsafe extern "C-unwind" fn row_data(row: *const c_void) -> usize {
        row as usize
    }
    unsafe extern "C-unwind" fn pane_clone(out: *mut PaneRef, from: *const PaneRef) {
        did("clone");
        out.write(from.read());
    }
    unsafe extern "C-unwind" fn pane_drop(pane: *mut PaneRef) {
        did(format!("drop pane {}", (*pane).id[0]));
    }
    unsafe fn act(what: &str, pane: *const PaneRef, cx: *const *mut App, id: *const u64, window: *mut Window) -> usize {
        assert_eq!(((*pane).id, (*pane).rest, *cx, window), (PANE_ID, [5; 7], APP, WINDOW));
        did(format!("{what} {}", *id));
        if see(|w| w.act_fails) { 0x9000 } else { 0 }
    }
    unsafe extern "C-unwind" fn edit(pane: *const PaneRef, cx: *const *mut App, id: *const u64, window: *mut Window) -> usize {
        act("edit", pane, cx, id, window)
    }
    unsafe extern "C-unwind" fn reply(pane: *const PaneRef, cx: *const *mut App, id: *const u64, window: *mut Window) -> usize {
        act("reply", pane, cx, id, window)
    }
    pub unsafe extern "C-unwind" fn lookup(entities: *mut u8, id: u32, generation: u32) -> *const u8 {
        assert_eq!(entities as usize, APP as usize + 0x28);
        WORLD.with_borrow_mut(|w| {
            w.chat[2] = w.borrow as usize;
            w.chat[EDITING / 8] = 0xFFFF_FFFF_0000_0000 | w.editing as usize;
            w.chat[EDITING / 8 - 1] = w.edited as usize;
            w.pane[CHAT / 8] = w.chat.as_ptr() as usize;
            if [id, generation] == PANE_ID && w.alive {
                return w.pane.as_ptr().cast();
            }
            w.entities.iter().find(|e| e.0 == [id, generation]).map_or(std::ptr::null(), |e| e.1)
        })
    }
    unsafe extern "C-unwind" fn find(out: *mut Message, pane: *const u8, id: u64, app: *mut App) {
        assert_eq!((pane, app), (see(|w| w.pane.as_ptr().cast()), APP));
        did(format!("find {id}"));
        WORLD.with_borrow_mut(|w| w.asked = id);
        (*out).0 = [if see(|w| w.found) { 0 } else { NO_MESSAGE }; 0x2B0 / 4];
        if see(|w| w.found) {
            out.cast::<u8>().add(AUTHOR.author).cast::<*const u64>().write(see(|w| w.author.as_ptr()));
        }
    }
    unsafe extern "C-unwind" fn drop_message(_: *mut Message) {
        did("drop message");
    }
    unsafe extern "C-unwind" fn window_state(window: *mut Window, app: *mut App) -> *const c_void {
        assert_eq!((window, app), (WINDOW, APP));
        STATE as _
    }
    unsafe extern "C-unwind" fn store(state: *const c_void) -> *const c_void {
        (state as usize + 0x20) as _
    }
    unsafe extern "C-unwind" fn lock(out: *mut Guard, store: *const c_void, at: *const Location) {
        assert_eq!((store as usize, (*at).len), (STATE + 0x20, 7));
        did("lock");
        (*out).0[0] = 0xA000;
    }
    unsafe extern "C-unwind" fn unlock(guard: *mut Guard) {
        assert_eq!((*guard).0[0], 0xA000);
        did("unlock");
    }
    unsafe extern "C-unwind" fn allowed(out: *mut Flags, view: *const u8, message: *const Message) {
        assert_eq!((view as usize, (*message).0[0]), (0xA010, 0));
        // Only the two that count say what the test wants to know.
        (*out).0 = [1; 0x18];
        let (may_edit, may_reply) = see(|w| (w.may)(w.asked));
        ((*out).0[MAY_EDIT], (*out).0[MAY_REPLY]) = (may_edit as u8, may_reply as u8);
    }

    pub fn chat() -> Chat {
        Chat {
            row_data,
            pane_clone,
            pane_drop,
            edit,
            reply,
            lookup,
            find,
            drop_message,
            window_state,
            store,
            lock,
            unlock,
            allowed,
            pane: PANE,
            chat: CHAT,
            editing: EDITING,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use crate::host::testing::image;
    use std::cell::RefCell;

    const PLACES: [(&str, u32); 3] = [("messages.pane", 0x108), ("messages.chat", 0x1AC8), ("messages.editing", 0x1CB8)];

    #[test]
    fn finds_every_function_and_place() {
        let functions: Vec<(&str, &[u8])> = NEEDS.iter().map(|&n| (n, &[][..])).collect();
        let (mut report, base) = image(&functions);
        report.constants.extend(PLACES.map(|(n, v)| (n.to_string(), v)));
        let found = Chat::find(&Host { report: &report, base }).unwrap();
        let at = |role: &str| base + 32 * NEEDS.iter().position(|n| *n == role).unwrap();
        assert_eq!((found.edit as usize, found.reply as usize), (at("messages.edit"), at("messages.reply")));
        assert_eq!((found.pane, found.chat, found.editing), (0x108, 0x1AC8, 0x1CB8));
        for (name, _) in PLACES {
            for bad in [None, Some(0x10_0000), Some(0x19B)] {
                let mut report = report.clone();
                report.constants.remove(name);
                report.constants.extend(bad.map(|b| (name.to_string(), b)));
                assert!(Chat::find(&Host { report: &report, base }).err().unwrap().contains(name));
            }
        }
    }

    #[test]
    fn a_message_is_copied_and_freed() {
        let ask = || unsafe {
            let c = chat();
            c.may(c.entity(APP, PANE_ID).unwrap(), 5, WINDOW, APP)
        };
        WORLD.with_borrow_mut(|w| w.may = |_| (false, true));
        assert_eq!(ask(), Some(May { edit: false, reply: true }));
        assert_eq!(take(), ["find 5", "lock", "unlock", "drop message"]);
        WORLD.with_borrow_mut(|w| w.found = false);
        assert_eq!(ask(), None);
        assert_eq!(take(), ["find 5"], "nothing to free");
    }

    #[test]
    fn the_author_is_read_before_the_copy_is_freed() {
        let ask = || unsafe {
            let c = chat();
            (c.author(AUTHOR, c.entity(APP, PANE_ID).unwrap(), 5, APP), take())
        };
        assert_eq!(ask(), (Some(11), vec!["find 5".into(), "drop message".into()]));
        WORLD.with_borrow_mut(|w| w.author[2] = 0);
        assert_eq!(ask(), (None, vec!["find 5".into(), "drop message".into()]));
        WORLD.with_borrow_mut(|w| w.found = false);
        assert_eq!(ask(), (None, vec!["find 5".into()]), "nothing to free");
    }

    #[test]
    fn an_author_must_be_in_a_message() {
        let (mut report, base) = image(&[]);
        for (author, id, ok) in [(0x1D0, 0x38, true), (0x2A8, 0, true), (0x2B0, 0x38, false), (0x1D4, 0x38, false), (0x1D0, 0x3A, false)] {
            report.constants.extend([("messages.author".to_string(), author), ("messages.author_id".to_string(), id)]);
            assert_eq!(AuthorAt::find(&Host { report: &report, base }).is_ok(), ok, "{author:#x} {id:#x}");
        }
    }

    #[test]
    fn an_edit_is_seen() {
        let editing = |borrow: isize, editing: u32| unsafe {
            WORLD.with_borrow_mut(|w| (w.borrow, w.editing) = (borrow, editing));
            let c = chat();
            c.is_editing(c.entity(APP, PANE_ID).unwrap())
        };
        assert!(!editing(0, 0));
        assert!(!editing(1, 0), "others may be reading");
        assert!(editing(0, 1));
        assert!(editing(-1, 0), "it is being changed right now");
    }

    #[test]
    fn the_edited_message_is_known_if_there_is_one() {
        let edited = |borrow: isize, editing: u32| unsafe {
            WORLD.with_borrow_mut(|w| (w.borrow, w.editing, w.edited) = (borrow, editing, 5));
            let c = chat();
            c.edited(c.entity(APP, PANE_ID).unwrap())
        };
        assert_eq!((edited(0, 1), edited(1, 1)), (Some(5), Some(5)));
        assert_eq!(edited(0, 0), None, "left over from the last edit");
        assert_eq!(edited(-1, 1), None, "it is being changed right now");
    }

    thread_local!(static ROWS: RefCell<Vec<(usize, usize, u64)>> = const { RefCell::new(vec![]) });

    #[test]
    fn every_listener_gets_every_row() {
        unsafe extern "C-unwind" fn original(out: *mut Div, row: *mut Div, _: *const c_void, _: u64, p5: usize, p6: usize, p7: usize) -> *mut Div {
            assert_eq!((row as usize, p5, p6, p7), (11, 5, 6, 7));
            out
        }
        unsafe fn seen(row: *mut Div, row_cx: *const c_void, message: u64) {
            ROWS.with_borrow_mut(|r| r.push((row as usize, row_cx as usize, message)));
        }
        let _one = no_rows();
        let (report, base) = image(&[("messages.wrap_row", &[])]);
        let host = Host { report: &report, base };
        for _ in 0..ON_ROW.len() {
            on_row(&host, seen).unwrap();
        }
        assert_eq!(unsafe { *(base as *const u8) }, 0xFF, "hooked, and only once");
        assert!(on_row(&host, seen).is_err(), "no room");
        ORIGINAL.store(original as WrapRow as usize, Ordering::Release);
        assert_eq!(unsafe { wrap_row(9 as _, 11 as _, 3 as _, 77, 5, 6, 7) } as usize, 9);
        assert_eq!(ROWS.take(), [(9, 3, 77); 4]);
    }
}
