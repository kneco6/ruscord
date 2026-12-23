//! "Add Category" in the menu behind the three dots at "Direct Messages".
//!
//! That menu is not one of `shared/menus.rs`: its rows have only an id and a
//! label, and one function of Discord's gets the id of the chosen one.

use std::cell::Cell;
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;

use super::menu::ADD;
use super::{create, safely, PINS, VIEWS};
use crate::host::Host;
use crate::log;
use crate::settings::draw::SmolStr;
use crate::shared::{later, menus};

/// Short enough that Discord keeps it inside the row.
const ID: &str = "ruscord-add-category";
const ROW: usize = 0x4B0;

type Block = [u64; ROW / 8];

/// Rust's `Vec` of rows as Discord's build lays it out.
#[repr(C)]
struct List {
    cap: usize,
    ptr: *mut Block,
    len: usize,
}

/// The list, nothing, the app.
type Rows = unsafe extern "C-unwind" fn(*mut List, *const c_void, *mut c_void) -> *mut List;
/// Discord's own data, the id of the chosen row, the app.
type Select = unsafe extern "C-unwind" fn(*const c_void, *const u8, *mut c_void);

struct Dots {
    /// Makes a row: out, the id and its length, the label, which it takes.
    item: unsafe extern "C-unwind" fn(*mut Block, *const u8, usize, *mut SmolStr) -> *mut Block,
    /// Room for one more row.
    grow: unsafe extern "C-unwind" fn(*mut List),
    /// Runs something with a window and the app, once Discord is done.
    soon: unsafe fn(*mut c_void, *mut c_void, later::Run),
}

static DOTS: OnceLock<Dots> = OnceLock::new();
static ROWS: AtomicUsize = AtomicUsize::new(0);
static SELECT: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// Whose menu was opened last: the account and the window. A choice comes
    /// without its window.
    static OPENED: Cell<Option<(u64, usize)>> = const { Cell::new(None) };
}

/// The plugin also works without it.
pub fn start(host: &Host) -> Result<(), String> {
    later::init_after(host)?;
    // SAFETY: the types are those of the functions, and plugins start before
    // Discord's own code. The rows come last: without them nobody chooses ours.
    unsafe {
        let dots = Dots { item: host.call("lists.dots_item")?, grow: host.call("lists.dots_grow")?, soon: later::after_update };
        let _ = DOTS.set(dots);
        host.get("lists.dots_rows")?;
        host.hook("lists.dots_select", select as Select as usize, &SELECT)?;
        host.hook("lists.dots_rows", rows as Rows as usize, &ROWS)?;
    }
    Ok(())
}

unsafe extern "C-unwind" fn rows(out: *mut List, data: *const c_void, app: *mut c_void) -> *mut List {
    let original: Rows = std::mem::transmute(ROWS.load(Ordering::Acquire));
    let list = original(out, data, app);
    // The dots are in the heading of the list that was drawn last.
    let opened = safely("the dots", || VIEWS.with_borrow(|v| v.last_drawn()));
    OPENED.set(opened);
    if let (Some(d), Some(_)) = (DOTS.get(), opened) {
        add(d, &mut *out);
    }
    list
}

unsafe fn add(d: &Dots, list: &mut List) {
    let mut row = MaybeUninit::<Block>::uninit();
    (d.item)(row.as_mut_ptr(), ID.as_ptr(), ID.len(), &mut SmolStr::new(ADD));
    if list.len == list.cap {
        (d.grow)(list);
    }
    list.ptr.add(list.len).write(row.assume_init());
    list.len += 1;
    static FIRST: AtomicBool = AtomicBool::new(true);
    if FIRST.swap(false, Ordering::Relaxed) {
        log::append("plugin pin-dms: the dots at Direct Messages have an entry");
    }
}

/// A short text is in Discord's string itself, behind its length.
unsafe fn is_ours(id: *const u8) -> bool {
    id.read() as usize == ID.len() && std::slice::from_raw_parts(id.add(1), ID.len()) == ID.as_bytes()
}

