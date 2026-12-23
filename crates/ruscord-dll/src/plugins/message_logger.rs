//! MessageLogger: messages that somebody deletes stay in the chat, in red, and
//! edited ones show their earlier texts above.
//!
//! Discord's handler of the event is simply not called for messages that are
//! loaded. What it would do for the unread marks is done here, or they would
//! stay. For the person's own deletions Discord also removes the message when
//! its server has answered, so that is caught too; the request itself is never
//! touched. Edits run as always; only the text before them is copied. All of it is
//! kept in memory only.

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe, Location};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

use super::options::Opt;
use super::{Origin, Plugin};
use crate::host::Host;
use crate::settings::draw::{El, SmolStr};
use crate::shared::hover_bar;
use crate::shared::menus::{self, Action, Click, Item, Menu, Target, Tone};
use crate::shared::modal::{self, After, Color, Content as Shows, Draw, Event, Place, Size, Style, Window};
use crate::shared::own_icons;
use crate::shared::theme::color_offset;
use crate::{log, mem};

pub const MESSAGE_LOGGER: Plugin = Plugin {
    id: "message-logger",
    name: "MessageLogger",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/messageLogger", &["rushii", "V (Vendicated)", "AutumnVN", "Nickyux", "Kyuuhachi", "sadan", "f3tch"]),
    description: "Deleted messages stay in the chat in red, yours too, and edited ones show their earlier texts above. Right-click one to see all its versions, or point at it to clear it. This works only for messages that were already loaded, bots are left out unless you change that, and nothing is saved.",
    needs: &[
        "history.message_delete",
        "history.message_update",
        "history.own_delete",
        "history.find_message",
        "history.forget_unread",
        "history.row",
        "history.body",
        "history.bg",
        "history.new_text",
        "list.grow",
        "kit.new",
        "kit.flex",
        "kit.flex_col",
        "kit.px",
        "kit.gap",
        "kit.text_style",
        "kit.text_color",
        "kit.text",
        "kit.child",
        "kit.min_w_0",
        // As in menus::MESSAGE, USER and GROUP.
        "media.menu_message",
        "media.menu_user",
        "media.menu_group",
        "media.menu_body",
        "media.menu_id",
        "media.menu_icon",
        "media.menu_grow",
        // As in hover_bar::NEEDS.
        "messages.bar_button",
        "messages.bar_add",
        "messages.bar_react",
        "messages.bar_press",
        "messages.lookup",
        // The whole bar.
        "messages.bar",
        // The client of a window.
        "messages.window_state",
        "messages.store",
        // The rest of modal::NEEDS.
        "modal.host",
        "modal.drop_host",
        "modal.new",
        "modal.open",
        "modal.close",
        "modal.entity",
        "modal.alloc",
        "modal.picture",
        "modal.add_picture",
        "modal.items_center",
        "modal.justify_center",
        "modal.width",
        "modal.height",
        "modal.full_width",
        "modal.map_clicks",
        "kit.padding",
        "kit.rounded",
        "kit.id",
        "kit.flex_none",
        "kit.cursor_pointer",
        "look.press",
        "app.notify",
    ],
    notice: None,
    options: &[&STYLE, &LOG_DELETES, &LOG_EDITS, &IGNORE_BOTS],
    start,
    status: Some(status),
};

static STYLE: Opt = Opt::choice("delete-style", "Delete Style", "How deleted messages look.", &[("text", "Red text"), ("overlay", "Red overlay")], 0);
static LOG_DELETES: Opt = Opt::switch("log-deletes", "Log Deletes", "Keeps deleted messages in the chat.", true);
static LOG_EDITS: Opt = Opt::switch("log-edits", "Log Edits", "Keeps the earlier texts of edited messages.", true);
static IGNORE_BOTS: Opt = Opt::switch("ignore-bots", "Ignore Bots", "Leaves out messages by bots, deleted or edited.", true);

/// How many deleted messages stay marked.
const MAX_DELETED: usize = 2000;
/// For the text of a deleted message if the theme's own red cannot be one,
/// `0xRRGGBBAA`.
const RED: u32 = 0xF047_47FF;
/// For what stands out in it: the name, if no role gives it a colour, and links.
const DARK_RED: u32 = 0xBD29_34FF;
/// Behind one if the person wants it so. See-through.
const RED_BEHIND: u32 = 0xED42_451F;
/// How many edited messages are remembered, how many earlier texts of each,
/// and how many characters of one.
const MAX_EDITED: usize = 500;
const MAX_TEXTS: usize = 20;
const MAX_SHOWN: usize = 4000;
/// Grey, readable on light and dark.
const GREY: u32 = 0x8084_8EFF;
/// Discord's "body-md/normal", as a message's text, and "body-xs/normal".
const NORMAL: u16 = 0x12;
const SMALL: u16 = 0x0C;
/// Changes that other plugins announced and that did not come yet.
const MAX_OURS: usize = 100;

/// What a handler returns: the first word is `DONE`, or it is an error.
#[repr(C)]
struct Outcome([u64; 12]);
const DONE: u64 = -2i64 as u64;

/// An event as a handler gets it. Only lent.
#[repr(C)]
struct RawEvent {
    name: *const u8,
    name_len: usize,
    json: *const u8,
    json_len: usize,
}

/// One thing a handler changed: a number for its kind, and what that needs.
#[repr(C)]
#[derive(Clone)]
struct Change([u64; 21]);

/// Discord's `Vec` of them.
#[repr(C)]
struct Changes {
    cap: usize,
    ptr: *mut Change,
    len: usize,
}

/// State, what to redraw and how much, channel, message, a source line.
type OwnDelete = unsafe extern "C-unwind" fn(usize, usize, usize, *const u64, *const u64, usize) -> usize;
type Delete = unsafe extern "C-unwind" fn(*mut Outcome, usize, *const RawEvent, *mut Changes) -> *mut Outcome;
/// State, channel, message. 0 if the message is not loaded.
type Find = unsafe extern "C-unwind" fn(usize, u64, u64) -> usize;
/// State, channel, the messages and how many.
type Forget = unsafe extern "C-unwind" fn(usize, u64, *const u64, usize);
/// Makes room for one more.
type Grow = unsafe extern "C-unwind" fn(*mut Changes);
type Row = unsafe extern "C-unwind" fn(usize, usize, usize, usize, usize, usize, usize, usize) -> El;
type Bg = unsafe extern "C-unwind" fn(El, u32) -> El;
/// The parsed text, the message, the style, the look, two elements that go with
/// it, a height, and which kind of text it is.
type Body = unsafe extern "C-unwind" fn(usize, u64, usize, *const Look, usize, usize, usize, usize) -> El;
/// How a text looks where nothing in it says otherwise.
#[repr(C)]
#[derive(Clone, Copy)]
struct Look {
    /// Hue, saturation, lightness and how solid it is, each up to 1.
    color: [f32; 4],
    _sizes: [u32; 4],
}
type WindowState = unsafe extern "C-unwind" fn(*mut c_void, *mut c_void) -> *const c_void;
type Store = unsafe extern "C-unwind" fn(*const c_void) -> *const c_void;

/// Discord's page parts, to write above a message's text.
struct Parts {
    new: unsafe extern "C-unwind" fn() -> El,
    flex: Plain,
    flex_col: Plain,
    px: unsafe extern "C-unwind" fn(u8) -> f32,
    gap: unsafe extern "C-unwind" fn(El, f32) -> El,
    text_style: unsafe extern "C-unwind" fn(El, u16) -> El,
    text_color: unsafe extern "C-unwind" fn(El, u32) -> El,
    /// Moves the string out of the pointer.
    text: unsafe extern "C-unwind" fn(El, *mut SmolStr) -> El,
    child: unsafe extern "C-unwind" fn(El, El) -> El,
    min_w_0: Plain,
    /// Copies a text into a new one of Discord's.
    new_text: unsafe extern "C-unwind" fn(*mut SmolStr, *const u8, usize) -> *mut SmolStr,
}
type Plain = unsafe extern "C-unwind" fn(El) -> El;

static PARTS_NOW: OnceLock<Parts> = OnceLock::new();
static DELETE: AtomicUsize = AtomicUsize::new(0);
static OWN: AtomicUsize = AtomicUsize::new(0);
static UPDATE: AtomicUsize = AtomicUsize::new(0);
/// Where a message has its text's pointer; the length follows.
static TEXT: AtomicU32 = AtomicU32::new(0);
static ROW: AtomicUsize = AtomicUsize::new(0);
static FIND: AtomicUsize = AtomicUsize::new(0);
static FORGET: AtomicUsize = AtomicUsize::new(0);
static GROW: AtomicUsize = AtomicUsize::new(0);
static BG: AtomicUsize = AtomicUsize::new(0);
static BODY: AtomicUsize = AtomicUsize::new(0);
static BAR: AtomicUsize = AtomicUsize::new(0);
/// Where what Discord makes a bar from has the message's id, and what to show.
static BAR_AT: OnceLock<(usize, [usize; 9])> = OnceLock::new();
static COLORS_AT: OnceLock<ColorsAt> = OnceLock::new();
static BOT_AT: OnceLock<BotAt> = OnceLock::new();
static WINDOW_STATE: AtomicUsize = AtomicUsize::new(0);
static STORE: AtomicUsize = AtomicUsize::new(0);
/// The entries' icons, one more than their number; 0 without one.
static CLOCK: AtomicU32 = AtomicU32::new(0);
static EYE: AtomicU32 = AtomicU32::new(0);
static HISTORY: AtomicU32 = AtomicU32::new(0);
/// The kinds "message changed", "read state changed" and "badges changed".
static KINDS: [AtomicU32; 3] = [const { AtomicU32::new(0) }; 3];

/// No message has this id.
const NO_MESSAGE: u64 = 0;

/// For the log: numbers, never ids or texts.
static COUNTS: [AtomicUsize; 7] = [const { AtomicUsize::new(0) }; 7];
const EVENTS: usize = 0;
const KEPT: usize = 1;
const NOT_LOADED: usize = 2;
const OWN_SEEN: usize = 3;
const EDITS: usize = 4;
const RED_ROWS: usize = 5;
const RED_TEXTS: usize = 6;

/// So many different ways a deleted message was drawn are written down.
const MAX_DRAWN: u8 = 4;
/// So many lines about deletions a run writes at most.
const MAX_LINES: usize = 300;
static LINES: AtomicUsize = AtomicUsize::new(0);

/// Writes a step of a deletion to the log: numbers, never ids, names or texts.
/// Another thread does it, as Discord may be changing its state meanwhile.
fn tell(step: String) {
    if LINES.fetch_add(1, Ordering::Relaxed) >= MAX_LINES {
        return;
    }
    #[cfg(test)]
    tests::TOLD.with_borrow_mut(|t| t.push(step));
    #[cfg(not(test))]
    {
        static WRITER: OnceLock<std::sync::mpsc::Sender<String>> = OnceLock::new();
        let writer = WRITER.get_or_init(|| {
            let (writer, steps) = std::sync::mpsc::channel::<String>();
            // Without the thread the lines are lost, no more.
            let _ = std::thread::Builder::new().spawn(move || steps.iter().for_each(|s| log::append(&format!("message-logger: {s}"))));
            writer
        });
        let _ = writer.send(step);
    }
}

fn count_more(what: usize, more: usize) {
    COUNTS[what].fetch_add(more, Ordering::Relaxed);
}

fn status() -> String {
    let [events, kept, gone, own, edits, red, texts] = COUNTS.each_ref().map(|c| c.load(Ordering::Relaxed));
    format!("{events} delete events, {kept} messages kept, {gone} not loaded, {own} own deletions, {edits} edits remembered, {red} rows and {texts} texts drawn red")
}

