//! Discord's page parts between its gpui elements: how its own lists put a
//! button of the one kind into a row of the other, and clicks on it.

use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::host::Host;
use crate::settings::draw::{El, SmolStr};

/// What `Trees::load` uses of Discord, by scanner role.
#[cfg(test)]
pub const NEEDS: &[&str] = &["kit.on_click", "lists.div", "lists.div_child", "lists.div_into", "lists.tree", "lists.tree_host"];

/// gpui's `AnyElement`: moved, never copied. Discord's own need not be at a
/// multiple of 16.
#[repr(C, align(8))]
pub struct AnyEl([usize; 4]);

/// gpui's `Div`; the scanner checks the size.
#[repr(C, align(16))]
struct Div([u8; 0x88]);

/// A page part made ready for the tree host.
#[repr(C, align(16))]
struct Tree([u8; 0x100]);

/// Tells the host which tree of the last frame this one follows.
#[repr(C)]
struct Key {
    tag: u8,
    pad: [u8; 7],
    name: SmolStr,
}
const KEY_NAME: u8 = 2;

/// Rust's `Location`; it only says where an element was made.
#[repr(C)]
struct Place {
    file: &'static str,
    line: u32,
    column: u32,
}
static PLACE: Place = Place { file: "ruscord", line: 1, column: 1 };

/// Discord's functions. They take over what they are given, but not the key,
/// the window and the app.
pub struct Trees {
    on_click: OnClick,
    div: unsafe extern "C-unwind" fn(*mut Div, *const Place) -> *mut Div,
    div_child: unsafe extern "C-unwind" fn(*mut Div, *mut Div, *mut AnyEl) -> *mut Div,
    div_into: unsafe extern "C-unwind" fn(*mut AnyEl, *mut Div) -> *mut AnyEl,
    tree: unsafe extern "C-unwind" fn(*mut Tree, El) -> *mut Tree,
    host: TreeHost,
}

/// Makes an element send a message when it is clicked: `kit.on_click`, and
/// `look.press` also for the keyboard.
pub type OnClick = unsafe extern "C-unwind" fn(El, *const Message, *const MessageVtable) -> El;

/// The same for a tree of Discord's own, whose listener knows only Discord's
/// messages: whoever uses this must catch `word` before that one gets it.
///
/// # Safety
///
/// `el` must be a page part that nobody else has.
pub unsafe fn sends(on_click: OnClick, el: El, word: u64) -> El {
    on_click(el, Message::hand_over(word), &MESSAGE)
}

type TreeHost =
    unsafe extern "C-unwind" fn(*mut AnyEl, *mut Tree, *const Key, *const Listener, *const Listen, *mut c_void, *mut c_void) -> *mut AnyEl;

impl Trees {
    pub fn load(host: &Host) -> Result<Trees, String> {
        // SAFETY: the scanner finds these roles only where the types fit.
        unsafe {
            Ok(Trees {
                on_click: host.call("kit.on_click")?,
                div: host.call("lists.div")?,
                div_child: host.call("lists.div_child")?,
                div_into: host.call("lists.div_into")?,
                tree: host.call("lists.tree")?,
                host: host.call("lists.tree_host")?,
            })
        }
    }

    /// Makes `el` send `word` to the tree's listener when it is clicked.
    ///
    /// # Safety
    ///
    /// `el` must be a page part that nobody else has.
    pub unsafe fn on_click(&self, el: El, word: u64) -> El {
        (self.on_click)(el, Message::hand_over(word), &MESSAGE)
    }

