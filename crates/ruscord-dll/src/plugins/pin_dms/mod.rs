//! PinDMs: the person's own categories in the list of direct messages.
//!
//! Discord asks one function for the conversations to show. Ours returns them
//! sorted by category, without those of a closed one, so that the list, the
//! arrow keys and the selection all agree. The headings are no rows of their
//! own: they are drawn together with the row below them. Invented rows would
//! need invented ids, and Discord sends the list's ids to its servers.
//!
//! Discord's own heading "Direct Messages" is the last row before the
//! conversations. The first category takes its place, and it moves down to
//! those without a category.

mod dialog;
mod dots;
pub(super) mod heading;
mod layout;
mod menu;
pub(super) mod store;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Instant;

use super::options::Opt;
use super::{Origin, Plugin};
use crate::host::Host;
use crate::log;
use crate::shared::later::{self, Notify};
use crate::shared::menus::{self, Item, Menu, Opener, ViewContext as Context, Weak};
use crate::shared::save;
use crate::shared::state;
use heading::{AnyEl, Carried, Headings, ListenerVtable, Listeners, Parts, PressVtable};
use layout::{How, Layout};
use store::{Account, Change, Store};

pub const PIN_DMS: Plugin = Plugin {
    id: "pin-dms",
    name: "PinDMs",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/pinDms", &["V (Vendicated)", "Syncxv"]),
    description: "Sort your direct messages into categories with your own names and colours: right-click a conversation, or use the three dots at Direct Messages, to add one. They are saved only on this PC.",
    needs: NEEDS,
    notice: None,
    options: &[&PIN_ORDER, &CAN_COLLAPSE],
    start,
    status: Some(status),
};

static PIN_ORDER: Opt = Opt::choice(
    "pin-order",
    "Pin Order",
    "Which order should pinned DMs be displayed in?",
    &[("last-message", "Most recent message"), (CUSTOM, "Custom (right click channels to reorder)")],
    0,
);
const CUSTOM: &str = "custom";
static CAN_COLLAPSE: Opt = Opt::switch("can-collapse-dm-section", "Can Collapse DM Section", "Allow the normal DM section to be closed with a click on its heading.", false);

/// What the person set. `open` is not known here.
fn options() -> How {
    How { custom: PIN_ORDER.chosen() == 1, can_close_rest: CAN_COLLAPSE.on(), open: None }
}

/// The list, its redraw, the parts of a heading, the menus and who is signed
/// in.
const NEEDS: &[&str] = &[
    "lists.dm_ids", "lists.dm_row", "lists.dm_update", "app.notify", "presence.refresh", "kit.new", "kit.flex", "kit.flex_col", "kit.px", "kit.gap",
    "kit.text_style", "kit.text_color", "kit.text", "kit.child", "kit.id", "kit.on_click", "lists.div", "lists.div_child",
    "lists.div_into", "lists.tree", "lists.tree_host", "media.menu_user", "media.menu_group", "media.menu_submenu",
    "media.menu_body", "media.menu_id", "media.menu_icon", "media.menu_grow", "channels.workspace", "channels.lock", "channels.unlock",
    "lists.interactivity", "lists.listener_grow", "lists.hovered", "lists.event_at", "lists.entity_upgrade", "lists.entity_update",
    "lists.entity_drop", "lists.menu_open", "lists.menu_tone",
    "modal.host", "modal.drop_host", "modal.new", "modal.open", "modal.close", "modal.entity", "modal.alloc", "modal.picture",
    "modal.add_picture", "modal.items_center", "modal.justify_center", "modal.width", "modal.height", "modal.full_width",
    "kit.padding", "kit.rounded", "look.press", "modal.map_clicks", "history.bg", "history.new_text", "kit.min_w_0", "kit.flex_none",
    "kit.cursor_pointer", "look.search_new", "look.search_on_clear", "look.search_build",
];

/// For the log: what Discord called, and what came of it.
struct Counts {
    categories: AtomicUsize,
    renewed: AtomicUsize,
    updates: AtomicUsize,
    hidden: AtomicUsize,
    other_page: AtomicUsize,
    no_account: AtomicUsize,
    ids: AtomicUsize,
    rows: AtomicUsize,
    /// Rows of conversations in a window whose account was not known yet.
    early_rows: AtomicUsize,
    /// The longest time from a click to the first new row, in microseconds.
    slowest: AtomicUsize,
    /// Clicks whose result was drawn.
    clicks: AtomicUsize,
}

static COUNTS: Counts = Counts {
    categories: AtomicUsize::new(0),
    renewed: AtomicUsize::new(0),
    updates: AtomicUsize::new(0),
    hidden: AtomicUsize::new(0),
    other_page: AtomicUsize::new(0),
    no_account: AtomicUsize::new(0),
    ids: AtomicUsize::new(0),
    rows: AtomicUsize::new(0),
    early_rows: AtomicUsize::new(0),
    slowest: AtomicUsize::new(0),
    clicks: AtomicUsize::new(0),
};

const LOGGED_CLICKS: usize = 5;

fn count(what: &AtomicUsize) {
    what.fetch_add(1, Ordering::Relaxed);
}

fn status() -> String {
    let n = |what: &AtomicUsize| what.load(Ordering::Relaxed);
    let c = &COUNTS;
    format!(
        "showed {} categories, list made again {} times; updates {} (not shown {}, other page {}, no account {}), id lists {}, rows {} (too early {}); {} clicks, from one to the new rows {:.1} ms at most",
        n(&c.categories), n(&c.renewed), n(&c.updates), n(&c.hidden), n(&c.other_page), n(&c.no_account), n(&c.ids), n(&c.rows), n(&c.early_rows), n(&c.clicks), n(&c.slowest) as f64 / 1000.0,
    )
}

/// The workspace and the app; the ids of the conversations to show. Discord
/// uses Rust's own calling convention here, which returns pointer and length
/// in rax and rdx.
type Ids = unsafe fn(*const u8, *const u8) -> (*const u64, usize);
/// Out, the workspace, the list view, the row's number, the header above the
/// list, the window, the workspace's context.
type Row = unsafe extern "C-unwind" fn(*mut AnyEl, *const u8, *mut c_void, usize, *const u8, *mut c_void, *const Context) -> *mut AnyEl;
/// The workspace, the list view, the selection, if the list is shown, if its
/// rows changed, the window, the workspace's context.
type Update = unsafe extern "C-unwind" fn(*const u8, *mut c_void, *const usize, u8, u8, *mut c_void, *const Context);

/// Asks the workspace what it shows: out, the workspace, its context. The
/// answer is moved into the second, which gives what it is and its id in rax
/// and rdx.
#[derive(Clone, Copy)]
struct Shows {
    place: unsafe extern "C-unwind" fn(*mut [u64; 0x118 / 8], *const u8, *const Context) -> *mut [u64; 0x118 / 8],
    kind: unsafe fn(*mut [u64; 0x118 / 8]) -> (usize, u64),
}
/// The kind for a conversation.
const CONVERSATION: usize = 7;

impl Shows {
    unsafe fn load(host: &Host) -> Result<Shows, String> {
        Ok(Shows { place: host.call("lists.place")?, kind: host.call("lists.place_kind")? })
    }

    unsafe fn conversation(&self, workspace: *const u8, cx: *const Context) -> Option<u64> {
        let mut place = std::mem::MaybeUninit::uninit();
        (self.place)(place.as_mut_ptr(), workspace, cx);
        let (kind, id) = (self.kind)(place.as_mut_ptr());
        (kind == CONVERSATION).then_some(id)
    }
}

struct Pins {
    parts: Parts,
    /// Without it a closed category also hides the open conversation.
    shows: Option<Shows>,
    options: fn() -> How,
    notify: Notify,
    /// Has all views of all windows drawn again.
    refresh: unsafe extern "C-unwind" fn(*mut c_void),
    /// Who is signed in. Without an answer the list stays as Discord has it.
    /// Takes Discord's lock, so none may be held.
    account_of: unsafe fn(*const Context) -> Option<u64>,
    /// Locked only to look or to save, never while Discord's code runs.
    store: Mutex<Store>,
    /// With the window and the app of a click.
    ask: unsafe fn(dialog::Ask, dialog::OnAnswer, *mut c_void, *mut c_void),
    /// Draws a view again, when Discord is done with this drawing.
    soon: fn(Notify, *mut c_void, [u32; 2]),
    /// Opens a menu at a point in the workspace's window, with this app.
    menu: Box<dyn Fn(*mut c_void, &Weak, [f32; 2], Vec<Item>) + Send + Sync>,
}