/// In the message that a row gets.
const ID: usize = 0x1F8;

/// What is known about the newest messages, up to a number.
struct Newest<T> {
    of: HashMap<u64, T>,
    order: VecDeque<u64>,
}

struct Deleted {
    channel: u64,
    /// Whether it is red.
    lit: bool,
    /// How it was drawn last, and how often another way was written down.
    drawn: (Option<Drawn>, u8),
}

/// What happened while a deleted message was drawn, for the log.
#[derive(Clone, Copy, PartialEq, Default)]
struct Drawn {
    /// Whether the style's colours were changed.
    red: bool,
    /// How many texts of it were drawn in red.
    texts: usize,
    /// The bits of the colours the last one would have had, and has.
    colors: [[u32; 4]; 2],
}

impl std::fmt::Display for Drawn {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let how = if self.red { "style changed" } else { "red behind it" };
        write!(f, "deleted message drawn: {how}, {} texts red", self.texts)?;
        let [was, is] = self.colors.map(|c| c.map(|v| format!("{:.2}", f32::from_bits(v))).join(" "));
        if self.texts != 0 { write!(f, ", {was} is now {is}") } else { Ok(()) }
    }
}

/// The messages drawn lately, each at a place that follows from its id. Tells
/// whether one that Discord does not find was on the screen.
static LATELY: [AtomicU64; 1024] = [const { AtomicU64::new(0) }; 1024];

fn lately(id: u64) -> &'static AtomicU64 {
    // The upper bits are the time, the lowest tell apart what came at once.
    &LATELY[((id >> 22) ^ id) as usize % LATELY.len()]
}

struct Edited {
    channel: u64,
    /// The earlier texts, the oldest first.
    texts: Arc<Vec<Version>>,
    /// The text of now.
    now: Version,
}

#[derive(Debug, Clone, PartialEq)]
struct Version {
    text: String,
    /// When it was written, in seconds since 1970. For the first one known,
    /// when the message was sent.
    at: u64,
}

static EDITED: Mutex<Option<Newest<Edited>>> = Mutex::new(None);
/// Message and new text, see `ignore_edit`.
static OURS: Mutex<Vec<(u64, String)>> = Mutex::new(Vec::new());

static DELETED: Mutex<Option<Newest<Deleted>>> = Mutex::new(None);
/// Whether there are any, or edits: rows are drawn very often.
static ANY: AtomicBool = AtomicBool::new(false);

/// Where a row's second parameter has the pointer to the style that everything
/// in the row is drawn in, and where that has its colours.
struct ColorsAt {
    style: usize,
    /// Discord's red.
    danger: usize,
    /// What turns red, and what dark red. The first is the text of messages.
    red: [usize; 3],
    dark: [usize; 2],
}

impl ColorsAt {
    /// How much of a style is used here.
    fn end(&self) -> usize {
        self.red.iter().chain(&self.dark).copied().fold(self.danger, usize::max) + 4
    }
}

/// Where a loaded message has the pointer to its author, and that one's id and
/// whether it is a bot.
#[derive(Clone, Copy)]
struct BotAt {
    author: usize,
    id: usize,
    bot: usize,
}

/// More than there is of a style, and of anything else here.
const MAX_OFFSET: u32 = 0x2000;

/// The style's own text colour, and the red that is there now.
#[derive(Clone, Copy)]
struct Swapped {
    text: u32,
    red: u32,
}

thread_local! {
    /// While a row is drawn in red.
    static SWAPPED: Cell<Option<Swapped>> = const { Cell::new(None) };
    /// Counted while a deleted message is drawn.
    static NOW: Cell<Drawn> = const { Cell::new(Drawn { red: false, texts: 0, colors: [[0; 4]; 2] }) };
    /// The message whose row is drawn, until its text is.
    static TEXT_OF: Cell<u64> = const { Cell::new(NO_MESSAGE) };
}

/// The colours of a style as they were, until this is dropped.
struct Reds {
    style: usize,
    were: [(usize, u32); 5],
}

impl Reds {
    /// Turns the colours in the style of a row red: the name's, and the text's
    /// of what Discord itself says there. Discord makes a message's parts with
    /// the colours in them, so it can have them back right after that. The text
    /// a person wrote has its colour from before, see `body`. `None` if there is
    /// no style as known.
    unsafe fn put(env: usize) -> Option<Reds> {
        let at = COLORS_AT.get()?;
        let style = usize::from_ne_bytes(mem::read_live(env.checked_add(at.style)?, 8)?.try_into().ok()?);
        if style % 8 != 0 || !mem::writable_at(style, at.end()) {
            return None;
        }
        let color = |at: usize| (style + at) as *mut u32;
        let red = Some(color(at.danger).read()).filter(|c| c.to_be_bytes()[3] == 0xFF).unwrap_or(RED);
        let [a, b, c] = at.red.map(|at| (at, red));
        let [d, e] = at.dark.map(|at| (at, DARK_RED));
        let new = [a, b, c, d, e];
        let were = new.map(|(at, _)| (at, color(at).read()));
        SWAPPED.set(Some(Swapped { text: were[0].1, red }));
        new.iter().for_each(|&(at, to)| color(at).write(to));
        Some(Reds { style, were })
    }
}

impl Drop for Reds {
    fn drop(&mut self) {
        SWAPPED.set(None);
        // Backwards, should two be the same place.
        for &(at, was) in self.were.iter().rev() {
            // SAFETY: `put` wrote there, and the style is still in use.
            unsafe { ((self.style + at) as *mut u32).write(was) };
        }
    }
}

impl<T> Default for Newest<T> {
    fn default() -> Self {
        Newest { of: HashMap::new(), order: VecDeque::new() }
    }
}

impl<T> Newest<T> {
    /// What there is about the message, or `new`.
    fn add(&mut self, id: u64, max: usize, new: T) -> &mut T {
        if !self.of.contains_key(&id) {
            self.order.push_back(id);
            if self.order.len() > max {
                self.order.pop_front().map(|old| self.of.remove(&old));
            }
        }
        self.of.entry(id).or_insert(new)
    }

    /// Forgets the messages that fit, and returns them, the oldest first.
    fn remove(&mut self, fits: impl Fn(u64, &T) -> bool) -> Vec<u64> {
        let gone: Vec<u64> = self.order.iter().copied().filter(|id| self.of.get(id).is_some_and(|v| fits(*id, v))).collect();
        self.order.retain(|id| !gone.contains(id));
        gone.iter().for_each(|id| drop(self.of.remove(id)));
        gone
    }
}

/// Runs `f` on what is known. Never while Discord's code runs.
fn known<T, R>(all: &Mutex<Option<Newest<T>>>, f: impl FnOnce(&mut Newest<T>) -> R) -> R {
    f(all.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_default())
}

/// For plugins that change a message's text on this PC only, such as a
/// translation: to be called before the change, which then is no edit.
pub fn ignore_edit(id: u64, new_text: &str) {
    let mut ours = OURS.lock().unwrap_or_else(PoisonError::into_inner);
    ours.push((id, new_text.to_owned()));
    let extra = ours.len().saturating_sub(MAX_OURS);
    ours.drain(..extra);
}

fn start(host: &Host) -> Result<(), String> {
    for (icon, name) in [(&CLOCK, "icon.Clock"), (&EYE, "icon.Eye")] {
        icon.store(host.constant(name).map_or(0, |n| n + 1), Ordering::Release);
    }
    let history = own_icons::history(host).map_or_else(|| CLOCK.load(Ordering::Acquire), |n| n as u32 + 1);
    HISTORY.store(history, Ordering::Release);
    // Before the hooks: without them there is nothing to clear, so no entries.
    modal::init(host)?;
    menus::add(host, Menu::Message, message_entries)?;
    menus::add(host, Menu::User, channel_entries)?;
    menus::add(host, Menu::Group, channel_entries)?;
    hover_bar::add(host, BUTTON)?;
    hook(host)
}

/// In the bar of a message under the pointer.
const BUTTON: hover_bar::Button = hover_bar::Button { id: "message-logger", icon: own_icons::HISTORY, tooltip: "Clear history", shows: |m| has_history(m.id), action: clear_pointed };

/// What a deleted message is not good for any more.
const HIDDEN: [&str; 9] = [
    "messages.bar_shows_quick",
    "messages.bar_shows_react",
    "messages.bar_shows_edit",
    "messages.bar_shows_reply",
    "messages.bar_shows_forward",
    "messages.bar_shows_new_thread",
    "messages.bar_shows_thread",
    "messages.bar_shows_delete",
    "messages.bar_shows_more",
];

/// Without the menus' and the bar's, which another plugin may have hooked already.
fn own_needs() -> impl Iterator<Item = &'static str> {
    MESSAGE_LOGGER.needs.iter().copied().filter(|role| !role.starts_with("media.menu_") && !hover_bar::NEEDS.contains(role))
}

/// The scanner's constant, if something of that size can be there.
fn place(host: &Host, name: &str, size: u32) -> Result<usize, String> {
    match host.constant(name)? {
        at if at < MAX_OFFSET && at % size == 0 => Ok(at as usize),
        at => Err(format!("{name} is not possible: {at:#x}")),
    }
}

impl ColorsAt {
    fn find(host: &Host, text_color: usize) -> Result<ColorsAt, String> {
        let theme = place(host, "names.style_theme", 4)?;
        let color = |name: &str| Ok::<_, String>(theme + color_offset(name, host.constant(name)?)?);
        Ok(ColorsAt {
            style: place(host, "history.style", 8)?,
            danger: color("theme.status_danger")?,
            red: [color("theme.text_default")?, text_color, color("theme.interactive_icon_default")?],
            dark: [color("theme.text_strong")?, color("theme.text_link")?],
        })
    }
}

impl BotAt {
    fn find(host: &Host) -> Result<BotAt, String> {
        let (author, id) = (place(host, "messages.author", 8)?, place(host, "messages.author_id", 8)?);
        // The author is a user behind two counts.
        let start = id.checked_sub(place(host, "people.user_id", 8)?).ok_or("messages.author_id is not in a user")?;
        Ok(BotAt { author, id, bot: start + place(host, "names.bot", 1)? })
    }
}

fn hook(host: &Host) -> Result<(), String> {
    // SAFETY: the types fit, and plugins start before Discord's own code.
    unsafe {
        for (role, slot) in [("history.find_message", &FIND), ("history.forget_unread", &FORGET), ("list.grow", &GROW), ("history.bg", &BG), ("messages.window_state", &WINDOW_STATE), ("messages.store", &STORE)] {
            slot.store(host.get(role)?.0, Ordering::Release);
        }
        for (kind, name) in KINDS.iter().zip(["history.message_changed", "history.read_changed", "history.badge_changed"]) {
            kind.store(host.constant(name)?, Ordering::Release);
        }
        TEXT.store(host.constant("history.text")?, Ordering::Release);
        let text_color = place(host, "history.text_color", 4)?;
        let (colors, bots) = (ColorsAt::find(host, text_color)?, BotAt::find(host)?);
        let _ = (COLORS_AT.set(colors), BOT_AT.set(bots));
        let _ = PARTS_NOW.set(Parts {
            new: host.call("kit.new")?,
            flex: host.call("kit.flex")?,
            flex_col: host.call("kit.flex_col")?,
            px: host.call("kit.px")?,
            gap: host.call("kit.gap")?,
            text_style: host.call("kit.text_style")?,
            text_color: host.call("kit.text_color")?,
            text: host.call("kit.text")?,
            child: host.call("kit.child")?,
            min_w_0: host.call("kit.min_w_0")?,
            new_text: host.call("history.new_text")?,
        });
        for role in own_needs() {
            host.get(role)?;
        }
        let mut hidden = [0; HIDDEN.len()];
        for (at, name) in hidden.iter_mut().zip(HIDDEN) {
            *at = place(host, name, 1)?;
        }
        let _ = BAR_AT.set((place(host, "messages.bar_message", 8)?, hidden));
        // What draws first: alone it changes nothing.
        host.hook("messages.bar", bar as DrawBar as usize, &BAR)?;
        host.hook("history.body", body as Body as usize, &BODY)?;
        host.hook("history.row", row as Row as usize, &ROW)?;
        host.hook("history.message_update", update as Delete as usize, &UPDATE)?;
        host.hook("history.own_delete", own_delete as OwnDelete as usize, &OWN)?;
        host.hook("history.message_delete", delete as Delete as usize, &DELETE)?;
    }
    Ok(())
}

