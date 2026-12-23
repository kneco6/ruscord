//! BetterFriendList: columns to sort the Friends page by, the date of each
//! friendship, favorites, and friends that are hidden from the list.
//!
//! Discord makes the rows from A to Z while it holds the lock of its state.
//! Afterwards ours sorts them and takes out those that are not to be shown.
//! It keeps the finished list, so after a click one of the values it compares
//! is changed for it to make a new one. The columns lie over the free
//! room of a title, so that Discord's own line stays as wide as it is. The clock
//! with the date is the first of a friend's buttons, so that Discord cuts off
//! what is too long before it.

mod people;
mod store;

use std::cell::{Cell as Slot, RefCell};
use std::cmp::Ordering as Order;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{ManuallyDrop, MaybeUninit};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use super::options::Opt;
use super::pin_dms::heading::{keep, AnyEl, Carried, Cell, Div, ListenerVtable, Parts};
use super::{Origin, Plugin};
use crate::host::Host;
use crate::log;
use crate::mem::{read_live, readable_at};
use crate::shared::menus::{self, Action, Item, Menu, Place, Target};
use crate::shared::state;
use people::{people, Date, FRIEND};
use store::{Account, List as Kept, Store};

static DATES: Opt = Opt::switch("date", "Show Date", "A clock next to each friend shows since when you are friends.", true);

pub const BETTER_FRIEND_LIST: Plugin = Plugin {
    id: "better-friend-list",
    name: "BetterFriendList",
    origin: Origin::better_discord("https://github.com/mwittrien/BetterDiscordAddons", &["DevilBro"]),
    description: "Sort your friends by name, status or date, and see since when you are friends. A right-click on a friend makes them a favorite or hides them, only on this PC.",
    notice: None,
    options: &[&DATES],
    needs: NEEDS,
    start,
    status: Some(status),
};

/// The list, the parts of a cell, the menu and who is signed in.
const NEEDS: &[&str] = &[
    "lists.friends", "lists.friends_drop", "lists.friends_page", "lists.friends_item", "presence.friend_buttons", "app.notify", "presence.refresh", "kit.new", "kit.flex",
    "kit.flex_col", "kit.px", "kit.gap", "kit.text_style", "kit.text_color", "kit.text", "kit.child", "kit.id", "kit.on_click",
    "kit.flex_none", "kit.min_w_0", "lists.div", "lists.div_child", "lists.div_into", "lists.tree", "lists.tree_host", "lists.interactivity",
    "lists.listener_grow", "lists.hovered", "lists.event_at", "lists.truncate", "read-state.div_flex", "read-state.div_center",
    "modal.width", "modal.full_width", "format-bar.absolute", "format-bar.left", "format-bar.right", "format-bar.tooltip", "media.menu_user", "media.menu_body", "media.menu_id", "media.menu_icon", "media.menu_grow",
    "channels.workspace", "channels.lock", "channels.unlock",
];

/// Out, and the iterator over all people. Returns out.
type Rows = unsafe extern "C-unwind" fn(*mut List, *mut Iter) -> *mut List;
/// Out, the page, the window and the context.
type Draw = unsafe extern "C-unwind" fn(*mut c_void, *mut u8, *mut c_void, *const Context) -> *mut c_void;
/// Out, the page's id, the number of the row, the window and the app.
type DrawRow = unsafe extern "C-unwind" fn(*mut AnyEl, *const Id, usize, *mut c_void, *mut c_void) -> *mut AnyEl;

/// Out, a `Div`, which is moved, and the elements to add to it.
type AddAll = unsafe extern "C-unwind" fn(*mut Div, *mut Div, *mut [usize; 3]) -> *mut Div;

/// Discord's number for a page, and its version.
type Id = [u32; 2];

#[repr(C)]
struct Context {
    app: *mut c_void,
    id: Id,
}

/// One row. It can be moved.
#[repr(C)]
#[derive(Clone, Copy)]
struct Row([u64; 14]);

/// The first word of a title. A person has 0 or 1 there.
const TITLE: u64 = 2;
/// The titles "Online" and "All friends", by the fourth word.
const OF_FRIENDS: std::ops::Range<u64> = 0..2;

impl Row {
    fn user(&self) -> u64 {
        self.0[12]
    }

    /// 0 online, 1 idle, 2 do not disturb, 3 and 4 offline.
    fn status(&self) -> u8 {
        self.0[13].to_le_bytes()[1]
    }

    /// What the person is to you.
    fn kind(&self) -> u8 {
        self.0[13].to_le_bytes()[2]
    }

    fn is_friend(&self) -> bool {
        self.0[0] < TITLE && self.kind() == FRIEND
    }

    /// The shown name in small letters.
    unsafe fn name(&self) -> String {
        const MAX: usize = 1000;
        // Behind the two counts of an `Arc`.
        let (at, len) = ((self.0[10] as usize).wrapping_add(0x10), self.0[11] as usize);
        let bytes = if len <= MAX { read_live(at, len) } else { None };
        String::from_utf8_lossy(&bytes.unwrap_or_default()).to_lowercase()
    }
}

/// Rust's `Vec`.
#[repr(C)]
struct List {
    cap: usize,
    rows: *mut Row,
    len: usize,
}