static PINS: OnceLock<Pins> = OnceLock::new();
static IDS: AtomicUsize = AtomicUsize::new(0);
static ROW: AtomicUsize = AtomicUsize::new(0);
static UPDATE: AtomicUsize = AtomicUsize::new(0);

/// How many layouts stay in memory after the last use of ours. Discord may
/// still hold their ids for a moment.
const RETIRED: usize = 256;
/// More windows than anybody has: then those seen are old addresses.
const MAX_WINDOWS: usize = 16;
/// More conversations than Discord shows: then it is not a list.
const MAX_IDS: usize = 100_000;

/// The categories as one window's list shows them now. They change only
/// together with the list, or rows and numbers would not fit.
struct View {
    id: u64,
    account: Arc<Account>,
    how: How,
    /// With what it was made from.
    layout: Option<(Vec<u64>, Arc<Layout>)>,
    /// The window it was last drawn in, and its workspace, which draws it
    /// again.
    drawn: Option<(usize, Weak)>,
}

#[derive(Default)]
struct Views {
    by_workspace: HashMap<usize, View>,
    /// The workspace whose list was drawn last.
    last: Option<usize>,
    /// Layouts no longer shown, the oldest first.
    retired: VecDeque<Arc<Layout>>,
    /// Without a view, but drawn again to get one. Only once each.
    asked: Vec<usize>,
}

/// Whose list, and what draws it again.
type Whose = (u64, [u32; 2]);

impl Views {
    /// Every layout must end here, not just be dropped.
    fn retire(&mut self, layout: Option<(Vec<u64>, Arc<Layout>)>) {
        self.retired.extend(layout.map(|(_, layout)| layout));
        while self.retired.len() > RETIRED {
            self.retired.pop_front();
        }
    }

    /// Forgets a window's list. Returns where it was drawn, if it was there.
    fn remove(&mut self, workspace: usize) -> Option<Option<(usize, Weak)>> {
        let view = self.by_workspace.remove(&workspace)?;
        self.retire(view.layout);
        Some(view.drawn)
    }

    /// The one list that fits. `None` if there are none, or two accounts'.
    fn whose(&self, fits: impl Fn(&View, usize) -> bool) -> Option<Whose> {
        let mut found = self.by_workspace.values().filter_map(|v| {
            let (window, workspace) = v.drawn?;
            fits(v, window).then_some((v.id, workspace.entity))
        });
        let first = found.next()?;
        found.all(|other| other.0 == first.0).then_some(first)
    }

    /// A window shows one list. After another account was chosen in it, that
    /// is not the one from before.
    fn drawn(&mut self, workspace: usize, window: usize, weak: Weak) {
        self.last = Some(workspace);
        for (w, view) in &mut self.by_workspace {
            if *w == workspace {
                view.drawn = Some((window, weak));
            } else if view.drawn.is_some_and(|d| d.0 == window) {
                view.drawn = None;
            }
        }
    }

    /// The account and the window of the list drawn last.
    fn last_drawn(&self) -> Option<(u64, usize)> {
        let view = self.by_workspace.get(&self.last?)?;
        Some((view.id, view.drawn?.0))
    }

    /// Whose list the window shows, and its workspace.
    fn shown_in(&self, window: usize) -> Option<(u64, Weak)> {
        self.by_workspace.values().find_map(|v| Some((v.id, v.drawn.filter(|d| d.0 == window)?.1)))
    }
}

thread_local! {
    /// All of this happens on Discord's UI thread.
    static VIEWS: RefCell<Views> = RefCell::default();
    /// When the person's change was to be drawn, until the list is made again, and
    /// from then until its first row is drawn.
    static CLICKED: Cell<Option<Instant>> = const { Cell::new(None) };
    static REMADE: Cell<Option<Instant>> = const { Cell::new(None) };
}

fn start(host: &Host) -> Result<(), String> {
    state::init(host)?;
    if let Err(e) = state::init_people(host) {
        log::append(&format!("plugin pin-dms: only in the menus of the list of conversations: {e}"));
    }
    later::init(host);
    dialog::init(host)?;
    let home = log::home();
    let opener = Opener::new(host)?;
    let store = Store::load(&home)?;
    if store.by_hand() {
        PIN_ORDER.set_json(&CUSTOM.into());
    }
    let pins = Pins {
        parts: Parts::load(host)?,
        // SAFETY: the types are those of the functions.
        shows: unsafe { Shows::load(host) }.ok(),
        options,
        // SAFETY: the type is that of the function.
        notify: unsafe { host.call("app.notify")? },
        // SAFETY: the same as for `notify`.
        refresh: unsafe { host.call("presence.refresh")? },
        account_of,
        store: Mutex::new(store),
        ask: dialog::open,
        soon: |notify, app, view| later::notify_after(later::SOON, notify, app, view),
        // SAFETY: called only in a click on a heading that this workspace drew.
        menu: Box::new(move |app, workspace, at, items| unsafe { opener.open(app, workspace, at, "Category", items) }),
    };
    PINS.set(pins).map_err(|_| "started twice")?;
    // SAFETY: plugins start before Discord's own code. The hooks stay in. The
    // ids come last: without them the others do nothing.
    unsafe {
        menus::add(host, Menu::User, menu::entries)?;
        menus::add(host, Menu::Group, menu::entries)?;
        host.hook("lists.dm_row", row as Row as usize, &ROW)?;
        host.hook("lists.dm_update", update as Update as usize, &UPDATE)?;
        host.hook("lists.dm_ids", ids as Ids as usize, &IDS)?;
    }
    if let Err(e) = menus::add(host, Menu::Profile, menu::entries) {
        log::append(&format!("plugin pin-dms: nothing in the dots of a profile: {e}"));
    }
    if let Err(e) = dots::start(host) {
        log::append(&format!("plugin pin-dms: nothing in the dots at Direct Messages: {e}"));
    }
    Ok(())
}

/// By the context, as the list's own code does it at the start of an update
/// and of a row. The workspace that it also gets doesn't lead there.
unsafe fn account_of(cx: *const Context) -> Option<u64> {
    state::account_id(state::Client::of_context(cx.cast())?)
}

fn lock(store: &Mutex<Store>) -> MutexGuard<'_, Store> {
    store.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs our own code; a bug in it must not reach Discord.
fn safely<R>(what: &str, f: impl FnOnce() -> Option<R>) -> Option<R> {
    log::safely("plugin pin-dms", what, f)
}

/// Soon, on another thread: the click must not wait for the disk.
fn save(store: &Store) {
    let (file, contents) = store.contents();
    save::later(file, "plugin pin-dms: the categories", contents);
}

/// Changes and saves.
fn change(account: u64, change: Change) -> bool {
    let Some(pins) = PINS.get() else { return false };
    let mut store = lock(&pins.store);
    let changed = store.change(account, change);
    if changed {
        save(&store);
    }
    changed
}

/// Changes, saves, and has the list drawn again. Only in a click, with its app.
fn changed(account: u64, what: Change, app: *mut c_void) {
    if !change(account, what) {
        return;
    }
    let shown = VIEWS.with_borrow(|v| v.whose(|view, _| view.id == account));
    // SAFETY: a click comes on the UI thread, with the app of its window.
    unsafe { draw_again(app, shown.map(|(_, workspace)| workspace)) };
}

/// The rows belong to the workspace, but the list is inside a view of its own,
/// whose picture Discord keeps until that view or the whole window has to be
/// drawn again. To tell only the workspace changes the list, but nobody sees
/// it before the mouse does something there.
unsafe fn draw_again(app: *mut c_void, workspace: Option<[u32; 2]>) {
    let Some(pins) = PINS.get() else { return };
    CLICKED.set(Some(Instant::now()));
    // Discord does this at the end of its running update; the second makes
    // sure that a frame follows.
    (pins.refresh)(app);
    if let Some([index, version]) = workspace {
        (pins.notify)(app, index, version);
    }
}

/// The same for a timer.
unsafe extern "C-unwind" fn draw_soon(app: *mut c_void, index: u32, version: u32) {
    draw_again(app, Some([index, version]));
    CLICKED.set(None);
}