/// Our own code; a bug in it must not reach Discord.
fn safely<R>(f: impl FnOnce() -> Option<R>) -> Option<R> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
        log::append("message logger: panicked");
        None
    })
}

impl RawEvent {
    unsafe fn json(&self) -> Option<&[u8]> {
        (!self.json.is_null() && self.json_len != 0).then(|| std::slice::from_raw_parts(self.json, self.json_len))
    }
}

/// The channel, the deleted messages, and the whole event. Nothing if any id
/// is not understood.
unsafe fn read(event: *const RawEvent) -> Option<(u64, Vec<u64>, Value)> {
    let data: Value = serde_json::from_slice((*event).json()?).ok()?;
    let id = |v: &Value| v.as_str()?.parse::<u64>().ok();
    let ids = match data.get("ids") {
        Some(ids) => ids.as_array()?.iter().map(id).collect::<Option<Vec<_>>>()?,
        None => vec![id(data.get("id")?)?],
    };
    Some((id(data.get("channel_id")?)?, ids, data))
}

/// Discord's handler of MESSAGE_DELETE and MESSAGE_DELETE_BULK. Runs while
/// Discord changes its state, so nothing here may wait or use the state in
/// another way than the handler itself does.
unsafe extern "C-unwind" fn delete(out: *mut Outcome, state: usize, event: *const RawEvent, changes: *mut Changes) -> *mut Outcome {
    let original: Delete = std::mem::transmute(DELETE.load(Ordering::Acquire));
    count_more(EVENTS, 1);
    if !LOG_DELETES.on() {
        tell("deletion: switched off".into());
        return original(out, state, event, changes);
    }
    let Some((channel, ids, mut data)) = safely(|| read(event)) else {
        tell("deletion: not understood".into());
        return original(out, state, event, changes);
    };
    let find: Find = std::mem::transmute(FIND.load(Ordering::Acquire));
    let (mut stay, mut go) = (Vec::new(), Vec::new());
    let (mut gone, mut seen) = (0, 0);
    for id in ids {
        let message = find(state, channel, id);
        if message == 0 {
            gone += 1;
            seen += (lately(id).load(Ordering::Relaxed) == id) as usize;
        }
        if message != 0 && !is_ignored(message) { &mut stay } else { &mut go }.push(id);
    }
    count_more(NOT_LOADED, gone);
    tell(format!("deletion of {}: {} kept, {} by bots, {gone} not found, {seen} of those drawn before", stay.len() + go.len(), stay.len(), go.len() - gone));
    if stay.is_empty() {
        return original(out, state, event, changes);
    }
    if go.is_empty() {
        (*out).0[0] = DONE;
    } else {
        data["ids"] = go.iter().map(u64::to_string).collect();
        let json = data.to_string();
        original(out, state, &RawEvent { json: json.as_ptr(), json_len: json.len(), ..*event }, changes);
        if (*out).0[0] != DONE {
            return out;
        }
    }
    safely(|| {
        mark(channel, &stay);
        count_more(KEPT, stay.len());
        Some(())
    });
    // As Discord's handler does. Without it an unread mark could stay.
    let forget: Forget = std::mem::transmute(FORGET.load(Ordering::Acquire));
    forget(state, channel, stay.as_ptr(), stay.len());
    let [message, read, badge] = [0, 1, 2].map(|n: usize| KINDS[n].load(Ordering::Acquire) as u64);
    for id in stay {
        push(changes, [message, channel, id]);
    }
    push(changes, [read, channel, 0]);
    push(changes, [badge, 2, channel]);
    out
}

/// Discord takes a message out of the chat here once its server has confirmed
/// that the person deleted it, whether or not the event came already. Discord
/// still does all of it, but finds nothing to take out. Unsent messages and
/// those that only the person can see are removed elsewhere.
unsafe extern "C-unwind" fn own_delete(state: usize, what: usize, count: usize, channel: *const u64, id: *const u64, place: usize) -> usize {
    let original: OwnDelete = std::mem::transmute(OWN.load(Ordering::Acquire));
    let kept = safely(|| {
        count_more(OWN_SEEN, 1);
        if channel.is_null() || id.is_null() || *id == NO_MESSAGE || !LOG_DELETES.on() {
            return None;
        }
        mark(*channel, &[*id]);
        Some(())
    });
    tell(format!("own deletion confirmed: {}", if kept.is_some() { "kept" } else { "left to Discord" }));
    original(state, what, count, channel, if kept.is_some() { &NO_MESSAGE } else { id }, place)
}

/// Discord's handler of MESSAGE_UPDATE, which also comes for link previews
/// and pins. Runs like `delete`, and always runs the original.
unsafe extern "C-unwind" fn update(out: *mut Outcome, state: usize, event: *const RawEvent, changes: *mut Changes) -> *mut Outcome {
    let edit = safely(|| {
        if !LOG_EDITS.on() {
            return None;
        }
        let (channel, ids, data) = read(event)?;
        Some((channel, *ids.first()?, data.get("content")?.as_str()?.to_owned()))
    });
    if let Some((channel, id, new)) = edit {
        let find: Find = std::mem::transmute(FIND.load(Ordering::Acquire));
        let message = find(state, channel, id);
        safely(|| {
            let old = text_of(message).filter(|old| !old.is_empty() && *old != new && !is_ignored(message))?;
            let mut ours = OURS.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(at) = ours.iter().position(|(i, text)| (*i, text) == (id, &new)) {
                ours.remove(at);
                return None;
            }
            drop(ours);
            let first = Version { text: String::new(), at: sent(id) };
            known(&EDITED, |all| {
                let edited = all.add(id, MAX_EDITED, Edited { channel, texts: Arc::default(), now: first });
                let now = Version { text: shortened(&new), at: secs_now() };
                let at = std::mem::replace(&mut edited.now, now).at;
                let texts = Arc::make_mut(&mut edited.texts);
                texts.push(Version { text: shortened(&old), at });
                texts.drain(..texts.len().saturating_sub(MAX_TEXTS));
            });
            count_more(EDITS, 1);
            ANY.store(true, Ordering::Release);
            Some(())
        });
    }
    let original: Delete = std::mem::transmute(UPDATE.load(Ordering::Acquire));
    original(out, state, event, changes)
}

fn shortened(text: &str) -> String {
    let mut shown: String = text.chars().take(MAX_SHOWN).collect();
    if shown.len() < text.len() {
        shown.push('…');
    }
    shown
}

fn secs_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs())
}

/// When a message was sent: its id counts milliseconds since 2015.
fn sent(id: u64) -> u64 {
    ((id >> 22) + 1_420_070_400_000) / 1000
}

/// The date and the time as the person's clock shows them.
fn local(at: u64) -> Option<[String; 2]> {
    // Steps of 100 ns since 1601.
    let steps = at.checked_add(11_644_473_600)?.checked_mul(10_000_000)?;
    let file = FILETIME { dwLowDateTime: steps as u32, dwHighDateTime: (steps >> 32) as u32 };
    let (mut utc, mut t) = unsafe { std::mem::zeroed::<(SYSTEMTIME, SYSTEMTIME)>() };
    let ok = unsafe { FileTimeToSystemTime(&file, &mut utc) != 0 && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut t) != 0 };
    ok.then(|| [format!("{:04}/{:02}/{:02}", t.wYear, t.wMonth, t.wDay), format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond)])
}

/// A version's name: the time, and the day if that is not today.
fn name(at: u64, now: u64) -> String {
    let today = local(now).map(|[day, _]| day);
    match local(at) {
        Some([day, time]) if Some(&day) == today.as_ref() => time,
        Some([day, time]) => format!("{day} {time}"),
        None => "Unknown time".into(),
    }
}

/// The window with all versions of a message: a tab for each.
struct History {
    /// Name and text, the oldest first.
    versions: Vec<(String, String)>,
    open: usize,
}

impl History {
    fn of(id: u64, now: u64) -> Option<History> {
        let versions: Vec<_> = known(&EDITED, |all| {
            let edited = all.of.get(&id)?;
            Some(edited.texts.iter().chain([&edited.now]).map(|v| (name(v.at, now), v.text.clone())).collect())
        })?;
        Some(History { open: versions.len() - 1, versions })
    }
}

impl Shows for History {
    fn draw(&mut self, d: &Draw) -> El {
        /// So many names fit side by side, with their dates.
        const IN_A_ROW: usize = 3;
        let names: Vec<&str> = self.versions.iter().map(|v| v.0.as_str()).collect();
        // Not a number of any tab in the rows without the open one.
        let tabs = names.chunks(IN_A_ROW).enumerate().map(|(row, names)| {
            let first = row * IN_A_ROW;
            d.tabs(names, self.open.wrapping_sub(first), |n| [(first + n) as u64, 0])
        });
        let mut all: Vec<El> = tabs.collect();
        all.push(d.text(Style::Body, Color::Default, &self.versions[self.open].1));
        d.column(16.0, all)
    }

    fn on(&mut self, event: Event, _: &Place) -> After {
        match event {
            Event::Click([n, 0]) if (n as usize) < self.versions.len() => {
                self.open = n as usize;
                After::Redraw
            }
            _ => After::Nothing,
        }
    }
}

fn open_history(&Click { data: [id, _], window, app }: &Click) {
    let Some(history) = History::of(id, secs_now()) else { return };
    // SAFETY: clicks come on the UI thread, with their window and app.
    if !unsafe { modal::open(window, app, Window::new("message-history", "Message Edit History", Size::Large, history)) } {
        log::append("message logger: the window did not open");
    }
}

/// Whether a loaded message is by a bot and the person wants none of those.
unsafe fn is_ignored(message: usize) -> bool {
    if !IGNORE_BOTS.on() {
        return false;
    }
    let is_bot = || {
        let at = BOT_AT.get()?;
        let author = *((message + at.author) as *const usize);
        let end = at.id.max(at.bot) + 8;
        let known = author % 8 == 0 && mem::readable_at(author, end) && *((author + at.id) as *const u64) != 0;
        Some(known && *((author + at.bot) as *const u8) == 1)
    };
    is_bot().unwrap_or(false)
}

/// A copy of a loaded message's text. `None` if it cannot be one.
unsafe fn text_of(message: usize) -> Option<String> {
    /// Before the bytes, the shared text has two counts.
    const COUNTS: usize = 0x10;
    /// Far more than Discord allows in a message.
    const MAX: usize = 1 << 16;
    if message == 0 {
        return None;
    }
    let at = message + TEXT.load(Ordering::Acquire) as usize;
    let (text, len) = (*(at as *const usize), *((at + 8) as *const usize));
    if text == 0 || len > MAX {
        return None;
    }
    let bytes = std::slice::from_raw_parts((text + COUNTS) as *const u8, len);
    std::str::from_utf8(bytes).ok().map(str::to_owned)
}

unsafe fn push(changes: *mut Changes, start: [u64; 3]) {
    if (*changes).len == (*changes).cap {
        let grow: Grow = std::mem::transmute(GROW.load(Ordering::Acquire));
        grow(changes);
    }
    let mut change = Change([0; 21]);
    change.0[..3].copy_from_slice(&start);
    (*changes).ptr.add((*changes).len).write(change);
    (*changes).len += 1;
}

