//! Entries in Discord's right-click menus. A plugin asks for a menu in its
//! `start`:
//!
//! ```ignore
//! needs: menus::USER,
//! menus::add(host, Menu::User, |t| match t.user_id {
//!     Some(id) => vec![Item::new("View profile picture", icon, Action::run(view, [id, 0]))],
//!     None => vec![],
//! })?;
//! ```
//!
//! The function runs on Discord's UI thread each time the menu opens, so it
//! must be quick. Pointers in the target are only good until it returns. An
//! action runs on a click, on the same thread, and gets the window and the app
//! then. A plugin can also open a menu of its own, see `Opener`.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use crate::host::Host;
use crate::log;
use crate::mem::read_live;
use crate::settings::draw::SmolStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    /// A message. If the person can neither reply to, edit nor forward it, the
    /// target has only the picture, and without one nothing is asked.
    Message,
    /// A person: in a server, a voice channel, the DM list and so on.
    User,
    /// Behind the three dots of a person's profile.
    Profile,
    /// A group in the DM list.
    Group,
    Server,
    /// A channel or a category in a server's list.
    Channel,
    /// The picture in the large view.
    Image,
    /// The box for writing a message, while text in it is selected.
    TextBox,
}

/// What a plugin lists in its `needs` for each menu.
pub const MESSAGE: &[&str] = &["media.menu_message", "media.menu_body", "media.menu_id", "media.menu_icon", "media.menu_grow"];
pub const USER: &[&str] = &["media.menu_user", "media.menu_body", "media.menu_id", "media.menu_icon", "media.menu_grow"];
pub const GROUP: &[&str] = &["media.menu_group", "media.menu_body", "media.menu_id", "media.menu_icon", "media.menu_grow"];
pub const SERVER: &[&str] = &["media.menu_server", "media.menu_body", "media.menu_id", "media.menu_icon", "media.menu_grow"];
pub const CHANNEL: &[&str] = &["media.menu_channel", "media.menu_body", "media.menu_id", "media.menu_icon", "media.menu_grow"];
pub const IMAGE: &[&str] = &["media.menu_image", "media.menu_body", "media.menu_id", "media.menu_icon", "media.menu_grow"];
pub const TEXT_BOX: &[&str] = &[
    "media.menu_text_box",
    "media.menu_text_row",
    "media.menu_publish",
    "media.menu_clone_entity",
    "media.menu_cut",
    "media.menu_body",
    "media.menu_id",
    "media.menu_icon",
    "media.menu_grow",
];

/// What the menu was opened on. What does not apply, or could not be read
/// safely, is `None`; then a plugin that needs it adds nothing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Target {
    /// The person, or who wrote the message.
    pub user_id: Option<u64>,
    /// The channel, the message's channel, the group, or the DM with this person if the
    /// menu came from there.
    pub channel_id: Option<u64>,
    pub server_id: Option<u64>,
    /// What Discord calls the place of a person's menu, such as "member list".
    /// For the log: it says so only for a few.
    pub place: Option<String>,
    pub message_id: Option<u64>,
    /// The message's text.
    pub text: Option<String>,
    /// The picture itself, or the one in the message that was clicked.
    pub image_url: Option<String>,
    /// Discord's client, to read its state from: a pointer to its `Arc`.
    pub client: Option<*const c_void>,
    /// The workspace that a server's menu is in.
    pub workspace: Option<Weak>,
    /// The weak reference to the message's chat pane: 0x20 bytes, which must be
    /// cloned the way Discord does to keep them.
    pub pane: Option<*const c_void>,
}

/// A click on an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Click {
    /// What the plugin gave the entry.
    pub data: [u64; 2],
    pub window: *mut c_void,
    pub app: *mut c_void,
}

/// Discord calls it with the text box's state and context, like its own Cut.
pub type TextAction = unsafe extern "C-unwind" fn(state: *mut c_void, cx: *mut c_void);

#[derive(Clone)]
pub enum Action {
    /// Only text: a click closes the menu.
    Nothing,
    Run(fn(&Click), [u64; 2]),
    /// The same, with the workspace that the menu is in, which is only good
    /// until the function returns. Only in `Menu::User`: Discord's own entry
    /// "Profile" there gets it too.
    InWorkspace(fn(&Click, Weak), [u64; 2]),
    /// Opens a second menu; left out if that would be empty.
    Submenu(Vec<Item>),
    /// A line between entries. It has no label.
    Line,
    /// Only in `Menu::TextBox`. Discord calls it directly, so it must catch its
    /// own panics.
    Text(TextAction),
}

impl Action {
    pub fn run(run: fn(&Click), data: [u64; 2]) -> Action {
        Action::Run(run, data)
    }
}

/// The colour of an entry that does something. Without `TONE` in the plugin's
/// `needs` it may stay as usual.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tone {
    #[default]
    Plain,
    Brand = 1,
    Red = 2,
}

/// The role for `Tone`.
pub const TONE: &str = "lists.menu_tone";

/// The role for `Item::picture`.
pub const ROW_PICTURE: &str = "media.menu_picture";

/// Where in Discord's menu an entry goes. Entries for one place keep their
/// order. If the place is not there, they go to the end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Place {
    #[default]
    End,
    /// Above Discord's entry with this id.
    Above(&'static str),
    /// Right below Discord's entry with one of these ids.
    Below(&'static [&'static str]),
    /// At the top of the part with Discord's red entry, such as Leave Group.
    TopOfRed,
    /// In a group of their own above the one with "Copy ID", which is there
    /// only in developer mode; without it at the end. In `Menu::Server` and
    /// `Menu::User`: Discord doesn't name that row in the others.
    AboveCopyId,
    /// At the end of the group with "Copy Link". In `Menu::Message` and
    /// `Menu::Image`.
    AfterLink,
    /// At the end of the group with Discord's entry with this id.
    EndOfGroup(&'static str),
}

/// One entry.
#[derive(Clone)]
pub struct Item {
    pub label: String,
    /// One of the scanner's `icon.*` constants.
    pub icon: Option<u16>,
    /// Instead of an icon: asked for the picture's address, with the number,
    /// each time Discord draws the menu. Without `ROW_PICTURE` it is never asked
    /// and nothing is there.
    pub picture: Option<(fn(u64) -> &'static str, u64)>,
    pub action: Action,
    pub tone: Tone,
    /// `Some` for a checkbox, and whether it is on. Not for a submenu.
    pub checked: Option<bool>,
    /// Not used in submenus and the text box's menu.
    pub place: Place,
}

impl Item {
    pub fn new(label: impl Into<String>, icon: Option<u16>, action: Action) -> Item {
        Item { label: label.into(), icon, picture: None, action, tone: Tone::Plain, checked: None, place: Place::End }
    }

    pub fn line() -> Item {
        Item::new("", None, Action::Line)
    }

    pub fn tone(self, tone: Tone) -> Item {
        Item { tone, ..self }
    }

    pub fn checked(self, on: bool) -> Item {
        Item { checked: Some(on), ..self }
    }

    pub fn picture(self, address: fn(u64) -> &'static str, n: u64) -> Item {
        Item { picture: Some((address, n)), ..self }
    }

    pub fn place(self, place: Place) -> Item {
        Item { place, ..self }
    }
}

pub type Build = fn(&Target) -> Vec<Item>;

static BUILDERS: Mutex<Vec<(Menu, Build)>> = Mutex::new(Vec::new());

/// Adds what `build` returns to every `menu`, below Discord's own entries or
/// where its `Place` says.
/// Only from a plugin's `start`.
pub fn add(host: &Host, menu: Menu, build: Build) -> Result<(), String> {
    static HOOKED: Mutex<Vec<Menu>> = Mutex::new(Vec::new());
    if DISCORD.get().is_none() {
        let _ = DISCORD.set(Discord::find(host)?);
    }
    let mut hooked = lock(&HOOKED);
    if !hooked.contains(&menu) {
        unsafe { hook(host, menu) }?;
        hooked.push(menu);
    }
    lock(&BUILDERS).push((menu, build));
    Ok(())
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One row of a menu. Moved around as plain memory, like Discord does.
#[repr(C, align(8))]
struct Row([u8; ROW]);

const ROW: usize = 0x220;
const BODY: usize = 0x1F0;
/// Offsets in a row that runs something.
const FORM: usize = 0x08;
const HANDLER: usize = 0x10;
const CLICK_BODY: usize = 0x20;
/// First word of a row that opens a submenu whose rows are made with only the
/// app. With 0 they also get what the menu belongs to, and where a menu has
/// nothing for that, like in the picture viewer, the submenu stays empty.
const KIND_SUBMENU: u64 = 1;
/// Offsets in such a row.
const ROWS: usize = 0x08;
const SUBMENU_HANDLER: usize = 0x18;
const SUBMENU_BODY: usize = 0x30;
/// First word of a row that runs something; as `SUBMENU_HANDLER`: none.
const KIND_CLICK: u64 = 2;
/// First word of a line. The rest of the row is not used.
const KIND_LINE: u64 = 4;
/// Offset of the tone in a row that runs something.
const TONE_AT: usize = 0x1EE;
/// The handler gets its data, the window and the app.
const FORM_PLAIN: u64 = 1;
/// This one gets the workspace first, and where the app is instead of the app.
const FORM_WORKSPACE: u64 = 0;
/// Offset of the id in the body.
const ID: usize = 0xA8;
/// Offset in the body of what is at the row's end, and behind it whether that
/// is on: what the body's function got, as for "Hide Muted Channels".
const CHECK_AT: usize = 0x1E0;
const CHECKBOX: u8 = 1;

impl Row {
    fn put(&mut self, at: usize, word: u64) {
        self.0[at..at + 8].copy_from_slice(&word.to_le_bytes());
    }

    fn is_line(&self) -> bool {
        self.word(0) == KIND_LINE
    }

    fn word(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.0[at..at + 8].try_into().unwrap())
    }

    fn line() -> Row {
        let mut row = Row([0; ROW]);
        row.put(0, KIND_LINE);
        row
    }

    /// The id, if it has one.
    unsafe fn id(&self) -> Option<&[u8]> {
        let body = match self.word(0) {
            0 | 1 => SUBMENU_BODY,
            KIND_CLICK => CLICK_BODY,
            _ => return None,
        };
        let id = &self.0[body + ID..body + ID + 24];
        match id[0] {
            len @ 0..=0x17 => Some(&id[1..1 + len as usize]),
            STATIC => {
                let (ptr, len) = (self.word(body + ID + 8), self.word(body + ID + 16));
                (len < 100).then(|| std::slice::from_raw_parts(ptr as *const u8, len as usize))
            }
            HEAP => {
                let (counts, len) = (self.word(body + ID + 8) as usize, self.word(body + ID + 16) as usize);
                let text = counts.checked_add(ARC_TEXT)?;
                (len < 100 && read_live(text, len).is_some()).then(|| std::slice::from_raw_parts(text as *const u8, len))
            }
            _ => None,
        }
    }
}

/// `SmolStr`'s tag for a `&'static str`.
const STATIC: u8 = 0x18;
/// And for a longer text that is counted.
const HEAP: u8 = 0x19;

/// Ids of Discord's rows, by which a `Place` is found.
const LINK_ID: &[u8] = b"copy-native-link";
const COPY_IDS: [&[u8]; 2] = [b"devmode-copy-id", b"copy-server-info"];

/// Discord's rows turned out to be something else than what is built here.
static REFUSED: AtomicBool = AtomicBool::new(false);

/// Rust's `Vec` of rows as Discord's build lays it out.
#[repr(C)]
struct List {
    cap: usize,
    ptr: *mut Row,
    len: usize,
}

impl List {
    unsafe fn rows(&self) -> &[Row] {
        std::slice::from_raw_parts(self.ptr, self.len)
    }

    /// Index of the first row whose id fits.
    unsafe fn find(&self, fits: impl Fn(&[u8]) -> bool) -> Option<usize> {
        self.rows().iter().position(|r| r.id().is_some_and(&fits))
    }
}

type Body = unsafe extern "C-unwind" fn(*mut u8, *mut SmolStr, u8, u8) -> *mut u8;
type SetId = unsafe extern "C-unwind" fn(*mut Row, *mut Row, *const u8, usize) -> *mut Row;
type SetIcon = unsafe extern "C-unwind" fn(*mut Row, *mut Row, u16) -> *mut Row;
type SetPicture = unsafe extern "C-unwind" fn(*mut Row, *mut Row, *mut Slot) -> *mut Row;
type SetTone = unsafe extern "C-unwind" fn(*mut Row, *mut Row, u8) -> *mut Row;
type Grow = unsafe extern "C-unwind" fn(*mut List);
type Step = unsafe extern "C-unwind" fn(*const c_void) -> *const c_void;

/// What is left of a row's label, at the start of its body: here a picture
/// from an address. Discord takes it over.
#[repr(C)]
struct Slot {
    kind: u64,
    source: u64,
    address: SmolStr,
    /// Not used by this kind.
    pad: [u64; 2],
}
const SLOT_PICTURE: u64 = 7;
const SOURCE_ADDRESS: u64 = 0;

struct Discord {
    body: Body,
    set_id: SetId,
    set_icon: SetIcon,
    set_tone: Option<SetTone>,
    set_picture: Option<SetPicture>,
    grow: Grow,
    /// From a menu's view to the session, and from there to the client.
    session: Option<Step>,
    client: Option<Step>,
    /// Whether a submenu has the layout written here.
    submenus: bool,
}

static DISCORD: OnceLock<Discord> = OnceLock::new();

impl Discord {
    fn find(host: &Host) -> Result<Discord, String> {
        unsafe {
            Ok(Discord {
                body: host.call("media.menu_body")?,
                set_id: host.call("media.menu_id")?,
                set_icon: host.call("media.menu_icon")?,
                set_tone: host.call(TONE).ok(),
                set_picture: host.call(ROW_PICTURE).ok(),
                grow: host.call("media.menu_grow")?,
                session: host.call("media.menu_session").ok(),
                client: host.call("media.menu_client").ok(),
                submenus: host.get("media.menu_submenu").is_ok(),
            })
        }
    }