/// The account's categories as they are now, and what the person set.
fn account_now(pins: &Pins, id: u64) -> (Arc<Account>, How) {
    let mut store = lock(&pins.store);
    let account = store.open(id);
    let how = (pins.options)();
    if account.keep_order && !how.custom && store.change(id, Change::ForgetOrder) {
        save(&store);
        return (store.open(id), how);
    }
    (account, how)
}

/// Whether the conversation is one that would not be in the list.
fn is_hidden(account: &Account, how: &How, channel: u64) -> bool {
    match account.category_of(channel) {
        Some(c) => c.collapsed,
        None => how.can_close_rest && account.rest_closed,
    }
}

/// Before the list is made again. True if it must be, because of a change in
/// the categories, or because another hidden conversation is open.
fn renew(workspace: usize, now: Option<(u64, Arc<Account>, How)>) -> bool {
    VIEWS.with_borrow_mut(|views| {
        let Some((id, account, how)) = now else { return views.remove(workspace).is_some() };
        if views.by_workspace.get(&workspace).is_some_and(|v| v.id == id && v.account == account && v.how == how) {
            return false;
        }
        if views.by_workspace.len() >= MAX_WINDOWS {
            let all: Vec<usize> = views.by_workspace.keys().copied().collect();
            for w in all {
                views.remove(w);
            }
        }
        let drawn = views.remove(workspace).flatten();
        COUNTS.categories.store(account.categories.len(), Ordering::Relaxed);
        count(&COUNTS.renewed);
        views.asked.retain(|&w| w != workspace);
        views.by_workspace.insert(workspace, View { id, account, how, layout: None, drawn });
        true
    })
}

/// How this window's list looks if Discord would show `shown`. `None`: like
/// Discord has it.
fn layout_of(workspace: usize, shown: &[u64]) -> Option<Arc<Layout>> {
    // Without conversations Discord has a picture there.
    if shown.is_empty() {
        return None;
    }
    VIEWS.with_borrow_mut(|views| {
        let view = views.by_workspace.get_mut(&workspace)?;
        if let Some((_, layout)) = view.layout.as_ref().filter(|(from, _)| from == shown) {
            return Some(layout.clone());
        }
        let layout = Arc::new(Layout::new(shown, &view.account, &view.how));
        let old = view.layout.replace((shown.to_vec(), layout.clone()));
        views.retire(old);
        Some(layout)
    })
}

unsafe fn shown_by_discord(workspace: *const u8, app: *const u8) -> (*const u64, usize) {
    let original: Ids = std::mem::transmute(IDS.load(Ordering::Acquire));
    original(workspace, app)
}

unsafe fn as_slice<'a>((ids, len): (*const u64, usize)) -> Option<&'a [u64]> {
    (!ids.is_null() && ids.is_aligned() && len <= MAX_IDS).then(|| unsafe { std::slice::from_raw_parts(ids, len) })
}

unsafe fn ids(workspace: *const u8, app: *const u8) -> (*const u64, usize) {
    count(&COUNTS.ids);
    let shown = shown_by_discord(workspace, app);
    let ours = safely("the list", || {
        let layout = layout_of(workspace as usize, unsafe { as_slice(shown) }?)?;
        // The view keeps the layout, and `Views::retired` after it.
        Some((layout.ids.as_ptr(), layout.ids.len()))
    });
    ours.unwrap_or(shown)
}

unsafe extern "C-unwind" fn update(
    workspace: *const u8,
    list: *mut c_void,
    selection: *const usize,
    active: u8,
    changed: u8,
    window: *mut c_void,
    cx: *const Context,
) {
    let mut changed = changed;
    count(&COUNTS.updates);
    // Only then does Discord make the rows again.
    if active == 0 {
        count(&COUNTS.hidden);
    } else if *selection != 0 {
        count(&COUNTS.other_page);
    } else {
        if let Some(pins) = PINS.get() {
            // Discord ends the program if its lock is misused, so this is not
            // caught.
            let id = (pins.account_of)(cx);
            if id.is_none() {
                count(&COUNTS.no_account);
            }
            let mut now = id.and_then(|id| safely("an update", || Some((id, account_now(pins, id)))));
            if let (Some((_, (account, how))), Some(shows)) = (&mut now, &pins.shows) {
                let hides = account.categories.iter().any(|c| c.collapsed) || how.can_close_rest && account.rest_closed;
                // Discord's code, so nothing is locked.
                let open = if hides { shows.conversation(workspace, cx) } else { None };
                how.open = open.filter(|&channel| is_hidden(account, how, channel));
            }
            let now = now.map(|(id, (account, how))| (id, account, how));
            if safely("an update", || Some(renew(workspace as usize, now))) == Some(true) {
                changed = 1;
                let clicked = CLICKED.take();
                REMADE.set(clicked);
                // A click has already asked for this frame. Otherwise, as with
                // an option, the list gets the next one.
                if clicked.is_none() {
                    (pins.refresh)((*cx).app);
                }
            }
        }
    }
    let original: Update = std::mem::transmute(UPDATE.load(Ordering::Acquire));
    original(workspace, list, selection, active, changed, window, cx)
}

/// For a window whose list Discord made before the account was known. The
/// list can't change while it is drawn, so an update has to follow.
unsafe fn catch_up(pins: &Pins, workspace: usize, cx: *const Context) {
    if VIEWS.with_borrow(|v| v.by_workspace.contains_key(&workspace)) {
        return;
    }
    count(&COUNTS.early_rows);
    if VIEWS.with_borrow(|v| v.asked.contains(&workspace)) || (pins.account_of)(cx).is_none() {
        return;
    }
    VIEWS.with_borrow_mut(|v| {
        if v.asked.len() >= MAX_WINDOWS {
            v.asked.clear();
        }
        v.asked.push(workspace);
    });
    (pins.soon)(draw_soon, (*cx).app, (*cx).view.entity);
}

/// How many rows of the list are above the conversations.
unsafe fn rows_before(header: *const u8) -> usize {
    const BUTTONS: usize = 0x10;
    const EXTRA: usize = 0x18;
    let buttons = header.add(BUTTONS).cast::<usize>().read();
    buttons.saturating_add(header.add(EXTRA).read().into()).saturating_add(1)
}

unsafe extern "C-unwind" fn row(
    out: *mut AnyEl,
    workspace: *const u8,
    list: *mut c_void,
    number: usize,
    header: *const u8,
    window: *mut c_void,
    cx: *const Context,
) -> *mut AnyEl {
    let original: Row = std::mem::transmute(ROW.load(Ordering::Acquire));
    let discords = |number| unsafe {
        let mut row = std::mem::MaybeUninit::<AnyEl>::uninit();
        original(row.as_mut_ptr(), workspace, list, number, header, window, cx);
        row.assume_init()
    };
    let before = rows_before(header);
    let title = before - 1;
    if number < title {
        return original(out, workspace, list, number, header, window, cx);
    }
    count(&COUNTS.rows);
    if let Some(clicked) = REMADE.take() {
        let took = clicked.elapsed();
        COUNTS.slowest.fetch_max(took.as_micros() as usize, Ordering::Relaxed);
        if COUNTS.clicks.fetch_add(1, Ordering::Relaxed) < LOGGED_CLICKS {
            log::append(&format!("plugin pin-dms: a click was drawn after {:.1} ms", took.as_secs_f64() * 1000.0));
        }
    }
    static FIRST: AtomicBool = AtomicBool::new(true);
    if FIRST.swap(false, Ordering::Relaxed) {
        log::append(&format!("plugin pin-dms: first conversation drawn: {}", status()));
    }
    if let Some(pins) = PINS.get() {
        catch_up(pins, workspace as usize, cx);
    }
    let Context { app, view } = *cx;
    let shown = shown_by_discord(workspace, app.cast_const().cast());
    let plan = safely("the headings", || {
        let pins = PINS.get()?;
        let layout = layout_of(workspace as usize, unsafe { as_slice(shown) }?)?;
        VIEWS.with_borrow_mut(|v| v.drawn(workspace as usize, window as usize, view));
        Some((pins, Plan::of(&layout, number.checked_sub(before))?))
    });
    let Some((pins, plan)) = plan else {
        return original(out, workspace, list, number, header, window, cx);
    };
    // Discord makes the rows above the conversations together and keeps them
    // until it is asked for them, or until the next update.
    let title = plan.title.then(|| discords(title));
    let title = title.map(|row| if (pins.options)().can_close_rest { pins.parts.pressable(row, &LISTENERS.title) } else { row });
    let row = plan.row.then(|| discords(number));
    out.write(pins.parts.stack(&plan.headings, title.into_iter().chain(row), &LISTENERS, window, app));
    out
}