fn mark(channel: u64, ids: &[u64]) {
    known(&DELETED, |all| {
        for &id in ids {
            all.add(id, MAX_DELETED, Deleted { channel, lit: true, drawn: (None, 0) });
        }
    });
    ANY.store(true, Ordering::Release);
}

fn is_red(id: u64) -> bool {
    known(&DELETED, |all| all.of.get(&id).is_some_and(|d| d.lit))
}

/// Draws a text that a person wrote, on the UI thread, while `row` runs. Its
/// colour is one that Discord took from the style before `row` got it, so
/// here is where it can still turn red: every part without a colour of its own
/// gets this one.
unsafe extern "C-unwind" fn body(text: usize, id: u64, style: usize, look: *const Look, a5: usize, a6: usize, a7: usize, kind: usize) -> El {
    let red = safely(|| {
        let red = hsla(SWAPPED.get()?.red);
        let was = (!look.is_null()).then(|| *look)?;
        let mut now = NOW.get();
        (now.texts, now.colors) = (now.texts + 1, [was.color, red].map(|c| c.map(f32::to_bits)));
        NOW.set(now);
        count_more(RED_TEXTS, 1);
        Some(Look { color: red, ..was })
    });
    // Embeds are of another kind, and come with the same id.
    let first = id != NO_MESSAGE && kind as u8 == 0 && TEXT_OF.get() == id;
    let earlier = first.then(|| {
        TEXT_OF.set(NO_MESSAGE);
        safely(|| {
            let texts = known(&EDITED, |all| all.of.get(&id).map(|e| e.texts.clone()))?;
            let at = style.checked_add(COLORS_AT.get()?.red[0]).filter(|_| style != 0)?;
            let now = || *(at as *const u32);
            let (theme, color) = SWAPPED.get().map_or_else(|| (now(), now()), |s| (s.text, s.red));
            Some((texts, dimmed(color, is_light(theme))))
        })
    });
    let original: Body = std::mem::transmute(BODY.load(Ordering::Acquire));
    let e = original(text, id, style, red.as_ref().map_or(look, |red| red), a5, a6, a7, kind);
    match (earlier.flatten(), PARTS_NOW.get()) {
        (Some((texts, color)), Some(parts)) if !e.is_null() => above(parts, e, &texts, color),
        _ => e,
    }
}

/// `0xRRGGBBAA` as Discord draws with it.
fn hsla(color: u32) -> [f32; 4] {
    let [r, g, b, a] = color.to_be_bytes().map(|c| f32::from(c) / 255.0);
    let (most, least) = (r.max(g).max(b), r.min(g).min(b));
    let (sum, apart) = (most + least, most - least);
    if apart == 0.0 {
        return [0.0, 0.0, sum / 2.0, a];
    }
    let sixths = if most == r { ((g - b) / apart).rem_euclid(6.0) } else if most == g { (b - r) / apart + 2.0 } else { (r - g) / apart + 4.0 };
    [sixths / 6.0, apart / if sum < 1.0 { sum } else { 2.0 - sum }, sum / 2.0, a]
}

/// Whether the theme is a light one: then its text is dark.
fn is_light(text: u32) -> bool {
    let [r, g, b, _] = text.to_be_bytes().map(u32::from);
    r + g + b < 3 * 128
}

/// 80 % as bright, or half see-through on a light theme.
fn dimmed(color: u32, light: bool) -> u32 {
    let [r, g, b, a] = color.to_be_bytes();
    let less = |c: u8| (c as u32 * 4 / 5) as u8;
    u32::from_be_bytes(if light { [r, g, b, a.div_ceil(2)] } else { [less(r), less(g), less(b), a] })
}

/// The earlier texts, each with its mark, and below them the text of now.
unsafe fn above(kit: &Parts, now: El, texts: &[Version], color: u32) -> El {
    let write = |said: &str, style: u16, color: u32| {
        let mut text = SmolStr::none();
        (kit.new_text)(&mut text, said.as_ptr(), said.len());
        (kit.text)((kit.text_color)((kit.text_style)((kit.min_w_0)((kit.new)()), style), color), &mut text)
    };
    let mut all = (kit.flex_col)((kit.flex)((kit.min_w_0)((kit.new)())));
    for old in texts {
        let line = (kit.gap)((kit.flex)((kit.new)()), (kit.px)(4));
        let line = (kit.child)(line, write(&old.text, NORMAL, color));
        all = (kit.child)(all, (kit.child)(line, write("(edited)", SMALL, GREY)));
    }
    (kit.child)(all, now)
}

/// Draws one message of the chat, on the UI thread.
unsafe extern "C-unwind" fn row(message: usize, env: usize, a3: usize, a4: usize, a5: usize, a6: usize, a7: usize, a8: usize) -> El {
    // The original may use up the message, so first the id.
    let red = safely(|| {
        let id = (message != 0).then(|| *((message + ID) as *const u64))?;
        lately(id).store(id, Ordering::Relaxed);
        let any = ANY.load(Ordering::Acquire);
        TEXT_OF.set(if any { id } else { NO_MESSAGE });
        (any && is_red(id)).then_some(id)
    });
    NOW.take();
    let original: Row = std::mem::transmute(ROW.load(Ordering::Acquire));
    let reds = red.filter(|_| STYLE.chosen() == 0).and_then(|_| safely(|| Reds::put(env)));
    let e = original(message, env, a3, a4, a5, a6, a7, a8);
    let Some(id) = red.filter(|_| !e.is_null()) else { return e };
    count_more(RED_ROWS, 1);
    let now = Drawn { red: reds.is_some(), ..NOW.take() };
    let new = known(&DELETED, |all| {
        let (last, told) = &mut all.of.get_mut(&id)?.drawn;
        let new = *last != Some(now) && *told < MAX_DRAWN;
        (*last, *told) = (Some(now), *told + new as u8);
        new.then_some(())
    });
    if new.is_some() {
        tell(now.to_string());
    }
    if reds.is_some() {
        return e;
    }
    // The person wants it so, or the style is not as known.
    let bg: Bg = std::mem::transmute(BG.load(Ordering::Acquire));
    bg(e, RED_BEHIND)
}

/// The client that the menu's window belongs to. It lives at least as long as
/// the menu, which a click ends.
fn client(target: &Target) -> Option<u64> {
    client_at(target.client? as usize)
}

fn client_at(handle: usize) -> Option<u64> {
    let core = mem::read_live(handle, 8)?;
    let core = usize::from_ne_bytes(core.try_into().ok()?);
    mem::readable_at(core, 8).then_some(core as u64)
}

fn icon(of: &AtomicU32) -> Option<u16> {
    of.load(Ordering::Acquire).checked_sub(1)?.try_into().ok()
}

fn has_history(id: u64) -> bool {
    ANY.load(Ordering::Acquire) && (known(&DELETED, |all| all.of.contains_key(&id)) || known(&EDITED, |all| all.of.contains_key(&id)))
}

/// What to show in the bar, the style, a flag.
type DrawBar = unsafe extern "C-unwind" fn(*mut u8, usize, usize) -> El;

/// Bytes that are 0 for now, and what they were.
struct Zeroed([(*mut u8, u8); HIDDEN.len()]);

impl Drop for Zeroed {
    fn drop(&mut self) {
        // SAFETY: as in `bar`, which has them until Discord's function is back.
        self.0.iter().for_each(|(at, was)| unsafe { at.write(*was) });
    }
}

/// Draws the bar of a message under the pointer, on the UI thread. For a
/// deleted message Discord is told that none of its buttons is possible, so
/// only plugins' are left. The right-click menu still has the rest.
unsafe extern "C-unwind" fn bar(model: *mut u8, style: usize, flag: usize) -> El {
    let _zeroed = safely(|| {
        let (message, hidden) = BAR_AT.get().filter(|_| !model.is_null() && ANY.load(Ordering::Acquire))?;
        let id = *(model.add(*message) as *const u64);
        known(&DELETED, |all| all.of.contains_key(&id)).then(|| {
            Zeroed(hidden.map(|at| {
                let at = model.add(at);
                (at, at.replace(0))
            }))
        })
    });
    let original: DrawBar = std::mem::transmute(BAR.load(Ordering::Acquire));
    original(model, style, flag)
}

/// The button in the bar of a message.
fn clear_pointed(click: &hover_bar::Click) {
    // SAFETY: clicks come on the UI thread, with their window and app, and
    // `hook` has set both functions.
    let handle = unsafe {
        let state: WindowState = std::mem::transmute(WINDOW_STATE.load(Ordering::Acquire));
        let store: Store = std::mem::transmute(STORE.load(Ordering::Acquire));
        store(state(click.window, click.app))
    };
    if let Some(client) = client_at(handle as usize) {
        clear_one(click.message, client);
    }
}

fn message_entries(target: &Target) -> Vec<Item> {
    let (Some(id), Some(client)) = (target.message_id, client(target)) else { return vec![] };
    let deleted = known(&DELETED, |all| all.of.contains_key(&id));
    let mut items = Vec::new();
    if deleted {
        items.push(Item::new("Toggle Deleted Highlight", icon(&EYE), Action::run(toggle, [id, client])));
    }
    let edited = known(&EDITED, |all| all.of.contains_key(&id));
    if edited {
        items.push(Item::new("Message Edit History", icon(&CLOCK), Action::run(open_history, [id, 0])));
    }
    if deleted || edited {
        items.push(Item::new("Clear Message History", icon(&HISTORY), Action::run(clear_message, [id, client])).tone(Tone::Red));
    }
    items
}

/// For the menu of a DM or a group.
fn channel_entries(target: &Target) -> Vec<Item> {
    let (Some(channel), Some(client)) = (target.channel_id, client(target)) else { return vec![] };
    let any = known(&DELETED, |all| all.of.values().any(|d| d.channel == channel)) || known(&EDITED, |all| all.of.values().any(|e| e.channel == channel));
    if !any {
        return vec![];
    }
    vec![Item::new("Clear Message Log", None, Action::run(clear_channel, [channel, client])).tone(Tone::Red)]
}

fn toggle(&Click { data: [id, client], .. }: &Click) {
    let channel = known(&DELETED, |all| {
        let deleted = all.of.get_mut(&id)?;
        deleted.lit = !deleted.lit;
        Some(deleted.channel)
    });
    if let Some(channel) = channel {
        // SAFETY: clicks come on the UI thread, with the menu's client.
        unsafe { take_out(client, channel, NO_MESSAGE) }
    }
}

fn clear_message(&Click { data: [id, client], .. }: &Click) {
    clear_one(id, client);
}

fn clear_one(id: u64, client: u64) {
    let channel = known(&DELETED, |all| all.of.get(&id).map(|d| d.channel)).or_else(|| known(&EDITED, |all| all.of.get(&id).map(|e| e.channel)));
    if let Some(channel) = channel {
        clear(client, channel, |one| one == id);
    }
}

fn clear_channel(&Click { data: [channel, client], .. }: &Click) {
    clear(client, channel, |_| true);
}

/// Forgets the messages of the channel that fit; those that are deleted now go.
fn clear(client: u64, channel: u64, fits: impl Fn(u64) -> bool) {
    let gone = known(&DELETED, |all| all.remove(|id, d| d.channel == channel && fits(id)));
    let edited = known(&EDITED, |all| all.remove(|id, e| e.channel == channel && fits(id)));
    // SAFETY: as in `toggle`.
    unsafe {
        gone.iter().for_each(|&id| take_out(client, channel, id));
        if edited.iter().any(|id| !gone.contains(id)) {
            take_out(client, channel, NO_MESSAGE);
        }
    }
}