unsafe extern "C-unwind" fn select(data: *const c_void, id: *const u8, app: *mut c_void) {
    if !is_ours(id) {
        let original: Select = std::mem::transmute(SELECT.load(Ordering::Acquire));
        return original(data, id, app);
    }
    if let (Some(d), Some((account, window))) = (DOTS.get(), OPENED.take()) {
        // The menu is still closing, and the window may be in use.
        (d.soon)(window as *mut c_void, app, Box::new(move |window, app| ask(account, window, app)));
    }
}

fn ask(account: u64, window: *mut c_void, app: *mut c_void) {
    if let Some(pins) = PINS.get() {
        create(pins, account, None, &menus::Click { data: [0; 2], window, app });
    }
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use std::cell::RefCell;

    thread_local! {
        static LATER: RefCell<Vec<later::Run>> = const { RefCell::new(Vec::new()) };
        static CLEANED: Cell<usize> = const { Cell::new(0) };
    }

    const CLEAN_UP: &str = "clean-up-inactive-gdms";

    fn text(s: &str) -> [u8; 24] {
        let mut id = [0; 24];
        id[0] = s.len() as u8;
        id[1..=s.len()].copy_from_slice(s.as_bytes());
        id
    }

    /// The id in the first words, the label behind it.
    unsafe extern "C-unwind" fn item(out: *mut Block, id: *const u8, len: usize, label: *mut SmolStr) -> *mut Block {
        let id = std::str::from_utf8(std::slice::from_raw_parts(id, len)).unwrap();
        out.write([0; ROW / 8]);
        out.cast::<[u8; 24]>().write(text(id));
        out.cast::<SmolStr>().add(1).write(label.read());
        out
    }
    unsafe extern "C-unwind" fn grow(list: *mut List) {
        let mut rows = Vec::from_raw_parts((*list).ptr, (*list).len, (*list).cap);
        rows.reserve_exact(4);
        list.write(of(rows));
    }
    fn of(rows: Vec<Block>) -> List {
        let mut rows = std::mem::ManuallyDrop::new(rows);
        List { cap: rows.capacity(), ptr: rows.as_mut_ptr(), len: rows.len() }
    }
    unsafe extern "C-unwind" fn discord_rows(out: *mut List, _: *const c_void, _: *mut c_void) -> *mut List {
        let mut row = [0; ROW / 8];
        item(&mut row, CLEAN_UP.as_ptr(), CLEAN_UP.len(), &mut SmolStr::new("Clean up"));
        out.write(of(vec![row]));
        out
    }
    unsafe extern "C-unwind" fn discord_select(data: *const c_void, _: *const u8, _: *mut c_void) {
        assert_eq!(data as usize, 7);
        CLEANED.set(CLEANED.get() + 1);
    }

    /// The ids of the rows when the menu opens.
    pub fn open(app: usize) -> Vec<String> {
        let soon = |_, _, run| LATER.with_borrow_mut(|l| l.push(run));
        DOTS.get_or_init(|| Dots { item, grow, soon });
        ROWS.store(discord_rows as Rows as usize, Ordering::Release);
        SELECT.store(discord_select as Select as usize, Ordering::Release);
        let mut list = MaybeUninit::<List>::uninit();
        let rows = unsafe {
            rows(list.as_mut_ptr(), std::ptr::null(), app as *mut c_void);
            let list = list.assume_init();
            Vec::from_raw_parts(list.ptr, list.len, list.cap)
        };
        let id = |row: &Block| {
            let bytes = unsafe { &*(row as *const Block).cast::<[u8; 24]>() };
            String::from_utf8(bytes[1..=bytes[0] as usize].to_vec()).unwrap()
        };
        rows.iter().map(id).collect()
    }

    /// Chooses a row. Returns how often Discord's own was chosen so far.
    pub fn choose(id: &str, app: usize) -> usize {
        unsafe { select(7 as *const c_void, text(id).as_ptr(), app as *mut c_void) };
        CLEANED.get()
    }

    /// Discord is done with the click.
    pub fn finish(window: usize, app: usize) {
        for run in LATER.take() {
            run(window as *mut c_void, app as *mut c_void);
        }
    }
}