/// What takes the place of one of Discord's rows, from top to bottom.
struct Plan {
    headings: Headings,
    /// Discord's own heading.
    title: bool,
    /// The conversation, or the space below the list.
    row: bool,
}

impl Plan {
    /// `index` is the conversation's, or `None` for the row of Discord's own
    /// heading. The result is `None` if the row stays as it is.
    fn of(layout: &Layout, index: Option<usize>) -> Option<Plan> {
        let title = layout.title?;
        Some(match index {
            None => Plan { headings: Headings::first(layout.above(0)), title: title == 0, row: false },
            // What is above it is in the row before. With every conversation
            // in a closed category, Discord would say here that there are none.
            Some(0) if layout.ids.is_empty() => Plan { headings: Headings::default(), title: false, row: false },
            Some(0) => return None,
            Some(i) if layout.above(i).is_empty() && title != i => return None,
            Some(i) => Plan { headings: Headings::of(layout.above(i)), title: title == i, row: true },
        })
    }
}

static LISTENERS: Listeners = Listeners { left: ListenerVtable::new(clicked), right: PressVtable::new(pressed), title: PressVtable::new(title_pressed) };

/// A click on a heading opens or closes the category.
unsafe extern "C-unwind" fn clicked(_: *const c_void, message: *const Carried, window: *mut c_void, app: *mut c_void) {
    let again = safely("a click", || {
        let category = unsafe { (*message).category() }?;
        let (account, workspace) = VIEWS.with_borrow(|v| v.shown_in(window as usize))?;
        change(account, Change::Toggle(category)).then_some(workspace.entity)
    });
    if again.is_some() {
        draw_again(app, again);
    }
}

/// A press on "Direct Messages" opens or closes what is below.
unsafe extern "C-unwind" fn title_pressed(_: *const c_void, event: *const u8, phase: u8, hitbox: *const c_void, window: *mut c_void, app: *mut c_void) {
    let Some(pins) = PINS.get() else { return };
    if !pins.parts.left_press(event, phase, hitbox, window) {
        return;
    }
    if let Some((account, _)) = VIEWS.with_borrow(|v| v.shown_in(window as usize)) {
        changed(account, Change::ToggleRest, app);
    }
}

/// A mouse button was pressed in the window. Discord asks every element.
unsafe extern "C-unwind" fn pressed(data: *const c_void, event: *const u8, phase: u8, hitbox: *const c_void, window: *mut c_void, app: *mut c_void) {
    let Some(pins) = PINS.get() else { return };
    let Some((category, at)) = pins.parts.right_click(data, event, phase, hitbox, window) else { return };
    let menu = safely("a right click", || {
        let (account, workspace) = VIEWS.with_borrow(|v| v.shown_in(window as usize))?;
        let now = lock(&pins.store).open(account);
        Some((workspace, menu::of_heading(account, &now, category)))
    });
    if let Some((workspace, items)) = menu {
        (pins.menu)(app, &workspace, at, items);
    }
}

fn ask_to_edit(pins: &Pins, account: u64, id: u32, click: &menus::Click) {
    let now = lock(&pins.store).open(account);
    if let Some(c) = now.categories.iter().find(|c| c.id == id) {
        let ask = dialog::Ask { name: c.name.clone(), color: c.color, exists: true };
        let answered = move |dialog::Answer { name, color }, app| changed(account, Change::Edit { id, name, color }, app);
        // SAFETY: a click comes with its window and app.
        unsafe { (pins.ask)(ask, Box::new(answered), click.window, click.app) };
    }
}

/// Asks for the name of a new category, for `channel` if there is one.
fn create(pins: &Pins, account: u64, channel: Option<u64>, click: &menus::Click) {
    let number = lock(&pins.store).open(account).categories.len() + 1;
    let ask = dialog::Ask { name: format!("Pin Category {number}"), color: store::DEFAULT_COLOR, exists: false };
    let answered = move |dialog::Answer { name, color }, app| changed(account, Change::Create { name, color, channel }, app);
    // SAFETY: a click comes with its window and app.
    unsafe { (pins.ask)(ask, Box::new(answered), click.window, click.app) };
}

#[cfg(test)]
pub(super) mod tests {
    use super::heading::testing::{any, drawn, press, said, APP, MOUSE, PARTS, WINDOW};
    use super::*;
    use crate::shared::{field, modal};
    use dialog::{Answer, Ask, OnAnswer};
    use std::path::PathBuf;

    const VIEW: usize = 0x99;
    const ENTITY: [u32; 2] = [11, 22];

    thread_local! {
        static SHOWN: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
        static ME: Cell<Option<u64>> = const { Cell::new(None) };
        static CHANGED: Cell<u8> = const { Cell::new(9) };
        static NOTIFIED: Cell<usize> = const { Cell::new(0) };
        static SOON: Cell<usize> = const { Cell::new(0) };
        static REFRESHED: Cell<bool> = const { Cell::new(false) };
        static SET: RefCell<How> = RefCell::default();
        /// What the workspace shows: the kind and the id.
        static OPEN: Cell<(usize, u64)> = const { Cell::new((0, 0)) };
        static MENU: RefCell<Vec<Item>> = const { RefCell::new(Vec::new()) };
        static ASKED: RefCell<Option<(Ask, OnAnswer)>> = const { RefCell::new(None) };
        /// Draws the name in a conversation's row, if a test has its own.
        static NAME: Cell<Option<fn(u64) -> AnyEl>> = const { Cell::new(None) };
    }

