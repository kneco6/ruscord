//! Click messages. Discord's switches and links carry a reference-counted
//! message, which its settings view receives on a click. Ours are known by
//! their vtable, and our hook takes them out before Discord looks inside.

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

/// What a click on one of our switches or links does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Turns the plugin with this index on or off.
    Toggle(usize),
    OpenLogFolder,
    /// Restarts Discord.
    Restart,
    /// Lists only some of the plugins.
    Show(Filter),
    /// Lists only the plugins with this tag, see `plugins::tags`. 0 is all.
    Tag(usize),
    /// Opens or closes one of the lists to choose from.
    Choose(List),
    /// Turns on every plugin that can be, or turns all of them off.
    All(bool),
    /// Shows the folder for the person's own plugins.
    OpenPluginsFolder,
    /// Looks for new plugins and changed choices.
    Reload,
    /// Opens what is to be known about the plugin with this index.
    Info(usize),
    /// Opens the options of the plugin with this index.
    Window(usize),
    /// Turns the plugin with this index off, if it is paused.
    KeepOff(usize),
    /// Looks for a new version of Ruscord.
    LookForUpdate,
    /// Downloads the one that was found.
    Update,
    /// Shows the page about it.
    WhatsNew,
    /// Flips the option with this number, in the window of its plugin.
    Option(usize),
}

/// Which plugins the page lists.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    On,
    Off,
}

/// The lists of the Plugins page that one chooses from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum List {
    Filters,
    Tags,
}

/// How many actions have no number.
const SINGLE: usize = 14;
/// How many kinds have one.
const KINDS: usize = 6;

/// Rust's `RcBox` as Discord's build lays it out, with one data word.
#[repr(C)]
pub struct Message {
    /// Discord counts without atomics, and we count only on its UI thread.
    strong: AtomicUsize,
    weak: AtomicUsize,
    /// Below `SINGLE`, one action each. From there on the kinds take turns,
    /// each with its number.
    action: usize,
}

impl Message {
    /// The one message for `action`. It is never freed.
    pub fn of(action: Action) -> &'static Message {
        static ALL: Mutex<Vec<&'static Message>> = Mutex::new(Vec::new());
        let action = match action {
            Action::OpenLogFolder => 0,
            Action::Show(Filter::All) => 1,
            Action::Show(Filter::On) => 2,
            Action::Show(Filter::Off) => 3,
            Action::Choose(List::Filters) => 4,
            Action::Restart => 5,
            Action::LookForUpdate => 6,
            Action::Update => 7,
            Action::WhatsNew => 8,
            Action::Choose(List::Tags) => 9,
            Action::All(true) => 10,
            Action::All(false) => 11,
            Action::OpenPluginsFolder => 12,
            Action::Reload => 13,
            Action::Toggle(plugin) => KINDS * plugin + SINGLE,
            Action::Info(plugin) => KINDS * plugin + SINGLE + 1,
            Action::Window(plugin) => KINDS * plugin + SINGLE + 2,
            Action::Option(number) => KINDS * number + SINGLE + 3,
            Action::KeepOff(plugin) => KINDS * plugin + SINGLE + 4,
            Action::Tag(number) => KINDS * number + SINGLE + 5,
        };
        let mut all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(m) = all.iter().find(|m| m.action == action) {
            return m;
        }
        // The first count is ours and is never given up, so Discord never
        // gets to free memory that its allocator does not know.
        let new = Box::leak(Box::new(Message { strong: AtomicUsize::new(1), weak: AtomicUsize::new(1), action }));
        all.push(new);
        new
    }

    #[cfg(test)]
    pub fn count(&self) -> usize {
        self.strong.load(Ordering::Relaxed)
    }

    /// For a Discord function that takes the message over, and one count with
    /// it.
    pub fn hand_over(&'static self) -> *const Message {
        self.strong.fetch_add(1, Ordering::Relaxed);
        self
    }
}

/// The vtable of Rust's `dyn Any`.
#[repr(C)]
pub struct VTable {
    drop: usize,
    size: usize,
    align: usize,
    type_id: unsafe extern "C-unwind" fn(*mut u8, *const c_void) -> *mut u8,
}