/// Takes a message out of the chat, as Discord does after a deletion, and lets
/// it draw the channel again. With `NO_MESSAGE` it only draws. Nothing is sent.
unsafe fn take_out(client: u64, channel: u64, id: u64) {
    let own = OWN.load(Ordering::Acquire);
    if own == 0 {
        // The start failed halfway, but the entries are there.
        return;
    }
    let original: OwnDelete = std::mem::transmute(own);
    // Its one entry for what to draw again. Larger than Discord's.
    let mut what = [0u64; 32];
    (what[0], what[1], what[3]) = (1, channel, 0x0B);
    let handle = client as usize;
    let place: *const Location<'static> = Location::caller();
    original(&raw const handle as usize, what.as_ptr() as usize, 1, &channel, &id, place as usize);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use std::cell::RefCell;

    /// A loaded message: its author's pointer is at 1D0h, its text's after that
    /// and then the length.
    #[repr(C)]
    struct Message {
        _a: [u8; 0x1D0],
        author: *const Author,
        text: *const u8,
        text_len: usize,
        id: u64,
        channel: u64,
    }

    /// Two counts, and a user with its id and whether it is a bot.
    #[repr(C, align(8))]
    struct Author([u8; 0xA0]);
    const BOT_PLACES: BotAt = BotAt { author: 0x1D0, id: 0x38, bot: 0x92 };

    thread_local!(static IS_BOT: Cell<u8> = const { Cell::new(0) });

    fn author(id: u8, bot: u8) -> *const Author {
        let mut author = Author([0xEE; 0xA0]);
        author.0[0x38..0x40].copy_from_slice(&(id as u64).to_le_bytes());
        author.0[0x92] = bot;
        Box::leak(Box::new(author))
    }

    /// The message all even ids lead to.
    static TEXT_NOW: Mutex<&str> = Mutex::new("");

    thread_local!(static CALLS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) });
    // What was written to the log about deletions.
    thread_local!(pub static TOLD: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) });
    fn log(s: String) {
        CALLS.with_borrow_mut(|c| c.push(s));
    }

    fn style_at() -> *mut [u32; 10] {
        THEME.with(|t| t.as_ptr().cast())
    }

    const STATE: usize = 0x5000;

    /// What a client's handle points to.
    static CORE: u64 = 0;
    fn core() -> usize {
        &CORE as *const u64 as usize
    }
    /// A style: at 8 is the colour of a message's text, then others that turn
    /// red, those that turn dark red, Discord's red, and one that stays.
    const STYLE_NOW: [u32; 10] = [0, 0, 0xDBDE_E1FF, 0xDBDE_E1FE, 0xAAAA_AAFF, 0xFFFF_FFFF, 0x00A8_FCFF, 0xD836_3CFF, 0x8182_8AFF, 0];
    const PLACES: ColorsAt = ColorsAt { style: 0x1B8, danger: 28, red: [12, 8, 16], dark: [20, 24] };
    /// The same while a message is drawn in red.
    const REDDENED: [u32; 10] = [0, 0, 0xD836_3CFF, 0xD836_3CFF, 0xD836_3CFF, DARK_RED, DARK_RED, 0xD836_3CFF, 0x8182_8AFF, 0];
    #[repr(C, align(8))]
    struct Styled([u32; 10]);
    thread_local! {
        static THEME: Cell<Styled> = const { Cell::new(Styled(STYLE_NOW)) };
        /// Whether a test has set another style.
        static THEME_ODD: Cell<bool> = const { Cell::new(false) };
        /// Whether other texts follow the first one.
        static EMBED: Cell<bool> = const { Cell::new(false) };
        static PANICS: Cell<bool> = const { Cell::new(false) };
        static COLORS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
        /// The colour of texts, which Discord takes from the style before it
        /// has a row drawn.
        static PALETTE: Cell<u32> = const { Cell::new(0) };
        static LOOK_AT: Cell<*const Look> = const { Cell::new(std::ptr::null()) };
    }

    // Discord's side. Messages with an even id are loaded in channel 7.
    unsafe extern "C-unwind" fn original_delete(out: *mut Outcome, state: usize, e: *const RawEvent, changes: *mut Changes) -> *mut Outcome {
        assert_eq!(state, STATE);
        log(format!("delete {}", std::str::from_utf8((*e).json().unwrap_or_default()).unwrap()));
        (*out).0[0] = if (*changes).len == 99 { 1 } else { DONE };
        out
    }
    unsafe extern "C-unwind" fn original_own(state: usize, what: usize, count: usize, channel: *const u64, id: *const u64, place: usize) -> usize {
        if what == 0x60 {
            assert_eq!((state, count, place), (STATE, 1, 0x70));
        } else {
            // Called by us, as Discord does it.
            assert_eq!(*(state as *const usize), core());
            let what = &*(what as *const [u64; 4]);
            assert_eq!((what[0], what[1], what[3], count), (1, *channel, 0x0B, 1));
            assert!((*(place as *const std::panic::Location)).file().ends_with(".rs"));
        }
        log(format!("own {} {}", *channel, *id));
        5
    }
    unsafe extern "C-unwind" fn find(state: usize, channel: u64, id: u64) -> usize {
        assert_eq!(state, STATE);
        if channel != 7 || id % 2 != 0 {
            return 0;
        }
        // Two counts come before a shared text's bytes.
        let now = *TEXT_NOW.lock().unwrap();
        let text = [&[0; 16], now.as_bytes()].concat().leak();
        let m = Message { _a: [0; 0x1D0], author: author(9, IS_BOT.get()), text: text.as_ptr(), text_len: now.len(), id, channel };
        Box::leak(Box::new(m)) as *const Message as usize
    }
    unsafe extern "C-unwind" fn forget(state: usize, channel: u64, ids: *const u64, count: usize) {
        assert_eq!(state, STATE);
        log(format!("read {channel} {:?}", std::slice::from_raw_parts(ids, count)));
    }
    /// As Discord's: makes room for one more.
    unsafe extern "C-unwind" fn grow(list: *mut Changes) {
        let list = &mut *list;
        let mut v = Vec::from_raw_parts(list.ptr, list.len, list.cap);
        v.reserve_exact(1);
        let mut v = std::mem::ManuallyDrop::new(v);
        (list.ptr, list.cap) = (v.as_mut_ptr(), v.capacity());
    }
    unsafe extern "C-unwind" fn original_row(message: usize, a2: usize, a3: usize, a4: usize, a5: usize, a6: usize, a7: usize, a8: usize) -> El {
        assert_eq!([a3, a4, a5, a6, a7, a8], [3, 4, 5, 6, 7, 8]);
        log("row".into());
        assert!(!PANICS.get(), "as asked");
        assert!(*style_at() == STYLE_NOW || *style_at() == REDDENED || THEME_ODD.get());
        let [id, len] = [ID, 0x1E0].map(|at| *((message + at) as *const u64));
        // A message without a text has none drawn.
        if len != 0 {
            let look = Look { color: hsla(PALETTE.get()), _sizes: SIZES };
            LOOK_AT.set(&look);
            let draw = |id, kind| body(1, id, style_at() as usize, &look, 5, 6, 7, kind);
            // Only the lowest byte says the kind.
            let e = draw(id, 0xFF00);
            let calls = CALLS.with_borrow(|c| c.len());
            assert_eq!(e as usize, if calls > 2 { 9 + calls } else { 3 }, "what was made last goes to Discord");
            if EMBED.get() {
                assert_eq!((draw(id, 2) as usize, draw(id, 0) as usize), (3, 3), "nothing comes above it");
            }
        }
        let _ = a2;
        1 as El
    }
    /// A text and a link in it. As in Discord, the text's colour is only the
    /// one in the look, and the link's is from the style.
    unsafe extern "C-unwind" fn original_body(a1: usize, id: u64, style: usize, look: *const Look, a5: usize, a6: usize, a7: usize, kind: usize) -> El {
        assert_eq!([a1, a5, a6, a7], [1, 5, 6, 7]);
        assert!(id != 0 && kind & 0xFF <= 2);
        let Look { color, _sizes } = *look;
        assert_eq!(_sizes, SIZES);
        // A normal text gets just what Discord gave, not a copy.
        assert_eq!(look == LOOK_AT.get(), SWAPPED.get().is_none());
        let link = (*(style as *const [u32; 10]))[6];
        let said = match ([0xD836_3CFF, RED].map(hsla).contains(&color), link == DARK_RED) {
            (true, true) => "text drawn red",
            (false, false) if color == hsla(PALETTE.get()) => "text drawn",
            _ => "text drawn in two ways",
        };
        log(said.into());
        3 as El
    }
    const SIZES: [u32; 4] = [0x4180_0000, 0x41B0_0000, 0x4160_0000, 0x100];
    unsafe extern "C-unwind" fn bg(e: El, color: u32) -> El {
        assert_eq!(e, 1 as El);
        log(format!("bg {color:x}"));
        2 as El
    }

    unsafe extern "C-unwind" fn original_update(out: *mut Outcome, state: usize, e: *const RawEvent, _: *mut Changes) -> *mut Outcome {
        assert_eq!(state, STATE);
        log(format!("update {}", std::str::from_utf8((*e).json().unwrap_or_default()).unwrap()));
        (*out).0[0] = DONE;
        out
    }

    // Elements are numbered from 10 on; the row is 1, and 2 with a background,
    // and the message's text is 3.
    fn next(what: String) -> El {
        log(what);
        (9 + CALLS.with_borrow(|c| c.len())) as El
    }
    unsafe extern "C-unwind" fn new() -> El {
        next("new".into())
    }
    unsafe extern "C-unwind" fn same(e: El) -> El {
        e
    }
    unsafe extern "C-unwind" fn flex_col(e: El) -> El {
        next(format!("column {}", e as usize))
    }
    unsafe extern "C-unwind" fn px(v: u8) -> f32 {
        v.into()
    }
    unsafe extern "C-unwind" fn gap(e: El, v: f32) -> El {
        next(format!("gap {} {v}", e as usize))
    }
    unsafe extern "C-unwind" fn text_style(e: El, _: u16) -> El {
        e
    }
    unsafe extern "C-unwind" fn text_color(e: El, color: u32) -> El {
        COLORS.with_borrow_mut(|c| c.push(color));
        e
    }
    unsafe extern "C-unwind" fn text(e: El, t: *mut SmolStr) -> El {
        let [_, ptr, len] = *(t as *const [usize; 3]);
        next(format!("text {} {}", e as usize, std::str::from_utf8(std::slice::from_raw_parts(ptr as *const u8, len)).unwrap()))
    }
    unsafe extern "C-unwind" fn child(e: El, c: El) -> El {
        next(format!("child {} <- {}", e as usize, c as usize))
    }
    unsafe extern "C-unwind" fn new_text(out: *mut SmolStr, ptr: *const u8, len: usize) -> *mut SmolStr {
        let copy = std::slice::from_raw_parts(ptr, len).to_vec().leak();
        (out as *mut [usize; 3]).write([0x19, copy.as_ptr() as usize, len]);
        out
    }
    const PARTS: Parts = Parts { new, flex: same, flex_col, px, gap, text_style, text_color, text, child, min_w_0: same, new_text };

    fn set_style(style: [u32; 10]) {
        THEME.set(Styled(style));
        THEME_ODD.set(style != STYLE_NOW);
    }

    static ONE: Mutex<()> = Mutex::new(());

    /// The bytes that say what is in the bar.
    const AT: [usize; 9] = [0x31, 0x64, 0x65, 0x66, 0x69, 0x32, 0x33, 0x34, 0x35];

    /// Takes the place of Discord's functions, with nothing deleted yet.
    fn discord() -> std::sync::MutexGuard<'static, ()> {
        let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        *DELETED.lock().unwrap_or_else(PoisonError::into_inner) = None;
        *EDITED.lock().unwrap_or_else(PoisonError::into_inner) = None;
        *OURS.lock().unwrap_or_else(PoisonError::into_inner) = Vec::new();
        *TEXT_NOW.lock().unwrap_or_else(PoisonError::into_inner) = "old";
        UPDATE.store(original_update as Delete as usize, Ordering::Relaxed);
        TEXT.store(0x1D8, Ordering::Relaxed);
        let _ = (PARTS_NOW.set(PARTS), COLORS_AT.set(PLACES), BOT_AT.set(BOT_PLACES), BAR_AT.set((0x58, AT)));
        set_style(STYLE_NOW);
        EMBED.set(false);
        TOLD.take();
        LINES.store(0, Ordering::Relaxed);
        IS_BOT.set(0);
        ANY.store(false, Ordering::Relaxed);
        DELETE.store(original_delete as Delete as usize, Ordering::Relaxed);
        OWN.store(original_own as OwnDelete as usize, Ordering::Relaxed);
        FIND.store(find as Find as usize, Ordering::Relaxed);
        FORGET.store(forget as Forget as usize, Ordering::Relaxed);
        GROW.store(grow as Grow as usize, Ordering::Relaxed);
        ROW.store(original_row as Row as usize, Ordering::Relaxed);
        BODY.store(original_body as Body as usize, Ordering::Relaxed);
        BG.store(bg as Bg as usize, Ordering::Relaxed);
        for (kind, n) in KINDS.iter().zip([0x1C, 0x20, 0x4D]) {
            kind.store(n, Ordering::Relaxed);
        }
        one
    }

    struct Outcomes {
        result: u64,
        /// The first four words of each change.
        changes: Vec<[u64; 4]>,
        calls: Vec<String>,
    }

    fn send_to(json: &str, before: usize) -> Outcomes {
        handle(delete, json, before)
    }

    /// An edit, which Discord's handler always gets to see.
    fn edit(json: &str) {
        assert_eq!(handle(update, json, 0).calls, [format!("update {json}")]);
    }

    /// Somebody changes the message's text from `old` to `new`.
    fn edit_text(id: u64, old: &'static str, new: &str) {
        *TEXT_NOW.lock().unwrap() = old;
        edit(&serde_json::json!({ "id": id.to_string(), "channel_id": "7", "content": new }).to_string());
    }

    fn handle(hook: Delete, json: &str, before: usize) -> Outcomes {
        CALLS.take();
        let name = "MESSAGE_DELETE";
        let event = RawEvent { name: name.as_ptr(), name_len: name.len(), json: json.as_ptr(), json_len: json.len() };
        let mut list = std::mem::ManuallyDrop::new(vec![Change([5; 21]); before]);
        let mut changes = Changes { cap: list.capacity(), ptr: list.as_mut_ptr(), len: list.len() };
        let mut out = Outcome([9; 12]);
        let list = unsafe {
            assert!(std::ptr::eq(hook(&mut out, STATE, &event, &mut changes), &out));
            Vec::from_raw_parts(changes.ptr, changes.len, changes.cap)
        };
        assert!(list[before..].iter().all(|c| c.0[4..].iter().all(|w| *w == 0)));
        Outcomes { result: out.0[0], changes: list[before..].iter().map(|c| c.0[..4].try_into().unwrap()).collect(), calls: CALLS.take() }
    }

    fn send(json: &str) -> Outcomes {
        send_to(json, 0)
    }

    fn draw(id: u64) -> Vec<String> {
        draw_text(id, 3)
    }

    fn draw_text(id: u64, len: u64) -> Vec<String> {
        draw_in(id, len, style_at() as usize)
    }

    fn draw_in(id: u64, len: u64, style: usize) -> Vec<String> {
        let mut env = [0usize; 0x40];
        env[0x1B8 / 8] = style;
        draw_with(id, len, env.as_ptr() as usize)
    }

    fn draw_with(id: u64, len: u64, env: usize) -> Vec<String> {
        let before = unsafe { *style_at() };
        PALETTE.set(before[3]);
        CALLS.take();
        COLORS.take();
        let mut message = [0u64; 0x40];
        message[0x1F8 / 8] = id;
        message[0x1E0 / 8] = len;
        let e = unsafe { row(message.as_ptr() as usize, env, 3, 4, 5, 6, 7, 8) };
        assert_eq!(unsafe { *style_at() }, before, "for the next message all is as it was");
        assert!(SWAPPED.get().is_none());
        let calls = CALLS.take();
        assert_eq!(e as usize, 1 + calls.iter().any(|c| c.starts_with("bg")) as usize);
        calls
    }

    const PLAIN: [&str; 2] = ["row", "text drawn"];
    const DRAWN_RED: [&str; 2] = ["row", "text drawn red"];

    const READ: [[u64; 4]; 2] = [[0x20, 7, 0, 0], [0x4D, 2, 7, 0]];

    #[test]
    fn a_loaded_message_stays_and_turns_red() {
        let _one = discord();
        assert_eq!(draw(4), PLAIN);
        let o = send(r#"{"id":"4","channel_id":"7","guild_id":"1"}"#);
        assert_eq!((o.result, o.calls), (DONE, vec!["read 7 [4]".into()]));
        assert_eq!(o.changes, [&[[0x1C, 7, 4, 0]][..], &READ].concat());
        assert_eq!(draw(4), DRAWN_RED);
        assert_eq!(draw(6), PLAIN);
        // Its other texts too, such as those of embeds.
        EMBED.set(true);
        assert_eq!(draw(4), ["row", "text drawn red", "text drawn red", "text drawn red"]);
        // One with only a picture has no text to be red, but a name.
        assert_eq!(draw_text(4, 0), ["row"]);
    }

    #[test]
    fn a_style_that_is_not_known_is_left_alone() {
        let _one = discord();
        send(r#"{"id":"4","channel_id":"7"}"#);
        let behind = ["row", "text drawn", "bg ed42451f"];
        for odd in [0, 8, style_at() as usize + 4] {
            assert_eq!(draw_in(4, 3, odd), behind);
        }
        assert_eq!([0, 2].map(|env| draw_with(4, 3, env)), [behind; 2]);
        // Without a red of its own that covers, as none has.
        let mut style = STYLE_NOW;
        style[7] = 0;
        set_style(style);
        assert_eq!(draw(4), DRAWN_RED);
    }

    #[test]
    fn a_style_comes_back_even_if_discord_panics() {
        let _one = discord();
        send(r#"{"id":"4","channel_id":"7"}"#);
        PANICS.set(true);
        assert!(std::panic::catch_unwind(|| draw(4)).is_err());
        PANICS.set(false);
        assert_eq!((unsafe { *style_at() }, SWAPPED.get().is_none()), (STYLE_NOW, true));
    }

    #[test]
    fn bots_are_left_out_unless_wanted() {
        let _one = discord();
        let json = r#"{"id":"4","channel_id":"7"}"#;
        IS_BOT.set(1);
        let before = COUNTS[NOT_LOADED].load(Ordering::Relaxed);
        assert_eq!(send(json).calls, [format!("delete {json}")]);
        assert_eq!(COUNTS[NOT_LOADED].load(Ordering::Relaxed), before, "it was loaded");
        edit_text(4, "one", "two");
        assert_eq!(draw(4), PLAIN);
        assert!(IGNORE_BOTS.set_json(&false.into()));
        edit_text(4, "one", "two");
        let kept = send(json).calls;
        IGNORE_BOTS.reset();
        assert_eq!((texts(4), kept), (vec!["one".into()], vec!["read 7 [4]".into()]));
        // Neither yes nor no.
        IS_BOT.set(2);
        assert_eq!(send(r#"{"id":"6","channel_id":"7"}"#).calls, ["read 7 [6]"]);
    }

    #[test]
    fn an_author_must_be_one() {
        let _one = discord();
        let ignored = |author| {
            let m = Message { _a: [0; 0x1D0], author, text: std::ptr::null(), text_len: 0, id: 4, channel: 7 };
            unsafe { is_ignored(&raw const m as usize) }
        };
        assert!(ignored(author(9, 1)));
        for odd in [std::ptr::null(), 8 as *const Author, unsafe { author(9, 1).byte_add(1) }, author(0, 1), author(9, 0)] {
            assert!(!ignored(odd));
        }
    }

    /// What Discord does after its server confirmed the person's own deletion.
    /// Gives the id that its function gets, which it takes out of the chat.
    fn own(id: u64) -> u64 {
        CALLS.take();
        assert_eq!(unsafe { own_delete(STATE, 0x60, 1, &7, &id, 0x70) }, 5);
        let [call] = &CALLS.take()[..] else { panic!("called once") };
        call.strip_prefix("own 7 ").unwrap().parse().unwrap()
    }

    #[test]
    fn an_own_deleted_message_stays_and_turns_red() {
        let one = discord();
        // The answer to the deletion comes before the event.
        assert_eq!(own(4), NO_MESSAGE);
        assert_eq!(draw(4), DRAWN_RED);
        assert_eq!(send(r#"{"id":"4","channel_id":"7"}"#).calls, ["read 7 [4]"]);
        assert_eq!(draw(4), DRAWN_RED);
        drop(one);
        // And after it.
        let _one = discord();
        send(r#"{"id":"4","channel_id":"7"}"#);
        assert_eq!(own(4), NO_MESSAGE);
        assert_eq!(draw(4), DRAWN_RED);
    }

    /// The person's own message on the screen, deleted by them.
    #[test]
    fn the_log_tells_each_step_of_a_deletion() {
        let told = || TOLD.take();
        let red = Drawn { red: true, texts: 1, colors: [0xDBDE_E1FE, 0xD836_3CFF].map(|c| hsla(c).map(f32::to_bits)) };
        for answer_first in [true, false] {
            let _one = discord();
            assert_eq!(draw(4), PLAIN);
            assert!(told().is_empty(), "nothing is deleted");
            let answer = || assert_eq!((own(4), told()), (NO_MESSAGE, vec!["own deletion confirmed: kept".into()]));
            if answer_first {
                answer();
            }
            send(r#"{"id":"4","channel_id":"7"}"#);
            assert_eq!(told(), ["deletion of 1: 1 kept, 0 by bots, 0 not found, 0 of those drawn before"]);
            if !answer_first {
                answer();
            }
            for _ in 0..3 {
                assert_eq!(draw(4), DRAWN_RED);
            }
            assert_eq!(told(), [red.to_string()], "once, not each time");
            // Without a text it is drawn otherwise, which is said too.
            draw_text(4, 0);
            assert_eq!(told(), ["deleted message drawn: style changed, 0 texts red"]);
            for len in [3, 0, 3, 0] {
                draw_text(4, len);
            }
            assert_eq!(told().len(), MAX_DRAWN as usize - 2);
        }
    }

    #[test]
    fn a_drawing_is_told_in_numbers() {
        let drawn = Drawn { red: true, texts: 1, colors: [[0.6, 0.25, 0.9, 1.0], [0.99, 0.5, 0.0, 1.0]].map(|c| c.map(f32::to_bits)) };
        assert_eq!(drawn.to_string(), "deleted message drawn: style changed, 1 texts red, 0.60 0.25 0.90 1.00 is now 0.99 0.50 0.00 1.00");
    }

    #[test]
    fn the_log_tells_why_a_message_is_not_kept() {
        let _one = discord();
        let told = |json: &str| {
            send(json);
            TOLD.take()
        };
        // On the screen, but Discord does not find it.
        draw(5);
        assert_eq!(told(r#"{"ids":["5","9","6"],"channel_id":"7"}"#), ["deletion of 3: 1 kept, 0 by bots, 2 not found, 1 of those drawn before"]);
        assert_eq!(told("{"), ["deletion: not understood"]);
        IS_BOT.set(1);
        assert_eq!(told(r#"{"id":"4","channel_id":"7"}"#), ["deletion of 1: 0 kept, 1 by bots, 0 not found, 0 of those drawn before"]);
        IS_BOT.set(0);
        own(NO_MESSAGE);
        assert_eq!(TOLD.take(), ["own deletion confirmed: left to Discord"]);
        assert!(LOG_DELETES.set_json(&false.into()));
        let off = told(r#"{"id":"4","channel_id":"7"}"#);
        LOG_DELETES.reset();
        assert_eq!(off, ["deletion: switched off"]);
        assert_eq!(draw_in(6, 3, 0).len(), 3);
        assert_eq!(TOLD.take(), ["deleted message drawn: red behind it, 0 texts red"], "it is not looked at");
        LINES.store(MAX_LINES, Ordering::Relaxed);
        assert!(told("{").is_empty(), "the log stays small");
    }

    #[test]
    fn the_status_has_only_numbers() {
        let _one = discord();
        let before = COUNTS.each_ref().map(|c| c.load(Ordering::Relaxed));
        own(4);
        send(r#"{"id":"4","channel_id":"7"}"#);
        send(r#"{"ids":["1","6","3"],"channel_id":"7"}"#);
        send("{");
        edit_text(8, "one", "two");
        draw(4);
        draw(6);
        draw(8);
        let more: Vec<_> = COUNTS.iter().zip(before).map(|(c, b)| c.load(Ordering::Relaxed) - b).collect();
        assert_eq!(more, [3, 2, 2, 1, 1, 2, 2]);
        COUNTS.iter().zip(1..).for_each(|(c, n)| c.store(n, Ordering::Relaxed));
        assert_eq!(status(), "1 delete events, 2 messages kept, 3 not loaded, 4 own deletions, 5 edits remembered, 6 rows and 7 texts drawn red");
    }

    #[test]
    fn what_is_not_loaded_goes_to_discord() {
        let _one = discord();
        for json in [r#"{"id":"5","channel_id":"7"}"#, r#"{"id":"4","channel_id":"8"}"#, r#"{"id":4}"#, r#"{"id":"4"}"#, r#"{"channel_id":"7"}"#, r#"{"ids":[],"channel_id":"7"}"#, r#"{"ids":["4","x"],"channel_id":"7"}"#, "{", ""] {
            let o = send(json);
            assert_eq!(o.calls, [format!("delete {json}")]);
            assert!(o.changes.is_empty());
        }
        assert_eq!(draw(4), PLAIN);
    }

    #[test]
    fn of_many_only_the_loaded_ones_stay() {
        let _one = discord();
        let o = send(r#"{"ids":["2","4"],"channel_id":"7"}"#);
        assert_eq!(o.calls, ["read 7 [2, 4]"]);
        assert_eq!(o.changes, [&[[0x1C, 7, 2, 0], [0x1C, 7, 4, 0]][..], &READ].concat());
        let o = send(r#"{"ids":["1","6","3"],"channel_id":"7","guild_id":"9"}"#);
        assert_eq!(o.calls, [r#"delete {"channel_id":"7","guild_id":"9","ids":["1","3"]}"#, "read 7 [6]"]);
        assert_eq!(o.changes, [&[[0x1C, 7, 6, 0]][..], &READ].concat());
        assert_eq!([1, 2, 3, 4, 6].map(is_red), [false, true, false, true, true]);
    }

    #[test]
    fn an_error_of_discords_is_passed_on() {
        let _one = discord();
        let o = send_to(r#"{"ids":["1","6"],"channel_id":"7"}"#, 99);
        assert_eq!((o.result, o.changes.len()), (1, 0));
        assert_eq!(draw(6), PLAIN);
    }

    #[test]
    fn only_the_newest_stay_marked() {
        let _one = discord();
        for id in (2..).step_by(2).take(MAX_DELETED + 1) {
            send(&format!(r#"{{"id":"{id}","channel_id":"7"}}"#));
        }
        // The same one again takes no place.
        send(r#"{"id":"4","channel_id":"7"}"#);
        assert_eq!([2, 4, 2 * (MAX_DELETED as u64 + 1)].map(is_red), [false, true, true]);
        assert_eq!(DELETED.lock().unwrap().as_ref().unwrap().of.len(), MAX_DELETED);
    }

    fn is_red(id: u64) -> bool {
        draw(id) == DRAWN_RED
    }

    /// The earlier texts that are shown, each with its mark.
    fn texts(id: u64) -> Vec<String> {
        let written: Vec<String> = draw(id).iter().filter_map(|c| Some(c.strip_prefix("text ")?.split_once(' ').filter(|t| t.0 != "drawn")?.1.to_owned())).collect();
        written.chunks(2).map(|t| {
            assert_eq!(t[1], "(edited)");
            t[0].clone()
        }).collect()
    }

    #[test]
    fn earlier_texts_are_shown_above_dimmed() {
        let _one = discord();
        edit_text(4, "one", "two");
        assert_eq!(
            draw(4),
            [
                "row", "text drawn", "new", "column 12", "new", "gap 14 4", "new", "text 16 one", "child 15 <- 17", "new", "text 19 (edited)", "child 18 <- 20", "child 13 <- 21",
                "child 22 <- 3"
            ]
        );
        assert_eq!(COLORS.take(), [0xAFB1_B4FE, GREY], "80 % as bright");
        let mut light = STYLE_NOW;
        light[3] = 0x2E33_38FF;
        set_style(light);
        draw(4);
        assert_eq!(COLORS.take(), [0x2E33_3880, GREY], "half see-through on a light theme");
        edit_text(4, "two", "three");
        assert_eq!(texts(4), ["one", "two"]);
        assert!(texts(6).is_empty());
        // Both at once.
        send(r#"{"id":"4","channel_id":"7"}"#);
        draw(4);
        assert_eq!(COLORS.take()[0], 0xD836_3C80, "light although it is red now");
        set_style(STYLE_NOW);
        assert_eq!(draw(4)[..3], ["row", "text drawn red", "new"]);
        assert_eq!(COLORS.take()[0], 0xAC2B_30FF);
        // Once, above the text itself.
        EMBED.set(true);
        assert_eq!(texts(4), ["one", "two"]);
    }

    /// The labels of our entries in a menu, and what a click on the nth calls.
    fn menu(entries: fn(&Target) -> Vec<Item>, target: Target, click: Option<usize>) -> (Vec<String>, Vec<String>) {
        CALLS.take();
        let handle = core();
        let items = entries(&Target { client: Some((&raw const handle).cast()), ..target });
        if let Some(Action::Run(run, data)) = click.map(|n| items[n].action.clone()) {
            run(&Click { data, window: std::ptr::null_mut(), app: std::ptr::null_mut() });
        }
        (items.into_iter().map(|i| i.label).collect(), CALLS.take())
    }
    fn of_message(id: u64, click: Option<usize>) -> (Vec<String>, Vec<String>) {
        menu(message_entries, Target { message_id: Some(id), ..Target::default() }, click)
    }
    const ALL: [&str; 3] = ["Toggle Deleted Highlight", "Message Edit History", "Clear Message History"];

    #[test]
    fn the_window_has_a_tab_for_each_version() {
        let _one = discord();
        assert!(History::of(4, 0).is_none());
        // Sent at 2015-01-01 00:00:10 UTC.
        const ID: u64 = 10_000 << 22;
        assert_eq!(sent(ID), 1_420_070_410);
        let before = secs_now();
        for (old, new) in [("one", "two"), ("two", "three"), ("three", "four")] {
            edit_text(ID, old, new);
        }
        known(&EDITED, |all| {
            let e = &all.of[&ID];
            assert_eq!(e.texts[0], Version { text: "one".into(), at: sent(ID) });
            assert!(e.texts[1..].iter().chain([&e.now]).all(|v| (before..=secs_now()).contains(&v.at)));
        });
        let mut history = History::of(ID, secs_now()).unwrap();
        let place = Place { app: std::ptr::null_mut() };
        let texts = |history: &mut History| {
            let s = modal::tests::shown(|d| history.draw(d));
            s.split('"').skip(1).step_by(2).map(str::to_owned).collect::<Vec<_>>()
        };
        let shown = texts(&mut history);
        assert_eq!((shown.len(), shown[0].len(), shown[4].as_str()), (5, "2015/01/01 00:00:10".len(), "four"), "opens with the text of now");
        assert_eq!(history.on(Event::Click([0, 0]), &place), After::Redraw);
        assert_eq!(texts(&mut history)[4], "one");
        for odd in [[4, 0], [u64::MAX, 0], [1, 1]] {
            assert_eq!(history.on(Event::Click(odd), &place), After::Nothing);
        }
        // One underlined tab, although there are two rows.
        assert_eq!(modal::tests::shown(|d| history.draw(d)).matches("ink=c9").count(), 1);
    }

    #[test]
    fn a_version_is_named_by_its_time() {
        let now = secs_now();
        assert_eq!(name(now, now).len(), "12:00:00".len());
        assert_eq!(name(now - 3 * 86_400, now).len(), "2026/12/22 12:00:00".len());
        assert_eq!(name(u64::MAX, now), "Unknown time");
    }

    #[test]
    fn the_options_count_at_once() {
        /// Set until the end of the test.
        struct Set(&'static Opt);
        impl Drop for Set {
            fn drop(&mut self) {
                self.0.reset();
            }
        }
        let set = |opt: &'static Opt, value: Value| {
            assert!(opt.set_json(&value));
            Set(opt)
        };
        let _one = discord();
        send(r#"{"id":"4","channel_id":"7"}"#);
        {
            let _overlay = set(&STYLE, "overlay".into());
            assert_eq!(draw(4), ["row", "text drawn", "bg ed42451f"]);
        }
        let _off = [set(&LOG_DELETES, false.into()), set(&LOG_EDITS, false.into())];
        let json = r#"{"id":"6","channel_id":"7"}"#;
        assert_eq!(send(json).calls, [format!("delete {json}")]);
        assert_eq!(own(8), 8);
        edit_text(10, "one", "two");
        assert_eq!([6, 8, 10].map(draw), [PLAIN; 3]);
        assert_eq!(draw(4), DRAWN_RED, "what is there stays");
    }

    #[test]
    fn a_message_can_be_cleared() {
        let _one = discord();
        assert!(of_message(4, None).0.is_empty(), "nothing to clear");
        edit_text(6, "one", "two");
        let (labels, calls) = of_message(6, Some(1));
        assert_eq!((labels, calls), (ALL[1..].iter().map(|s| s.to_string()).collect(), vec!["own 7 0".into()]), "it is drawn again and stays");
        assert_eq!(draw(6), PLAIN);

        send(r#"{"id":"4","channel_id":"7"}"#);
        edit_text(4, "one", "two");
        let (labels, calls) = of_message(4, Some(2));
        assert_eq!((labels, calls), (ALL.map(String::from).to_vec(), vec!["own 7 4".into()]), "now it goes");
        assert_eq!(draw(4), PLAIN);
        assert!(of_message(4, None).0.is_empty());
        assert!(message_entries(&Target { message_id: Some(4), ..Target::default() }).is_empty());
    }

    #[test]
    fn the_bar_has_a_button_for_messages_with_a_history() {
        unsafe extern "C-unwind" fn window_state(window: *mut c_void, app: *mut c_void) -> *const c_void {
            assert_eq!((window as usize, app as usize), (0x70, 0x80));
            0x90 as _
        }
        unsafe extern "C-unwind" fn store(state: *const c_void) -> *const c_void {
            assert_eq!(state as usize, 0x90);
            Box::leak(Box::new(core())) as *const usize as _
        }
        let _one = discord();
        WINDOW_STATE.store(window_state as WindowState as usize, Ordering::Relaxed);
        STORE.store(store as Store as usize, Ordering::Relaxed);
        let shows = |id| (BUTTON.shows)(&hover_bar::Message { id, may_reply: false });
        assert!(!shows(4));
        send(r#"{"id":"4","channel_id":"7"}"#);
        edit_text(6, "one", "two");
        assert_eq!([4, 6, 8].map(shows), [true, true, false]);
        let click = |message| {
            CALLS.take();
            (BUTTON.action)(&hover_bar::Click { message, pane: [1, 2], window: 0x70 as _, app: 0x80 as _ });
            CALLS.take()
        };
        assert_eq!(click(4), ["own 7 4"], "it goes");
        assert_eq!(click(6), ["own 7 0"], "only its history goes");
        assert!(click(8).is_empty());
        assert_eq!([4, 6, 8].map(shows), [false; 3]);
    }

    #[test]
    fn the_bar_of_a_deleted_message_has_none_of_discords_buttons() {
        // Discord shows a button only if its byte is 1, and reads each one just
        // before it makes that button.
        unsafe extern "C-unwind" fn original(model: *mut u8, style: usize, flag: usize) -> El {
            assert_eq!((style, flag), (7, 0xFF01));
            assert!(!PANICS.get(), "as asked");
            assert_eq!(*model.add(0x67), 1, "whether one may reply is for others");
            AT.iter().filter(|at| *model.add(**at) == 1).for_each(|at| log(format!("{at:x}")));
            5 as El
        }
        let _one = discord();
        BAR.store(original as DrawBar as usize, Ordering::Relaxed);
        let shown = |id: u64| {
            let mut model = [0u64; 0x12];
            let bytes = model.as_mut_ptr() as *mut u8;
            // Not every message may be edited.
            AT.iter().chain(&[0x67]).filter(|at| **at != 0x65).for_each(|at| unsafe { *bytes.add(*at) = 1 });
            model[0x58 / 8] = id;
            let before = model;
            CALLS.take();
            let drawn = std::panic::catch_unwind(AssertUnwindSafe(|| unsafe { bar(model.as_mut_ptr() as *mut u8, 7, 0xFF01) }));
            assert_eq!(model, before, "as it was, also if Discord panics");
            assert!(drawn.map_or(PANICS.get(), |e| e == 5 as El));
            CALLS.take().len()
        };
        assert_eq!(shown(4), 8);
        send(r#"{"id":"4","channel_id":"7"}"#);
        edit_text(6, "one", "two");
        assert_eq!([4, 6, 8, 0].map(shown), [0, 8, 8, 8]);
        PANICS.set(true);
        shown(4);
        PANICS.set(false);
        known(&DELETED, |all| all.remove(|id, _| id == 4));
        assert_eq!(shown(4), 8, "once its history is cleared");
    }

    #[test]
    fn the_entries_look_like_the_originals() {
        let _one = discord();
        for (icon, number) in [(&CLOCK, 136), (&EYE, 287), (&HISTORY, 0xFF00)] {
            icon.store(number + 1, Ordering::Relaxed);
        }
        send(r#"{"id":"4","channel_id":"7"}"#);
        edit_text(4, "one", "two");
        let handle = core();
        let target = Target { message_id: Some(4), channel_id: Some(7), client: Some((&raw const handle).cast()), ..Target::default() };
        let looks = |items: Vec<Item>| items.into_iter().map(|i| (i.label, i.icon, matches!(i.tone, Tone::Red))).collect::<Vec<_>>();
        assert_eq!(looks(message_entries(&target)), [(ALL[0].into(), Some(287), false), (ALL[1].into(), Some(136), false), (ALL[2].into(), Some(0xFF00), true)]);
        assert_eq!(looks(channel_entries(&target)), [("Clear Message Log".into(), None, true)]);
    }

    #[test]
    fn a_deleted_message_can_look_normal() {
        let _one = discord();
        send(r#"{"id":"4","channel_id":"7"}"#);
        assert_eq!(of_message(4, Some(0)).1, ["own 7 0"]);
        assert_eq!((draw(4), draw_text(4, 0)), (PLAIN.map(String::from).to_vec(), vec!["row".into()]));
        // The event comes after the answer, or again.
        assert_eq!(own(4), NO_MESSAGE);
        assert_eq!(draw(4), PLAIN);
        of_message(4, Some(0));
        assert_eq!(draw(4), DRAWN_RED);
        let odd: usize = 0x10;
        assert!(message_entries(&Target { message_id: Some(4), client: Some((&raw const odd).cast()), ..Target::default() }).is_empty(), "no client there");
    }

    #[test]
    fn a_conversation_can_be_cleared() {
        let _one = discord();
        let of_channel = |id, click| menu(channel_entries, Target { channel_id: Some(id), ..Target::default() }, click);
        send(r#"{"ids":["2","4"],"channel_id":"7"}"#);
        edit_text(6, "one", "two");
        assert_eq!(unsafe { own_delete(STATE, 0x60, 1, &8, &10, 0x70) }, 5);
        assert!(of_channel(9, None).0.is_empty());
        let (labels, calls) = of_channel(7, Some(0));
        assert_eq!(labels, ["Clear Message Log"]);
        assert_eq!(calls, ["own 7 2", "own 7 4", "own 7 0"]);
        assert_eq!([2, 4, 6].map(draw), [PLAIN; 3]);
        assert!(is_red(10), "in another channel");
        assert!(of_channel(7, None).0.is_empty());
        assert_eq!(of_channel(8, Some(0)).1, ["own 8 10"]);
    }

    #[test]
    fn what_is_no_edit_is_not_shown() {
        let _one = discord();
        // A link preview, the same text again, not loaded, not understood.
        for json in [r#"{"id":"4","channel_id":"7","embeds":[]}"#, r#"{"id":"4","channel_id":"7","content":"old"}"#, r#"{"id":"5","channel_id":"7","content":"x"}"#, r#"{"id":"4","channel_id":"7","content":null}"#, r#"{"id":4,"channel_id":"7","content":"x"}"#, "{"] {
            edit(json);
        }
        // There was no text, only a picture.
        edit_text(4, "", "new");
        // Another plugin changed it, on this PC only.
        ignore_edit(4, "translated");
        edit_text(4, "old", "translated");
        assert_eq!(draw(4), PLAIN);
        edit_text(4, "translated", "translated 2");
        assert_eq!(texts(4), ["translated"]);
    }

    #[test]
    fn earlier_texts_have_limits() {
        let _one = discord();
        let versions = (1..=MAX_TEXTS + 1).map(|n| n.to_string()).collect::<Vec<_>>();
        for old in &versions {
            edit_text(2, old.clone().leak(), "new");
        }
        assert_eq!(texts(2), versions[1..]);
        edit_text(4, "ä".repeat(MAX_SHOWN + 1).leak(), "x");
        assert_eq!(texts(4), [format!("{}…", "ä".repeat(MAX_SHOWN))]);
        for id in (6..).step_by(2).take(MAX_EDITED - 1) {
            edit_text(id, "a", "b");
        }
        assert!(texts(2).is_empty(), "the oldest is forgotten");
        assert_eq!(texts(4).len(), 1);
        for n in 0..=MAX_OURS {
            ignore_edit(n as u64, "x");
        }
        assert_eq!(OURS.lock().unwrap().len(), MAX_OURS);
    }

    #[test]
    fn a_text_that_cannot_be_one_is_not_read() {
        let mut m = Message { _a: [0; 0x1D0], author: std::ptr::null(), text: std::ptr::null(), text_len: 3, id: 4, channel: 7 };
        TEXT.store(0x1D8, Ordering::Relaxed);
        let read = |m: &Message| unsafe { text_of(m as *const Message as usize) };
        assert_eq!(read(&m), None);
        let bytes = [&[0u8; 16][..], b"ab\xFF"].concat();
        m.text = bytes.as_ptr();
        assert_eq!(read(&m), None);
        m.text_len = 2;
        assert_eq!(read(&m).as_deref(), Some("ab"));
        m.text_len = 1 << 40;
        assert_eq!(read(&m), None);
    }

    #[test]
    fn changes_are_as_large_as_discords() {
        assert_eq!((size_of::<Change>(), size_of::<Changes>(), size_of::<Outcome>()), (0xA8, 0x18, 0x60));
    }

    #[test]
    fn needs_everything_before_it_hooks() {
        let _one = discord();
        let all: Vec<(&str, &[u8])> = MESSAGE_LOGGER.needs.iter().map(|r| (*r, &[][..])).collect();
        let started = |gone: Option<&str>, constants: &[(&str, u32)]| {
            let (mut report, base) = image(&all);
            report.functions.retain(|f| Some(f.name.as_str()) != gone);
            report.constants.extend(constants.iter().map(|(n, v)| (n.to_string(), *v)));
            let whole = || unsafe { *(base as *const [u8; 32 * 64]) };
            let before = whole();
            let result = hook(&Host { report: &report, base });
            (result.is_ok(), whole() != before)
        };
        let numbers = [("history.message_changed", 0x1C), ("history.read_changed", 0x20), ("history.badge_changed", 0x4D), ("history.text", 0x1D8), ("history.text_color", 0x464), ("history.style", 0x1B8), ("names.style_theme", 0x268),
            ("theme.status_danger", 0x9D0), ("theme.text_default", 0xAB4), ("theme.interactive_icon_default", 0x6A0), ("theme.text_strong", 0xAEC), ("theme.text_link", 0xACC),
            ("messages.author", 0x1D0), ("messages.author_id", 0x38), ("people.user_id", 0x28), ("names.bot", 0x82), ("messages.bar_message", 0x58)];
        let numbers: Vec<_> = numbers.into_iter().chain(HIDDEN.into_iter().zip(0x31..)).collect();
        assert_eq!(started(None, &numbers), (true, true));
        for gone in 0..numbers.len() {
            let rest: Vec<_> = numbers.iter().enumerate().filter(|(n, _)| *n != gone).map(|(_, c)| *c).collect();
            assert_eq!(started(None, &rest), (false, false));
        }
        for (name, odd) in [("history.style", 0x1BC), ("history.text_color", 0x2000), ("theme.text_link", 0xACE), ("messages.author", 0x1D4), ("people.user_id", 0x40)] {
            let odd: Vec<_> = numbers.iter().map(|&(n, v)| (n, if n == name { odd } else { v })).collect();
            assert_eq!(started(None, &odd), (false, false), "{name}");
        }
        for role in own_needs() {
            assert_eq!(started(Some(role), &numbers), (false, false), "{role}");
        }
    }

    #[test]
    fn a_colour_is_as_discord_draws_with_it() {
        let near = |color, want: [f32; 4]| {
            let is = hsla(color);
            assert!(is.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-3), "{color:08x}: {is:?}");
        };
        near(0xFF00_00FF, [0.0, 1.0, 0.5, 1.0]);
        near(0x00FF_00FF, [1.0 / 3.0, 1.0, 0.5, 1.0]);
        near(0x0000_FF00, [2.0 / 3.0, 1.0, 0.5, 0.0]);
        near(0xFF00_80FF, [0.9163, 1.0, 0.5, 1.0]);
        near(0xBF40_4080, [0.0, 0.498, 0.5, 0.502]);
        near(0x3300_00FF, [0.0, 1.0, 0.1, 1.0]);
        near(0xFFCC_CCFF, [0.0, 1.0, 0.9, 1.0]);
        assert_eq!([0, 0xFFFF_FFFF, 0x3333_33FF].map(hsla), [[0.0; 4], [0.0, 0.0, 1.0, 1.0], [0.0, 0.0, 0.2, 1.0]]);
    }
}