    unsafe fn client(&self, session: Option<*const c_void>) -> Option<*const c_void> {
        Some((self.client?)(session.filter(|s| !s.is_null())?))
    }

    unsafe fn client_of_view(&self, view: *const c_void) -> Option<*const c_void> {
        self.client(self.session.map(|session| session(view)))
    }

    unsafe fn push(&self, list: *mut List, row: Row) {
        if (*list).len == (*list).cap {
            (self.grow)(list);
        }
        (*list).ptr.add((*list).len).write(row);
        (*list).len += 1;
    }

    /// `None` for an entry that has no place in this menu.
    unsafe fn row(&self, item: &Item, id: &str) -> Option<Row> {
        if REFUSED.load(Ordering::Relaxed) {
            return None;
        }
        let mut row = Row([0; ROW]);
        let body = match &item.action {
            Action::Line => return Some(Row::line()),
            Action::Submenu(items) if items.is_empty() || !self.submenus => return None,
            Action::Submenu(items) => {
                row.put(0, KIND_SUBMENU);
                row.put(ROWS, Handler::holding(What::Submenu(id.into(), items.clone())) as u64);
                row.put(ROWS + 8, &SUBMENU as *const Vtable as u64);
                row.put(SUBMENU_HANDLER, KIND_CLICK);
                SUBMENU_BODY
            }
            Action::Run(run, data) => {
                self.click(&mut row, What::Click(*run, *data));
                CLICK_BODY
            }
            Action::InWorkspace(run, data) => {
                self.click(&mut row, What::InWorkspace(*run, *data));
                row.put(FORM, FORM_WORKSPACE);
                row.put(HANDLER + 8, &CLICK_IN_WORKSPACE as *const Vtable as u64);
                CLICK_BODY
            }
            Action::Nothing => {
                self.click(&mut row, What::Click(|_| {}, [0; 2]));
                CLICK_BODY
            }
            Action::Text(_) => return None,
        };
        let mut label = SmolStr::new(kept(&item.label));
        let check = item.checked.filter(|_| row.word(0) == KIND_CLICK).map_or([0, 0], |on| [CHECKBOX, on.into()]);
        (self.body)(row.0[body..body + BODY].as_mut_ptr(), &mut label, check[0], check[1]);
        if check[0] != 0 && row.0[body + CHECK_AT..][..2] != check {
            return None;
        }
        let made: [u8; CLICK_BODY] = row.0[..CLICK_BODY].try_into().unwrap();
        let row = self.finish(row, item, id);
        // Discord takes the kind and the handler as they are. If its functions
        // did not keep them, or not the id, a row is something else here. The
        // handler stays counted then, so there is no second try.
        let named = if id.len() <= 0x17 { row.id() == Some(id.as_bytes()) } else { row.0[body + ID] == HEAP };
        let shown = item.picture.is_none()
            || self.set_picture.is_none()
            || (row.word(body), row.word(body + 8), row.0[body + 16]) == (SLOT_PICTURE, SOURCE_ADDRESS, STATIC);
        if row.0[..CLICK_BODY] != made || !named || !shown {
            REFUSED.store(true, Ordering::Relaxed);
            log::append("menus: no more entries, because Discord made something else of one");
            return None;
        }
        Some(row)
    }

    fn click(&self, row: &mut Row, what: What) {
        row.put(0, KIND_CLICK);
        row.put(FORM, FORM_PLAIN);
        row.put(HANDLER, Handler::holding(what) as u64);
        row.put(HANDLER + 8, &CLICK as *const Vtable as u64);
    }

    unsafe fn finish(&self, mut row: Row, item: &Item, id: &str) -> Row {
        let mut named = MaybeUninit::<Row>::uninit();
        (self.set_id)(named.as_mut_ptr(), &mut row, id.as_ptr(), id.len());
        let mut row = named.assume_init();
        if let (Some(set_tone), true, 1..) = (self.set_tone, row.word(0) == KIND_CLICK, item.tone as u8) {
            let mut toned = MaybeUninit::<Row>::uninit();
            set_tone(toned.as_mut_ptr(), &mut row, item.tone as u8);
            row = toned.assume_init();
        }
        if let (Some(set_picture), Some((address, n))) = (self.set_picture, item.picture) {
            let address = SmolStr::new(address(n));
            let mut slot = Slot { kind: SLOT_PICTURE, source: SOURCE_ADDRESS, address, pad: [0; 2] };
            let mut with = MaybeUninit::<Row>::uninit();
            set_picture(with.as_mut_ptr(), &mut row, &mut slot);
            row = with.assume_init();
        }
        let Some(icon) = item.icon else { return row };
        let mut done = MaybeUninit::<Row>::uninit();
        (self.set_icon)(done.as_mut_ptr(), &mut row, icon);
        done.assume_init()
    }

    unsafe fn rows(&self, items: &[Item], id: &str) -> Vec<(Place, Row)> {
        let row = |(n, item): (usize, &Item)| Some((item.place, self.row(item, &format!("{id}-{n}"))?));
        items.iter().enumerate().filter_map(row).collect()
    }

    /// Puts each row where it belongs in a finished menu.
    unsafe fn insert(&self, list: *mut List, rows: Vec<(Place, Row)>) {
        let start = |rows: &[Row], at: usize| rows[..at].iter().rposition(Row::is_line).map_or(0, |line| line + 1);
        let (mut last, mut red, mut above_id, mut after_link, mut below, mut grouped) = (vec![], vec![], vec![], vec![], vec![], vec![]);
        for (place, row) in rows {
            match place {
                Place::End => last.push(row),
                Place::Above(id) => match (*list).find(|i| i == id.as_bytes()) {
                    Some(at) => self.insert_at(list, at, vec![row]),
                    None => last.push(row),
                },
                Place::Below(ids) => below.push((ids, row)),
                Place::TopOfRed => red.push(row),
                Place::AboveCopyId => above_id.push(row),
                Place::AfterLink => after_link.push(row),
                Place::EndOfGroup(id) => grouped.push((id, row)),
            }
        }
        for (id, row) in grouped {
            match (*list).find(|i| i == id.as_bytes()) {
                Some(at) => {
                    let rows = (*list).rows();
                    let end = rows[at..].iter().position(Row::is_line).map_or(rows.len(), |n| at + n);
                    self.insert_at(list, end, vec![row]);
                }
                None => last.push(row),
            }
        }
        // From the last to the first, as each goes right below Discord's.
        for (ids, row) in below.into_iter().rev() {
            match (*list).find(|id| ids.iter().any(|i| i.as_bytes() == id)) {
                Some(at) => self.insert_at(list, at + 1, vec![row]),
                None => last.insert(0, row),
            }
        }
        if !red.is_empty() {
            let rows = (*list).rows();
            let first = rows.iter().position(|r| r.word(0) == KIND_CLICK && r.0[TONE_AT] == Tone::Red as u8);
            self.insert_at(list, first.map_or(rows.len(), |at| start(rows, at)), red);
        }
        if !after_link.is_empty() {
            let rows = (*list).rows();
            let end = |link| rows[link..].iter().position(Row::is_line).map_or(rows.len(), |n| link + n);
            let at = (*list).find(|id| id == LINK_ID).map_or(rows.len(), end);
            self.insert_at(list, at, after_link);
        }
        if !above_id.is_empty() {
            let rows = (*list).rows();
            match (*list).find(|id| COPY_IDS.iter().any(|copy| id.starts_with(copy))).map(|id| start(rows, id)) {
                Some(at) => {
                    above_id.push(Row::line());
                    self.insert_at(list, at, above_id);
                }
                None => {
                    if !rows.is_empty() {
                        above_id.insert(0, Row::line());
                    }
                    self.insert_at(list, (*list).len, above_id);
                }
            }
        }
        self.insert_at(list, (*list).len, last);
    }

    unsafe fn insert_at(&self, list: *mut List, at: usize, rows: Vec<Row>) {
        let added = rows.len();
        rows.into_iter().for_each(|row| self.push(list, row));
        std::slice::from_raw_parts_mut((*list).ptr, (*list).len)[at..].rotate_right(added);
    }
}

/// A copy that is never freed, one per text: Discord may keep a row's label for
/// as long as it likes.
fn kept(text: &str) -> &'static str {
    static ALL: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
    let mut all = lock(&ALL);
    if let Some(s) = all.get(text) {
        return s;
    }
    let new: &'static str = Box::leak(text.into());
    all.insert(new);
    new
}

#[derive(Clone)]
enum What {
    Click(fn(&Click), [u64; 2]),
    InWorkspace(fn(&Click, Weak), [u64; 2]),
    /// The start of the rows' ids, and what they are.
    Submenu(String, Vec<Item>),
}

/// Rust's `RcBox` as Discord's build lays it out, with what a row does.
#[repr(C)]
struct Handler {
    /// Discord counts without atomics, and only on its UI thread.
    strong: Cell<usize>,
    weak: Cell<usize>,
    what: RefCell<What>,
}

thread_local!(static HANDLERS: RefCell<Vec<&'static Handler>> = const { RefCell::new(Vec::new()) });

impl Handler {
    /// One count goes to the caller. The other is ours and never given up, so
    /// Discord never frees memory its allocator does not know. When only ours
    /// is left, the menu is gone and the handler is used again.
    fn holding(what: What) -> *const Handler {
        HANDLERS.with_borrow_mut(|all| {
            let handler = match all.iter().find(|h| (h.strong.get(), h.weak.get()) == (1, 1)) {
                Some(free) => {
                    free.what.replace(what);
                    free
                }
                None => {
                    let new: &'static Handler =
                        Box::leak(Box::new(Handler { strong: Cell::new(1), weak: Cell::new(1), what: RefCell::new(what) }));
                    all.push(new);
                    new
                }
            };
            handler.strong.set(2);
            handler as *const Handler
        })
    }
}

/// The vtable of a `dyn Fn`. Only `call` is used through an `Rc`.
#[repr(C)]
struct Vtable {
    drop: usize,
    size: usize,
    align: usize,
    unused: [usize; 2],
    call: *const (),
}

unsafe impl Sync for Vtable {}

static CLICK: Vtable = Vtable { drop: 0, size: 8, align: 8, unused: [0; 2], call: clicked as *const () };
static CLICK_IN_WORKSPACE: Vtable = Vtable { drop: 0, size: 8, align: 8, unused: [0; 2], call: clicked_in_workspace as *const () };
static SUBMENU: Vtable = Vtable { drop: 0, size: 8, align: 8, unused: [0; 2], call: opened as *const () };

/// Runs our own code; a bug in it must not reach Discord.
fn safely<R>(what: &str, f: impl FnOnce() -> R) -> Option<R> {
    log::safely("menus", what, || Some(f()))
}

unsafe extern "C-unwind" fn clicked(what: *const RefCell<What>, window: *mut c_void, app: *mut c_void) {
    safely("a click", || {
        // A copy: the click may close the menu, and the handler with it.
        let what = (*what).borrow().clone();
        if let What::Click(run, data) = what {
            log::append("menus: a choice was clicked");
            run(&Click { data, window, app });
        }
    });
}

unsafe extern "C-unwind" fn clicked_in_workspace(what: *const RefCell<What>, workspace: *const Weak, window: *mut c_void, app: *const *mut c_void) {
    safely("a click", || {
        let what = (*what).borrow().clone();
        if let What::InWorkspace(run, data) = what {
            log::append("menus: a choice was clicked");
            run(&Click { data, window, app: *app }, *workspace);
        }
    });
}

thread_local!(static OPENED_AT: Cell<Option<Instant>> = const { Cell::new(None) });

/// Makes a submenu's rows, each time Discord draws it. In a row, Discord gives
/// the app; for a menu of our own, the view and its context. Neither is used.
unsafe extern "C-unwind" fn opened(out: *mut List, what: *const RefCell<What>, _app_or_view: *mut c_void) -> *mut List {
    out.write(List { cap: 0, ptr: 8 as *mut Row, len: 0 });
    let what = (*what).borrow().clone();
    if let (What::Submenu(id, items), Some(d)) = (what, DISCORD.get()) {
        d.rows(&items, &id).into_iter().for_each(|(_, row)| d.push(out, row));
    }
    // Not again for each drawing.
    let before = OPENED_AT.replace(Some(Instant::now()));
    if before.is_none_or(|at| at.elapsed() > Duration::from_secs(1)) {
        log::append(&format!("menus: a submenu opened, {} rows", (*out).len));
    }
    out
}

/// gpui's weak reference to a view: its id, the counts, and the type's id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct Weak {
    pub entity: [u32; 2],
    pub counts: *const c_void,
    pub type_id: [u64; 2],
}
/// The same, but counted. The first half of the id is 0 if there is none.
#[repr(C)]
pub(super) struct Strong(Weak);