    // Discord's functions. Its row builder asks for the ids through the hook.
    unsafe fn discord_ids(_: *const u8, app: *const u8) -> (*const u64, usize) {
        assert_eq!(app as usize, APP);
        SHOWN.with_borrow(|s| (s.as_ptr(), s.len()))
    }
    unsafe extern "C-unwind" fn discord_row(out: *mut AnyEl, ws: *const u8, list: *mut c_void, n: usize, header: *const u8, window: *mut c_void, cx: *const Context) -> *mut AnyEl {
        assert_eq!((list as usize, window as usize), (VIEW, WINDOW));
        let before = rows_before(header);
        let ids = as_slice(ids(ws, (*cx).app.cast_const().cast())).unwrap();
        if let (Some(name), Some(&id)) = (NAME.get(), n.checked_sub(before).and_then(|at| ids.get(at))) {
            out.write(name(id));
            return out;
        }
        let text = match n.checked_sub(before) {
            None => format!("top {n}"),
            Some(at) if at < ids.len() => format!("dm {}", ids[at]),
            Some(0) => "empty".into(),
            Some(_) => "space".into(),
        };
        out.write(any(&text));
        out
    }
    unsafe extern "C-unwind" fn discord_update(_: *const u8, _: *mut c_void, _: *const usize, _: u8, changed: u8, window: *mut c_void, cx: *const Context) {
        assert_eq!((window as usize, (*cx).app as usize), (WINDOW, APP));
        CHANGED.set(changed);
    }
    unsafe extern "C-unwind" fn discord_place(out: *mut [u64; 35], workspace: *const u8, cx: *const Context) -> *mut [u64; 35] {
        assert_eq!((*cx).app as usize, APP);
        // Another test may hold it for a moment; if this thread does, it stays.
        let free = (0..2000).any(|_| {
            let free = PINS.get().unwrap().store.try_lock().is_ok();
            if !free {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            free
        });
        assert!(free, "no lock while Discord's code runs");
        (*out)[34] = workspace as u64;
        out
    }
    unsafe fn discord_kind(place: *mut [u64; 35]) -> (usize, u64) {
        assert_ne!((*place)[34], 0);
        OPEN.get()
    }
    unsafe extern "C-unwind" fn discord_notify(app: *mut c_void, index: u32, version: u32) {
        assert_eq!((app as usize, [index, version]), (APP, ENTITY));
        NOTIFIED.set(NOTIFIED.get() + 1);
    }

    unsafe extern "C-unwind" fn discord_refresh(app: *mut c_void) {
        assert_eq!(app as usize, APP);
        REFRESHED.set(true);
    }

    /// What the person sees. Discord keeps the picture of the list until it is
    /// told to draw everything again; that the workspace has changed is not
    /// enough.
    #[derive(Default)]
    struct Screen(Vec<String>);

    impl Screen {
        fn frame(&mut self, w: &Window) -> &[String] {
            let all = REFRESHED.take();
            w.update();
            CHANGED.set(0);
            if all {
                self.0 = w.draw().iter().map(|r| short(r)).collect();
            }
            &self.0
        }
    }

    fn context() -> Context {
        Context { app: APP as *mut c_void, view: Weak { entity: ENTITY, counts: std::ptr::null(), type_id: [5, 6] } }
    }

    /// One store for all tests; each uses its own account and workspace.
    fn set_up() {
        static HOME: OnceLock<PathBuf> = OnceLock::new();
        let home = HOME.get_or_init(|| {
            let home = std::env::temp_dir().join(format!("ruscord-pin-dms-{}", std::process::id()));
            // Left by an earlier run whose process had the same number.
            let _ = std::fs::remove_dir_all(&home);
            home
        });
        PINS.get_or_init(|| Pins {
            parts: PARTS,
            shows: Some(Shows { place: discord_place, kind: discord_kind }),
            options: || SET.with_borrow(How::clone),
            notify: discord_notify,
            refresh: discord_refresh,
            account_of: |cx| {
                assert_eq!(unsafe { ((*cx).app as usize, (*cx).view.entity) }, (APP, ENTITY));
                ME.get()
            },
            store: Mutex::new(Store::load(home).unwrap()),
            ask: |ask, answer, window, app| {
                assert_eq!((window as usize, app as usize), (WINDOW, APP));
                ASKED.set(Some((ask, answer)));
            },
            soon: |_, app, view| {
                assert_eq!((app as usize, view), (APP, ENTITY));
                SOON.set(SOON.get() + 1);
            },
            menu: Box::new(|app, workspace, at, items| {
                assert_eq!((app as usize, *workspace, at), (APP, context().view, [5.5, 6.5]));
                MENU.set(items);
            }),
        });
        IDS.store(discord_ids as Ids as usize, Ordering::Release);
        ROW.store(discord_row as Row as usize, Ordering::Release);
        UPDATE.store(discord_update as Update as usize, Ordering::Release);
    }

    /// One window's list of direct messages.
    struct Window(usize);

    impl Window {
        fn new(account: Option<u64>, shown: &[u64]) -> Window {
            set_up();
            ME.set(account);
            SHOWN.set(shown.to_vec());
            Window((account.unwrap_or(1) as usize).wrapping_mul(0x1000))
        }

        /// What Discord is told about changed rows.
        fn update_as(&self, selection: usize, active: u8, changed: u8) -> u8 {
            let cx = context();
            unsafe { update(self.0 as *const u8, VIEW as *mut c_void, &selection, active, changed, WINDOW as *mut c_void, &cx) };
            CHANGED.get()
        }

        fn update(&self) -> u8 {
            self.update_as(0, 1, 0)
        }

        fn ids(&self) -> Vec<u64> {
            unsafe { as_slice(ids(self.0 as *const u8, APP as *const u8)).unwrap().to_vec() }
        }

        /// Two buttons, an extra row and a title stand above.
        fn row(&self, number: usize) -> String {
            self.row_by(row, number)
        }

        fn row_by(&self, draw: Row, number: usize) -> String {
            let header: [u64; 4] = [7, 7, 2, 0xAAAA_AA01];
            let cx = context();
            let mut out = std::mem::MaybeUninit::uninit();
            unsafe {
                let back = draw(out.as_mut_ptr(), self.0 as *const u8, VIEW as *mut c_void, number, header.as_ptr().cast(), WINDOW as *mut c_void, &cx);
                assert_eq!(back, out.as_mut_ptr());
                said(out.assume_init())
            }
        }

        /// All rows from Discord's heading on.
        fn draw(&self) -> Vec<String> {
            drawn();
            let rows = (3..=4 + self.ids().len()).map(|n| self.row(n)).collect();
            rows
        }

        fn click(&self, category: u32) {
            self.draw();
            let message = drawn().into_iter().find(|m| unsafe { m.category() } == Some(category)).expect("such a heading");
            unsafe { clicked(std::ptr::null(), &message, WINDOW as *mut c_void, APP as *mut c_void) };
        }
    }

    /// The rows of three conversations, with the second in a category if the
    /// plugin is on. For a test of several plugins at once.
    pub fn rows_with(on: bool, account: u64, name: fn(u64) -> AnyEl) -> Vec<String> {
        let w = Window::new(Some(account), &[110, 111, 113]);
        NAME.set(Some(name));
        let rows = if on {
            category(account, "Heroes", &[111]);
            w.update();
            w.draw()
        } else {
            (4..7).map(|n| w.row_by(discord_row, n)).collect()
        };
        NAME.set(None);
        rows
    }

    /// The headings of the rows and what else they are made of.
    fn short(row: &str) -> String {
        row.replace("[]", "").split(['<', '>']).filter(|s| !s.is_empty() && !s.starts_with("ruscord-dms-line")).map(|s| match s.split_once("FF ") {
            Some((_, name)) => format!("# {}", name.replace("12:", " ").replace(['[', ']', '(', ')', ':'], " ").split_whitespace().collect::<Vec<_>>().join(" ")),
            None => s.into(),
        }).collect::<Vec<_>>().join(", ")
    }

    fn category(account: u64, name: &str, channels: &[u64]) -> u32 {
        assert!(change(account, Change::Create { name: name.into(), color: 0x112233, channel: None }));
        let id = lock(&PINS.get().unwrap().store).open(account).categories.last().unwrap().id;
        for &channel in channels {
            assert!(change(account, Change::Put { channel, id }));
        }
        id
    }

    #[test]
    fn it_needs_all_that_its_parts_need() {
        for part in [heading::NEEDS, menus::USER, menus::GROUP, menus::OPENER, &[menus::TONE], state::NEEDS, modal::NEEDS, field::NEEDS] {
            for role in part {
                assert!(NEEDS.contains(role), "{role}");
            }
        }
    }

    fn choose(entry: &str, items: &[Item]) {
        let item = items.iter().find(|i| i.label == entry).unwrap_or_else(|| panic!("{entry}"));
        let menus::Action::Run(run, data) = item.action else { panic!("a click") };
        run(&menus::Click { data, window: WINDOW as *mut c_void, app: APP as *mut c_void });
    }

    /// The entries of the submenu.
    fn entries(target: &menus::Target) -> Vec<Item> {
        match menu::entries(target).into_iter().next() {
            Some(Item { label, action: menus::Action::Submenu(items), .. }) if label == "Pin DMs" => items,
            _ => vec![],
        }
    }

    fn labels(items: &[Item]) -> Vec<String> {
        items.iter().map(|i| if let menus::Action::Line = i.action { "-".into() } else { format!("{}{}", ["", "*", "!"][i.tone as usize], i.label) }).collect()
    }

    fn now(account: u64) -> Arc<Account> {
        lock(&PINS.get().unwrap().store).open(account)
    }

    #[test]
    fn the_menu_puts_a_conversation_into_a_category() {
        let w = Window::new(Some(111), &[1110, 1120]);
        let dm = menus::Target { channel_id: Some(1120), user_id: Some(5), ..Default::default() };
        assert!(menu::entries(&dm).is_empty(), "the list was not drawn yet");
        w.update();
        w.row(4);
        assert_eq!(menu::entries(&dm)[0].place, menus::Place::Above("close-dm"));
        assert_eq!(menu::entries(&menus::Target { user_id: None, ..dm.clone() })[0].place, menus::Place::TopOfRed, "a group");
        assert_eq!(labels(&entries(&dm)), ["*Add Category"]);
        choose("Add Category", &entries(&dm));
        let (ask, answer) = ASKED.take().unwrap();
        assert_eq!(ask, Ask { name: "Pin Category 1".into(), color: store::DEFAULT_COLOR, exists: false });
        answer(Answer { name: "a".into(), color: 1 }, APP as *mut c_void);
        let b = category(111, "b", &[]);
        w.update();
        assert_eq!(w.ids(), [1120, 1110]);
        assert_eq!(labels(&entries(&dm)), ["\u{2713} a", "b", "-", "*Add Category", "!Unpin DM"], "a tick at its own");
        choose("b", &entries(&dm));
        assert_eq!((now(111).category_of(1120).unwrap().id, now(111).categories[0].channels.len()), (b, 0), "moved at once");
        let before = NOTIFIED.get();
        choose("Unpin DM", &entries(&dm));
        assert_eq!((now(111).category_of(1120), NOTIFIED.get()), (None, before + 1));
        assert_eq!(labels(&entries(&dm)), ["a", "b", "-", "*Add Category"]);
        choose("b", &entries(&dm));
        assert_eq!((now(111).category_of(1120).unwrap().id, NOTIFIED.get()), (b, before + 2));
    }

    /// In a server, in the list of friends and so on the menu knows only the
    /// person, and the list of conversations may never have been drawn.
    #[test]
    fn a_persons_menu_finds_the_conversation() {
        use state::testing::{target, DM, FRIEND, ME, STRANGER};
        let _w = Window::new(Some(ME), &[]);
        let in_menu = target(Some(ME), &[]);
        let of = |user| menus::Target { user_id: Some(user), ..in_menu.clone() };
        let a = category(ME, "a", &[]);
        assert_eq!(labels(&entries(&of(FRIEND))), ["a", "-", "*Add Category"]);
        let put = entries(&of(FRIEND)).remove(0);
        let menus::Action::Run(run, data) = put.action else { panic!("a click") };
        // As the fakes lead from a window to its client.
        let window = in_menu.client.unwrap().wrapping_byte_sub(0x18).cast_mut();
        run(&menus::Click { data, window, app: APP as *mut c_void });
        assert_eq!(now(ME).category_of(DM).map(|c| c.id), Some(a));
        assert_eq!(labels(&entries(&of(FRIEND))), ["\u{2713} a", "-", "*Add Category", "!Unpin DM"]);
        assert_eq!(labels(&entries(&of(STRANGER))), ["Send them a message first"]);
        assert!(menu::entries(&of(ME)).is_empty(), "with oneself");
        assert!(menu::entries(&menus::Target { user_id: Some(FRIEND), ..Default::default() }).is_empty(), "no client");
    }

    #[test]
    fn a_heading_has_a_menu() {
        let w = Window::new(Some(116), &[10, 20]);
        let ids = [category(116, "a", &[10]), category(116, "b", &[]), category(116, "c", &[])];
        w.update();
        w.draw();
        unsafe { press(2, 0, WINDOW, APP) };
        assert!(MENU.take().is_empty(), "the left button");
        w.row(3);
        unsafe { press(3, 0, WINDOW, APP) };
        assert_eq!(labels(&MENU.take()), ["Edit Category", "Move Down", "*Add Category", "-", "!Delete Category"], "the first");
        let menu = |at: usize| menu::of_heading(116, &now(116), ids[at]);
        assert_eq!(labels(&menu(1)), ["Edit Category", "Move Up", "Move Down", "*Add Category", "-", "!Delete Category"]);
        assert_eq!(labels(&menu(2)), ["Edit Category", "Move Up", "*Add Category", "-", "!Delete Category"]);

        let order = || now(116).categories.iter().map(|c| c.name.clone()).collect::<Vec<_>>();
        let before = NOTIFIED.get();
        choose("Move Up", &menu(2));
        assert_eq!(order(), ["a", "c", "b"]);
        choose("Move Down", &menu(0));
        assert_eq!(order(), ["c", "a", "b"]);
        choose("Delete Category", &menu(0));
        assert_eq!((order(), NOTIFIED.get()), (vec!["c".to_string(), "b".into()], before + 3));
        assert!(menu(0).is_empty(), "it is gone");
        choose("Edit Category", &menu(1));
        let (ask, answer) = ASKED.take().unwrap();
        assert_eq!(ask, Ask { name: "b".into(), color: 0x112233, exists: true });
        let before = NOTIFIED.get();
        answer(Answer { name: "Heroes ⭐".into(), color: 0xFF0000 }, APP as *mut c_void);
        assert_eq!(NOTIFIED.get(), before + 1);
        w.update();
        assert!(w.draw().concat().contains("FF0000FF Heroes ⭐"));
    }

    /// One without conversations has a heading, is still there after a start,
    /// and takes conversations.
    #[test]
    fn an_empty_category_can_be_made() {
        let w = Window::new(Some(126), &[1260, 1270]);
        let a = category(126, "a", &[1260]);
        w.update();
        w.draw();
        choose("Add Category", &menu::of_heading(126, &now(126), a));
        let (ask, answer) = ASKED.take().unwrap();
        assert_eq!(ask, Ask { name: "Pin Category 2".into(), color: store::DEFAULT_COLOR, exists: false });
        answer(Answer { name: "empty".into(), color: 1 }, APP as *mut c_void);
        assert!(now(126).categories[1].channels.is_empty());
        w.update();
        assert!(w.draw().concat().contains("000001FF empty"));

        let (file, contents) = lock(&PINS.get().unwrap().store).contents();
        let home = file.with_file_name("after-a-start");
        std::fs::create_dir_all(&home).unwrap();
        store::write(&home.join(file.file_name().unwrap()), &contents()).unwrap();
        assert_eq!(Store::load(&home).unwrap().open(126).categories, now(126).categories);

        choose("empty", &entries(&menus::Target { channel_id: Some(1270), ..Default::default() }));
        assert_eq!(now(126).categories[1].channels, [1270]);
    }

    #[test]
    fn the_dots_at_direct_messages_make_a_category() {
        use dots::testing::{choose, finish, open};
        let w = Window::new(Some(127), &[10]);
        assert_eq!(open(APP), ["clean-up-inactive-gdms"], "no list was drawn yet");
        w.update();
        w.draw();
        assert_eq!(open(APP), ["clean-up-inactive-gdms", "ruscord-add-category"]);
        assert_eq!(choose("clean-up-inactive-gdms", APP), 1);
        finish(WINDOW, APP);
        assert!(ASKED.take().is_none(), "Discord's own");
        assert_eq!(choose("ruscord-add-category", APP), 1);
        assert!(ASKED.take().is_none(), "not in the middle of the click");
        finish(WINDOW, APP);
        let (ask, answer) = ASKED.take().unwrap();
        assert_eq!(ask.name, "Pin Category 1");
        answer(Answer { name: "a".into(), color: 1 }, APP as *mut c_void);
        assert!(now(127).categories[0].channels.is_empty());
    }

    #[test]
    fn with_ones_own_order_conversations_can_be_moved() {
        let w = Window::new(Some(117), &[1710, 1720]);
        category(117, "a", &[1710, 1720]);
        w.update();
        w.row(4);
        SET.with_borrow_mut(|s| s.custom = true);
        let dm = |channel| entries(&menus::Target { channel_id: Some(channel), ..Default::default() });
        assert_eq!((labels(&dm(1710)), labels(&dm(1720))), (["\u{2713} a", "-", "*Add Category", "!Unpin DM", "Move Down"].map(String::from).to_vec(), ["\u{2713} a", "-", "*Add Category", "!Unpin DM", "Move Up"].map(String::from).to_vec()));
        choose("Move Up", &dm(1720));
        assert_eq!(now(117).categories[0].channels, [1720, 1710]);
    }

    /// The order from an older file stays until the person chooses another.
    #[test]
    fn an_order_from_an_older_file_is_forgotten_with_the_option() {
        let w = Window::new(Some(121), &[10]);
        lock(&PINS.get().unwrap().store).replace(121, Account { keep_order: true, ..Account::default() });
        SET.with_borrow_mut(|s| s.custom = true);
        w.update();
        assert!(now(121).keep_order);
        SET.with_borrow_mut(|s| s.custom = false);
        w.update();
        assert!(!now(121).keep_order);
    }

    #[test]
    fn the_open_conversation_stays_in_a_closed_category() {
        let w = Window::new(Some(122), &[10, 20, 30]);
        let a = category(122, "a", &[10, 20]);
        OPEN.set((7, 20));
        w.update();
        assert_eq!(w.ids(), [10, 20, 30]);
        w.click(a);
        w.update();
        assert_eq!(w.ids(), [20, 30]);
        assert_eq!(w.update(), 0, "nothing new");
        CHANGED.set(0);
        OPEN.set((7, 10));
        assert_eq!(w.update(), 1);
        assert_eq!(w.ids(), [10, 30]);
        OPEN.set((7, 30));
        assert_eq!(w.update(), 1);
        assert_eq!(w.ids(), [30]);
        OPEN.set((1, 10));
        assert_eq!(w.update(), 0, "a page, not a conversation");
    }

    #[test]
    fn the_other_conversations_can_be_closed() {
        let w = Window::new(Some(123), &[10, 20]);
        w.update();
        w.draw();
        unsafe { press(2, 0, WINDOW, APP) };
        assert!(!now(123).rest_closed, "not without the option");
        SET.with_borrow_mut(|s| s.can_close_rest = true);
        assert_eq!(w.update(), 1);
        assert_eq!(w.draw(), ["<<top 3>>", "dm 10", "dm 20", "space"]);
        MOUSE.set([170.0, 6.5]);
        unsafe { press(2, 0, WINDOW, APP) };
        assert!(!now(123).rest_closed, "on the +");
        MOUSE.set([5.5, 6.5]);
        w.row(3);
        let before = NOTIFIED.get();
        unsafe { press(2, 0, WINDOW, APP) };
        assert_eq!((now(123).rest_closed, NOTIFIED.get()), (true, before + 1));
        assert_eq!(w.update(), 1);
        assert!(w.ids().is_empty());
        assert_eq!(w.row(3), "<<top 3>>");
        unsafe { press(2, 0, WINDOW, APP) };
        w.update();
        assert_eq!(w.ids(), [10, 20]);
    }

    /// Another account in the same window: a click is for the one shown now.
    #[test]
    fn a_window_shows_one_list() {
        let old = Window::new(Some(118), &[10]);
        let a = category(118, "old", &[10]);
        old.update();
        old.draw();
        let new = Window::new(Some(119), &[10]);
        let b = category(119, "new", &[10]);
        assert_eq!(a, b);
        new.update();
        new.click(b);
        assert_eq!((now(118).categories[0].collapsed, now(119).categories[0].collapsed), (false, true));
    }

    #[test]
    fn other_menus_stay_as_they_are() {
        let w = Window::new(Some(112), &[1210]);
        w.update();
        w.row(4);
        for channel_id in [None, Some(1299)] {
            assert!(menu::entries(&menus::Target { channel_id, ..Default::default() }).is_empty(), "{channel_id:?}");
        }
        // The same group in two accounts' windows: whose menu is it?
        let other = Window::new(Some(113), &[1210]);
        other.update();
        VIEWS.with_borrow_mut(|v| v.by_workspace.get_mut(&other.0).unwrap().drawn = Some((WINDOW + 1, context().view)));
        assert!(layout_of(other.0, &[1210]).is_some());
        assert!(menu::entries(&menus::Target { channel_id: Some(1210), ..Default::default() }).is_empty());
    }

    /// The workspace that the list's functions get is the view. The client is
    /// not in it, but in a record that Discord looks up by the context.
    #[test]
    fn the_account_comes_from_the_context() {
        let cx = state::testing::context(Some(state::testing::ME), &[]).cast();
        assert_eq!(unsafe { account_of(cx) }, Some(state::testing::ME));
    }

    #[test]
    fn a_list_drawn_too_early_is_made_again_once() {
        let w = Window::new(None, &[10, 20]);
        let w = Window(w.0 + 0x7000_0000);
        w.update();
        assert_eq!((w.row(4), SOON.get()), ("dm 10".into(), 0), "nobody is signed in");
        ME.set(Some(114));
        category(114, "a", &[20]);
        assert_eq!((w.row(4), w.row(5)), ("dm 10".into(), "dm 20".into()), "it stays as it is while drawn");
        assert_eq!(SOON.get(), 1);
        w.row(3);
        assert_eq!(w.update(), 1);
        assert_eq!(w.ids(), [20, 10]);
        w.row(4);
        assert_eq!(SOON.get(), 1);
        // Signed out and in again.
        ME.set(None);
        w.update();
        ME.set(Some(114));
        w.row(4);
        assert_eq!(SOON.get(), 2);
    }

    #[test]
    fn the_log_tells_why_nothing_is_shown() {
        let before = [&COUNTS.updates, &COUNTS.hidden, &COUNTS.other_page, &COUNTS.no_account].map(|c| c.load(Ordering::Relaxed));
        let w = Window::new(None, &[10]);
        w.update_as(0, 0, 0);
        w.update_as(5, 1, 0);
        w.update();
        // Other tests count too.
        let after = [&COUNTS.updates, &COUNTS.hidden, &COUNTS.other_page, &COUNTS.no_account].map(|c| c.load(Ordering::Relaxed));
        assert!(after[0] >= before[0] + 3 && (1..4).all(|n| after[n] > before[n]), "{before:?} {after:?}");
        assert!(!status().contains(&state::testing::ME.to_string()));
    }

    #[test]
    fn the_context_is_laid_out_like_discords() {
        assert_eq!((std::mem::offset_of!(Context, view), size_of::<Context>()), (8, 0x28));
    }

    /// Discord's code expects the pointer in rax and the length in rdx, and
    /// gives the parameters in rcx and rdx.
    #[test]
    fn ids_come_back_in_two_registers() {
        unsafe fn pair(a: *const u8, b: *const u8) -> (*const u64, usize) {
            ((a as usize + 1) as *const u64, b as usize + 2)
        }
        let (ptr, len): (usize, usize);
        unsafe {
            std::arch::asm!(
                "sub rsp, 32", "call {f}", "add rsp, 32",
                f = in(reg) pair as Ids as usize, in("rcx") 0x100usize, inlateout("rdx") 0x200usize => len, lateout("rax") ptr, clobber_abi("C"),
            );
        }
        assert_eq!((ptr, len), (0x101, 0x202));
        // lea rax,[rcx+1]; lea rdx,[rdx+2]: what the compiler makes of a call.
        let (_, base) = crate::host::testing::image(&[("ids", &[0x48, 0x8D, 0x41, 1, 0x48, 0x8D, 0x52, 2])]);
        let original: Ids = unsafe { std::mem::transmute(base) };
        let (ptr, len) = unsafe { original(0x100 as *const u8, 0x200 as *const u8) };
        assert_eq!((ptr as usize, len), (0x101, 0x202));
    }

    #[test]
    fn the_list_is_sorted_and_has_headings() {
        let w = Window::new(Some(101), &[10, 20, 30]);
        category(101, "Friends", &[30]);
        assert_eq!(w.ids(), [10, 20, 30], "not before the list is made again");
        assert_eq!(w.update(), 1);
        assert_eq!(w.ids(), [30, 10, 20]);
        assert_eq!(w.row(2), "top 2");
        let rows: Vec<String> = w.draw().iter().map(|r| short(r)).collect();
        assert_eq!(rows, ["# Friends down", "dm 30", "top 3, dm 10", "dm 20", "space"], "as in Vencord");
        assert_eq!(w.update(), 0, "nothing new");
    }

    #[test]
    fn without_an_account_all_stays_as_it_is() {
        let w = Window::new(None, &[10, 20]);
        assert_eq!(w.update(), 0);
        assert_eq!((w.ids(), w.row(4)), (vec![10, 20], "dm 10".into()));
        // Somebody signs in, and out.
        ME.set(Some(102));
        assert_eq!(w.update(), 1);
        assert_eq!(w.draw(), ["top 3", "dm 10", "dm 20", "space"], "without categories");
        ME.set(None);
        assert_eq!(w.update(), 1);
        assert_eq!(w.row(4), "dm 10");
    }

    #[test]
    fn categories_wait_until_the_list_is_made_again() {
        let w = Window::new(Some(103), &[10, 20]);
        category(103, "a", &[20]);
        assert_eq!(w.update_as(0, 0, 0), 0, "another page is shown");
        assert_eq!(w.update_as(5, 1, 0), 0);
        assert_eq!(w.update_as(5, 0, 1), 1, "what Discord says stays");
        assert_eq!(w.ids(), [10, 20]);
        assert_eq!(w.update(), 1);
        assert_eq!(w.ids(), [20, 10]);
    }

    #[test]
    fn a_click_closes_and_opens_a_category() {
        let w = Window::new(Some(104), &[10, 20]);
        let id = category(104, "a", &[10, 20]);
        w.update();
        let before = NOTIFIED.get();
        w.click(id);
        assert_eq!(NOTIFIED.get(), before + 1);
        assert_eq!(w.ids(), [10, 20], "the list is not made again yet");
        assert_eq!(w.update(), 1);
        assert!(w.ids().is_empty());
        let rows: Vec<String> = w.draw().iter().map(|r| short(r)).collect();
        assert_eq!(rows, ["# a right, top 3", ""], "and nothing says that there are no conversations");
        w.click(id);
        w.update();
        assert_eq!(w.ids(), [10, 20]);
        assert_eq!(w.draw().iter().map(|r| short(r)).collect::<Vec<_>>(), ["# a down", "dm 10", "dm 20", "top 3, space"]);
    }

    #[test]
    fn every_click_counts_however_quick() {
        let w = Window::new(Some(125), &[10, 20]);
        let a = category(125, "a", &[10]);
        w.update();
        let closed = |quick: usize| (0..quick).map(|_| {
            w.click(a);
            now(125).categories[0].collapsed
        });
        assert_eq!(closed(5).collect::<Vec<_>>(), [true, false, true, false, true]);
        SET.with_borrow_mut(|s| s.can_close_rest = true);
        for closed in [true, false, true] {
            w.update();
            w.draw();
            unsafe { press(2, 0, WINDOW, APP) };
            assert_eq!(now(125).rest_closed, closed, "Discord's own heading");
        }
    }

    /// Each change is in the first frame after the click.
    #[test]
    fn a_click_shows_in_the_next_frame() {
        let w = Window::new(Some(124), &[10, 20]);
        let a = category(124, "a", &[10]);
        let mut screen = Screen::default();
        screen.frame(&w);
        assert_eq!(screen.frame(&w), ["# a down", "dm 10", "top 3, dm 20", "space"], "made without a click: one frame later");
        assert!(!REFRESHED.get(), "and then it is quiet");
        w.click(a);
        assert_eq!(screen.frame(&w), ["# a right, top 3", "dm 20", "space"]);
        assert!(!REFRESHED.get(), "one frame is enough");
        w.click(a);
        assert_eq!(screen.frame(&w)[0], "# a down");
        for (what, first) in [
            (Change::Create { name: "b".into(), color: 1, channel: Some(20) }, "# a down"),
            (Change::Move { id: a, up: false }, "# b down"),
            (Change::Edit { id: a, name: "c".into(), color: 1 }, "# b down"),
            (Change::Move { id: a, up: true }, "# c down"),
            (Change::TakeOut(20), "# c down"),
            (Change::Delete(a), "# b down, top 3"),
        ] {
            let before = screen.0.clone();
            changed(124, what, APP as *mut c_void);
            let after = screen.frame(&w);
            assert_eq!(after[0], first);
            assert_ne!(after, before);
        }
        SET.with_borrow_mut(|s| s.can_close_rest = true);
        screen.frame(&w);
        let before = screen.frame(&w).to_vec();
        changed(124, Change::ToggleRest, APP as *mut c_void);
        assert_ne!(screen.frame(&w), before);
        assert!(!REFRESHED.get());
    }

    #[test]
    fn a_new_message_changes_the_order_without_an_update() {
        let w = Window::new(Some(106), &[10, 20, 30]);
        category(106, "a", &[20, 30]);
        w.update();
        assert_eq!(w.ids(), [20, 30, 10]);
        for _ in 0..RETIRED {
            SHOWN.set(vec![30, 20, 10]);
            assert_eq!(w.ids(), [30, 20, 10]);
            SHOWN.set(vec![10, 20, 30]);
            assert_eq!(w.ids(), [20, 30, 10]);
        }
        assert_eq!(VIEWS.with_borrow(|v| v.retired.len()), RETIRED);
    }

    /// Discord goes on reading the ids it got, whatever happens to the window.
    #[test]
    fn ids_outlive_their_window_for_a_while() {
        let layout = |w: &Window| VIEWS.with_borrow(|v| Arc::downgrade(&v.by_workspace[&w.0].layout.as_ref().unwrap().1));
        let w = Window::new(Some(115), &[10, 20]);
        w.update();
        w.ids();
        let first = layout(&w);
        ME.set(None);
        w.update();
        assert!(first.upgrade().is_some(), "signed out");
        ME.set(Some(115));
        w.update();
        w.ids();
        let second = layout(&w);
        for n in 0..=MAX_WINDOWS {
            let w = Window(0x2000_0000 + n * 0x1000);
            w.update();
            w.ids();
        }
        assert!(!VIEWS.with_borrow(|v| v.by_workspace.contains_key(&w.0)), "too many windows");
        assert!(first.upgrade().is_some() && second.upgrade().is_some());
    }

    #[test]
    fn no_conversations_look_like_discords() {
        let w = Window::new(Some(107), &[]);
        category(107, "a", &[]);
        w.update();
        assert_eq!(w.row(4), "empty");
    }

    #[test]
    fn two_accounts_have_their_own_lists() {
        let (a, b) = (Window::new(Some(108), &[10, 20]), Window::new(Some(109), &[10, 20]));
        category(108, "a", &[20]);
        ME.set(Some(108));
        a.update();
        ME.set(Some(109));
        b.update();
        assert_eq!((a.ids(), b.ids()), (vec![20, 10], vec![10, 20]));
        for n in 0..MAX_WINDOWS * 2 {
            let w = Window(0x1000_0000 + n * 0x1000);
            w.update();
            assert_eq!(w.ids(), [10, 20]);
        }
        assert!(VIEWS.with_borrow(|v| v.by_workspace.len()) <= MAX_WINDOWS);
    }

    /// `cargo test --release -- --ignored --nocapture how_long`
    #[test]
    #[ignore = "a measurement"]
    fn how_long_a_click_takes() {
        let shown: Vec<u64> = (1..=500).collect();
        let w = Window::new(Some(120), &shown);
        let ids: Vec<u32> = (0..10).map(|c| category(120, &format!("c{c}"), &shown[c * 20..][..20])).collect();
        w.update();
        w.draw();
        let mut times = [const { Vec::new() }; 4];
        // With RUSCORD_BUSY something else writes at the same time.
        let stop = Arc::new(AtomicBool::new(false));
        let busy = std::env::var_os("RUSCORD_BUSY").map(|_| {
            let (stop, file) = (stop.clone(), std::env::temp_dir().join(format!("ruscord-busy-{}", std::process::id())));
            std::thread::spawn(move || {
                let part = vec![0xA5u8; 8 << 20];
                while !stop.load(Ordering::Relaxed) {
                    let mut out = std::fs::File::create(&file).unwrap();
                    (0..16).for_each(|_| std::io::Write::write_all(&mut out, &part).unwrap());
                    out.sync_all().unwrap();
                }
                std::fs::remove_file(file).unwrap();
            })
        });
        for n in 0..100 {
            let id = ids[n % 10];
            w.row(3);
            // The heading of each category is above its first conversation.
            let messages: Vec<Carried> = (3..=510).take(w.ids().len()).flat_map(|n| { w.row(n); drawn() }).collect();
            let message = messages.iter().find(|m| unsafe { m.category() } == Some(id)).unwrap();
            let mut at = std::time::Instant::now();
            let mut lap = |n: usize| { times[n].push(at.elapsed()); at = std::time::Instant::now() };
            unsafe { clicked(std::ptr::null(), message, WINDOW as *mut c_void, APP as *mut c_void) };
            lap(0);
            assert_eq!(w.update(), 1);
            lap(1);
            w.ids();
            lap(2);
            for n in 4..44 {
                w.row(n);
            }
            lap(3);
        }
        stop.store(true, Ordering::Relaxed);
        busy.map(|b| b.join().unwrap());
        for (what, mut t) in ["click", "update", "list", "40 rows"].into_iter().zip(times) {
            t.sort();
            eprintln!("{what}: middle {:?}, longest {:?}", t[50], t[99]);
        }
    }

    #[test]
    fn other_messages_do_nothing() {
        let w = Window::new(Some(110), &[10]);
        w.update();
        w.row(4);
        let before = NOTIFIED.get();
        // An unknown vtable is only compared, not read.
        let message: [usize; 2] = [8, 8];
        unsafe { clicked(std::ptr::null(), message.as_ptr().cast(), WINDOW as *mut c_void, APP as *mut c_void) };
        assert_eq!(NOTIFIED.get(), before);
        assert!(!change(110, Change::Toggle(77)));
    }
}