#[repr(C)]
struct Iter {
    others: [usize; 4],
    /// The held lock; its first word leads to the state.
    guard: *const usize,
}

const MAX_ROWS: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Column {
    Name,
    Status,
    Date,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Shown {
    #[default]
    All,
    Favorites,
    Hidden,
}

/// What is known of a Friends page.
#[derive(Default)]
struct Page {
    id: Id,
    /// Where it is while Discord draws it.
    at: usize,
    /// By what it is sorted, and whether the other way round. `None` is
    /// Discord's own order.
    order: Option<(Column, bool)>,
    shown: Shown,
    /// Its list is to be made again.
    stale: bool,
    /// How many of the list's friends are favorites, and how many hidden.
    favorites: usize,
    hidden: usize,
    since: HashMap<u64, Date>,
}

/// A page is new each time it is opened; no more than one per window is seen.
const MAX_PAGES: usize = 16;

#[derive(Default)]
struct Pages {
    all: Vec<Page>,
    /// The one that is drawn right now.
    drawn: Option<Id>,
}

impl Pages {
    fn get(&mut self, id: Id) -> Option<&mut Page> {
        self.all.iter_mut().find(|p| p.id == id)
    }
}

thread_local! {
    /// All of this happens on Discord's UI thread. Never borrowed while
    /// Discord's code runs.
    static PAGES: RefCell<Pages> = RefCell::default();
}

struct Friends {
    parts: Parts,
    notify: unsafe extern "C-unwind" fn(*mut c_void, u32, u32),
    /// Has all views drawn again, also those around the page that keep a
    /// picture of it.
    refresh: unsafe extern "C-unwind" fn(*mut c_void),
    /// Frees the rows, and the list if it has room of its own.
    drop: unsafe extern "C-unwind" fn(*mut List),
    store: Mutex<Store>,
    /// Offsets: of the state behind the lock, of the relationships in the
    /// state, and of the rows and of a value that is compared in the page.
    state: usize,
    relationships: usize,
    rows: usize,
    key: usize,
    clock: Option<u16>,
    down: Option<u16>,
    up: Option<u16>,
    account: unsafe fn(usize) -> Option<u64>,
}

// SAFETY: all of it is plain addresses and what has a lock.
unsafe impl Send for Friends {}
unsafe impl Sync for Friends {}

static FRIENDS: OnceLock<Friends> = OnceLock::new();
static ROWS: AtomicUsize = AtomicUsize::new(0);
static PAGE: AtomicUsize = AtomicUsize::new(0);
static ROW: AtomicUsize = AtomicUsize::new(0);
static ADD_ALL: AtomicUsize = AtomicUsize::new(0);

static LISTS: AtomicUsize = AtomicUsize::new(0);
static UNREAD: AtomicUsize = AtomicUsize::new(0);
static TITLES: AtomicUsize = AtomicUsize::new(0);
static CLICKS: AtomicUsize = AtomicUsize::new(0);
static CLOCKS: AtomicUsize = AtomicUsize::new(0);

fn status() -> String {
    let n = |what: &AtomicUsize| what.load(Ordering::Relaxed);
    format!("{} lists, {} without dates, {} titles with columns, {} clicks, {} clocks", n(&LISTS), n(&UNREAD), n(&TITLES), n(&CLICKS), n(&CLOCKS))
}

fn start(host: &Host) -> Result<(), String> {
    state::init(host)?;
    let at = |name: &str| host.constant(name).map(|at| at as usize);
    let icon = |name: &str| host.constant(name).ok().and_then(|n| u16::try_from(n).ok());
    let parts = Parts::load(host)?;
    if !parts.has_over() {
        return Err("nothing can lie over Discord's rows".into());
    }
    let friends = Friends {
        parts,
        // SAFETY: the types are those of the functions.
        notify: unsafe { host.call("app.notify")? },
        // SAFETY: the same.
        refresh: unsafe { host.call("presence.refresh")? },
        drop: unsafe { host.call("lists.friends_drop")? },
        store: Mutex::new(Store::load(&log::home())?),
        state: at("channels.state")?,
        relationships: at("lists.relationships")?,
        rows: at("lists.friends_rows")?,
        key: at("lists.friends_key")?,
        clock: icon("icon.Clock"),
        down: icon("icon.ChevronSmallDown"),
        up: icon("icon.ChevronSmallUp"),
        account: state::account_in,
    };
    FRIENDS.set(friends).map_err(|_| "started twice")?;
    menus::add(host, Menu::User, entries)?;
    // SAFETY: plugins start before Discord's own code. The hooks stay in. The
    // rows come last: without them nothing is sorted or hidden.
    unsafe {
        host.hook("lists.friends_page", page as Draw as usize, &PAGE)?;
        host.hook("presence.friend_buttons", add_all as AddAll as usize, &ADD_ALL)?;
        host.hook("lists.friends_item", row as DrawRow as usize, &ROW)?;
        host.hook("lists.friends", rows as Rows as usize, &ROWS)?;
    }
    Ok(())
}

fn lock(store: &Mutex<Store>) -> MutexGuard<'_, Store> {
    store.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs our own code; a bug in it must not reach Discord.
fn safely<R>(what: &str, f: impl FnOnce() -> Option<R>) -> Option<R> {
    log::safely("plugin better-friend-list", what, f)
}

unsafe extern "C-unwind" fn page(out: *mut c_void, at: *mut u8, window: *mut c_void, cx: *const Context) -> *mut c_void {
    safely("the page", || PAGES.with_borrow_mut(|pages| {
        let id = (*cx).id;
        if pages.get(id).is_none() {
            if pages.all.len() == MAX_PAGES {
                pages.all.remove(0);
            }
            pages.all.push(Page { id, ..Page::default() });
        }
        pages.drawn = Some(id);
        let page = pages.get(id)?;
        page.at = at as usize;
        if std::mem::take(&mut page.stale) {
            // Discord compares this `bool` with the current one. It is equal
            // to neither, so that the list is made again.
            let key = at.add(FRIENDS.get()?.key);
            if *key <= 1 {
                *key = 2;
            }
        }
        Some(())
    }));
    let original: Draw = std::mem::transmute(PAGE.load(Ordering::Acquire));
    let out = original(out, at, window, cx);
    safely("the page", || {
        PAGES.with_borrow_mut(|pages| pages.drawn = None);
        Some(())
    });
    out
}

unsafe extern "C-unwind" fn rows(out: *mut List, iter: *mut Iter) -> *mut List {
    // The original uses the iterator up. The lock stays held until we return.
    let guard = (*iter).guard;
    let original: Rows = std::mem::transmute(ROWS.load(Ordering::Acquire));
    let out = original(out, iter);
    let others = safely("sorting", || {
        let List { rows, len, .. } = unsafe { &*out };
        if !(1..=MAX_ROWS).contains(len) || !rows.is_aligned() || !readable_at(*rows as usize, len * size_of::<Row>()) {
            return None;
        }
        let friends = FRIENDS.get()?;
        let rows = unsafe { std::slice::from_raw_parts_mut(*rows, *len) };
        let (shown, others) = PAGES.with_borrow_mut(|pages| {
            let page = pages.get(pages.drawn?)?;
            Some(unsafe { arrange(friends, page, rows, guard) })
        })?;
        LISTS.fetch_add(1, Ordering::Relaxed);
        // Each row is in exactly one of the two. From here on nothing panics.
        rows[..shown.len()].copy_from_slice(&shown);
        unsafe { (*out).len = shown.len() };
        Some((friends.drop, others))
    });
    if let Some((drop, others)) = others.filter(|o| !o.1.is_empty()) {
        // Without room of its own, only what is in the rows is freed.
        let mut others = ManuallyDrop::new(others);
        let mut list = List { cap: 0, rows: others.as_mut_ptr(), len: others.len() };
        drop(&mut list);
        ManuallyDrop::drop(&mut others);
    }
    out
}

/// The rows to show in their order, and the others.
unsafe fn arrange(friends: &Friends, page: &mut Page, rows: &[Row], guard: *const usize) -> (Vec<Row>, Vec<Row>) {
    let state = guard.is_aligned().then(|| read_live(guard as usize, 8)).flatten();
    let state = state.and_then(|b| usize::from_le_bytes(b.try_into().ok()?).checked_add(friends.state));
    let known = state.and_then(|state| people(state + friends.relationships));
    if known.as_ref().is_none_or(|k| k.since.is_empty()) {
        UNREAD.fetch_add(1, Ordering::Relaxed);
    }
    page.since = known.map(|k| k.since).unwrap_or_default();
    let account = state.and_then(|state| (friends.account)(state));
    let kept = account.map(|id| lock(&friends.store).account(id)).unwrap_or_default();

    let is = |row: &Row, list: Kept| row.is_friend() && kept.list(list).contains(&row.user());
    page.hidden = rows.iter().filter(|r| is(r, Kept::Hidden)).count();
    page.favorites = rows.iter().filter(|r| is(r, Kept::Favorites) && !is(r, Kept::Hidden)).count();
    let all = rows.iter().filter(|r| r.is_friend()).count();
    // The way back is in the title, and an empty list has none.
    let shown = match page.shown {
        Shown::Favorites if page.favorites > 0 => Shown::Favorites,
        Shown::Hidden if page.hidden > 0 => Shown::Hidden,
        _ if all > 0 && page.hidden == rows.len() => Shown::Hidden,
        _ => Shown::All,
    };
    page.shown = shown;
    let fits = |row: &Row| match shown {
        Shown::All => !is(row, Kept::Hidden),
        Shown::Favorites => is(row, Kept::Favorites) && !is(row, Kept::Hidden),
        Shown::Hidden => is(row, Kept::Hidden),
    };
    let (mut shown, others): (Vec<Row>, Vec<Row>) = rows.iter().partition(|r| fits(r));
    if let Some((column, reversed)) = page.order {
        sort(&mut shown, column, reversed, &page.since);
    }
    (shown, others)
}

/// Names from A to Z, who is online first, or the newest friends first; or
/// the other way round. Who has no date comes last. Rows that are no friends
/// keep their places.
unsafe fn sort(rows: &mut [Row], column: Column, reversed: bool, since: &HashMap<u64, Date>) {
    let places: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].is_friend()).collect();
    let mut friends: Vec<(Row, String)> = places.iter().map(|&i| (rows[i], rows[i].name())).collect();
    let turned = |order: Order| if reversed { order.reverse() } else { order };
    // Equal ones stay in Discord's order.
    friends.sort_by(|(a, name), (b, other)| match column {
        Column::Name => turned(name.cmp(other)),
        Column::Status => turned(a.status().min(3).cmp(&b.status().min(3))),
        Column::Date => match (since.get(&a.user()), since.get(&b.user())) {
            (Some(a), Some(b)) => turned(b.cmp(a)),
            (a, b) => b.is_some().cmp(&a.is_some()),
        },
    });
    for (place, (row, _)) in places.into_iter().zip(friends) {
        rows[place] = row;
    }
}

