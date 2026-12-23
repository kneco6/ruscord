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
    /// Opens or closes the list of filters.
    Choose,
    /// Opens what is to be known about the plugin with this index.
    Info(usize),
    /// Opens the options of the plugin with this index.
    Window(usize),
    /// Turns the plugin with this index off, if it is paused.
    KeepOff(usize),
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

/// Rust's `RcBox` as Discord's build lays it out, with one data word.
#[repr(C)]
pub struct Message {
    /// Discord counts without atomics, and we count only on its UI thread.
    strong: AtomicUsize,
    weak: AtomicUsize,
    /// 0 opens the log folder, 1 to 3 are the filters, 4 is their list, and 5
    /// restarts.
    /// Above that, five kinds take turns, each with its number.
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
            Action::Choose => 4,
            Action::Restart => 5,
            Action::Toggle(plugin) => 5 * plugin + 6,
            Action::Info(plugin) => 5 * plugin + 7,
            Action::Window(plugin) => 5 * plugin + 8,
            Action::Option(number) => 5 * number + 9,
            Action::KeepOff(plugin) => 5 * plugin + 10,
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
            4 => Action::Choose,
            5 => Action::Restart,
            n => {
                let kinds = [Action::Toggle, Action::Info, Action::Window, Action::Option, Action::KeepOff];
                kinds[(n - 6) % 5]((n - 6) / 5)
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
        let numbered = [0, 1, 7].map(|n| [Action::Toggle(n), Action::Info(n), Action::Window(n), Action::Option(n), Action::KeepOff(n)]);
        let others = [Action::OpenLogFolder, Action::Choose, Action::Restart];
        for a in filters.into_iter().chain(others).chain(numbered.concat()) {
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