/// gpui's `Context` of a view.
#[repr(C)]
pub struct ViewContext {
    pub app: *mut c_void,
    pub view: Weak,
}

/// The start of the vtable of Rust's `dyn Any`.
#[repr(C)]
struct AnyVtable {
    unused: [usize; 3],
    type_id: unsafe extern "C-unwind" fn(*mut [u64; 2], *const c_void) -> *mut [u64; 2],
}

/// The vtable of a `dyn FnMut` that is only borrowed.
#[repr(C)]
struct UpdateVtable {
    drop: usize,
    size: usize,
    align: usize,
    calls: [OnUpdate; 2],
}
static OPENS: UpdateVtable = UpdateVtable { drop: 0, size: size_of::<Opening>(), align: 8, calls: [open_inside; 2] };

/// The closure's data, the view and the vtable of its `dyn Any`, the app.
type OnUpdate = unsafe extern "C-unwind" fn(*mut Opening, *mut c_void, *const AnyVtable, *mut c_void);

/// Opens a menu of the plugin's own. Discord's workspace draws it, so that has
/// to be known.
#[derive(Clone, Copy)]
pub struct Opener {
    upgrade: unsafe extern "C-unwind" fn(*mut Strong, *const Weak) -> *mut Strong,
    /// The app, the view, a name and its length, the closure and its vtable.
    update: unsafe extern "C-unwind" fn(*mut c_void, *const Strong, *const u8, usize, *mut Opening, *const UpdateVtable),
    drop: unsafe extern "C-unwind" fn(*mut Strong),
    open: Open,
}

/// The workspace, the menu's name (moved), two unused, the place, what makes
/// the rows (moved), what a screen reader says (moved), the workspace's
/// context.
type Open = unsafe extern "C-unwind" fn(
    *mut c_void, *mut SmolStr, f32, f32, *mut (*const Handler, *const Vtable), *mut SmolStr, *const ViewContext,
);

/// What `Opener` needs besides `Tone`.
pub const OPENER: &[&str] = &[
    "lists.entity_upgrade", "lists.entity_update", "lists.entity_drop", "lists.menu_open", "media.menu_body", "media.menu_id",
    "media.menu_icon", "media.menu_grow",
];

const WORKSPACE: &str = "discord_desktop_workspace::workspace::Workspace";

struct Opening {
    open: Open,
    workspace: Weak,
    at: [f32; 2],
    /// Taken when it opens.
    what: Option<(&'static str, Vec<Item>)>,
}

impl Opener {
    pub fn new(host: &Host) -> Result<Opener, String> {
        if DISCORD.get().is_none() {
            let _ = DISCORD.set(Discord::find(host)?);
        }
        // SAFETY: the scanner finds these roles only where the types fit.
        unsafe {
            Ok(Opener {
                upgrade: host.call(OPENER[0])?,
                update: host.call(OPENER[1])?,
                drop: host.call(OPENER[2])?,
                open: host.call(OPENER[3])?,
            })
        }
    }

    /// Does nothing if the workspace is gone. `name` is for screen readers.
    ///
    /// # Safety
    ///
    /// On the UI thread, in Discord's handling of an event, with its app.
    /// `workspace` must be a copy of a reference to a workspace from this app,
    /// and `at` a point in its window.
    pub unsafe fn open(&self, app: *mut c_void, workspace: &Weak, at: [f32; 2], name: &'static str, items: Vec<Item>) {
        if items.is_empty() {
            return;
        }
        let mut strong = MaybeUninit::<Strong>::uninit();
        (self.upgrade)(strong.as_mut_ptr(), workspace);
        // Only the id is written if there is none.
        if strong.as_ptr().cast::<u32>().read() == 0 {
            return;
        }
        let mut opening = Opening { open: self.open, workspace: *workspace, at, what: Some((name, items)) };
        (self.update)(app, strong.as_ptr(), WORKSPACE.as_ptr(), WORKSPACE.len(), &mut opening, &OPENS);
        (self.drop)(strong.as_mut_ptr());
    }
}

/// Discord calls it with the workspace borrowed for us.
unsafe extern "C-unwind" fn open_inside(opening: *mut Opening, view: *mut c_void, vtable: *const AnyVtable, app: *mut c_void) {
    let opening = &mut *opening;
    let mut id = [0; 2];
    ((*vtable).type_id)(&mut id, view);
    if id != opening.workspace.type_id {
        return;
    }
    let Some((name, items)) = opening.what.take() else { return };
    let rows = safely("a menu", || Handler::holding(What::Submenu("ruscord-own".into(), items)));
    let Some(rows) = rows else { return };
    let cx = ViewContext { app, view: opening.workspace };
    let [x, y] = opening.at;
    (opening.open)(view, &mut SmolStr::new("ruscord-menu"), x, y, &mut (rows, &SUBMENU as *const Vtable), &mut SmolStr::new(name), &cx);
}

/// What the plugins want in this menu, each with the start of its rows' ids.
fn wanted(menu: Menu, target: &Target) -> Vec<(String, Vec<Item>)> {
    let builders: Vec<Build> = lock(&BUILDERS).iter().filter(|b| b.0 == menu).map(|b| b.1).collect();
    let build = |(n, build): (usize, Build)| Some((format!("ruscord-{n}"), safely("a plugin's entries", || build(target))?));
    builders.into_iter().enumerate().filter_map(build).collect()
}

/// Adds the plugins' rows to a finished menu.
unsafe fn extend(menu: Menu, target: &Target, list: *mut List) {
    let Some(d) = DISCORD.get() else { return };
    let mut rows: Vec<_> = wanted(menu, target).iter().flat_map(|(id, items)| d.rows(items, id)).collect();
    tell(menu, rows.len());
    if menu == Menu::Message {
        OPENED.with_borrow_mut(|opened| {
            let Some(opened) = opened else { return };
            opened.asked = true;
            // This is only a part of the menu: the place may be in another.
            let (now, later) = std::mem::take(&mut rows).into_iter().partition(|r| r.0 == Place::End);
            (rows, opened.waiting) = (now, later);
        });
    }
    d.insert(list, rows);
}

/// The first time each menu gets entries, for the log.
fn tell(menu: Menu, added: usize) {
    static TOLD: AtomicU8 = AtomicU8::new(0);
    let bit = 1 << menu as u8;
    if added > 0 && TOLD.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
        log::append(&format!("menus: {menu:?} has {added} entries of plugins"));
    }
}

static USER_HOOK: AtomicUsize = AtomicUsize::new(0);
static PROFILE_HOOK: AtomicUsize = AtomicUsize::new(0);
static GROUP_HOOK: AtomicUsize = AtomicUsize::new(0);
static SERVER_HOOK: AtomicUsize = AtomicUsize::new(0);
static CHANNEL_HOOK: AtomicUsize = AtomicUsize::new(0);
static IMAGE_HOOK: AtomicUsize = AtomicUsize::new(0);
static MESSAGE_HOOK: AtomicUsize = AtomicUsize::new(0);
static WHOLE_MESSAGE_HOOK: AtomicUsize = AtomicUsize::new(0);
static TEXT_BOX_HOOK: AtomicUsize = AtomicUsize::new(0);
static TEXT_ROW_HOOK: AtomicUsize = AtomicUsize::new(0);
static PUBLISH_HOOK: AtomicUsize = AtomicUsize::new(0);

unsafe fn hook(host: &Host, menu: Menu) -> Result<(), String> {
    match menu {
        Menu::User => host.hook("media.menu_user", user as UserMenu as usize, &USER_HOOK),
        Menu::Profile => host.hook("media.menu_profile", profile as ProfileMenu as usize, &PROFILE_HOOK),
        Menu::Group => host.hook("media.menu_group", group as GroupMenu as usize, &GROUP_HOOK),
        Menu::Server => host.hook("media.menu_server", server as ServerMenu as usize, &SERVER_HOOK),
        Menu::Channel => host.hook("media.menu_channel", channel as ChannelMenu as usize, &CHANNEL_HOOK),
        Menu::Image => host.hook("media.menu_image", image as ImageMenu as usize, &IMAGE_HOOK),
        Menu::Message => {
            let hooked = host.hook("media.menu_message", message as MessageMenu as usize, &MESSAGE_HOOK)?;
            // Without these the menu knows no picture, and all entries are last.
            let whole = host.call("media.menu_message_picture").and_then(|address| {
                let _ = PICTURE_ADDRESS.set(address);
                host.hook("media.menu_whole_message", whole_message as WholeMessage as usize, &WHOLE_MESSAGE_HOOK)
            });
            if let Err(e) = whole {
                log::append(&format!("menus: no pictures in messages: {e}"));
            }
            Ok(hooked)
        }
        Menu::TextBox => {
            let _ = TEXT.set(Text { clone_entity: host.call("media.menu_clone_entity")?, cut: host.get("media.menu_cut")?.0 });
            // Without the last one the others do nothing.
            host.hook("media.menu_publish", publish as Publish as usize, &PUBLISH_HOOK)?;
            host.hook("media.menu_text_row", text_row as TextRow as usize, &TEXT_ROW_HOOK)?;
            host.hook("media.menu_text_box", text_box as TextBox as usize, &TEXT_BOX_HOOK)
        }
    }
    .map(|_| ())
}

/// The function a hook replaced.
unsafe fn original<F: Copy>(slot: &AtomicUsize) -> F {
    const { assert!(size_of::<F>() == size_of::<usize>()) };
    std::mem::transmute_copy(&slot.load(Ordering::Acquire))
}

/// List, user, whether there is a server, the server, more about where the
/// menu was opened, and the view with its vtable.
type UserMenu = unsafe extern "C-unwind" fn(*mut List, u64, u64, u64, *const u8, *const c_void, *const Step) -> *mut List;

/// Slot of the view's vtable that gives the session.
const VIEW_SESSION: usize = 4;
/// The channel in the options: whether there is one, and which.
const OPT_CHANNEL: usize = 0x08;
/// And the place's name, which may be missing: address and length.
const OPT_PLACE: usize = 0x90;
/// Entries that only a DM's menu has.
const DM_IDS: [&[u8]; 2] = [b"close-dm", b"mark-channel-read"];

unsafe extern "C-unwind" fn user(out: *mut List, user: u64, in_server: u64, server: u64, opts: *const u8, view: *const c_void, vtable: *const Step) -> *mut List {
    // Before the original: it moves the options out.
    let channel = (*opts == 1 && in_server == 0).then(|| (opts.add(OPT_CHANNEL) as *const u64).read());
    let [name, len] = (opts.add(OPT_PLACE) as *const [usize; 2]).read();
    let place = (name != 0 && len < 40).then(|| read_live(name, len)).flatten().and_then(|p| String::from_utf8(p).ok()).filter(|p| p.is_ascii());
    let client = DISCORD.get().and_then(|d| d.client(Some((*vtable.add(VIEW_SESSION))(view))));
    let list = original::<UserMenu>(&USER_HOOK)(out, user, in_server, server, opts, view, vtable);
    if (*out).len > 0 {
        let rows = std::slice::from_raw_parts((*out).ptr, (*out).len);
        let is_dm = rows.iter().any(|r| r.id().is_some_and(|id| DM_IDS.contains(&id)));
        let target = Target {
            user_id: Some(user),
            channel_id: channel.filter(|_| is_dm),
            server_id: (in_server == 1).then_some(server),
            place,
            client,
            ..Target::default()
        };
        extend(Menu::User, &target, out);
    }
    list
}

/// List, user, more about the profile, and the view with its vtable.
type ProfileMenu =
    unsafe extern "C-unwind" fn(*mut List, u64, usize, usize, usize, usize, usize, usize, *const c_void, *const Step) -> *mut List;