/// Discord's grey for such titles, and its blue for the chosen one.
const GREY: u32 = 0x8A8E96;
const CHOSEN: u32 = 0x5865F2;
/// As in the original: the title has 200, and each column 170. The title starts
/// 28 from the left, and the line below it ends 10 before the right edge.
const COLUMNS: [u8; 2] = [28 + 200, 10];
const COLUMN_WIDTH: u8 = 170;
const TAB_WIDTH: u8 = 120;
/// The clock of 20, and as much room behind it as Discord's buttons of 36 have
/// around their icons.
const CLOCK_WIDTH: u8 = 28;

/// What the cells of a title do when clicked, behind the page's place.
const NAME: u32 = 0;
const STATUS: u32 = 1;
const DATE: u32 = 2;
const FAVORITES: u32 = 3;
const HIDDEN: u32 = 4;
const WHAT: u32 = 8;

fn title(friends: &Friends, page: &Page, place: usize) -> Vec<Cell> {
    let click = |what: u32, id| Some((place as u32 * WHAT + what, id));
    let mut cells = Vec::new();
    let mut column = |column, name: &str, what, id| {
        let after = page.order.filter(|o| o.0 == column).and_then(|o| if o.1 { friends.up } else { friends.down });
        cells.push(Cell { before: None, text: name.into(), after, color: GREY, width: COLUMN_WIDTH, tip: None, click: click(what, id) });
    };
    column(Column::Name, "Username", NAME, "ruscord-friends-name");
    column(Column::Status, "Status", STATUS, "ruscord-friends-status");
    if !page.since.is_empty() {
        column(Column::Date, "Date", DATE, "ruscord-friends-date");
    }
    let mut tab = |shown, count, name, what, id| {
        if count > 0 {
            let color = if page.shown == shown { CHOSEN } else { GREY };
            cells.push(Cell { before: None, text: format!("{name} — {count}"), after: None, color, width: TAB_WIDTH, tip: None, click: click(what, id) });
        }
    };
    tab(Shown::Favorites, page.favorites, "Favorites", FAVORITES, "ruscord-friends-favorites");
    tab(Shown::Hidden, page.hidden, "Hidden", HIDDEN, "ruscord-friends-hidden");
    cells
}