    /// `row` with `el` below it. The tree's `id` is that of `el` in the window.
    ///
    /// # Safety
    ///
    /// Only while Discord draws `row`, with its window and app. Takes over both.
    pub unsafe fn below(&self, row: AnyEl, el: El, id: &'static str, listen: &'static Listen, window: *mut c_void, app: *mut c_void) -> AnyEl {
        let shown = self.alone(el, id, listen, window, app);
        let mut div = MaybeUninit::<Div>::uninit();
        (self.div)(div.as_mut_ptr(), &PLACE);
        for child in [row, shown] {
            let mut child = MaybeUninit::new(child);
            let mut with = MaybeUninit::<Div>::uninit();
            (self.div_child)(with.as_mut_ptr(), div.as_mut_ptr(), child.as_mut_ptr());
            div = with;
        }
        let mut out = MaybeUninit::<AnyEl>::uninit();
        (self.div_into)(out.as_mut_ptr(), div.as_mut_ptr());
        out.assume_init()
    }

    /// Only `el`, as something that Discord can put where it wants.
    ///
    /// # Safety
    ///
    /// As for `below`.
    pub unsafe fn alone(&self, el: El, id: &'static str, listen: &'static Listen, window: *mut c_void, app: *mut c_void) -> AnyEl {
        let mut tree = MaybeUninit::<Tree>::uninit();
        (self.tree)(tree.as_mut_ptr(), el);
        let key = Key { tag: KEY_NAME, pad: [0; 7], name: SmolStr::new(id) };
        let mut shown = MaybeUninit::<AnyEl>::uninit();
        LISTENER.strong.fetch_add(1, Ordering::Relaxed);
        (self.host)(shown.as_mut_ptr(), tree.as_mut_ptr(), &key, &LISTENER, listen, window, app);
        shown.assume_init()
    }
}

/// Rust's `RcBox` with one data word. Never freed: the first count is ours.
#[repr(C)]
pub struct Message {
    strong: AtomicUsize,
    weak: AtomicUsize,
    word: u64,
}

impl Message {
    /// The one message with `word`, with a count for Discord.
    fn hand_over(word: u64) -> *const Message {
        static ALL: Mutex<Vec<&'static Message>> = Mutex::new(Vec::new());
        let mut all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
        let known = all.iter().copied().find(|m| m.word == word);
        let message = known.unwrap_or_else(|| {
            let new = &*Box::leak(Box::new(Message { strong: AtomicUsize::new(1), weak: AtomicUsize::new(1), word }));
            all.push(new);
            new
        });
        message.strong.fetch_add(1, Ordering::Relaxed);
        message
    }
}

/// The vtable of Rust's `dyn Any`. Its address marks a message as ours.
#[repr(C)]
pub struct MessageVtable {
    drop: usize,
    size: usize,
    align: usize,
    type_id: unsafe extern "C-unwind" fn(*mut u8, *const c_void) -> *mut u8,
}
static MESSAGE: MessageVtable = MessageVtable { drop: 0, size: 8, align: 8, type_id };

/// Any id that is no type of Discord's.
const TYPE_ID: [u8; 16] = *b"\x4E\x9Aruscord-tree\xD1\x07";

unsafe extern "C-unwind" fn type_id(out: *mut u8, _data: *const c_void) -> *mut u8 {
    out.copy_from_nonoverlapping(TYPE_ID.as_ptr(), TYPE_ID.len());
    out
}

/// A message on its way.
#[repr(C)]
pub struct Carried {
    message: *const Message,
    vtable: *const MessageVtable,
}

impl Carried {
    /// What was given to `on_click`; `None` if it is not from there.
    ///
    /// # Safety
    ///
    /// It must be what Discord gives a listener.
    pub unsafe fn word(&self) -> Option<u64> {
        std::ptr::eq(self.vtable, &MESSAGE).then(|| (*self.message).word)
    }

    /// The message and its vtable, for `modal::outside::heard`.
    pub fn parts(&self) -> (*const c_void, *const c_void) {
        (self.message.cast(), self.vtable.cast())
    }
}

/// Called with its data, the message, the window and the app.
pub type OnMessage = unsafe extern "C-unwind" fn(*const c_void, *const Carried, *mut c_void, *mut c_void);