#[allow(clippy::too_many_arguments)]
unsafe extern "C-unwind" fn profile(
    out: *mut List, user: u64, a: usize, b: usize, c: usize, d: usize, e: usize, f: usize, view: *const c_void, vtable: *const Step,
) -> *mut List {
    let client = DISCORD.get().and_then(|discord| discord.client(Some((*vtable.add(VIEW_SESSION))(view))));
    let list = original::<ProfileMenu>(&PROFILE_HOOK)(out, user, a, b, c, d, e, f, view, vtable);
    if (*out).len > 0 {
        let target = Target { user_id: Some(user), place: Some("profile".into()), client, ..Target::default() };
        extend(Menu::Profile, &target, out);
    }
    list
}

/// List, channel, view.
type GroupMenu = unsafe extern "C-unwind" fn(*mut List, u64, *const c_void) -> *mut List;

unsafe extern "C-unwind" fn group(out: *mut List, channel: u64, view: *const c_void) -> *mut List {
    let client = DISCORD.get().and_then(|d| d.client_of_view(view));
    let list = original::<GroupMenu>(&GROUP_HOOK)(out, channel, view);
    // Empty: Discord shows no menu.
    if (*out).len > 0 {
        extend(Menu::Group, &Target { channel_id: Some(channel), client, ..Target::default() }, out);
    }
    list
}

/// List, server, a flag, view.
type ServerMenu = unsafe extern "C-unwind" fn(*mut List, u64, u32, *const c_void) -> *mut List;

unsafe extern "C-unwind" fn server(out: *mut List, server: u64, flag: u32, view: *const c_void) -> *mut List {
    let client = DISCORD.get().and_then(|d| d.client_of_view(view));
    // The session's getter takes the view for a workspace's context, too.
    let workspace = view.cast::<ViewContext>().as_ref().map(|cx| cx.view);
    let list = original::<ServerMenu>(&SERVER_HOOK)(out, server, flag, view);
    if (*out).len > 0 {
        extend(Menu::Server, &Target { server_id: Some(server), client, workspace, ..Target::default() }, out);
    }
    list
}

/// List, channel, a flag, a name with its length, view.
type ChannelMenu = unsafe extern "C-unwind" fn(*mut List, u64, u32, *const u8, usize, *const c_void) -> *mut List;

unsafe extern "C-unwind" fn channel(out: *mut List, channel: u64, flag: u32, name: *const u8, len: usize, view: *const c_void) -> *mut List {
    let client = DISCORD.get().and_then(|d| d.client_of_view(view));
    let list = original::<ChannelMenu>(&CHANNEL_HOOK)(out, channel, flag, name, len, view);
    if (*out).len > 0 {
        extend(Menu::Channel, &Target { channel_id: Some(channel), client, ..Target::default() }, out);
    }
    list
}

/// Rust's `String`.
#[repr(C)]
struct Address {
    cap: usize,
    ptr: *const u8,
    len: usize,
}

/// Two lists (what to do with the picture, and with its link), what they are
/// made of, the viewer, the picture's address.
type ImageMenu = unsafe extern "C-unwind" fn(*mut [List; 2], usize, usize, *const Address) -> *mut [List; 2];

const MAX_ADDRESS: usize = 0x2000;
/// Discord's own limit for a message is 4000 letters.
const MAX_TEXT: usize = 0x4000;

fn text_at(ptr: usize, len: usize, max: usize) -> Option<String> {
    if len == 0 || len > max {
        return None;
    }
    String::from_utf8(read_live(ptr, len)?).ok()
}

unsafe extern "C-unwind" fn image(out: *mut [List; 2], parts: usize, viewer: usize, url: *const Address) -> *mut [List; 2] {
    let image_url = url.as_ref().and_then(|u| text_at(u.ptr as usize, u.len, MAX_ADDRESS));
    let lists = original::<ImageMenu>(&IMAGE_HOOK)(out, parts, viewer, url);
    // Discord leaves out an empty list, and puts a line between the two.
    if let Some(list) = (*out).iter_mut().rev().find(|l| l.len > 0) {
        extend(Menu::Image, &Target { image_url, ..Target::default() }, list);
    }
    lists
}

/// The actions of one part of a message's menu, and what they need.
#[repr(C)]
struct Actions {
    buf: usize,
    next: *const [u8; 16],
    cap: usize,
    end: *const [u8; 16],
    about: *const About,
}

/// Pointers to the parts of the message menu's code that its rows use.
#[repr(C)]
struct About {
    pane: *const c_void,
    client: *const c_void,
    channel_id: *const u64,
    unused: [usize; 5],
    message_id: *const u64,
    session: *const c_void,
    message: *const *const u8,
}

/// Edit, reply, forward, start a thread: Discord keeps these together.
const REPLY_PART: std::ops::RangeInclusive<u8> = 2..=5;
/// Offsets in Discord's message.
const AUTHOR: usize = 0x1D0;
const AUTHOR_ID: usize = 0x38;
const CONTENT: usize = 0x1D8;
const MESSAGE_ID: usize = 0x1E8;
const CHANNEL_ID: usize = 0x1F0;
/// Where the text of an `Arc<str>` starts.
const ARC_TEXT: usize = 0x10;

fn word_at(addr: usize) -> Option<u64> {
    Some(u64::from_le_bytes(read_live(addr, 8)?.try_into().ok()?))
}

impl Actions {
    /// The message, if this is the part of its menu that gets our entries.
    unsafe fn target(&self) -> Option<Target> {
        let count = (self.end as usize).checked_sub(self.next as usize)? / 16;
        if count == 0 || count > 64 || self.about.is_null() {
            return None;
        }
        let kinds = std::slice::from_raw_parts(self.next, count);
        if !kinds.iter().any(|k| REPLY_PART.contains(&k[0])) {
            return None;
        }
        let about = &*self.about;
        let ids = [word_at(about.message_id as usize)?, word_at(about.channel_id as usize)?];
        let message = word_at(about.message as usize)? as usize;
        // The ids are there twice, which proves where the rest is.
        if [word_at(message + MESSAGE_ID)?, word_at(message + CHANNEL_ID)?] != ids {
            return None;
        }
        let content = [CONTENT, CONTENT + 8].map(|at| word_at(message + at).unwrap_or(0) as usize);
        Some(Target {
            user_id: word_at(message + AUTHOR).and_then(|author| word_at(author as usize + AUTHOR_ID)),
            channel_id: Some(ids[1]),
            message_id: Some(ids[0]),
            text: text_at(content[0].wrapping_add(ARC_TEXT), content[1], MAX_TEXT),
            client: Some(about.client),
            pane: Some(about.pane),
            ..Target::default()
        })
    }
}

/// List, actions. Uses the actions up.
type MessageMenu = unsafe extern "C-unwind" fn(*mut List, *mut Actions) -> *mut List;

unsafe extern "C-unwind" fn message(out: *mut List, actions: *mut Actions) -> *mut List {
    let target = safely("reading the message", || (*actions).target()).flatten();
    let list = original::<MessageMenu>(&MESSAGE_HOOK)(out, actions);
    if let Some(target) = target {
        let image_url = OPENED.with_borrow(|o| o.as_ref()?.image_url.clone());
        extend(Menu::Message, &Target { image_url, ..target }, out);
    }
    list
}

/// A message's menu while Discord makes it, in parts.
struct Opened {
    image_url: Option<String>,
    /// Whether a part of it asked the plugins.
    asked: bool,
    /// Rows for which the place is looked for in the finished menu.
    waiting: Vec<(Place, Row)>,
}

thread_local!(static OPENED: RefCell<Option<Opened>> = const { RefCell::new(None) });

/// List, what was clicked, the pane, cx, two floats, the app.
type WholeMessage = unsafe extern "C-unwind" fn(*mut List, usize, usize, usize, u64, u64, usize) -> *mut List;
/// Writes the address, its length and more. The address is null if it is no
/// picture.
type PictureAddress = unsafe extern "C-unwind" fn(*mut [u64; 6], *const c_void) -> *mut [u64; 6];

static PICTURE_ADDRESS: OnceLock<PictureAddress> = OnceLock::new();
/// Offset of the clicked picture in what was clicked; null if it is none.
const PICTURE: usize = 0xA8;

unsafe fn clicked_picture(clicked: usize) -> Option<String> {
    let picture = word_at(clicked.checked_add(PICTURE)?).filter(|&p| p != 0)?;
    let mut address = [0; 6];
    (PICTURE_ADDRESS.get()?)(&mut address, picture as *const c_void);
    text_at(address[0] as usize, address[1] as usize, MAX_ADDRESS)
}

unsafe extern "C-unwind" fn whole_message(out: *mut List, clicked: usize, pane: usize, cx: usize, a: u64, b: u64, app: usize) -> *mut List {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            let _ = OPENED.try_with(|o| o.take());
        }
    }
    let image_url = safely("reading the picture", || clicked_picture(clicked)).flatten();
    OPENED.set(Some(Opened { image_url: image_url.clone(), asked: false, waiting: vec![] }));
    let reset = Reset;
    let list = original::<WholeMessage>(&WHOLE_MESSAGE_HOOK)(out, clicked, pane, cx, a, b, app);
    let opened = OPENED.take();
    drop(reset);
    if let (Some(opened), Some(d), true) = (opened, DISCORD.get(), (*out).len > 0) {
        if opened.asked {
            d.insert(out, opened.waiting);
        } else if image_url.is_some() {
            extend(Menu::Message, &Target { image_url, ..Target::default() }, out);
        }
    }
    list
}

struct Text {
    clone_entity: unsafe extern "C-unwind" fn(*mut Entity, *const Entity) -> *mut Entity,
    /// The action of Discord's Cut, which it offers only for selected text.
    cut: usize,
}

static TEXT: OnceLock<Text> = OnceLock::new();

/// A counted reference to the text box.
type Entity = [u64; 4];

/// What a row of the text box is made from.
#[repr(C)]
struct TextData {
    entity: MaybeUninit<Entity>,
    action: usize,
}

/// Menu, pane, cx.
type TextBox = unsafe extern "C-unwind" fn(usize, usize, usize) -> usize;
/// Row, the pane's reference, label, data. Moves the last two out.
type TextRow = unsafe extern "C-unwind" fn(*mut Row, usize, *mut SmolStr, *mut TextData) -> *mut Row;
/// Takes the finished list.
type Publish = unsafe extern "C-unwind" fn(*mut List) -> usize;

thread_local! {
    /// The rows for the text box's menu while Discord makes it. They wait here
    /// from Cut, where all is at hand to make them, until the list is finished.
    static WAITING: RefCell<Option<Vec<Row>>> = const { RefCell::new(None) };
}

unsafe extern "C-unwind" fn text_box(out: usize, pane: usize, cx: usize) -> usize {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            // Rows that found no list are leaked: Discord did not get to them.
            let _ = WAITING.try_with(|w| w.take());
        }
    }
    WAITING.set(Some(Vec::new()));
    let _reset = Reset;
    original::<TextBox>(&TEXT_BOX_HOOK)(out, pane, cx)
}

unsafe extern "C-unwind" fn text_row(out: *mut Row, pane: usize, label: *mut SmolStr, data: *mut TextData) -> *mut Row {
    let make = original::<TextRow>(&TEXT_ROW_HOOK);
    let ready = WAITING.with_borrow(|w| w.as_ref().is_some_and(Vec::is_empty));
    if let (true, Some(d), Some(t)) = (ready, DISCORD.get(), TEXT.get().filter(|t| t.cut == (*data).action)) {
        let mut rows = Vec::new();
        for (id, items) in wanted(Menu::TextBox, &Target::default()) {
            for (n, item) in items.iter().enumerate() {
                let id = format!("{id}-{n}");
                let row = if let Action::Text(action) = item.action {
                    let mut own = TextData { entity: MaybeUninit::uninit(), action: action as usize };
                    (t.clone_entity)(own.entity.as_mut_ptr(), (*data).entity.as_ptr());
                    let mut label = SmolStr::new(kept(&item.label));
                    let mut row = MaybeUninit::uninit();
                    make(row.as_mut_ptr(), pane, &mut label, &mut own);
                    Some(d.finish(row.assume_init(), item, &id))
                } else {
                    d.row(item, &id)
                };
                rows.extend(row);
            }
        }
        WAITING.set(Some(rows));
    }
    make(out, pane, label, data)
}