/// What a row gets, with a name for it.
enum More {
    Title(Vec<Cell>, &'static str),
    Clock(Clock),
}

struct Clock {
    cell: Cell,
    key: &'static str,
    window: *mut c_void,
    app: *mut c_void,
}

unsafe fn more(id: Id, index: usize, window: *mut c_void, app: *mut c_void) -> Option<More> {
    let friends = FRIENDS.get()?;
    PAGES.with_borrow(|pages| {
        let place = pages.all.iter().position(|p| p.id == id && p.at != 0)?;
        let page = &pages.all[place];
        // Pointer and length.
        let list = page.at + friends.rows;
        if !readable_at(list, 16) {
            return None;
        }
        let [rows, len] = *(list as *const [usize; 2]);
        if index >= len || len > MAX_ROWS || rows % 8 != 0 || !readable_at(rows, len * size_of::<Row>()) {
            return None;
        }
        let row = &*(rows as *const Row).add(index);
        if row.0[0] == TITLE {
            let kind = row.0[3];
            return OF_FRIENDS.contains(&kind).then(|| {
                TITLES.fetch_add(1, Ordering::Relaxed);
                More::Title(title(friends, page, place), keep(format!("ruscord-friends-title-{kind}")))
            });
        }
        if !row.is_friend() || !DATES.on() {
            return None;
        }
        let date = people::shown(page.since.get(&row.user())?)?;
        let tip = Some((date, keep(format!("ruscord-friend-date-{}", row.user()))));
        let cell = Cell { before: Some(friends.clock?), text: String::new(), after: None, color: GREY, width: CLOCK_WIDTH, tip, click: None };
        Some(More::Clock(Clock { cell, key: keep(format!("ruscord-friend-{}", row.user())), window, app }))
    })
}

unsafe extern "C-unwind" fn row(out: *mut AnyEl, id: *const Id, index: usize, window: *mut c_void, app: *mut c_void) -> *mut AnyEl {
    /// Also when the original unwinds.
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            CLOCK.set(None);
        }
    }
    let _clear = Clear;
    let title = match safely("a row", || more(*id, index, window, app)) {
        Some(More::Title(cells, key)) => Some((cells, key)),
        Some(More::Clock(clock)) => {
            CLOCK.set(Some(clock));
            None
        }
        None => None,
    };
    let original: DrawRow = std::mem::transmute(ROW.load(Ordering::Acquire));
    let out = original(out, id, index, window, app);
    if let (Some((cells, key)), Some(friends)) = (title, FRIENDS.get()) {
        out.write(friends.parts.over(out.read(), &cells, COLUMNS, key, &CLICKED, window, app));
    }
    out
}