/// Rust's `RcBox` of a closure that keeps one unused word.
#[repr(C)]
struct Listener {
    strong: AtomicUsize,
    weak: AtomicUsize,
    unused: usize,
}
static LISTENER: Listener = Listener { strong: AtomicUsize::new(1), weak: AtomicUsize::new(1), unused: 0 };

/// The vtable of Rust's `dyn Fn`: nothing to drop, then `call_once`,
/// `call_mut` and `call`.
#[repr(C)]
pub struct Listen {
    drop: usize,
    size: usize,
    align: usize,
    calls: [OnMessage; 3],
}

impl Listen {
    pub const fn new(call: OnMessage) -> Listen {
        Listen { drop: 0, size: 8, align: 8, calls: [call; 3] }
    }
}

#[cfg(test)]
pub mod testing {
    //! Fakes of Discord's functions. An element is a boxed `String` that says
    //! what is in it, so one that is used twice or never shows in the tests.

    use super::*;
    use std::cell::{Cell, RefCell};

    thread_local! {
        /// How many elements there are.
        pub static LEFT: Cell<i32> = const { Cell::new(0) };
        /// The message of each element that can be clicked, and the listener.
        static CLICKS: RefCell<Vec<Carried>> = const { RefCell::new(Vec::new()) };
        static LISTENS: Cell<Option<&'static Listen>> = const { Cell::new(None) };
    }

    pub fn el(s: String) -> El {
        LEFT.set(LEFT.get() + 1);
        Box::into_raw(Box::new(s)).cast()
    }
    pub unsafe fn take(e: El) -> String {
        LEFT.set(LEFT.get() - 1);
        *Box::from_raw(e.cast::<String>())
    }

    pub fn any(s: &str) -> AnyEl {
        AnyEl([el(s.into()) as usize, 1, 2, 3])
    }
    pub unsafe fn said(e: AnyEl) -> String {
        assert_eq!(e.0[1..], [1, 2, 3], "moved whole");
        take(e.0[0] as El)
    }

    pub unsafe extern "C-unwind" fn on_click(e: El, message: *const Message, vtable: *const MessageVtable) -> El {
        assert!((*message).strong.fetch_sub(1, Ordering::Relaxed) >= 2, "one count is Discord's, which it gives back");
        CLICKS.with_borrow_mut(|c| c.push(Carried { message, vtable }));
        e
    }
    unsafe extern "C-unwind" fn div(out: *mut Div, place: *const Place) -> *mut Div {
        assert_eq!((*place).file, "ruscord");
        out.cast::<El>().write(el(String::new()));
        out
    }
    unsafe extern "C-unwind" fn div_child(out: *mut Div, div: *mut Div, child: *mut AnyEl) -> *mut Div {
        let before = take(div.cast::<El>().read());
        out.cast::<El>().write(el(format!("{before}<{}>", said(child.read()))));
        out
    }
    unsafe extern "C-unwind" fn div_into(out: *mut AnyEl, div: *mut Div) -> *mut AnyEl {
        out.write(any(&take(div.cast::<El>().read())));
        out
    }
    unsafe extern "C-unwind" fn tree(out: *mut Tree, e: El) -> *mut Tree {
        out.cast::<El>().write(e);
        out
    }
    unsafe extern "C-unwind" fn tree_host(
        out: *mut AnyEl,
        tree: *mut Tree,
        key: *const Key,
        listener: *const Listener,
        listen: *const Listen,
        window: *mut c_void,
        app: *mut c_void,
    ) -> *mut AnyEl {
        assert_eq!((window as usize, app as usize), (WINDOW, APP));
        assert_eq!(((*listen).drop, (*listen).size, (*listen).align), (0, 8, 8));
        assert!((*listener).strong.fetch_sub(1, Ordering::Relaxed) >= 2, "Discord must never free it");
        LISTENS.set(listen.as_ref());
        let words = &*(key as *const [usize; 4]);
        assert_eq!((words[0], words[1] as u8), (2, 0x18));
        let key = std::str::from_utf8(std::slice::from_raw_parts(words[2] as *const u8, words[3])).unwrap();
        out.write(any(&format!("{key}: {}", take(tree.cast::<El>().read()))));
        out
    }