unsafe extern "C-unwind" fn publish(list: *mut List) -> usize {
    // The text box publishes a second menu; only this one has Paste.
    let waiting = WAITING.with_borrow(|w| w.as_ref().is_some_and(|rows| !rows.is_empty()));
    if waiting && (*list).len > 0 {
        let rows = std::slice::from_raw_parts((*list).ptr, (*list).len);
        if rows.iter().any(|r| r.id() == Some(b"paste")) {
            let rows = WAITING.replace(Some(Vec::new())).unwrap_or_default();
            tell(Menu::TextBox, rows.len());
            if let Some(d) = DISCORD.get() {
                rows.into_iter().for_each(|row| d.push(list, row));
            }
        }
    }
    original::<Publish>(&PUBLISH_HOOK)(list)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    /// The hooks, the builders and the fakes belong to one test at a time.
    static ONE: Mutex<()> = Mutex::new(());

    // Discord's functions, as far as a row shows what they did.

    unsafe extern "C-unwind" fn body(out: *mut u8, label: *mut SmolStr, a: u8, b: u8) -> *mut u8 {
        assert!((a, b) == (0, 0) || a == CHECKBOX && b < 2, "{a} {b}");
        out.write_bytes(0, BODY);
        out.cast::<u64>().write(-2i64 as u64);
        if !PLAIN.get() {
            out.add(CHECK_AT).cast::<[u8; 2]>().write([a, b]);
        }
        out.add(0x90).copy_from_nonoverlapping(label as *const u8, 24);
        out.add(ID).write(0xFF);
        (out.add(0x1D8) as *mut u16).write(0xFFFF);
        out
    }

    /// As `SmolStr` does: a long text goes behind two counts.
    fn write_id(row: &mut Row, id: &[u8]) {
        let at = body_at(row) + ID;
        if id.len() <= 0x17 {
            row.0[at] = id.len() as u8;
            row.0[at + 1..at + 1 + id.len()].copy_from_slice(id);
        } else {
            let text: &[u8] = Box::leak([&[0; 16], id].concat().into());
            row.0[at] = HEAP;
            row.put(at + 8, text.as_ptr() as u64);
            row.put(at + 16, id.len() as u64);
        }
    }

    fn body_at(row: &Row) -> usize {
        if row.word(0) == KIND_CLICK { CLICK_BODY } else { SUBMENU_BODY }
    }

    unsafe extern "C-unwind" fn set_id(out: *mut Row, row: *mut Row, id: *const u8, len: usize) -> *mut Row {
        let mut row = row.read();
        write_id(&mut row, std::slice::from_raw_parts(id, len));
        if SPOILS.get() {
            row.put(0, 0x1234_5678);
        }
        out.write(row);
        out
    }

    unsafe extern "C-unwind" fn set_icon(out: *mut Row, row: *mut Row, icon: u16) -> *mut Row {
        let mut row = row.read();
        let at = body_at(&row) + 0x1D8;
        row.0[at..at + 2].copy_from_slice(&icon.to_le_bytes());
        out.write(row);
        out
    }

    unsafe extern "C-unwind" fn set_tone(out: *mut Row, row: *mut Row, tone: u8) -> *mut Row {
        let mut row = row.read();
        assert_eq!(row.word(0), KIND_CLICK);
        row.0[TONE_AT] = tone;
        out.write(row);
        out
    }

    unsafe extern "C-unwind" fn set_picture(out: *mut Row, row: *mut Row, slot: *mut Slot) -> *mut Row {
        let mut row = row.read();
        let at = body_at(&row);
        assert_eq!(row.word(at) as u32, 0xFFFF_FFFE, "Discord would drop what is there");
        let mut slot = *(slot as *const [u8; 0x38]);
        if SPOILS_PICTURE.get() {
            slot[0] = 5;
        }
        row.0[at..at + 0x38].copy_from_slice(&slot);
        out.write(row);
        out
    }

    unsafe extern "C-unwind" fn grow(list: *mut List) {
        let old = &mut *list;
        assert_eq!(old.len, old.cap);
        let mut new: Vec<Row> = Vec::with_capacity(old.cap * 2 + 1);
        new.as_mut_ptr().copy_from_nonoverlapping(old.ptr, old.len);
        (old.ptr, old.cap) = (new.as_mut_ptr(), new.capacity());
        std::mem::forget(new);
    }

    thread_local! {
        static SPOILS: Cell<bool> = const { Cell::new(false) };
        static SPOILS_PICTURE: Cell<bool> = const { Cell::new(false) };
        /// The body does not say that it is a checkbox.
        static PLAIN: Cell<bool> = const { Cell::new(false) };
    }

    /// What a view points at is the session.
    unsafe extern "C-unwind" fn session(view: *const c_void) -> *const c_void {
        *(view as *const *const c_void)
    }
    unsafe extern "C-unwind" fn client(session: *const c_void) -> *const c_void {
        session.wrapping_byte_add(0x20)
    }

    fn fakes(set_picture: Option<SetPicture>) -> Discord {
        Discord { body, set_id, set_icon, set_tone: Some(set_tone), set_picture, grow, session: Some(session), client: Some(client), submenus: true }
    }

    fn start(builders: &[(Menu, Build)]) -> MutexGuard<'static, ()> {
        let one = lock(&ONE);
        DISCORD.get_or_init(|| fakes(Some(set_picture)));
        TEXT.get_or_init(|| Text { clone_entity, cut: cut as *const () as usize });
        *lock(&BUILDERS) = builders.to_vec();
        one
    }

    fn named(kind: u64, id: &[u8]) -> Row {
        let mut row = Row([0; ROW]);
        row.put(0, kind);
        write_id(&mut row, id);
        row
    }

    fn list(ids: &[&str]) -> List {
        // As Discord makes a line: only the first word means something.
        let row = |id: &&str| if *id == "|" { Row([4, 0, 0, 0, 0, 0, 0, 0].repeat(ROW / 8).try_into().unwrap()) } else { named(KIND_CLICK, id.as_bytes()) };
        let mut rows: Vec<Row> = ids.iter().map(row).collect();
        rows.shrink_to_fit();
        let list = List { cap: rows.capacity(), ptr: rows.as_mut_ptr(), len: rows.len() };
        std::mem::forget(rows);
        list
    }

    fn rows(list: &List) -> &[Row] {
        unsafe { std::slice::from_raw_parts(list.ptr, list.len) }
    }
    fn ids(list: &List) -> Vec<String> {
        let id = |r: &Row| if r.word(0) == 4 { "|".into() } else { String::from_utf8(unsafe { r.id() }.unwrap_or(b"-").to_vec()).unwrap() };
        rows(list).iter().map(id).collect()
    }
    fn label(row: &Row) -> String {
        let at = body_at(row) + 0x90;
        assert_eq!(row.0[at], STATIC);
        unsafe { String::from_utf8(std::slice::from_raw_parts(row.word(at + 8) as *const u8, row.word(at + 16) as usize).to_vec()).unwrap() }
    }
    fn icon(row: &Row) -> u16 {
        let at = body_at(row) + 0x1D8;
        u16::from_le_bytes([row.0[at], row.0[at + 1]])
    }

    /// A click as Discord does it: the call slot of the vtable, with the
    /// address behind the two counts.
    unsafe fn click(row: &Row, window: usize, app: usize) {
        assert_eq!((row.word(0), row.word(8)), (2, 1));
        let call: unsafe extern "C-unwind" fn(u64, usize, usize) = std::mem::transmute(*((row.word(HANDLER + 8) + 0x28) as *const usize));
        call(row.word(HANDLER) + 0x10, window, app);
    }

    unsafe fn open(row: &Row) -> List {
        assert_eq!(row.word(SUBMENU_HANDLER), 2);
        // For the other kind the viewer and more have no rows.
        if row.word(0) != 1 {
            return List { cap: 0, ptr: 8 as *mut Row, len: 0 };
        }
        let call: unsafe extern "C-unwind" fn(*mut List, u64, usize) = std::mem::transmute(*((row.word(ROWS + 8) + 0x28) as *const usize));
        let mut out = MaybeUninit::uninit();
        call(out.as_mut_ptr(), row.word(ROWS) + 0x10, 9);
        out.assume_init()
    }

    /// Discord gives up its count of the row's handler.
    unsafe fn close(row: &Row) {
        let strong = row.word(if row.word(0) < 2 { ROWS } else { HANDLER }) as *mut usize;
        *strong -= 1;
        assert!(*strong > 0, "Discord would free our memory");
    }

    thread_local! {
        static TARGET: RefCell<Target> = RefCell::default();
        static CLICKED: Cell<Option<Click>> = const { Cell::new(None) };
    }
    fn on_click(c: &Click) {
        CLICKED.set(Some(*c));
    }
    fn simple(t: &Target) -> Vec<Item> {
        TARGET.set(t.clone());
        vec![Item::new("One", Some(7), Action::run(on_click, [1, 2])), Item::new(String::from("Two"), None, Action::Nothing)]
    }

    #[test]
    fn layouts_are_those_of_discord() {
        assert_eq!((offset_of!(Handler, strong), offset_of!(Handler, weak), offset_of!(Handler, what)), (0, 8, 0x10));
        assert_eq!((offset_of!(Vtable, align), offset_of!(Vtable, call)), (0x10, 0x28));
        assert_eq!((size_of::<Row>(), align_of::<Row>()), (0x220, 8));
        assert_eq!((size_of::<Slot>(), offset_of!(Slot, address)), (0x38, 0x10));
        assert_eq!((offset_of!(Actions, next), offset_of!(Actions, end), offset_of!(Actions, about)), (8, 0x18, 0x20));
        assert_eq!((offset_of!(About, client), offset_of!(About, channel_id), offset_of!(About, message_id), offset_of!(About, message)), (8, 0x10, 0x40, 0x50));
        assert_eq!(offset_of!(TextData, action), 0x20);
    }

    #[test]
    fn an_entry_can_be_a_checkbox() {
        let _one = start(&[]);
        let made = |item: Item| {
            let row = unsafe { DISCORD.get().unwrap().row(&item, "x") }?;
            let at = body_at(&row) + CHECK_AT;
            Some([row.0[at], row.0[at + 1]])
        };
        let entry = || Item::new("On", None, Action::run(on_click, [1, 2]));
        assert_eq!(made(entry()), Some([0, 0]));
        assert_eq!(made(entry().checked(false)), Some([1, 0]));
        assert_eq!(made(entry().checked(true)), Some([1, 1]));
        assert_eq!(made(Item::new("More", None, Action::Submenu(vec![entry()])).checked(true)), Some([0, 0]), "only what is clicked");
        PLAIN.set(true);
        assert_eq!(made(entry().checked(true)), None, "nobody could see whether it is on");
        PLAIN.set(false);
        assert_eq!(made(entry()), Some([0, 0]), "the others are still there");
    }

    /// The address of a row's picture.
    fn picture(row: &Row) -> Option<String> {
        let at = body_at(row);
        if row.word(at) as u32 == 0xFFFF_FFFE {
            return None;
        }
        assert_eq!((row.word(at), row.word(at + 8), row.0[at + 0x10]), (7, 0, STATIC));
        let text = unsafe { std::slice::from_raw_parts(row.word(at + 0x18) as *const u8, row.word(at + 0x20) as usize) };
        Some(String::from_utf8(text.to_vec()).unwrap())
    }

    #[test]
    fn an_entry_can_have_a_picture() {
        thread_local!(static ASKED: Cell<u64> = const { Cell::new(0) });
        fn address(n: u64) -> &'static str {
            ASKED.set(ASKED.get() + n);
            if ASKED.get() < 10 { "data:a" } else { "data:b" }
        }
        let _one = start(&[]);
        let discord = DISCORD.get().unwrap();
        let entry = || Item::new("Site", None, Action::run(on_click, [1, 2]));
        let made = |item: Item| unsafe { discord.row(&item, "x") };
        assert_eq!(picture(&made(entry()).unwrap()), None);
        let row = made(entry().picture(address, 5)).unwrap();
        assert_eq!((picture(&row), label(&row), icon(&row)), (Some("data:a".into()), "Site".into(), 0xFFFF));
        assert_eq!(unsafe { row.id() }, Some(&b"x"[..]));

        // Only a submenu that opens asks, and each time it is drawn.
        ASKED.set(0);
        let more = made(Item::new("More", None, Action::Submenu(vec![entry().picture(address, 5)]))).unwrap();
        assert_eq!((ASKED.get(), picture(&more)), (0, None));
        let drawn = || picture(&rows(unsafe { &open(&more) })[0]);
        assert_eq!([drawn(), drawn()], [Some("data:a".into()), Some("data:b".into())]);

        ASKED.set(0);
        let old = fakes(None);
        assert_eq!(unsafe { old.row(&entry().picture(address, 5), "x") }.map(|r| picture(&r)), Some(None), "the row is there without it");
        assert_eq!(ASKED.get(), 0, "and nothing is asked for");

        SPOILS_PICTURE.set(true);
        assert!(made(entry().picture(address, 5)).is_none());
        SPOILS_PICTURE.set(false);
        assert!(REFUSED.swap(false, Ordering::Relaxed));
        HANDLERS.take();
    }

    #[test]
    fn a_click_can_get_the_workspace_it_is_in() {
        thread_local!(static GOT: Cell<Option<(Click, Weak)>> = const { Cell::new(None) });
        let _one = start(&[]);
        let item = Item::new("Banner", None, Action::InWorkspace(|click, workspace| GOT.set(Some((*click, workspace))), [1, 2]));
        let row = unsafe { DISCORD.get().unwrap().row(&item, "ruscord-1") }.unwrap();
        assert_eq!((row.word(0), row.word(FORM)), (KIND_CLICK, 0), "as Discord's own entry for a profile");
        type Call = unsafe extern "C-unwind" fn(u64, *const Weak, usize, *const usize);
        let call: Call = unsafe { std::mem::transmute(*((row.word(HANDLER + 8) + 0x28) as *const usize)) };
        unsafe { call(row.word(HANDLER) + 0x10, &WHERE, 8, &9) };
        assert_eq!(GOT.take(), Some((Click { data: [1, 2], window: 8 as _, app: 9 as _ }, WHERE)));
        HANDLERS.take();
    }

    extern "C-unwind" fn server_menu(out: *mut List, server: u64, flag: u32, view: *const c_void) -> *mut List {
        assert_eq!((flag, view.is_null()), (1, false));
        unsafe { out.write(if server == 0 { list(&[]) } else { list(&["mark-guild-read"]) }) };
        out
    }

    const WHERE: Weak = Weak { entity: [3, 4], counts: 0x66 as _, type_id: [1, 2] };

    fn open_server(id: u64) -> List {
        SERVER_HOOK.store(server_menu as *const () as usize, Ordering::Release);
        let view = ViewContext { app: 0x5000 as _, view: WHERE };
        let mut out = MaybeUninit::uninit();
        unsafe {
            let list = server(out.as_mut_ptr(), id, 1, (&raw const view).cast());
            assert_eq!(list, out.as_mut_ptr());
            out.assume_init()
        }
    }

    #[test]
    fn entries_follow_discords_own_and_can_be_clicked() {
        let _one = start(&[(Menu::Server, simple), (Menu::User, |_| panic!("another menu")), (Menu::Server, simple)]);
        let menu = open_server(42);
        assert_eq!(ids(&menu), ["mark-guild-read", "ruscord-0-0", "ruscord-0-1", "ruscord-1-0", "ruscord-1-1"]);
        assert_eq!(TARGET.take(), Target { server_id: Some(42), client: Some(0x5020 as *const c_void), workspace: Some(WHERE), ..Target::default() });
        let [_, one, two, ..] = rows(&menu) else { panic!() };
        assert_eq!((label(one), icon(one)), ("One".into(), 7));
        assert_eq!((label(two), icon(two)), ("Two".into(), 0xFFFF));
        unsafe { click(two, 8, 9) };
        assert_eq!(CLICKED.take(), None);
        unsafe { click(one, 8, 9) };
        assert_eq!(CLICKED.take(), Some(Click { data: [1, 2], window: 8 as *mut c_void, app: 9 as *mut c_void }));
    }

    extern "C-unwind" fn channel_menu(out: *mut List, channel: u64, flag: u32, name: *const u8, len: usize, view: *const c_void) -> *mut List {
        assert_eq!((flag, name as usize, len, view.is_null()), (3, 0x40, 0x22, false));
        unsafe { out.write(if channel == 0 { list(&[]) } else { list(&["mark-channel-read", "|", "mute-channel", "|", "edit"]) }) };
        out
    }

    #[test]
    fn a_channel_has_a_menu_too() {
        let _one = start(&[(Menu::Channel, |t| {
            simple(t).into_iter().map(|i| i.place(Place::Below(&["mute-channel", "unmute-channel"]))).collect()
        })]);
        CHANNEL_HOOK.store(channel_menu as *const () as usize, Ordering::Release);
        let open = |id| unsafe {
            let session = 0x5000usize;
            let mut out = MaybeUninit::uninit();
            assert_eq!(channel(out.as_mut_ptr(), id, 3, 0x40 as *const u8, 0x22, &session as *const usize as *const c_void), out.as_mut_ptr());
            out.assume_init()
        };
        assert_eq!(ids(&open(42)), ["mark-channel-read", "|", "mute-channel", "ruscord-0-0", "ruscord-0-1", "|", "edit"]);
        assert_eq!(TARGET.take(), Target { channel_id: Some(42), client: Some(0x5020 as *const c_void), ..Target::default() });
        assert_eq!(open(0).len, 0);
    }

    #[test]
    fn an_empty_menu_stays_empty() {
        let _one = start(&[(Menu::Server, simple)]);
        assert_eq!(open_server(0).len, 0);
    }

    #[test]
    fn a_bug_in_a_plugin_stays_in_the_plugin() {
        let _one = start(&[(Menu::Server, |_| panic!("bug")), (Menu::Server, |_| vec![Item::new("x", None, Action::run(|_| panic!("bug"), [0; 2]))])]);
        let menu = open_server(1);
        assert_eq!(ids(&menu), ["mark-guild-read", "ruscord-1-0"]);
        unsafe { click(&rows(&menu)[1], 0, 0) };
    }

    #[test]
    fn handlers_are_used_again_once_the_menu_is_gone() {
        let _one = start(&[(Menu::Server, simple)]);
        let handlers = |menu: &List| [rows(menu)[1].word(HANDLER), rows(menu)[2].word(HANDLER)];
        let (first, second) = (open_server(1), open_server(1));
        assert!(handlers(&first).iter().all(|h| !handlers(&second).contains(h)), "both are open");
        rows(&first)[1..].iter().for_each(|r| unsafe { close(r) });
        let third = open_server(1);
        assert_eq!(handlers(&third), handlers(&first));
        unsafe { click(&rows(&third)[1], 1, 2) };
        assert_eq!(CLICKED.take().unwrap().data, [1, 2]);
    }

    #[test]
    fn a_submenu_makes_its_rows_each_time() {
        let _one = start(&[(Menu::Server, |_| {
            let inner = vec![Item::new("A", None, Action::run(on_click, [5, 0])), Item::new("B", None, Action::Text(cut))];
            vec![Item::new("More", Some(3), Action::Submenu(inner)), Item::new("Empty", None, Action::Submenu(vec![]))]
        })]);
        let menu = open_server(1);
        assert_eq!(ids(&menu), ["mark-guild-read", "ruscord-0-0"], "an empty submenu is left out");
        let more = &rows(&menu)[1];
        assert_eq!((label(more), icon(more)), ("More".into(), 3));
        for _ in 0..2 {
            let inner = unsafe { open(more) };
            assert_eq!(ids(&inner), ["ruscord-0-0-0"], "a text action has no place here");
            unsafe { click(&rows(&inner)[0], 0, 0) };
            assert_eq!(CLICKED.take().unwrap().data, [5, 0]);
        }
    }

    /// How often Discord holds each handler of this test. Ours is not counted.
    fn held() -> Vec<usize> {
        HANDLERS.with_borrow(|all| {
            assert!(all.iter().all(|h| h.weak.get() == 1 && h.strong.get() > 0));
            all.iter().map(|h| h.strong.get() - 1).filter(|&n| n > 0).collect()
        })
    }

    /// Discord copies a row by counting its handler once more.
    unsafe fn copied(row: &Row) -> Row {
        let strong = row.word(if row.word(0) < 2 { ROWS } else { HANDLER }) as *mut usize;
        assert!(*strong > 1, "it is gone already");
        *strong += 1;
        Row(row.0)
    }

    fn close_all(list: &List, own: usize) {
        rows(list)[own..].iter().for_each(|r| unsafe { close(r) });
    }

    fn with_submenu(_: &Target) -> Vec<Item> {
        let deep = Action::Submenu(vec![Item::new("Deep", None, Action::run(on_click, [9, 0]))]);
        let inner = vec![Item::new("A", None, Action::run(on_click, [5, 0])), Item::new("More", None, deep)];
        vec![Item::new("One", Some(7), Action::run(on_click, [1, 2])), Item::new("Sub", None, Action::Submenu(inner))]
    }

    #[test]
    fn every_menu_gives_up_each_handler_exactly_once() {
        let _one = start(&[(Menu::Server, with_submenu)]);
        let mut pool = 0;
        for round in 0..20 {
            let menu = open_server(1);
            assert_eq!(held(), [1, 1]);
            // Drawn again: copies come and go, also after the first ones.
            let copies: Vec<Row> = rows(&menu)[1..].iter().map(|r| unsafe { copied(r) }).collect();
            assert_eq!(held(), [2, 2]);
            close_all(&menu, 1);
            assert_eq!(held(), [1, 1]);
            // The submenu opens twice, and is redrawn before the old one goes.
            let first = unsafe { open(&copies[1]) };
            let again = unsafe { open(&copies[1]) };
            assert_eq!(held().len(), 6);
            close_all(&first, 0);
            let deep = unsafe { open(&rows(&again)[1]) };
            // The menu goes first, the submenus after it.
            copies.iter().for_each(|r| unsafe { close(r) });
            unsafe { click(&rows(&deep)[0], 0, 0) };
            assert_eq!(CLICKED.take().unwrap().data, [9, 0]);
            close_all(&again, 0);
            close_all(&deep, 0);
            assert_eq!(held(), [0; 0], "closed without a click");
            let now = HANDLERS.with_borrow(Vec::len);
            assert!(round == 0 || now == pool, "the pool grows: {pool} to {now}");
            pool = now;
        }
    }

    thread_local!(static OPEN: Cell<Option<Row>> = const { Cell::new(None) });

    #[test]
    fn a_click_may_close_the_menu_and_open_another() {
        // Discord gives up the row while its handler still runs, and the next
        // menu then gets that handler.
        let _one = start(&[(Menu::Server, |_| {
            vec![Item::new("x", None, Action::run(
                |c| {
                    unsafe { close(&OPEN.take().unwrap()) };
                    let next = open_server(2);
                    assert_eq!(held(), [1]);
                    close_all(&next, 1);
                    on_click(c);
                },
                [3, 4],
            ))]
        })]);
        let menu = open_server(1);
        let row = &rows(&menu)[1];
        OPEN.set(Some(Row(row.0)));
        unsafe { click(row, 0, 0) };
        assert_eq!(CLICKED.take().unwrap().data, [3, 4]);
        assert_eq!(held(), [0; 0]);
    }

    #[test]
    fn a_row_that_discord_changed_is_never_handed_over() {
        let _one = start(&[(Menu::Server, simple)]);
        SPOILS.set(true);
        assert_eq!(open_server(1).len, 1);
        SPOILS.set(false);
        assert_eq!(open_server(1).len, 1, "nor any other");
        assert_eq!(held().len(), 1);
        REFUSED.store(false, Ordering::Relaxed);
    }

    /// Where two entries at `place` end up in a menu with these rows.
    fn placed(place: Place, ids_before: &[&str]) -> Vec<String> {
        thread_local!(static PLACE: Cell<Place> = const { Cell::new(Place::End) });
        PLACE.set(place);
        let _one = start(&[(Menu::Server, |_| {
            let item = |label: &str| Item::new(label, None, Action::Nothing).place(PLACE.get());
            vec![item("A"), item("B")]
        })]);
        let mut menu = list(ids_before);
        unsafe { extend(Menu::Server, &Target::default(), &mut menu) };
        let found = ids(&menu);
        rows(&menu).iter().filter(|r| unsafe { r.id() }.is_some_and(|id| id.starts_with(b"ruscord"))).for_each(|r| unsafe { close(r) });
        assert_eq!(held(), [0; 0], "each row is there once");
        found
    }

    const LONG: &str = "devmode-copy-id-123456789012345678";

    #[test]
    fn entries_can_get_a_group_above_copy_id() {
        let at = |ids: &[&str]| placed(Place::AboveCopyId, ids);
        const A: &str = "ruscord-0-0";
        const B: &str = "ruscord-0-1";
        assert_eq!(at(&["mute", "|", LONG]), ["mute", "|", A, B, "|", LONG]);
        assert_eq!(at(&["mute", "|", "copy-server-info", LONG]), ["mute", "|", A, B, "|", "copy-server-info", LONG]);
        assert_eq!(at(&["mute", "|", "leave", LONG, "|", "x"]), ["mute", "|", A, B, "|", "leave", LONG, "|", "x"]);
        assert_eq!(at(&["mute", "|", "leave"]), ["mute", "|", "leave", "|", A, B], "without developer mode");
        assert_eq!(at(&[LONG]), [A, B, "|", LONG]);
        assert_eq!(at(&[]), [A, B]);
    }

    #[test]
    fn entries_can_follow_copy_link() {
        let at = |ids: &[&str]| placed(Place::AfterLink, ids);
        const A: &str = "ruscord-0-0";
        const B: &str = "ruscord-0-1";
        assert_eq!(at(&["save-image", "|", "copy-native-link", "open-native-link", "|", LONG]), ["save-image", "|", "copy-native-link", "open-native-link", A, B, "|", LONG]);
        assert_eq!(at(&["copy-native-link"]), ["copy-native-link", A, B]);
        assert_eq!(at(&["reply", "|", "delete"]), ["reply", "|", "delete", A, B], "no link");
    }

    #[test]
    fn a_submenu_can_have_a_line() {
        let _one = start(&[(Menu::Server, |_| {
            let inner = vec![Item::new("A", None, Action::Nothing), Item::line(), Item::new("B", None, Action::Nothing)];
            vec![Item::new("More", None, Action::Submenu(inner))]
        })]);
        let menu = open_server(1);
        let inner = unsafe { open(&rows(&menu)[1]) };
        assert_eq!(ids(&inner), ["ruscord-0-0-0", "|", "ruscord-0-0-2"]);
    }

    #[test]
    fn a_long_id_is_fine() {
        let _one = start(&[]);
        let row = unsafe { DISCORD.get().unwrap().row(&Item::new("x", None, Action::Nothing), "ruscord-0-12-345-6789-0123") };
        assert_eq!(row.unwrap().0[CLICK_BODY + ID], HEAP);
    }

    #[test]
    fn a_submenu_can_have_a_line_and_colours() {
        let _one = start(&[(Menu::Server, |_| {
            let add = Item::new("Add", None, Action::run(on_click, [1, 0])).tone(Tone::Brand);
            let remove = Item::new("Remove", Some(4), Action::Nothing).tone(Tone::Red);
            vec![Item::new("More", None, Action::Submenu(vec![add, Item::line(), remove])).tone(Tone::Red)]
        })]);
        let inner = unsafe { open(&rows(&open_server(1))[1]) };
        let [add, line, remove] = rows(&inner) else { panic!("three rows") };
        assert_eq!((label(add), add.0[TONE_AT]), ("Add".into(), 1));
        assert_eq!(line.word(0), 4);
        assert_eq!((label(remove), remove.0[TONE_AT], icon(remove)), ("Remove".into(), 2, 4));
    }

    #[test]
    fn entries_go_to_their_places() {
        let _one = start(&[]);
        let line = || named(KIND_LINE, b"");
        let row = |id: &str| named(KIND_CLICK, id.as_bytes());
        let red = |id: &str| {
            let mut row = row(id);
            row.0[TONE_AT] = 2;
            row
        };
        let put = |place, mut into: Vec<Row>| {
            into.shrink_to_fit();
            let mut list = List { cap: into.capacity(), ptr: into.as_mut_ptr(), len: into.len() };
            std::mem::forget(into);
            let item = |text| Item::new(text, None, Action::Nothing).place(place);
            unsafe {
                let d = DISCORD.get().unwrap();
                d.insert(&mut list, d.rows(&[item("x"), item("y")], "own"));
            }
            rows(&list).iter().map(|r| if r.word(0) == 4 { "|".into() } else { String::from_utf8(unsafe { r.id() }.unwrap().to_vec()).unwrap() }).collect::<Vec<String>>()
        };
        assert_eq!(put(Place::End, vec![row("a"), row("b")]), ["a", "b", "own-0", "own-1"]);
        assert_eq!(put(Place::Above("b"), vec![row("a"), row("b"), row("c")]), ["a", "own-0", "own-1", "b", "c"]);
        assert_eq!(put(Place::Above("z"), vec![row("a")]), ["a", "own-0", "own-1"]);
        assert_eq!(put(Place::Below(&["z", "b"]), vec![row("a"), row("b"), row("c")]), ["a", "b", "own-0", "own-1", "c"]);
        assert_eq!(put(Place::Below(&["z"]), vec![row("a")]), ["a", "own-0", "own-1"]);
        assert_eq!(put(Place::EndOfGroup("a"), vec![row("z"), line(), row("a"), row("b"), line(), row("c")]), ["z", "|", "a", "b", "own-0", "own-1", "|", "c"]);
        assert_eq!(put(Place::EndOfGroup("b"), vec![row("a"), row("b")]), ["a", "b", "own-0", "own-1"]);
        assert_eq!(put(Place::EndOfGroup("b"), vec![row("a"), line(), row("c")]), ["a", "|", "c", "own-0", "own-1"]);
        assert_eq!(put(Place::TopOfRed, vec![row("a"), line(), row("b"), red("c"), line(), row("d")]), ["a", "|", "own-0", "own-1", "b", "c", "|", "d"]);
        assert_eq!(put(Place::TopOfRed, vec![red("a")]), ["own-0", "own-1", "a"]);
        assert_eq!(put(Place::TopOfRed, vec![row("a")]), ["a", "own-0", "own-1"]);
    }

    // A workspace, for a menu of one's own.

    const TYPE: [u64; 2] = [0x11, 0x22];
    const APP: *mut c_void = 0x88 as *mut c_void;
    thread_local! {
        static STEPS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        static SHOWN: Cell<Option<Row>> = const { Cell::new(None) };
    }
    fn step(what: String) {
        STEPS.with_borrow_mut(|s| s.push(what));
    }

    unsafe extern "C-unwind" fn upgrade(out: *mut Strong, weak: *const Weak) -> *mut Strong {
        step("upgrade".into());
        out.cast::<u32>().write(0);
        if (*weak).entity[0] != 0 {
            out.write(Strong(*weak));
        }
        out
    }
    unsafe extern "C-unwind" fn type_of_workspace(out: *mut [u64; 2], _: *const c_void) -> *mut [u64; 2] {
        out.write(TYPE);
        out
    }
    unsafe extern "C-unwind" fn update(app: *mut c_void, _: *const Strong, name: *const u8, len: usize, data: *mut Opening, vtable: *const UpdateVtable) {
        assert_eq!((app, std::slice::from_raw_parts(name, len)), (APP, WORKSPACE.as_bytes()));
        step("update".into());
        static ANY: AnyVtable = AnyVtable { unused: [0; 3], type_id: type_of_workspace };
        let call: OnUpdate = std::mem::transmute(*((vtable as usize + 0x20) as *const usize));
        call(data, 0x99 as *mut c_void, &ANY, app);
    }
    unsafe extern "C-unwind" fn drop_strong(_: *mut Strong) {
        step("drop".into());
    }
    unsafe extern "C-unwind" fn show(
        workspace: *mut c_void, _: *mut SmolStr, x: f32, y: f32, rows: *mut (*const Handler, *const Vtable), _: *mut SmolStr, cx: *const ViewContext,
    ) {
        assert_eq!((workspace as usize, (*cx).app, (*cx).view.type_id), (0x99, APP, TYPE));
        step(format!("open {x} {y}"));
        let mut row = Row([0; ROW]);
        row.put(ROWS, (*rows).0 as u64);
        row.put(ROWS + 8, (*rows).1 as u64);
        row.put(0, KIND_SUBMENU);
        row.put(SUBMENU_HANDLER, KIND_CLICK);
        SHOWN.set(Some(row));
    }

    #[test]
    fn a_menu_of_ones_own_opens_in_the_workspace() {
        let _one = start(&[]);
        let opener = Opener { upgrade, update, drop: drop_strong, open: show };
        let weak = Weak { entity: [3, 4], counts: std::ptr::null(), type_id: TYPE };
        let items = || vec![Item::new("Edit", None, Action::run(on_click, [9, 0]))];
        unsafe { opener.open(APP, &weak, [1.5, 2.5], "A menu", items()) };
        assert_eq!(STEPS.take(), ["upgrade", "update", "open 1.5 2.5", "drop"]);
        let menu = unsafe { open(&SHOWN.take().unwrap()) };
        assert_eq!(ids(&menu), ["ruscord-own-0"]);
        unsafe { click(&rows(&menu)[0], 0, 0) };
        assert_eq!(CLICKED.take().unwrap().data, [9, 0]);

        unsafe { opener.open(APP, &Weak { type_id: [0; 2], ..weak }, [0.0; 2], "A menu", items()) };
        assert_eq!(STEPS.take(), ["upgrade", "update", "drop"], "something else than a workspace");
        unsafe { opener.open(APP, &Weak { entity: [0; 2], ..weak }, [0.0; 2], "A menu", items()) };
        assert_eq!(STEPS.take(), ["upgrade"], "the workspace is gone");
        unsafe { opener.open(APP, &weak, [0.0; 2], "A menu", vec![]) };
        assert!(STEPS.take().is_empty() && SHOWN.take().is_none());
        assert_eq!((size_of::<Weak>(), offset_of!(ViewContext, view), size_of::<ViewContext>()), (0x20, 8, 0x28));
        assert_eq!((offset_of!(AnyVtable, type_id), offset_of!(UpdateVtable, calls)), (0x18, 0x18));
    }

    #[test]
    fn labels_are_kept_once() {
        let a = kept(&String::from("Stardust"));
        assert_eq!(a.as_ptr(), kept(&String::from("Stardust")).as_ptr());
        assert_ne!(a.as_ptr(), kept("Crusaders").as_ptr());
    }

    thread_local!(static USER_ROWS: Cell<&'static [&'static str]> = const { Cell::new(&[]) });

    extern "C-unwind" fn user_menu(out: *mut List, _user: u64, _in_server: u64, _server: u64, opts: *const u8, _view: *const c_void, _vtable: *const Step) -> *mut List {
        unsafe {
            (opts as *mut u8).write_bytes(0xEE, 0xB8); // moved out
            out.write(list(USER_ROWS.get()));
        }
        out
    }

    fn open_user(in_server: u64, channel: Option<u64>, rows: &'static [&'static str]) -> Target {
        open_user_at("", in_server, channel, rows)
    }

    fn open_user_at(place: &'static str, in_server: u64, channel: Option<u64>, rows: &'static [&'static str]) -> Target {
        USER_HOOK.store(user_menu as *const () as usize, Ordering::Release);
        USER_ROWS.set(rows);
        TARGET.take();
        let mut opts = [0u64; 0xB8 / 8];
        (opts[0], opts[1]) = (channel.is_some() as u64, channel.unwrap_or(0));
        if !place.is_empty() {
            (opts[OPT_PLACE / 8], opts[OPT_PLACE / 8 + 1]) = (place.as_ptr() as u64, place.len() as u64);
        }
        let vtable: [Step; 5] = [client, client, client, client, session];
        let view = 0x5000usize;
        let mut out = MaybeUninit::uninit();
        unsafe { user(out.as_mut_ptr(), 11, in_server, 22, opts.as_ptr() as *const u8, &view as *const usize as *const c_void, vtable.as_ptr()) };
        TARGET.take()
    }

    #[test]
    fn user_menu_knows_the_dm_only_when_it_is_one() {
        let _one = start(&[(Menu::User, simple)]);
        let client = Some(0x5020 as *const c_void);
        let base = Target { user_id: Some(11), client, ..Target::default() };
        assert_eq!(open_user(0, Some(33), &["user-profile", "close-dm"]), Target { channel_id: Some(33), ..base.clone() });
        assert_eq!(open_user(0, Some(33), &["user-profile"]), base);
        assert_eq!(open_user(0, None, &["close-dm"]), base);
        assert_eq!(open_user(1, Some(33), &["close-dm"]), Target { server_id: Some(22), ..base });
        assert_eq!(open_user(0, Some(33), &[]), Target::default(), "no menu");
        assert_eq!(open_user_at("member list", 0, None, &["user-profile"]).place, Some("member list".into()));
        assert_eq!(open_user_at("ä", 0, None, &["user-profile"]).place, None);
    }

    #[allow(clippy::too_many_arguments)]
    extern "C-unwind" fn profile_menu(
        out: *mut List, user: u64, a: usize, b: usize, c: usize, d: usize, e: usize, f: usize, view: *const c_void, vtable: *const Step,
    ) -> *mut List {
        assert_eq!((user, [a, b, c, d, e, f]), (11, [1, 2, 3, 4, 5, 6]));
        assert!(!view.is_null() && !vtable.is_null());
        unsafe { out.write(list(USER_ROWS.get())) };
        out
    }

    #[test]
    fn a_profiles_menu_knows_the_person() {
        let _one = start(&[(Menu::Profile, simple)]);
        PROFILE_HOOK.store(profile_menu as *const () as usize, Ordering::Release);
        let vtable: [Step; 5] = [client, client, client, client, session];
        let view = 0x5000usize;
        let open = |rows| unsafe {
            USER_ROWS.set(rows);
            TARGET.take();
            let mut out = MaybeUninit::uninit();
            profile(out.as_mut_ptr(), 11, 1, 2, 3, 4, 5, 6, (&view as *const usize).cast(), vtable.as_ptr());
            (TARGET.take(), ids(&out.assume_init()).len())
        };
        let (target, rows) = open(&["copy-user-id"]);
        assert_eq!(target, Target { user_id: Some(11), place: Some("profile".into()), client: Some(0x5020 as *const c_void), ..Target::default() });
        assert!(rows > 1);
        assert_eq!(open(&[]), (Target::default(), 0), "no menu");
    }

    extern "C-unwind" fn group_menu(out: *mut List, _channel: u64, _view: *const c_void) -> *mut List {
        unsafe { out.write(list(&["leave"])) };
        out
    }

    #[test]
    fn group_menu_knows_its_channel() {
        let _one = start(&[(Menu::Group, simple)]);
        GROUP_HOOK.store(group_menu as *const () as usize, Ordering::Release);
        let view = 0x5000usize;
        let mut out = MaybeUninit::uninit();
        unsafe { group(out.as_mut_ptr(), 77, &view as *const usize as *const c_void) };
        assert_eq!(ids(unsafe { out.assume_init_ref() }).len(), 3);
        assert_eq!(TARGET.take(), Target { channel_id: Some(77), client: Some(0x5020 as *const c_void), ..Target::default() });
    }

    thread_local!(static IMAGE_ROWS: Cell<[&'static [&'static str]; 2]> = const { Cell::new([&[], &[]]) });

    extern "C-unwind" fn image_menu(out: *mut [List; 2], _parts: usize, _viewer: usize, _url: *const Address) -> *mut [List; 2] {
        unsafe { out.write(IMAGE_ROWS.get().map(list)) };
        out
    }

    #[test]
    fn image_menu_gets_entries_in_its_last_part() {
        let _one = start(&[(Menu::Image, simple)]);
        IMAGE_HOOK.store(image_menu as *const () as usize, Ordering::Release);
        let open = |parts, url: &str| {
            IMAGE_ROWS.set(parts);
            TARGET.take();
            let url = Address { cap: url.len(), ptr: url.as_ptr(), len: url.len() };
            let mut out = MaybeUninit::uninit();
            unsafe {
                image(out.as_mut_ptr(), 0, 0, &url);
                (out.assume_init().map(|l| l.len), TARGET.take().image_url)
            }
        };
        assert_eq!(open([&["copy-image"], &["copy-native-link"]], "https://x"), ([1, 3], Some("https://x".into())));
        assert_eq!(open([&["copy-image"], &[]], "https://x"), ([3, 0], Some("https://x".into())));
        assert_eq!(open([&[], &[]], "https://x"), ([0, 0], None));
        assert_eq!(open([&["copy-image"], &[]], ""), ([3, 0], None), "no address");
    }

    extern "C-unwind" fn message_menu(out: *mut List, actions: *mut Actions) -> *mut List {
        unsafe {
            (*actions).next = (*actions).end;
            out.write(list(&["a"]));
        }
        out
    }

    /// Opens a part of a message's menu with these actions. `wrong` puts
    /// another id into the message.
    fn open_message(kinds: &[u8], wrong: bool) -> (usize, Target) {
        TARGET.take();
        (message_part(kinds, wrong).len, TARGET.take())
    }

    fn open_part() -> List {
        message_part(&[2, 3], false)
    }

    fn message_part(kinds: &[u8], wrong: bool) -> List {
        MESSAGE_HOOK.store(message_menu as *const () as usize, Ordering::Release);
        let author = [0u64, 0, 0, 0, 0, 0, 0, 555];
        let text = b"0123456789abcdefhi there";
        let mut record = [0u64; 0x2B0 / 8];
        record[AUTHOR / 8] = author.as_ptr() as u64;
        (record[CONTENT / 8], record[CONTENT / 8 + 1]) = (text.as_ptr() as u64, 8);
        (record[MESSAGE_ID / 8], record[CHANNEL_ID / 8]) = (if wrong { 1 } else { 101 }, 202);
        let (message_id, channel_id, record) = (101u64, 202u64, record.as_ptr() as *const u8);
        let about = About {
            pane: 0x700 as *const c_void,
            client: 0x800 as *const c_void,
            channel_id: &channel_id,
            unused: [0; 5],
            message_id: &message_id,
            session: std::ptr::null(),
            message: &record,
        };
        let kinds: Vec<[u8; 16]> = kinds.iter().map(|&k| [k; 16]).collect();
        let kinds = kinds.as_ptr_range();
        let mut actions = Actions { buf: 0, next: kinds.start, cap: 0, end: kinds.end, about: &about };
        let mut out = MaybeUninit::uninit();
        unsafe {
            message(out.as_mut_ptr(), &mut actions);
            out.assume_init()
        }
    }

    #[test]
    fn message_menu_gets_entries_once_and_only_for_a_known_message() {
        let _one = start(&[(Menu::Message, simple)]);
        let known = Target {
            user_id: Some(555),
            channel_id: Some(202),
            message_id: Some(101),
            text: Some("hi there".into()),
            client: Some(0x800 as *const c_void),
            pane: Some(0x700 as *const c_void),
            ..Target::default()
        };
        assert_eq!(open_message(&[2, 3, 4], false), (3, known));
        for (what, kinds, wrong) in [("reactions", &[0, 1][..], false), ("copy", &[6, 7, 8], false), ("nothing", &[], false), ("another layout", &[3], true)] {
            assert_eq!(open_message(kinds, wrong), (1, Target::default()), "{what}");
        }
    }

    /// The parts of the next whole menu: with a reply part or not.
    static CAN_REPLY: AtomicBool = AtomicBool::new(true);

    unsafe extern "C-unwind" fn make_whole_message(out: *mut List, clicked: usize, pane: usize, cx: usize, a: u64, b: u64, app: usize) -> *mut List {
        assert_eq!((clicked != 0, pane, cx, a, b, app), (true, 2, 3, 4, 5, 6));
        let mut all = list(&["copy-text", "|"]);
        if CAN_REPLY.load(Ordering::Relaxed) {
            let part = open_part();
            rows(&part).iter().for_each(|r| DISCORD.get().unwrap().push(&mut all, Row(r.0)));
        }
        for row in rows(&list(&["|", "save-image", "copy-native-link", "|", "x"])) {
            DISCORD.get().unwrap().push(&mut all, Row(row.0));
        }
        out.write(all);
        out
    }

    unsafe extern "C-unwind" fn picture_address(out: *mut [u64; 6], picture: *const c_void) -> *mut [u64; 6] {
        let address = *(picture as *const &str);
        *out = [address.as_ptr() as u64, address.len() as u64, 0, 0, 0, 0];
        if address.is_empty() {
            (*out)[0] = 0;
        }
        out
    }

    fn open_whole_message(picture: Option<&str>) -> Vec<String> {
        PICTURE_ADDRESS.get_or_init(|| picture_address);
        WHOLE_MESSAGE_HOOK.store(make_whole_message as WholeMessage as usize, Ordering::Release);
        TARGET.take();
        let mut clicked = [0u64; 0x18];
        clicked[PICTURE / 8] = picture.as_ref().map_or(0, |p| p as *const &str as u64);
        let mut out = MaybeUninit::uninit();
        unsafe {
            whole_message(out.as_mut_ptr(), clicked.as_ptr() as usize, 2, 3, 4, 5, 6);
            assert!(OPENED.take().is_none());
            ids(out.assume_init_ref())
        }
    }

    #[test]
    fn entries_for_a_picture_in_a_message_follow_its_link() {
        let _one = start(&[(Menu::Message, |t| {
            TARGET.set(t.clone());
            let last = t.message_id.map(|_| Item::new("Last", None, Action::Nothing));
            let link = t.image_url.as_ref().map(|_| Item::new("Search", None, Action::Nothing).place(Place::AfterLink));
            last.into_iter().chain(link).collect()
        })]);
        CAN_REPLY.store(true, Ordering::Relaxed);
        let url = Some("https://x/a.png");
        assert_eq!(open_whole_message(url), ["copy-text", "|", "a", "ruscord-0-0", "|", "save-image", "copy-native-link", "ruscord-0-1", "|", "x"]);
        let target = TARGET.take();
        assert_eq!((target.message_id, target.image_url.as_deref()), (Some(101), url));
        for none in [None, Some("")] {
            assert_eq!(open_whole_message(none), ["copy-text", "|", "a", "ruscord-0-0", "|", "save-image", "copy-native-link", "|", "x"]);
        }
        // A channel where nobody can reply has no such part.
        CAN_REPLY.store(false, Ordering::Relaxed);
        assert_eq!(open_whole_message(url), ["copy-text", "|", "|", "save-image", "copy-native-link", "ruscord-0-0", "|", "x"]);
        assert_eq!(TARGET.take(), Target { image_url: url.map(Into::into), ..Target::default() });
        assert_eq!(open_whole_message(None).len(), 7);
        assert_eq!(TARGET.take(), Target::default(), "nothing to ask for");
    }

    // The text box: two rows made from a pane and a counted box, two lists.

    // Known by their addresses. A release build would merge them if they were the
    // same, and copy them if they could be inlined.
    #[inline(never)]
    unsafe extern "C-unwind" fn cut(_state: *mut c_void, _cx: *mut c_void) {
        std::hint::black_box("cut");
    }
    #[inline(never)]
    unsafe extern "C-unwind" fn paste_plain(_state: *mut c_void, _cx: *mut c_void) {
        std::hint::black_box("paste");
    }
    #[inline(never)]
    unsafe extern "C-unwind" fn shout(_state: *mut c_void, _cx: *mut c_void) {
        std::hint::black_box("shout");
    }

    unsafe extern "C-unwind" fn clone_entity(out: *mut Entity, from: *const Entity) -> *mut Entity {
        let mut entity = from.read();
        entity[3] += 1;
        out.write(entity);
        out
    }

    unsafe extern "C-unwind" fn make_text_row(out: *mut Row, pane: usize, label: *mut SmolStr, data: *mut TextData) -> *mut Row {
        let mut row = named(KIND_CLICK, b"");
        row.0[CLICK_BODY + 0x90..CLICK_BODY + 0xA8].copy_from_slice(std::slice::from_raw_parts(label as *const u8, 24));
        row.put(HANDLER, (*data).action as u64);
        row.put(HANDLER + 8, (*data).entity.assume_init()[3]);
        row.put(FORM, pane as u64);
        out.write(row);
        out
    }

    thread_local!(static LISTS: RefCell<Vec<Vec<String>>> = const { RefCell::new(Vec::new()) });
    static SELECTED: Mutex<bool> = Mutex::new(true);

    unsafe extern "C-unwind" fn finish_list(list: *mut List) -> usize {
        LISTS.with_borrow_mut(|l| l.push(ids(&*list)));
        if (*list).len > 2 {
            let ours = &rows(&*list)[2..];
            assert_eq!((ours[0].word(HANDLER), ours[0].word(HANDLER + 8), ours[0].word(FORM)), (shout as *const () as u64, 2, 0x900));
            assert_eq!(label(&ours[0]), "SHOUT");
            click(&ours[1], 3, 4);
        }
        0
    }

    extern "C-unwind" fn text_menu(out: usize, _pane: usize, _cx: usize) -> usize {
        unsafe {
            let action = if *lock(&SELECTED) { cut } else { paste_plain } as *const () as usize;
            let mut data = TextData { entity: MaybeUninit::new([0, 0, 0, 1]), action };
            let mut row = MaybeUninit::uninit();
            text_row(row.as_mut_ptr(), 0x900, &mut SmolStr::new("Cut"), &mut data);
            publish(&mut list(&["submit-button"]));
            publish(&mut list(&["cut", "paste"]));
        }
        out
    }

    #[test]
    fn text_box_gets_entries_next_to_cut() {
        let _one = start(&[(Menu::TextBox, |_| vec![Item::new("SHOUT", None, Action::Text(shout)), Item::new("Other", None, Action::run(on_click, [6, 0]))])]);
        TEXT_BOX_HOOK.store(text_menu as *const () as usize, Ordering::Release);
        TEXT_ROW_HOOK.store(make_text_row as *const () as usize, Ordering::Release);
        PUBLISH_HOOK.store(finish_list as *const () as usize, Ordering::Release);
        *lock(&SELECTED) = true;
        assert_eq!(unsafe { text_box(5, 6, 7) }, 5);
        assert_eq!(LISTS.take(), [vec!["submit-button"], vec!["cut", "paste", "ruscord-0-0", "ruscord-0-1"]]);
        assert_eq!(CLICKED.take().unwrap().data, [6, 0]);
        // Nothing selected, and outside of the text box.
        *lock(&SELECTED) = false;
        unsafe { text_box(5, 6, 7) };
        unsafe { publish(&mut list(&["cut", "paste"])) };
        assert_eq!(LISTS.take(), [vec!["submit-button"], vec!["cut", "paste"], vec!["cut", "paste"]]);
        assert!(WAITING.take().is_none());
    }

    #[test]
    fn add_hooks_a_menu_once_and_needs_what_makes_rows() {
        let _one = start(&[]);
        let (mut report, base) = crate::host::testing::image(&[("media.menu_server", &[])]);
        let host = Host { report: &report, base };
        assert_eq!(add(&host, Menu::Server, simple), Ok(()));
        assert_eq!(add(&host, Menu::Server, simple), Ok(()), "a second hook would find changed code");
        assert!(add(&host, Menu::Image, simple).unwrap_err().contains("media.menu_image"));
        assert_eq!(lock(&BUILDERS).len(), 2, "only for menus that work");
        report.functions.clear();
        assert!(Discord::find(&Host { report: &report, base }).is_err());
    }

    #[test]
    fn needs_name_roles_of_the_scanner() {
        for role in [MESSAGE, USER, GROUP, SERVER, IMAGE, TEXT_BOX, OPENER, &[TONE, "media.menu_whole_message", "media.menu_message_picture"]].concat() {
            assert!(ruscord_scan::locate::ROLES.contains(&role), "{role}");
        }
    }
}