thread_local! {
    /// For the friend whose row is drawn right now, until its buttons are.
    static CLOCK: Slot<Option<Clock>> = const { Slot::new(None) };
}

/// Discord uses this everywhere, but in a friend's row only for the buttons.
unsafe extern "C-unwind" fn add_all(out: *mut Div, div: *mut Div, all: *mut [usize; 3]) -> *mut Div {
    let original: AddAll = std::mem::transmute(ADD_ALL.load(Ordering::Acquire));
    // Not there while the thread ends.
    let clock = CLOCK.try_with(Slot::take).ok().flatten();
    let (Some(clock), Some(friends)) = (clock, FRIENDS.get()) else { return original(out, div, all) };
    CLOCKS.fetch_add(1, Ordering::Relaxed);
    let mut div = MaybeUninit::new(friends.parts.with_last_cell(div, &clock.cell, clock.key, clock.window, clock.app));
    original(out, div.as_mut_ptr(), all)
}

static CLICKED: ListenerVtable = ListenerVtable::new(clicked);

unsafe extern "C-unwind" fn clicked(_: *const c_void, carried: *const Carried, _window: *mut c_void, app: *mut c_void) {
    let id = safely("a click", || {
        let click = (*carried).category()?;
        PAGES.with_borrow_mut(|pages| {
            let page = pages.all.get_mut((click / WHAT) as usize)?;
            press(page, click % WHAT);
            Some(page.id)
        })
    });
    if let (Some([index, version]), Some(friends)) = (id, FRIENDS.get()) {
        CLICKS.fetch_add(1, Ordering::Relaxed);
        (friends.refresh)(app);
        (friends.notify)(app, index, version);
    }
}

/// A column goes from its order to the reverse, and then back to Discord's.
fn press(page: &mut Page, what: u32) {
    let column = match what {
        NAME => Column::Name,
        STATUS => Column::Status,
        DATE => Column::Date,
        _ => {
            let tab = if what == FAVORITES { Shown::Favorites } else { Shown::Hidden };
            page.shown = if page.shown == tab { Shown::All } else { tab };
            page.stale = true;
            return;
        }
    };
    page.order = match page.order {
        Some((now, false)) if now == column => Some((column, true)),
        Some((now, true)) if now == column => None,
        _ => Some((column, false)),
    };
    page.stale = true;
}

/// Discord's entry "Remove Friend", in the menus that have one.
const BELOW: Place = Place::Below(&["dm-remove-friend", "fp-remove-friend"]);

/// The entries for a friend.
fn entries(target: &Target) -> Vec<Item> {
    let friend = || unsafe {
        let user = target.user_id?;
        let friends = FRIENDS.get()?;
        let relationships = friends.relationships;
        let read = state::read(state::Client::of_target(target)?, move |s| Some((s.account_id()?, people(s.address() as usize + relationships)?)));
        let (account, known) = read??;
        known.friends.contains(&user).then(|| (account, user, lock(&friends.store).account(account)))
    };
    friend().map(|(account, user, kept)| items(account, user, &kept)).unwrap_or_default()
}

fn items(account: u64, user: u64, kept: &Account) -> Vec<Item> {
    let item = |label: &str, run| Item::new(label, None, Action::run(run, [account, user])).place(BELOW);
    let hide = if kept.hidden.contains(&user) { "Unhide Friend" } else { "Hide Friend" };
    let favorite = if kept.favorites.contains(&user) { "Remove Friend from Favorites" } else { "Add Friend to Favorites" };
    vec![item(favorite, |c| turn(c, Kept::Favorites)), item(hide, |c| turn(c, Kept::Hidden))]
}