/// Its address marks a message as ours.
pub static VTABLE: VTable = VTable { drop: 0, size: 8, align: 8, type_id };

/// Any id that is no type of Discord's.
const TYPE_ID: [u8; 16] = *b"\x9d\x41\xe7\x5aruscord\x1f\xc3\x08\xb6\x72";

unsafe extern "C-unwind" fn type_id(out: *mut u8, _data: *const c_void) -> *mut u8 {
    out.copy_from_nonoverlapping(TYPE_ID.as_ptr(), TYPE_ID.len());
    out
}

/// A message on its way, as Discord's settings view gets it.
#[repr(C)]
pub struct Carried {
    pub(super) message: *const Message,
    pub(super) vtable: *const VTable,
}

impl Carried {
    /// What to do, if the message is ours. Only then is it read.
    ///
    /// # Safety
    ///
    /// If the vtable is `VTABLE`, the message must be one from `Message::of`.
    pub unsafe fn action(&self) -> Option<Action> {
        if !std::ptr::eq(self.vtable, &VTABLE) {
            return None;
        }
        Some(match (*self.message).action {
            0 => Action::OpenLogFolder,
            1 => Action::Show(Filter::All),
            2 => Action::Show(Filter::On),
            3 => Action::Show(Filter::Off),
            4 => Action::Choose(List::Filters),
            5 => Action::Restart,
            6 => Action::LookForUpdate,
            7 => Action::Update,
            8 => Action::WhatsNew,
            9 => Action::Choose(List::Tags),
            10 => Action::All(true),
            11 => Action::All(false),
            12 => Action::OpenPluginsFolder,
            13 => Action::Reload,
            n => {
                let kinds: [fn(usize) -> Action; KINDS] = [Action::Toggle, Action::Info, Action::Window, Action::Option, Action::KeepOff, Action::Tag];
                kinds[(n - SINGLE) % KINDS]((n - SINGLE) / KINDS)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_is_that_of_rc_dyn_any() {
        use std::mem::offset_of;
        assert_eq!((offset_of!(Message, strong), offset_of!(Message, weak), offset_of!(Message, action)), (0, 8, 0x10));
        assert_eq!(VTABLE.drop, 0);
        assert_eq!((VTABLE.size, VTABLE.align, offset_of!(VTable, type_id)), (8, 8, 0x18));
        assert_eq!((offset_of!(Carried, message), offset_of!(Carried, vtable)), (0, 8));
    }

    #[test]
    fn count_grows_by_one_per_draw() {
        let m = Message::of(Action::Toggle(41));
        assert_eq!(m.strong.load(Ordering::Relaxed), 1);
        assert_eq!(m.hand_over() as usize, m as *const _ as usize);
        m.hand_over();
        assert_eq!(m.strong.load(Ordering::Relaxed), 3, "never reaches 0, so Discord never frees it");
    }

    #[test]
    fn every_action_has_one_message_that_leads_back_to_it() {
        let filters = [Filter::All, Filter::On, Filter::Off].map(Action::Show);
        let numbered = [0, 1, 7].map(|n| [Action::Toggle(n), Action::Info(n), Action::Window(n), Action::Option(n), Action::KeepOff(n), Action::Tag(n)]);
        let others = [Action::OpenLogFolder, Action::Restart, Action::LookForUpdate, Action::Update, Action::WhatsNew, Action::OpenPluginsFolder, Action::Reload];
        let pairs = [Action::Choose(List::Filters), Action::Choose(List::Tags), Action::All(true), Action::All(false)];
        for a in filters.into_iter().chain(others).chain(pairs).chain(numbered.concat()) {
            let carried = Carried { message: Message::of(a), vtable: &VTABLE };
            assert!(std::ptr::eq(carried.message, Message::of(a)));
            assert_eq!(unsafe { carried.action() }, Some(a));
        }
    }

    #[test]
    fn discords_own_messages_are_not_read() {
        static OTHER: VTable = VTable { drop: 0, size: 0, align: 1, type_id };
        let carried = Carried { message: 8 as *const Message, vtable: &OTHER };
        assert_eq!(unsafe { carried.action() }, None);
    }
}