    pub const WINDOW: usize = 0x77;
    pub const APP: usize = 0x88;

    /// The message of the last element that was drawn, for a click on it.
    pub fn clicked() -> Carried {
        CLICKS.with_borrow_mut(|c| c.pop()).expect("something to click")
    }

    /// Clicks the last element that was drawn, as Discord does.
    pub fn click() {
        let message = clicked();
        let listen = LISTENS.get().unwrap();
        unsafe { (listen.calls[2])((&raw const LISTENER.unused).cast(), &message, WINDOW as *mut c_void, APP as *mut c_void) }
    }

    /// The fake for a role, by address.
    pub const FAKES: [(&str, *const ()); 6] = [
        ("kit.on_click", on_click as *const ()),
        ("lists.div", div as *const ()),
        ("lists.div_child", div_child as *const ()),
        ("lists.div_into", div_into as *const ()),
        ("lists.tree", tree as *const ()),
        ("lists.tree_host", tree_host as *const ()),
    ];

    pub const TREES: Trees = Trees { on_click, div, div_child, div_into, tree, host: tree_host };
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn layouts_are_those_of_discords_types() {
        use std::mem::offset_of;
        assert_eq!((size_of::<AnyEl>(), size_of::<Div>() >= 0x88, size_of::<Tree>(), size_of::<Key>()), (0x20, true, 0x100, 0x20));
        assert_eq!(align_of::<AnyEl>(), 8);
        assert_eq!((offset_of!(Key, name), offset_of!(Place, line), size_of::<Place>()), (8, 0x10, 0x18));
        assert_eq!((offset_of!(Message, word), offset_of!(MessageVtable, type_id)), (0x10, 0x18));
        assert_eq!((offset_of!(Listener, unused), offset_of!(Listen, calls), size_of::<Listen>()), (0x10, 0x18, 0x30));
        assert_eq!((offset_of!(Carried, message), offset_of!(Carried, vtable)), (0, 8));
        assert_eq!(FAKES.map(|f| f.0), NEEDS);
    }

    #[test]
    fn a_part_stands_below_the_row_and_can_be_clicked() {
        thread_local!(static GOT: RefCell<Vec<Option<u64>>> = const { RefCell::new(Vec::new()) });
        unsafe extern "C-unwind" fn got(_: *const c_void, message: *const Carried, _: *mut c_void, _: *mut c_void) {
            GOT.with_borrow_mut(|g| g.push((*message).word()));
        }
        static LISTEN: Listen = Listen::new(got);
        for word in [0, 7, u64::MAX, 7] {
            let part = unsafe { TREES.on_click(el("part".into()), word) };
            let shown = unsafe { TREES.below(any("row"), part, "id", &LISTEN, WINDOW as *mut c_void, APP as *mut c_void) };
            assert_eq!(unsafe { said(shown) }, "<row><id: part>");
            assert_eq!(LEFT.get(), 0, "each element has one owner");
            click();
        }
        assert_eq!(GOT.take(), [Some(0), Some(7), Some(u64::MAX), Some(7)]);
        assert!(LISTENER.strong.load(Ordering::Relaxed) >= 1);
    }

    #[test]
    fn only_our_own_messages_are_read() {
        static OTHER: MessageVtable = MessageVtable { drop: 0, size: 0, align: 1, type_id };
        assert_eq!(unsafe { Carried { message: 8 as *const Message, vtable: &OTHER }.word() }, None);
        assert_eq!(Message::hand_over(3), Message::hand_over(3), "one for each word");
        assert_ne!(Message::hand_over(3), Message::hand_over(4));
    }
}