/// Puts the person into the list, or takes them out if they are there.
fn turn(click: &menus::Click, list: Kept) {
    let [account, user] = click.data;
    let Some(friends) = FRIENDS.get() else { return };
    {
        let mut store = lock(&friends.store);
        let there = store.account(account).list(list).contains(&user);
        store.set(account, list, user, !there);
    }
    let ids: Vec<Id> = PAGES.with_borrow_mut(|pages| {
        pages.all.iter_mut().for_each(|p| p.stale = true);
        pages.all.iter().map(|p| p.id).collect()
    });
    // SAFETY: a click comes on the UI thread, with the app of its window.
    unsafe { (friends.refresh)(click.app) };
    for [index, version] in ids {
        // SAFETY: the same.
        unsafe { (friends.notify)(click.app, index, version) };
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::people::testing::{friend, map, Person};
    use super::super::pin_dms::heading::testing::{any, drawn, said, APP, PARTS, WINDOW};
    use super::*;
    use std::cell::Cell as Now;

    const STATE: usize = 0x10;
    const MAP: usize = 0x20;
    const ROWS_AT: usize = 0x30;
    const KEY: usize = 0x48;

    thread_local! {
        static MADE: RefCell<Vec<Row>> = const { RefCell::new(Vec::new()) };
        static GUARD: Now<usize> = const { Now::new(0) };
        static ACCOUNT: Now<u64> = const { Now::new(0) };
        static NOTIFIED: RefCell<Vec<Id>> = const { RefCell::new(Vec::new()) };
        static REFRESHED: Now<usize> = const { Now::new(0) };
        static FREED: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
        /// Draws the row with this number, if a test has its own.
        static DRAW: Now<Option<fn(usize) -> AnyEl>> = const { Now::new(None) };
        /// Rows have no buttons. For one test only: `ROW` belongs to all of them.
        static BARE: Now<bool> = const { Now::new(false) };
    }

    /// Discord's page: its rows, and the value that it compares.
    #[repr(C, align(8))]
    struct FakePage([u8; 0x50]);

    unsafe extern "C-unwind" fn make(out: *mut List, iter: *mut Iter) -> *mut List {
        (*iter).guard = std::ptr::null();
        let rows = MADE.with_borrow(|m| m.clone()).leak();
        out.write(List { cap: rows.len(), rows: rows.as_mut_ptr(), len: rows.len() });
        out
    }

    /// Makes the rows only if there are none or the value has changed.
    unsafe extern "C-unwind" fn draw(out: *mut c_void, at: *mut u8, window: *mut c_void, cx: *const Context) -> *mut c_void {
        assert_eq!((window as usize, (*cx).app as usize), (WINDOW, APP));
        let list = at.add(ROWS_AT) as *mut [usize; 2];
        if (*list)[0] == 0 || *at.add(KEY) != 1 {
            let mut iter = Iter { others: [0; 4], guard: GUARD.get() as *const usize };
            let mut made = std::mem::MaybeUninit::uninit();
            assert_eq!(rows(made.as_mut_ptr(), &mut iter), made.as_mut_ptr());
            let made = made.assume_init();
            let mut all = vec![title_row(1, made.len as u64)];
            all.extend_from_slice(std::slice::from_raw_parts(made.rows, made.len));
            list.write([all.as_ptr() as usize, all.len()]);
            all.leak();
            *at.add(KEY) = 1;
        }
        out
    }

    /// Every row has buttons.
    unsafe extern "C-unwind" fn draw_row(out: *mut AnyEl, _: *const Id, index: usize, window: *mut c_void, _: *mut c_void) -> *mut AnyEl {
        assert_eq!(window as usize, WINDOW);
        if BARE.get() {
            out.write(any("plain"));
            return out;
        }
        let row = DRAW.get().map_or_else(|| format!("row {index} "), |draw| said(draw(index)));
        out.write(any(&buttons(&row)));
        out
    }

    unsafe fn buttons(row: &str) -> String {
        let [mut div, mut out] = [const { MaybeUninit::<Div>::uninit() }; 2];
        div.as_mut_ptr().cast::<String>().write(row.into());
        assert_eq!(add_all(out.as_mut_ptr(), div.as_mut_ptr(), &mut [0, 8, 2]), out.as_mut_ptr());
        out.as_mut_ptr().cast::<String>().read()
    }

    unsafe extern "C-unwind" fn fake_add_all(out: *mut Div, div: *mut Div, all: *mut [usize; 3]) -> *mut Div {
        assert_eq!(*all, [0, 8, 2]);
        out.cast::<String>().write(format!("{}buttons", div.cast::<String>().read()));
        out
    }

    unsafe extern "C-unwind" fn notify(app: *mut c_void, index: u32, version: u32) {
        assert_eq!(app as usize, APP);
        NOTIFIED.with_borrow_mut(|n| n.push([index, version]));
    }

    unsafe extern "C-unwind" fn refresh(app: *mut c_void) {
        assert_eq!(app as usize, APP);
        REFRESHED.set(REFRESHED.get() + 1);
    }

    unsafe extern "C-unwind" fn free(list: *mut List) {
        assert_eq!((*list).cap, 0, "the room is not Discord's");
        let rows = std::slice::from_raw_parts((*list).rows, (*list).len);
        FREED.with_borrow_mut(|f| f.extend(rows.iter().map(Row::user)));
    }

    fn title_row(kind: u64, count: u64) -> Row {
        let mut row = Row([7; 14]);
        (row.0[0], row.0[3], row.0[4]) = (TITLE, kind, count);
        row
    }

    fn person(id: u64, name: &'static str, status: u8, kind: u8) -> Row {
        let text = Box::leak([&[1u8; 16], name.as_bytes()].concat().into_boxed_slice());
        let mut row = Row([0; 14]);
        (row.0[10], row.0[11], row.0[12]) = (text.as_ptr() as u64, name.len() as u64, id);
        row.0[13] = u64::from_le_bytes([9, status, kind, 9, 9, 9, 9, 9]);
        row
    }

    /// A page of an account of its own: Ben, ada, Cleo, who has no date, and a
    /// request between them.
    struct Test {
        page: Box<FakePage>,
        id: Id,
        account: u64,
    }

    fn open(id: u32) -> Test {
        static ONCE: OnceLock<()> = OnceLock::new();
        ONCE.get_or_init(|| {
            let home = std::env::temp_dir().join(format!("ruscord-friend-list-{}", std::process::id()));
            // Windows uses the number of a process again.
            let _ = std::fs::remove_dir_all(&home);
            let friends = Friends {
                parts: PARTS,
                notify,
                refresh,
                drop: free,
                store: Mutex::new(Store::load(&home).unwrap()),
                state: STATE,
                relationships: MAP,
                rows: ROWS_AT,
                key: KEY,
                clock: Some(4),
                down: Some(1),
                up: Some(3),
                account: |_| Some(ACCOUNT.get()),
            };
            assert!(FRIENDS.set(friends).is_ok());
            ROWS.store(make as Rows as usize, Ordering::Release);
            PAGE.store(draw as Draw as usize, Ordering::Release);
            ROW.store(draw_row as DrawRow as usize, Ordering::Release);
            ADD_ALL.store(fake_add_all as AddAll as usize, Ordering::Release);
        });
        let account = 1000 + u64::from(id);
        ACCOUNT.set(account);
        MADE.set(vec![person(2, "Ben", 4, FRIEND), person(9, "asker", 0, 3), person(1, "ada", 1, FRIEND), person(3, "Cleo", 0, FRIEND)]);
        known(&[friend(1, "2020-01-01T00:00:00Z"), friend(2, "2024-05-06T10:00:00.5+00:00"), Person { id: 3, kind: FRIEND, texts: [None; 2] }]);
        Test { page: Box::new(FakePage([0; 0x50])), id: [id, 7], account }
    }

    fn known(people: &[Person]) {
        let state = Box::leak(Box::new([0usize; 10]));
        state[(STATE + MAP) / 8..].copy_from_slice(&map(people, people.len()));
        GUARD.set(Box::leak(Box::new(state.as_ptr() as usize)) as *const usize as usize);
    }

    impl Test {
        fn draw(&mut self) -> Vec<u64> {
            let cx = Context { app: APP as *mut c_void, id: self.id };
            unsafe {
                page(0x10 as *mut c_void, self.page.0.as_mut_ptr(), WINDOW as *mut c_void, &cx);
                let [at, len] = *(self.page.0.as_ptr().add(ROWS_AT) as *const [usize; 2]);
                std::slice::from_raw_parts(at as *const Row, len)[1..].iter().map(Row::user).collect()
            }
        }

        fn row(&self, index: usize) -> String {
            self.row_by(row, index)
        }

        fn row_by(&self, draw: DrawRow, index: usize) -> String {
            let mut out = std::mem::MaybeUninit::uninit();
            unsafe {
                draw(out.as_mut_ptr(), &self.id, index, WINDOW as *mut c_void, APP as *mut c_void);
                said(out.assume_init())
            }
        }

        /// Clicks the cell of the title, from the left.
        fn click(&mut self, cell: usize) -> Vec<u64> {
            drawn();
            self.row(0);
            let cell = &drawn()[cell];
            unsafe { clicked(std::ptr::null(), cell, WINDOW as *mut c_void, APP as *mut c_void) };
            assert_eq!((NOTIFIED.take(), REFRESHED.take()), (vec![self.id], 1));
            self.draw()
        }

        fn choose(&self, user: u64, entry: usize) -> String {
            let kept = lock(&FRIENDS.get().unwrap().store).account(self.account);
            let item = &items(self.account, user, &kept)[entry];
            let Action::Run(run, data) = item.action else { panic!("a click") };
            run(&menus::Click { data, window: WINDOW as *mut c_void, app: APP as *mut c_void });
            item.label.clone()
        }
    }

    /// The rows of a friend, a request and two more friends, as `draw` makes
    /// them for Discord. For a test of several plugins at once.
    pub fn rows_with(on: bool, draw: fn(usize) -> AnyEl) -> Vec<String> {
        let mut t = open(90);
        t.draw();
        DRAW.set(Some(draw));
        let rows = (1..5).map(|n| t.row_by(if on { row } else { draw_row }, n)).collect();
        DRAW.set(None);
        rows
    }

    const FAVORITE: usize = 0;
    const HIDE: usize = 1;
    /// The first tab stands behind the three columns.
    const TAB: usize = 3;

    #[test]
    fn layouts_are_discords() {
        assert_eq!((size_of::<Row>(), std::mem::offset_of!(Iter, guard)), (0x70, 0x20));
        assert_eq!((std::mem::offset_of!(Context, id), size_of::<List>()), (8, 24));
        let row = person(5, "x", 2, 3);
        assert_eq!((row.user(), row.status(), row.kind()), (5, 2, 3));
        // As the page reads them.
        let byte = |at: usize| unsafe { *(&row as *const Row as *const u8).add(at) };
        assert_eq!((byte(0x60), byte(0x69), byte(0x6A)), (5, 2, 3));
    }

    #[test]
    fn it_needs_all_that_its_parts_need() {
        use super::super::pin_dms::heading::{NEEDS as PARTS, OVER};
        for part in [PARTS, OVER, menus::USER, state::NEEDS] {
            for role in part {
                assert!(NEEDS.contains(role), "{role}");
            }
        }
    }

    #[test]
    fn it_starts_with_discords_order_and_the_columns() {
        let mut t = open(1);
        assert_eq!(t.draw(), [2, 9, 1, 3]);
        let title = t.row(0);
        let cell = |name: &str, id| format!("[4:w170 [8A8E96FF {name}]#ruscord-friends-{id} hand ]");
        let columns = [cell("Username", "name"), cell("Status", "status"), cell("Date", "date")].concat();
        assert_eq!(title, format!("<flex center <row 0 buttons><absolute left=228 right=10 <ruscord-friends-title-1: 0:full {columns}>>>"));
    }

    #[test]
    fn a_column_sorts_down_then_up_then_not() {
        let mut t = open(2);
        t.draw();
        assert_eq!(t.click(0), [1, 9, 2, 3], "from A to Z; the request keeps its place");
        assert!(t.row(0).contains("Username][(down)]"));
        assert_eq!(t.click(0), [3, 9, 2, 1]);
        assert!(t.row(0).contains("Username][(up)]"));
        assert_eq!(t.click(0), [2, 9, 1, 3]);
        assert_eq!(t.click(1), [3, 9, 1, 2], "online first");
        assert_eq!(t.click(2), [2, 9, 1, 3], "the newest first");
        assert_eq!(t.click(2), [1, 9, 2, 3], "without a date still last");
    }

    #[test]
    fn a_friend_has_a_clock_with_the_date() {
        let mut t = open(3);
        t.draw();
        assert_eq!(t.row(1), "row 1 <ruscord-friend-2: 4:w28 [(clock)]#ruscord-friend-date-2 tip=6 May 2024>buttons");
        assert_eq!(t.row(2), "row 2 buttons", "a request");
        assert_eq!(t.row(4), "row 4 buttons", "no date is known");
        assert_eq!(t.row(5), "row 5 buttons", "no such row");
        assert_eq!(Test { id: [77, 7], ..open(3) }.row(1), "row 1 buttons", "a page that was never drawn");
        assert_eq!(unsafe { buttons("elsewhere ") }, "elsewhere buttons");
    }

    /// Discord could draw a row without them.
    #[test]
    fn a_clock_never_gets_into_another_row() {
        let mut t = open(9);
        t.draw();
        unsafe {
            let window = WINDOW as *mut c_void;
            let clock = more(t.id, 1, window, APP as *mut c_void);
            assert!(matches!(clock, Some(More::Clock(_))));
        }
        BARE.set(true);
        let shown = t.row(1);
        BARE.set(false);
        assert_eq!((shown, unsafe { buttons("next ") }), ("plain".into(), "next buttons".into()));
    }

    #[test]
    fn a_hidden_friend_is_only_in_the_tab() {
        let mut t = open(4);
        t.draw();
        assert_eq!(t.choose(1, HIDE), "Hide Friend");
        assert!(NOTIFIED.take().contains(&t.id));
        assert_eq!(REFRESHED.take(), 1);
        assert_eq!(t.draw(), [2, 9, 3]);
        assert_eq!(FREED.take(), [1]);
        assert!(t.row(0).contains("Hidden — 1"));
        assert_eq!(t.click(TAB), [1]);
        assert!(t.row(0).contains("5865F2FF Hidden — 1"));
        assert_eq!(t.click(TAB), [2, 9, 3], "the second click goes back");
        t.click(TAB);
        assert_eq!(t.choose(1, HIDE), "Unhide Friend");
        assert_eq!(t.draw(), [2, 9, 1, 3], "the tab is empty now");
    }

    #[test]
    fn favorites_have_a_tab_and_can_be_sorted() {
        let mut t = open(5);
        t.draw();
        assert_eq!(t.choose(1, FAVORITE), "Add Friend to Favorites");
        t.choose(2, FAVORITE);
        NOTIFIED.take();
        REFRESHED.take();
        t.draw();
        assert_eq!(t.click(TAB), [2, 1]);
        assert_eq!(t.click(0), [1, 2]);
        t.choose(1, HIDE);
        assert_eq!(t.draw(), [2]);
        assert_eq!(t.choose(2, FAVORITE), "Remove Friend from Favorites");
        assert_eq!(t.draw(), [2, 9, 3], "all, still by name");
    }

    /// Without a title there would be no way back.
    #[test]
    fn if_all_are_hidden_they_are_shown() {
        let mut t = open(6);
        MADE.set(vec![person(2, "Ben", 4, FRIEND)]);
        t.choose(2, HIDE);
        assert_eq!(t.draw(), [2]);
        assert!(t.row(0).contains("5865F2FF Hidden — 1"));
    }

    #[test]
    fn what_looks_different_stays_as_it_is() {
        let mut t = open(8);
        for bad in [0usize, 8, 0x1001] {
            GUARD.set(bad);
            t.page = Box::new(FakePage([0; 0x50]));
            assert_eq!(t.draw(), [2, 9, 1, 3]);
            assert!(!t.row(0).contains("Date"));
            assert_eq!(t.row(1), "row 1 buttons");
        }
        MADE.set(vec![]);
        t.page = Box::new(FakePage([0; 0x50]));
        assert!(t.draw().is_empty());
    }
}
