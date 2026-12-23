//! PlatformIndicators: which devices someone is online with, next to names in
//! the member list, the chat, the friends list and the direct messages, and as
//! the first badges of a profile.
//!
//! Member list: Discord works out a member's status right before it draws the
//! row. The first hook looks up the status on each platform at that moment,
//! while the table can be read. The icons go in right after the name, before a
//! crown and the like.
//!
//! Discord's own monitor is filled and its phone has a larger screen, so these
//! two are ours: `own_icons` has them, and Discord loads them like its own.
//!
//! Chat: the same in two steps, but what Discord works out for a message is
//! drawn later, so the statuses wait in a table by user.
//!
//! Profile: the badges are drawn while the profile is, which knows whose it is.
//!
//! Friends and direct messages: the icons go right behind the name, deep inside
//! the row. The rows themselves belong to BetterFriendList and PinDMs.
//!
//! Discord draws a place again when something changes that it shows there, and
//! that is not always the status on a device. So we listen for changed statuses
//! and have the windows drawn again if they are about somebody with a name on
//! the screen.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use super::options::Opt;
use super::pin_dms::heading::{self, AnyEl, Div, SetDiv};
use super::{Origin, Plugin};
use crate::host::Host;
use crate::settings::draw::{El, SmolStr};
use crate::shared::events::{self, Event};
use crate::shared::header;
use crate::shared::icon::{Icon, PutIcon};
use crate::shared::later;
use crate::shared::own_icons;
use crate::shared::state::{self, Client};
use crate::shared::theme::{color_offset, Theme};

pub const PLATFORM_INDICATORS: Plugin = Plugin {
    id: "platform-indicators",
    name: "PlatformIndicators",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/platformIndicators", &["kemo", "sunnie", "Nuckyz", "V (Vendicated)"]).and(&Origin::better_discord("https://github.com/Strencher/BetterDiscordStuff", &["Strencher"])),
    description: "Shows next to names which devices someone is online with: computer, browser, phone, console or VR, each in the colour of the status there. In the member list, the chat, profiles, the friends list and direct messages. Not for bots.",
    needs: &[
        "presence.member",
        "presence.entry",
        "presence.row",
        "presence.icon",
        "names.message",
        "names.author",
        "names.profile",
        "names.badges",
        "names.user",
        "names.grow",
        "messages.store",
        "rail.theme",
        "modal.items_center",
        "kit.new",
        "kit.flex",
        "kit.px",
        "kit.gap",
        "kit.child",
        "kit.id",
        "format-bar.tooltip",
        "presence.dm_name",
        "presence.dm_channel",
        "presence.dm_person",
        "presence.friend_row",
        "presence.friend_name",
        "presence.div_min_w_0",
        "presence.refresh",
        "presence.row_name",
        // For `own_icons::files`.
        "own_icons.load",
        "modal.alloc",
        // Those of `heading::Parts`.
        "kit.flex_col",
        "kit.text_style",
        "kit.text_color",
        "kit.text",
        "kit.on_click",
        "lists.div",
        "lists.div_child",
        "lists.div_into",
        "lists.tree",
        "lists.tree_host",
        "lists.interactivity",
        "lists.listener_grow",
        "lists.hovered",
        "lists.event_at",
        "read-state.div_flex",
        "read-state.div_center",
        "modal.width",
        "kit.flex_none",
        // Those of `shared::state`, `shared::events` and `shared::header`.
        "channels.workspace",
        "channels.lock",
        "channels.unlock",
        "media.window_session",
        "media.menu_client",
        "history.dispatch",
        "history.payload",
        "navigation.toolbar",
        "navigation.toolbar_first",
        "navigation.toolbar_button",
        "navigation.toolbar_element",
        "read-state.div_child",
        "app.notify",
    ],
    notice: None,
    options: &[&LIST, &BADGES_ON, &MESSAGES, &FRIENDS, &DMS, &COLOR_MOBILE],
    start,
    status: None,
};

static LIST: Opt = Opt::switch("list", "List", "Show the icons in the member list.", true);
static BADGES_ON: Opt = Opt::switch("badges", "Badges", "Show the icons in profiles, as badges.", true);
static MESSAGES: Opt = Opt::switch("messages", "Messages", "Show the icons in the chat.", true);
static FRIENDS: Opt = Opt::switch("friends", "Friends List", "Show the icons in the friends list.", true);
static DMS: Opt = Opt::switch("dms", "Direct Messages", "Show the icons in the list of direct messages.", true);
static COLOR_MOBILE: Opt =
    Opt::switch("color-mobile", "Color Mobile Indicator", "The phone has the colour of the status. Otherwise it is always green.", true);

/// Computer, phone, browser, console, VR: the order Discord keeps them in.
/// The scanner's name for each, which it only has if Discord has the file; the
/// tooltip; and the name in Discord's events. The first two files are ours.
const ICONS: [(&str, &str, &str, &str); 5] = [
    ("icon.Screen", own_icons::MONITOR.0, "Desktop", "client_status.desktop"),
    ("icon.MobilePhone", own_icons::PHONE.0, "Mobile", "client_status.mobile"),
    ("icon.GlobeEarth", "icons/GlobeEarth.svg", "Web", "client_status.web"),
    ("icon.GameController", "icons/GameController.svg", "Embedded (Console or Game)", "client_status.embedded"),
    ("icon.VrHeadset", "icons/VrHeadset.svg", "VR", "client_status.vr"),
];
const PHONE: usize = 1;
/// The statuses in events, by number.
const STATUSES: [&str; 4] = ["online", "idle", "dnd", "invisible"];
const NONE: u8 = 0xFF;
/// The colours of online, idle, do not disturb, and invisible to others.
const COLORS: [&str; 4] = ["theme.icon_status_online", "theme.icon_status_idle", "theme.icon_status_dnd", "theme.icon_status_offline"];
/// 0 is online; from here on it is offline or not known.
const OFFLINE: u8 = 4;
/// Where `Entry` has the statuses, and `Member` the one that is shown.
const PLATFORMS: usize = 0x10;
const STATUS: usize = 0x2C;
/// The user's id in the ids that `Member` gets, in words.
const USER: usize = 4;
/// Pixels between the icons, and between them and a name in the chat.
const GAP: u8 = 2;
const NAME_GAP: u8 = 4;
/// Sizes of the icons in pixels.
const IN_LIST: f32 = 17.0;
const ELSEWHERE: f32 = 20.0;
/// What a list of badges is made from: the badges, and whether they are shown.
const BADGES: usize = 2;
const SHOWN: usize = 5;
/// More authors than a loaded chat has, and more names than are looked at in a
/// while. Beyond that we start again.
const MOST_AUTHORS: usize = 2000;
const MOST_SHOWN: usize = 10_000;
/// A message's id is right before its author's.
const MESSAGE_ID: usize = 8;
/// In what `FriendName` gets: a pointer to the user's id.
const FRIEND_ID: usize = 1;
/// How soon a changed status is seen at the latest, and how often it can make
/// Discord draw everything again.
const EVERY: Duration = Duration::from_millis(200);

type Statuses = [u8; 5];

/// Works out a member's status: the result, the store, the ids, the context.
type Member = unsafe extern "C-unwind" fn(*mut u8, *const u8, *const u64, *const u8) -> *mut u8;
/// A user's entry in the store, or null.
type Entry = unsafe extern "C-unwind" fn(*const u8, u64) -> *const u8;
/// Draws a row: the element and its name, what to draw, the theme's colours,
/// and two more.
type Row = unsafe extern "C-unwind" fn(*mut El, *const u8, usize, usize, usize) -> *mut El;
/// Works out what a message shows. The seventh has the state, locked.
type Message = unsafe extern "C-unwind" fn(*mut u8, usize, usize, usize, usize, usize, *const u8, usize, usize) -> *mut u8;
/// Draws the author's name: the message as `Message` left it, .., the style;
/// and a text to put before it. Null if there is none.
type Author = unsafe extern "C-unwind" fn(*const [*const u8; 3], usize) -> El;
/// Draws a profile: itself, and a context that starts with the app.
type Profile = unsafe extern "C-unwind" fn(*const u8, *const *mut c_void) -> El;
/// Adds a profile's tag and badges to the list.
type Badges = unsafe extern "C-unwind" fn(*mut List, *const usize) -> usize;
/// A user in the table of them, or null. The same for channels.
type User = unsafe extern "C-unwind" fn(*const u8, *const u64) -> *const u8;
/// Whom a channel is with: 1 and the user's id if it is one person. Rust
/// returns such a pair in rax and rdx.
type OnePerson = unsafe fn(*const u8) -> (u64, u64);
/// Makes the name in a row of the direct messages: out, the channel's id, its
/// name, the name's element (moved), a server tag, the window, the app.
type DmName = unsafe extern "C-unwind" fn(*mut AnyEl, u64, usize, *mut AnyEl, usize, *mut c_void, *mut c_void) -> *mut AnyEl;
/// Draws a friend's row: out, a pointer to the person and more, the window, the
/// app.
type FriendRow = unsafe extern "C-unwind" fn(*mut AnyEl, *const *const u8, *mut c_void, *mut c_void) -> *mut AnyEl;
/// Adds the unique name to the line with the shown one, which it moves.
type FriendName = unsafe extern "C-unwind" fn(*mut Div, *mut Div, *const *const u64) -> *mut Div;
/// Puts the name into the line of a member's row, and returns the line.
type RowName = unsafe extern "C-unwind" fn(El, *const u8) -> El;
/// Has all windows drawn again.
type Refresh = unsafe extern "C-unwind" fn(*mut c_void);

/// Rust's `Vec` as Discord lays it out.
#[repr(C)]
struct List {
    cap: usize,
    ptr: *mut El,
    len: usize,
}

/// What Discord's getter gives; the theme is in it.
#[repr(C)]
struct Themed {
    other: [usize; 2],
    theme: Theme,
}

struct Parts {
    entry: Entry,
    /// Where a row's description has the user's id.
    row_user: usize,
    /// Where a message's has its author's, and a profile the person's.
    message_author: usize,
    profile_user: usize,
    /// Where what `Message` gets has the state, the state has the users, and
    /// a user whether it is a bot.
    message_state: usize,
    users: usize,
    bot: usize,
    /// Where the style of messages has the theme's colours.
    style_theme: usize,
    colors: [usize; 4],
    /// Where the state has the channels, and a friend's row the user's id.
    channels: usize,
    friend_user: usize,
    user: User,
    channel: User,
    person: OnePerson,
    refresh: Refresh,
    narrow: SetDiv,
    rows: heading::Parts,
    store: unsafe extern "C-unwind" fn(*const u8) -> *const usize,
    theme: unsafe extern "C-unwind" fn(*mut c_void) -> *const Themed,
    grow: unsafe extern "C-unwind" fn(*mut List),
    icon: PutIcon,
    new: unsafe extern "C-unwind" fn() -> El,
    flex: unsafe extern "C-unwind" fn(El) -> El,
    center: unsafe extern "C-unwind" fn(El) -> El,
    px: unsafe extern "C-unwind" fn(u8) -> f32,
    gap: unsafe extern "C-unwind" fn(El, f32) -> El,
    child: unsafe extern "C-unwind" fn(El, El) -> El,
    /// Copies the text.
    id: unsafe extern "C-unwind" fn(El, *const u8, usize) -> El,
    /// Moves the text out of the pointer; the rest is 0.
    tooltip: unsafe extern "C-unwind" fn(El, *mut SmolStr, usize, usize, usize) -> El,
}

static PARTS: OnceLock<Parts> = OnceLock::new();
static MEMBER: AtomicUsize = AtomicUsize::new(0);
static ROW: AtomicUsize = AtomicUsize::new(0);
static MESSAGE: AtomicUsize = AtomicUsize::new(0);
static AUTHOR: AtomicUsize = AtomicUsize::new(0);
static PROFILE: AtomicUsize = AtomicUsize::new(0);
static BADGE_LIST: AtomicUsize = AtomicUsize::new(0);
static ROW_NAME: AtomicUsize = AtomicUsize::new(0);
static DM_NAME: AtomicUsize = AtomicUsize::new(0);
static FRIEND_ROW: AtomicUsize = AtomicUsize::new(0);
static FRIEND_NAME: AtomicUsize = AtomicUsize::new(0);

/// The authors of messages who are online.
static AUTHORS: Mutex<BTreeMap<u64, Statuses>> = Mutex::new(BTreeMap::new());
/// Whose devices were looked up, online or not.
static SHOWN_USERS: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());
/// Whether the status of one of them changed since the last drawing.
static CHANGED: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// The member whose row comes next, if there is something to show.
    static NEXT: Cell<Option<(u64, Statuses)>> = const { Cell::new(None) };
    /// The profile that is being drawn: the statuses and their colours.
    static DRAWN: Cell<Option<Profiled>> = const { Cell::new(None) };
    /// The member whose row is being drawn, until the name is in it.
    static MEMBER_ROW: Cell<Option<Profiled>> = const { Cell::new(None) };
    /// The friend whose row is being drawn.
    static FRIEND: Cell<Option<Friend>> = const { Cell::new(None) };
    /// Whether this thread already looks for changes.
    static WATCHED: Cell<bool> = const { Cell::new(false) };
}

type Colors = [u32; 4];

#[derive(Clone, Copy)]
struct Profiled {
    user: u64,
    on: Statuses,
    colors: Colors,
}

#[derive(Clone, Copy)]
struct Friend {
    user: u64,
    on: Statuses,
    colors: Colors,
    window: *mut c_void,
    app: *mut c_void,
}

/// The place of some icons, for their ids: each is there once.
#[derive(Clone, Copy)]
struct Of(&'static str, u64);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// All but the watching for changes.
fn prepare(host: &Host) -> Result<(), String> {
    for (name, ..) in ICONS {
        host.constant(name)?;
    }
    let place = |name: &str, align: usize| {
        let at = host.constant(name)? as usize;
        if at % align != 0 || at > 0x10_000 { Err(format!("{name} is not plausible: {at:#x}")) } else { Ok(at) }
    };
    let mut colors = [0; 4];
    for (color, name) in colors.iter_mut().zip(COLORS) {
        *color = color_offset(name, host.constant(name)?)?;
    }
    state::init_windows(host)?;
    later::init(host);
    let rows = heading::Parts::load(host)?;
    if !rows.has_beside() {
        return Err("a part for rows is missing".into());
    }
    // SAFETY: these are the types of the roles. Plugins start before
    // Discord's own code, and the hooks stay in.
    unsafe {
        let parts = Parts {
            entry: host.call("presence.entry")?,
            row_user: place("presence.row_user", 8)?,
            message_author: place("names.message_author", 8)?,
            profile_user: place("names.profile_user", 8)?,
            message_state: place("names.message_state", 8)?,
            users: place("names.users", 8)?,
            bot: place("names.bot", 1)?,
            style_theme: place("names.style_theme", 8)?,
            colors,
            channels: place("presence.channels", 8)?,
            friend_user: place("presence.friend_user", 8)?,
            user: host.call("names.user")?,
            channel: host.call("presence.dm_channel")?,
            person: host.call("presence.dm_person")?,
            refresh: host.call("presence.refresh")?,
            narrow: host.call("presence.div_min_w_0")?,
            rows,
            store: host.call("messages.store")?,
            theme: host.call("rail.theme")?,
            grow: host.call("names.grow")?,
            icon: host.call("presence.icon")?,
            new: host.call("kit.new")?,
            flex: host.call("kit.flex")?,
            center: host.call("modal.items_center")?,
            px: host.call("kit.px")?,
            gap: host.call("kit.gap")?,
            child: host.call("kit.child")?,
            id: host.call("kit.id")?,
            tooltip: host.call("format-bar.tooltip")?,
        };
        PARTS.set(parts).map_err(|_| "it was started twice")?;
        // Alone, the first hook of each pair changes nothing.
        host.hook("presence.member", member as Member as usize, &MEMBER)?;
        host.hook("presence.row", row as Row as usize, &ROW)?;
        host.hook("presence.row_name", row_name as RowName as usize, &ROW_NAME)?;
        host.hook("names.message", message as Message as usize, &MESSAGE)?;
        host.hook("names.author", author as Author as usize, &AUTHOR)?;
        host.hook("names.profile", profile as Profile as usize, &PROFILE)?;
        host.hook("names.badges", badges as Badges as usize, &BADGE_LIST)?;
        host.hook("presence.dm_name", dm_name as DmName as usize, &DM_NAME)?;
        host.hook("presence.friend_row", friend_row as FriendRow as usize, &FRIEND_ROW)?;
        host.hook("presence.friend_name", friend_name as FriendName as usize, &FRIEND_NAME)?;
    }
    Ok(())
}

fn start(host: &Host) -> Result<(), String> {
    own_icons::files(host)?;
    prepare(host)?;
    header::watch(host)?;
    events::on(host, "PRESENCE_UPDATE", heard)?;
    // The person's own devices.
    events::on(host, "SESSIONS_REPLACE", |_| CHANGED.store(true, Ordering::Release))
}

/// Somebody's status changed. Discord has already applied it.
fn heard(event: &Event) {
    let Some(user) = event.id("user.id").filter(|user| lock(&SHOWN_USERS).contains(user)) else { return };
    if event.at("client_status").is_some() {
        let status = |(.., path): (_, _, _, &str)| event.text(path).and_then(|s| STATUSES.iter().position(|n| *n == s)).map_or(NONE, |n| n as u8);
        remember(user, Some(ICONS.map(status)));
    }
    CHANGED.store(true, Ordering::Release);
}

/// The statuses of someone who writes, for when the name is drawn.
fn remember(user: u64, on: Option<Statuses>) {
    let mut authors = lock(&AUTHORS);
    match on.filter(is_online) {
        Some(on) => {
            if authors.len() >= MOST_AUTHORS {
                authors.clear();
            }
            authors.insert(user, on);
        }
        None => _ = authors.remove(&user),
    }
}

fn is_online(on: &Statuses) -> bool {
    on.iter().any(|&s| s < OFFLINE)
}

/// From the first drawing on, looks for changes now and then. Events arrive on
/// another thread, which must not call Discord.
fn watch(app: Option<*mut c_void>) {
    if let Some(app) = app.filter(|app| !app.is_null() && !WATCHED.replace(true)) {
        later::notify_after(EVERY, look, app, [0; 2]);
    }
}

/// A timer calls this on Discord's UI thread while Discord does nothing else.
unsafe extern "C-unwind" fn look(app: *mut c_void, _: u32, _: u32) {
    if CHANGED.swap(false, Ordering::AcqRel) {
        if let Some(parts) = PARTS.get() {
            // Discord does it at the end of its next update; the second makes
            // sure that there is one.
            (parts.refresh)(app);
            header::redraw();
        }
    }
    later::notify_after(EVERY, look, app, [0; 2]);
}

impl Parts {
    /// Where `user` is online, if anywhere. Not for bots: they have no device.
    ///
    /// # Safety
    ///
    /// `store` must be the state, and locked.
    unsafe fn online(&self, store: *const u8, user: u64) -> Option<Statuses> {
        let known = (self.user)(store.add(self.users), &user);
        if !known.is_null() && *known.add(self.bot) != 0 {
            return None;
        }
        let mut shown = lock(&SHOWN_USERS);
        if shown.len() >= MOST_SHOWN {
            shown.clear();
        }
        shown.insert(user);
        drop(shown);
        let entry = (self.entry)(store, user);
        let on = (!entry.is_null()).then(|| (entry.add(PLATFORMS) as *const Statuses).read())?;
        is_online(&on).then_some(on)
    }

    /// The same for the one person a channel is with, and who that is.
    ///
    /// # Safety
    ///
    /// As for `online`.
    unsafe fn online_in(&self, store: *const u8, channel: u64) -> Option<(u64, Statuses)> {
        let channel = (self.channel)(store.add(self.channels), &channel);
        let (1, user) = (!channel.is_null()).then(|| (self.person)(channel))? else { return None };
        Some((user, self.online(store, user)?))
    }

    unsafe fn app_colors(&self, app: *mut c_void) -> Option<Colors> {
        let themed = (self.theme)(app);
        self.colors(&(!themed.is_null()).then(|| &*themed)?.theme)
    }

    unsafe fn colors(&self, theme: &Theme) -> Option<Colors> {
        let mut colors = [0; 4];
        for (color, at) in colors.iter_mut().zip(self.colors) {
            *color = theme.color(at)?;
        }
        Some(colors)
    }

    /// One icon for each platform the person is online with.
    unsafe fn icons(&self, on: Statuses, colors: Colors, size: f32, Of(place, whose): Of) -> El {
        let mut all = self.line(GAP);
        for (n, (status, (_, file, name, _))) in on.into_iter().zip(ICONS).enumerate().filter(|(_, (s, _))| *s < OFFLINE) {
            let status = if n == PHONE && !COLOR_MOBILE.on() { 0 } else { status };
            let id = format!("ruscord-device-{place}-{whose}-{n}");
            let one = (self.icon)((self.id)((self.new)(), id.as_ptr(), id.len()), &mut Icon::new(file, colors[status as usize], size));
            all = (self.child)(all, (self.tooltip)(one, &mut SmolStr::new(name), 0, 0, 0));
        }
        all
    }

    unsafe fn line(&self, gap: u8) -> El {
        (self.gap)((self.center)((self.flex)((self.new)())), (self.px)(gap))
    }

    /// The icons with a little room before them, for behind a name in a row.
    unsafe fn behind(&self, on: Statuses, colors: Colors, of: Of) -> El {
        (self.child)((self.child)(self.line(NAME_GAP), (self.new)()), self.icons(on, colors, IN_LIST, of))
    }
}

/// Discord holds the store's lock for reading while this runs.
unsafe extern "C-unwind" fn member(out: *mut u8, store: *const u8, ids: *const u64, cx: *const u8) -> *mut u8 {
    let original: Member = std::mem::transmute(MEMBER.load(Ordering::Acquire));
    let user = ids.add(USER).read();
    let result = original(out, store, ids, cx);
    // Discord also says offline when it hides the status from the person.
    let parts = PARTS.get().filter(|_| LIST.on() && *out.add(STATUS) < OFFLINE);
    NEXT.set(parts.and_then(|parts| Some((user, parts.online(store, user)?))));
    result
}

unsafe extern "C-unwind" fn row(out: *mut El, model: *const u8, theme: usize, a4: usize, a5: usize) -> *mut El {
    let original: Row = std::mem::transmute(ROW.load(Ordering::Acquire));
    watch(header::app());
    // The original takes the model apart.
    let next = NEXT.take();
    let found = PARTS.get().zip(next).filter(|(parts, (user, _))| (model.add(parts.row_user) as *const u64).read() == *user);
    let found = found.and_then(|(parts, (user, on))| Some(Profiled { user, on, colors: parts.colors(&Theme::new(0, theme))? }));
    /// Also when the original unwinds.
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            MEMBER_ROW.set(None);
        }
    }
    MEMBER_ROW.set(found);
    let _clear = Clear;
    original(out, model, theme, a4, a5)
}

/// Whatever Discord shows behind the name comes after this. The line has a gap
/// between its parts.
unsafe extern "C-unwind" fn row_name(line: El, what: *const u8) -> El {
    let original: RowName = std::mem::transmute(ROW_NAME.load(Ordering::Acquire));
    let found = PARTS.get().zip(MEMBER_ROW.take());
    let line = original(line, what);
    match found.filter(|_| !line.is_null()) {
        Some((parts, Profiled { user, on, colors })) => (parts.child)(line, parts.icons(on, colors, IN_LIST, Of("member", user))),
        None => line,
    }
}

/// Discord holds the state's lock for reading while this runs, too.
#[allow(clippy::too_many_arguments)]
unsafe extern "C-unwind" fn message(
    out: *mut u8, a2: usize, a3: usize, a4: usize, a5: usize, a6: usize, cx: *const u8, a8: usize, a9: usize,
) -> *mut u8 {
    let original: Message = std::mem::transmute(MESSAGE.load(Ordering::Acquire));
    let result = original(out, a2, a3, a4, a5, a6, cx, a8, a9);
    let Some(parts) = PARTS.get() else { return result };
    let store = (cx.add(parts.message_state) as *const *const u8).read();
    if !store.is_null() {
        let user = (out.add(parts.message_author) as *const u64).read();
        remember(user, parts.online(store, user));
    }
    result
}

unsafe extern "C-unwind" fn author(what: *const [*const u8; 3], before: usize) -> El {
    let original: Author = std::mem::transmute(AUTHOR.load(Ordering::Acquire));
    let [model, _, style] = what.read();
    watch(header::app());
    let found = PARTS.get().filter(|_| MESSAGES.on()).and_then(|parts| {
        let user = (model.add(parts.message_author) as *const u64).read();
        let message = (model.add(parts.message_author - MESSAGE_ID) as *const u64).read();
        let on = *lock(&AUTHORS).get(&user)?;
        Some((parts, on, parts.colors(&Theme::new(0, style as usize + parts.style_theme))?, message))
    });
    let name = original(what, before);
    match found.filter(|_| !name.is_null()) {
        Some((parts, on, colors, message)) => {
            (parts.child)((parts.child)(parts.line(NAME_GAP), name), parts.icons(on, colors, ELSEWHERE, Of("chat", message)))
        }
        None => name,
    }
}

unsafe extern "C-unwind" fn profile(view: *const u8, cx: *const *mut c_void) -> El {
    let original: Profile = std::mem::transmute(PROFILE.load(Ordering::Acquire));
    watch(Some(*cx));
    let found = PARTS.get().filter(|_| BADGES_ON.on()).and_then(|parts| {
        let user = (view.add(parts.profile_user) as *const u64).read();
        let client = Client::of_handle((parts.store)(view))?;
        let on = state::read(client, |s| parts.online(s.address(), user))??;
        Some(Profiled { user, on, colors: parts.app_colors(*cx)? })
    });
    /// Also when the original unwinds.
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            DRAWN.set(None);
        }
    }
    DRAWN.set(found);
    let _clear = Clear;
    original(view, cx)
}

unsafe extern "C-unwind" fn badges(list: *mut List, what: *const usize) -> usize {
    let original: Badges = std::mem::transmute(BADGE_LIST.load(Ordering::Acquire));
    // The original takes it apart.
    let some = *what.add(BADGES) != 0 && *what.add(SHOWN) != 0;
    let before = (*list).len;
    let result = original(list, what);
    let Some((parts, Profiled { user, on, colors })) = PARTS.get().zip(DRAWN.take()) else { return result };
    let icons = parts.icons(on, colors, ELSEWHERE, Of("profile", user));
    if (*list).len == (*list).cap {
        (parts.grow)(list);
    }
    let List { ptr, len, .. } = *list;
    ptr.add(len).write(icons);
    (*list).len = len + 1;
    // Discord's badges are the last it added; ours come before them.
    if some && len > before {
        std::ptr::swap(ptr.add(len - 1), ptr.add(len));
    }
    result
}

/// Discord does not hold the state's lock here: it takes it itself while it
/// draws such a row, and gives it back before.
unsafe extern "C-unwind" fn dm_name(
    out: *mut AnyEl, channel: u64, name: usize, el: *mut AnyEl, tag: usize, window: *mut c_void, app: *mut c_void,
) -> *mut AnyEl {
    let original: DmName = std::mem::transmute(DM_NAME.load(Ordering::Acquire));
    watch(Some(app));
    let found = PARTS.get().filter(|_| DMS.on()).and_then(|parts| {
        let (user, on) = state::read(Client::of_window(window, app)?, |s| parts.online_in(s.address(), channel))??;
        Some((parts, on, parts.app_colors(app)?, user))
    });
    let Some((parts, on, colors, user)) = found else { return original(out, channel, name, el, tag, window, app) };
    let icons = parts.behind(on, colors, Of("dm", user));
    // Discord gives the element away here, so it does not drop it.
    let mut both = MaybeUninit::new(parts.rows.behind(el.read(), parts.narrow, icons, heading::keep(format!("ruscord-devices-dm-{user}")), window, app));
    original(out, channel, name, both.as_mut_ptr(), tag, window, app)
}

/// Nor here: the row takes the lock itself, too.
unsafe extern "C-unwind" fn friend_row(out: *mut AnyEl, person: *const *const u8, window: *mut c_void, app: *mut c_void) -> *mut AnyEl {
    let original: FriendRow = std::mem::transmute(FRIEND_ROW.load(Ordering::Acquire));
    watch(Some(app));
    let found = PARTS.get().filter(|_| FRIENDS.on()).and_then(|parts| {
        let user = ((*person).add(parts.friend_user) as *const u64).read();
        let on = state::read(Client::of_window(window, app)?, |s| parts.online(s.address(), user))??;
        Some(Friend { user, on, colors: parts.app_colors(app)?, window, app })
    });
    /// Also when the original unwinds.
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            FRIEND.set(None);
        }
    }
    FRIEND.set(found);
    let _clear = Clear;
    original(out, person, window, app)
}

/// The unique name appears behind the icons when the pointer is on the row.
unsafe extern "C-unwind" fn friend_name(out: *mut Div, line: *mut Div, about: *const *const u64) -> *mut Div {
    let original: FriendName = std::mem::transmute(FRIEND_NAME.load(Ordering::Acquire));
    let found = PARTS.get().zip(FRIEND.take()).filter(|(_, f)| **about.add(FRIEND_ID) == f.user);
    let Some((parts, Friend { user, on, colors, window, app })) = found else { return original(out, line, about) };
    let icons = parts.behind(on, colors, Of("friend", user));
    let mut line = MaybeUninit::new(parts.rows.with_last(line, icons, heading::keep(format!("ruscord-devices-friend-{user}")), window, app));
    original(out, line.as_mut_ptr(), about)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::pin_dms::heading::testing as texts;
    use super::super::{better_friend_list, pin_dms};
    use crate::host::testing::image;
    use crate::shared::state::testing as fakes;

    /// What our fakes make instead of Discord's elements.
    #[derive(Default)]
    struct Node {
        name: String,
        /// What Discord knows it by, and its tooltip.
        about: String,
        children: Vec<Node>,
    }

    impl Node {
        fn said(&self) -> String {
            let children: Vec<_> = self.children.iter().map(Node::said).collect();
            let name = format!("{}{}", self.name, self.about);
            if children.is_empty() { name } else { format!("{name}[{}]", children.join(" ")) }
        }
    }

    thread_local! {
        /// How many elements there are: each is used once, and none is lost.
        static ALIVE: Cell<isize> = const { Cell::new(0) };
        static THEMED: Cell<usize> = const { Cell::new(0) };
        static REFRESHED: Cell<usize> = const { Cell::new(0) };
    }

    unsafe fn take(el: El) -> Node {
        ALIVE.set(ALIVE.get() - 1);
        *Box::from_raw(el as *mut Node)
    }

    fn give(node: Node) -> El {
        ALIVE.set(ALIVE.get() + 1);
        Box::into_raw(Box::new(node)) as El
    }

    fn named(name: &str) -> El {
        give(Node { name: name.into(), ..Node::default() })
    }

    unsafe fn and(el: El, more: String) -> El {
        let mut node = take(el);
        node.name += &more;
        give(node)
    }

    unsafe extern "C-unwind" fn new() -> El {
        named("")
    }
    unsafe extern "C-unwind" fn flex(el: El) -> El {
        and(el, "flex".into())
    }
    unsafe extern "C-unwind" fn center(el: El) -> El {
        and(el, " center".into())
    }
    unsafe extern "C-unwind" fn px(n: u8) -> f32 {
        n as f32 * 2.0
    }
    unsafe extern "C-unwind" fn gap(el: El, gap: f32) -> El {
        and(el, format!(" gap {gap}"))
    }
    unsafe extern "C-unwind" fn child(el: El, child: El) -> El {
        let mut node = take(el);
        node.children.push(take(child));
        give(node)
    }
    unsafe extern "C-unwind" fn icon(el: El, icon: *mut Icon) -> El {
        let bytes = &*(icon as *const [u8; 0x38]);
        let word = |at: usize| usize::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let half = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        assert_eq!((word(0), half(8), bytes[0x10]), (0, 1, 0x18), "a colour, and a text that is never freed");
        assert_eq!(bytes[0x2C..0x32], [0, 0, 0, 0, 0, 2]);
        let file = std::str::from_utf8(std::slice::from_raw_parts(word(0x18) as *const u8, word(0x20))).unwrap();
        let name = file.strip_prefix("icons/").and_then(|f| f.strip_suffix(".svg")).unwrap();
        child(el, named(&format!("{name}-{}-{:X}", f32::from_bits(half(0x28)), half(0xC))))
    }

    unsafe extern "C-unwind" fn id(el: El, text: *const u8, len: usize) -> El {
        let mut node = take(el);
        node.about += &format!("#{}", std::str::from_utf8(std::slice::from_raw_parts(text, len)).unwrap());
        give(node)
    }
    unsafe extern "C-unwind" fn tooltip(el: El, text: *mut SmolStr, a: usize, b: usize, c: usize) -> El {
        assert_eq!([a, b, c], [0; 3]);
        let [tag, text, len] = *(text as *const [usize; 3]);
        assert_eq!(tag as u8, 0x18, "a text that is never freed");
        let mut node = take(el);
        assert!(!node.about.is_empty(), "Discord shows tooltips only for what has an id");
        node.about += &format!(" '{}'", std::str::from_utf8(std::slice::from_raw_parts(text as *const u8, len)).unwrap());
        give(node)
    }

    /// The first word is the element; the others show that it was moved whole.
    unsafe fn whole<T>(el: El) -> T {
        let mut words = [0usize; 0x20];
        words.iter_mut().enumerate().for_each(|(n, w)| *w = n);
        words[0] = el as usize;
        assert!(size_of::<T>() <= size_of_val(&words));
        words.as_ptr().cast::<T>().read()
    }
    /// Takes it out, so that a second time is seen.
    unsafe fn unpack<T>(from: *mut T) -> El {
        let words = std::slice::from_raw_parts_mut(from as *mut usize, size_of::<T>() / 8);
        assert!(words.iter().enumerate().skip(1).all(|(n, w)| n == *w), "moved whole, and once");
        words[1] = 0;
        words[0] as El
    }

    unsafe extern "C-unwind" fn div(out: *mut Div, _place: *const c_void) -> *mut Div {
        out.write(whole(named("div")));
        out
    }
    unsafe fn set(out: *mut Div, div: *mut Div, what: &str) -> *mut Div {
        assert_ne!(out, div);
        out.write(whole(and(unpack(div), what.into())));
        out
    }
    unsafe extern "C-unwind" fn div_flex(out: *mut Div, div: *mut Div) -> *mut Div {
        set(out, div, " flex")
    }
    unsafe extern "C-unwind" fn div_center(out: *mut Div, div: *mut Div) -> *mut Div {
        set(out, div, " center")
    }
    unsafe extern "C-unwind" fn div_narrow(out: *mut Div, div: *mut Div) -> *mut Div {
        set(out, div, " narrow")
    }
    unsafe extern "C-unwind" fn div_child(out: *mut Div, div: *mut Div, one: *mut AnyEl) -> *mut Div {
        assert_ne!(out, div);
        out.write(whole(child(unpack(div), unpack(one))));
        out
    }
    unsafe extern "C-unwind" fn div_into(out: *mut AnyEl, div: *mut Div) -> *mut AnyEl {
        out.write(whole(unpack(div)));
        out
    }
    type Tree = [usize; 0x20];
    unsafe extern "C-unwind" fn tree(out: *mut Tree, el: El) -> *mut Tree {
        out.write(whole(el));
        out
    }
    unsafe extern "C-unwind" fn tree_host(
        out: *mut AnyEl, tree: *mut Tree, key: *const [usize; 4], listener: *const AtomicUsize, clicked: *const [usize; 3], window: *mut c_void, app: *mut c_void,
    ) -> *mut AnyEl {
        assert!(!window.is_null() && app as usize == 0x55);
        assert_eq!(*clicked, [0, 8, 8], "nothing to drop");
        assert!((*listener).fetch_sub(1, Ordering::Relaxed) >= 2, "Discord must never free it");
        let [kind, tag, text, len] = *key;
        assert_eq!((kind as u8, tag as u8), (2, 0x18));
        let key = std::str::from_utf8(std::slice::from_raw_parts(text as *const u8, len)).unwrap();
        out.write(whole(child(named(&format!("host {key}")), unpack(tree))));
        out
    }
    unsafe extern "C-unwind" fn refresh(app: *mut c_void) {
        assert_eq!(app as usize, 0x55);
        REFRESHED.set(REFRESHED.get() + 1);
    }
    /// Only that it is there: the icons do without it.
    unsafe extern "C-unwind" fn unused() {
        unreachable!()
    }

    /// Channel 100 + n is with user n, 200 with more people.
    unsafe extern "C-unwind" fn channel(channels: *const u8, id: *const u64) -> *const u8 {
        assert!(!channels.is_null());
        static WITH: [u64; 100] = {
            let mut all = [0; 100];
            let mut n = 0;
            while n < 100 {
                all[n] = n as u64;
                n += 1;
            }
            all
        };
        static MANY: u64 = u64::MAX;
        match *id {
            n @ 100..200 => &raw const WITH[n as usize - 100] as *const u8,
            200 => &raw const MANY as *const u8,
            _ => std::ptr::null(),
        }
    }
    unsafe fn person(channel: *const u8) -> (u64, u64) {
        match *(channel as *const u64) {
            u64::MAX => (0, 0x7777),
            user => (1, user),
        }
    }

    unsafe extern "C-unwind" fn fake_dm_name(
        out: *mut AnyEl, channel: u64, name: usize, el: *mut AnyEl, tag: usize, window: *mut c_void, app: *mut c_void,
    ) -> *mut AnyEl {
        assert_eq!((name, tag, app as usize), (3, 5, 0x55));
        assert!(!window.is_null());
        out.write(whole(child(named(&format!("dm {channel}")), unpack(el))));
        out
    }

    const FRIEND_USER: usize = 0x18;
    /// Its person says whose name it draws, and how often.
    unsafe extern "C-unwind" fn fake_friend_row(out: *mut AnyEl, person: *const *const u8, _window: *mut c_void, app: *mut c_void) -> *mut AnyEl {
        assert_eq!(app as usize, 0x55);
        let [user, times] = *((*person).add(FRIEND_USER + 8) as *const [u64; 2]);
        let draw: FriendName = std::mem::transmute(FRIEND_NAME_AT.load(Ordering::Relaxed));
        let mut row = named("friend");
        for _ in 0..times {
            let (mut line, mut named_line) = (MaybeUninit::new(whole::<Div>(named("name"))), MaybeUninit::uninit());
            let hovered = false;
            let about = [&raw const hovered as *const u64, &raw const user];
            draw(named_line.as_mut_ptr(), line.as_mut_ptr(), about.as_ptr());
            row = child(row, unpack(named_line.as_mut_ptr()));
        }
        out.write(whole(row));
        out
    }
    static FRIEND_NAME_AT: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C-unwind" fn fake_friend_name(out: *mut Div, line: *mut Div, about: *const *const u64) -> *mut Div {
        assert!(!(**about.cast::<*const bool>()));
        set(out, line, " @unique")
    }

    /// The icons of `who`: for each its number and colour.
    fn icons(place: &str, who: u64, size: u32, all: &[(usize, u32)]) -> String {
        const NAMES: [(&str, &str); 5] =
            [("ruscord-monitor", "Desktop"), ("ruscord-phone", "Mobile"), ("GlobeEarth", "Web"), ("GameController", "Embedded (Console or Game)"), ("VrHeadset", "VR")];
        let one = |&(n, color): &(usize, u32)| format!("#ruscord-device-{place}-{who}-{n} '{}'[{}-{size}-{color:X}]", NAMES[n].1, NAMES[n].0);
        format!("flex center gap 4[{}]", all.iter().map(one).collect::<Vec<_>>().join(" "))
    }

    /// An entry in the state.
    #[repr(C)]
    struct FakeEntry {
        id: u64,
        other: u64,
        on: Statuses,
    }

    static STORE: [FakeEntry; 5] = [
        FakeEntry { id: 10, other: 9, on: [0, 4, 0xFF, 0xFF, 0xFF] },
        FakeEntry { id: 11, other: 9, on: [1, 2, 3, 0, 0] },
        FakeEntry { id: 12, other: 9, on: [0xFF; 5] },
        FakeEntry { id: 13, other: 9, on: [4, 0, 4, 4, 4] },
        FakeEntry { id: 14, other: 9, on: [0, 4, 4, 4, 4] },
    ];
    const BOT: u64 = 14;
    const USERS: usize = 0x90;
    const IS_BOT: usize = 2;

    unsafe extern "C-unwind" fn entry(store: *const u8, user: u64) -> *const u8 {
        assert!(!store.is_null());
        STORE.iter().find(|e| e.id == user).map_or(std::ptr::null(), |e| e as *const FakeEntry as *const u8)
    }

    /// Discord does not know everyone.
    unsafe extern "C-unwind" fn user(users: *const u8, id: *const u64) -> *const u8 {
        assert!(!users.is_null());
        match *id {
            10 => [1, 1, 0].as_ptr(),
            BOT => [0, 0, 1].as_ptr(),
            _ => std::ptr::null(),
        }
    }

    /// The context says which status is shown.
    unsafe extern "C-unwind" fn fake_member(out: *mut u8, _store: *const u8, _ids: *const u64, cx: *const u8) -> *mut u8 {
        (out as *mut [u8; 0x30]).write([7; 0x30]);
        *out.add(0x2C) = *cx;
        out
    }

    const MODEL_USER: usize = 0x1A0;

    unsafe extern "C-unwind" fn fake_row(out: *mut El, model: *const u8, _theme: usize, a4: usize, a5: usize) -> *mut El {
        // The model is gone afterwards.
        (model.add(MODEL_USER) as *mut u64).write(u64::MAX);
        let el = if a4 == 0 {
            std::ptr::null_mut()
        } else {
            let name: RowName = std::mem::transmute(ROW_NAME_AT.load(Ordering::Relaxed));
            child(name(named(&format!("row {a4} {a5}")), 0x66 as *const u8), named("crown"))
        };
        (out as *mut [usize; 4]).write([el as usize, 21, 22, 23]);
        out
    }

    static ROW_NAME_AT: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C-unwind" fn fake_row_name(line: El, what: *const u8) -> El {
        assert_eq!(what as usize, 0x66);
        child(line, named("name"))
    }

    const AUTHOR_AT: usize = 0x18;
    const STATE_AT: usize = 0x10;

    /// The second is the author.
    #[allow(clippy::too_many_arguments)]
    unsafe extern "C-unwind" fn fake_message(
        out: *mut u8, a2: usize, a3: usize, a4: usize, a5: usize, a6: usize, _cx: *const u8, a8: usize, a9: usize,
    ) -> *mut u8 {
        assert_eq!([a3, a4, a5, a6, a8, a9], [3, 4, 5, 6, 8, 9]);
        (out.add(AUTHOR_AT) as *mut u64).write(a2 as u64);
        out
    }

    unsafe extern "C-unwind" fn fake_author(what: *const [*const u8; 3], before: usize) -> El {
        (((*what)[0].add(AUTHOR_AT)) as *mut u64).write(u64::MAX);
        if before == 0 { std::ptr::null_mut() } else { named("name") }
    }

    const PROFILE_USER: usize = 0x28;
    /// How a profile draws its badges: whether it has a tag, badges, and room.
    #[derive(Clone, Copy)]
    struct Card {
        tag: bool,
        badges: bool,
        room: usize,
        times: usize,
    }

    /// Behind the user's id is the card.
    unsafe extern "C-unwind" fn fake_profile(view: *const u8, _cx: *const *mut c_void) -> El {
        let card = *(view.add(PROFILE_USER + 8) as *const &Card).read();
        let all = named("card");
        let mut all = take(all);
        for _ in 0..card.times {
            let mut els: Vec<El> = Vec::with_capacity(card.room);
            let mut list = List { cap: els.capacity(), ptr: els.as_mut_ptr(), len: 0 };
            std::mem::forget(els);
            let what = [card.tag as usize, 1, card.badges as usize, 0, 0, card.badges as usize];
            let find: Badges = std::mem::transmute(BADGES_AT.load(Ordering::Relaxed));
            assert_eq!(find(&mut list, what.as_ptr()), 77);
            for el in Vec::from_raw_parts(list.ptr, list.len, list.cap) {
                all.children.push(take(el));
            }
        }
        give(all)
    }
    static BADGES_AT: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C-unwind" fn fake_badges(list: *mut List, what: *const usize) -> usize {
        let mut els = Vec::from_raw_parts((*list).ptr, (*list).len, (*list).cap);
        let what = &mut *(what as *mut [usize; 6]);
        els.extend((what[0] == 1).then(|| named("tag")));
        els.extend((what[2] != 0 && what[5] != 0).then(|| named("badges")));
        *what = [9; 6];
        *list = List { cap: els.capacity(), ptr: els.as_mut_ptr(), len: els.len() };
        std::mem::forget(els);
        77
    }

    unsafe extern "C-unwind" fn grow(list: *mut List) {
        assert_eq!((*list).len, (*list).cap, "only when it is full");
        let mut els = Vec::from_raw_parts((*list).ptr, (*list).len, (*list).cap);
        els.reserve(1);
        *list = List { cap: els.capacity(), ptr: els.as_mut_ptr(), len: els.len() };
        std::mem::forget(els);
    }

    unsafe extern "C-unwind" fn store(view: *const u8) -> *const usize {
        view.add(8).cast()
    }
    unsafe extern "C-unwind" fn themed(app: *mut c_void) -> *const Themed {
        assert_eq!(app as usize, 0x55);
        THEMED.get() as *const Themed
    }

    /// `mov rax,to; nop; jmp rax`
    fn jump(to: usize) -> Vec<u8> {
        [&[0x48, 0xB8][..], &to.to_le_bytes(), &[0x0F, 0x1F, 0x40, 0, 0xFF, 0xE0]].concat()
    }

    /// Online, idle, do not disturb, offline: in the order of their names.
    static THEME: [u32; 6] = [9, 9, 0xD, 0x1D, 0xF, 0x0];

    struct Discord {
        member: Member,
        row: Row,
        message: Message,
        author: Author,
        profile: Profile,
        dm: DmName,
        friend: FriendRow,
    }

    /// The id of a message.
    const MESSAGE: u64 = 77;

    /// A window in which Discord's state is.
    fn window() -> *mut c_void {
        fakes::target(None, &[]).client.unwrap().wrapping_byte_sub(0x18).cast_mut().cast()
    }
    const APP: *mut c_void = 0x55 as *mut c_void;

    /// Takes an element's words, and checks that no other is left.
    fn said(el: El) -> Option<String> {
        let said = (!el.is_null()).then(|| unsafe { take(el) }.said());
        assert_eq!(ALIVE.get(), 0, "elements that nobody has");
        said
    }

    impl Discord {
        fn status(&self, user: u64, shown: u8) {
            let (mut out, ids) = ([0u8; 0x30], [1, 2, 3, 4, user]);
            let result = unsafe { (self.member)(out.as_mut_ptr(), STORE.as_ptr() as *const u8, ids.as_ptr(), &shown) };
            assert_eq!(result, out.as_mut_ptr());
            let mut want = [7; 0x30];
            want[0x2C] = shown;
            assert_eq!(out, want, "Discord's result stays as it is");
        }

        fn row(&self, user: u64, a4: usize, theme: usize) -> Option<String> {
            let mut model = [0u64; 0x40];
            model[MODEL_USER / 8] = user;
            let mut out = [std::ptr::null_mut(); 4];
            let result = unsafe { (self.row)(out.as_mut_ptr(), model.as_mut_ptr() as *const u8, theme, a4, 6) };
            assert_eq!(result, out.as_mut_ptr());
            assert_eq!(out[1..].iter().map(|&w| w as usize).collect::<Vec<_>>(), [21, 22, 23]);
            said(out[0])
        }

        fn message(&self, user: u64, state: *const u8) {
            let (mut out, cx) = ([0u64; 8], [std::ptr::null(), std::ptr::null(), state]);
            let result = unsafe { (self.message)(out.as_mut_ptr().cast(), user as usize, 3, 4, 5, 6, cx.as_ptr().cast(), 8, 9) };
            assert_eq!(result, out.as_mut_ptr().cast());
        }

        fn author(&self, user: u64, before: usize) -> Option<String> {
            let mut model = [0u64; 8];
            model[AUTHOR_AT / 8 - 1] = MESSAGE;
            model[AUTHOR_AT / 8] = user;
            // The theme is in the style, 8 bytes behind its start.
            let mut style = [0u32; 8];
            style[2..].copy_from_slice(&THEME);
            let what = [model.as_mut_ptr() as *const u8, std::ptr::null(), style.as_ptr().cast()];
            said(unsafe { (self.author)(&what, before) })
        }

        fn profile(&self, user: u64, card: Card) -> String {
            let client = fakes::target(None, &[]).client.unwrap();
            let view = [0, unsafe { *(client as *const usize) }, 0, 0, 0, user as usize, &card as *const Card as usize];
            let cx = [0x55 as *mut c_void];
            let said = said(unsafe { (self.profile)(view.as_ptr().cast(), cx.as_ptr()) }).unwrap();
            assert!(DRAWN.take().is_none(), "nothing is left for the next one");
            said
        }

        fn dm(&self, channel: u64) -> String {
            unsafe {
                let (mut out, mut name) = (MaybeUninit::uninit(), MaybeUninit::new(whole::<AnyEl>(named("name"))));
                assert_eq!((self.dm)(out.as_mut_ptr(), channel, 3, name.as_mut_ptr(), 5, window(), APP), out.as_mut_ptr());
                said(unpack(out.as_mut_ptr())).unwrap()
            }
        }

        fn friend(&self, user: u64, names: u64, named: u64) -> String {
            unsafe {
                let record = [0, 0, 0, user, named, names];
                let (mut out, person) = (MaybeUninit::uninit(), [record.as_ptr() as *const u8, std::ptr::null()]);
                assert_eq!((self.friend)(out.as_mut_ptr(), person.as_ptr(), window(), APP), out.as_mut_ptr());
                assert!(FRIEND.take().is_none(), "nothing is left for the next one");
                said(unpack(out.as_mut_ptr())).unwrap()
            }
        }
    }

    #[test]
    fn names_get_an_icon_for_each_platform() {
        // First, because it sets up the same functions for all tests.
        fakes::init_fakes();
        let fakes: [(&str, *const ()); 50] = [
            ("presence.row_name", fake_row_name as *const ()),
            // Not in a test: `own_icons` has its own.
            ("own_icons.load", unused as *const ()),
            ("modal.alloc", unused as *const ()),
            ("presence.member", fake_member as *const ()),
            ("presence.row", fake_row as *const ()),
            ("names.message", fake_message as *const ()),
            ("names.author", fake_author as *const ()),
            ("names.profile", fake_profile as *const ()),
            ("names.badges", fake_badges as *const ()),
            ("presence.entry", entry as *const ()),
            ("presence.icon", icon as *const ()),
            ("names.user", user as *const ()),
            ("names.grow", grow as *const ()),
            ("messages.store", store as *const ()),
            ("rail.theme", themed as *const ()),
            ("modal.items_center", center as *const ()),
            ("kit.new", new as *const ()),
            ("kit.flex", flex as *const ()),
            ("kit.px", px as *const ()),
            ("kit.gap", gap as *const ()),
            ("kit.child", child as *const ()),
            ("kit.id", id as *const ()),
            ("format-bar.tooltip", tooltip as *const ()),
            ("presence.dm_name", fake_dm_name as *const ()),
            ("presence.dm_channel", channel as *const ()),
            ("presence.dm_person", person as *const ()),
            ("presence.friend_row", fake_friend_row as *const ()),
            ("presence.friend_name", fake_friend_name as *const ()),
            ("presence.div_min_w_0", div_narrow as *const ()),
            ("presence.refresh", refresh as *const ()),
            ("lists.div", div as *const ()),
            ("lists.div_child", div_child as *const ()),
            ("lists.div_into", div_into as *const ()),
            ("lists.tree", tree as *const ()),
            ("lists.tree_host", tree_host as *const ()),
            ("read-state.div_flex", div_flex as *const ()),
            ("read-state.div_center", div_center as *const ()),
            ("modal.width", unused as *const ()),
            ("kit.flex_none", unused as *const ()),
            ("kit.flex_col", unused as *const ()),
            ("kit.text_style", unused as *const ()),
            ("kit.text_color", unused as *const ()),
            ("kit.text", unused as *const ()),
            ("kit.on_click", unused as *const ()),
            ("lists.interactivity", unused as *const ()),
            ("lists.listener_grow", unused as *const ()),
            ("lists.hovered", unused as *const ()),
            ("lists.event_at", unused as *const ()),
            // The real ones are set up above, for all tests.
            ("media.window_session", unused as *const ()),
            ("media.menu_client", unused as *const ()),
        ];
        let shared = state::NEEDS.iter().chain(state::CLICK).chain(header::NEEDS).chain(events::NEEDS);
        let roles = fakes.iter().map(|(role, _)| role).chain(shared).collect::<BTreeSet<_>>();
        assert_eq!(roles, PLATFORM_INDICATORS.needs.iter().collect());
        assert!(heading::NEEDS.iter().all(|role| roles.contains(role)));
        let code = fakes.map(|(role, at)| (role, jump(at as usize)));
        let functions: Vec<_> = code.iter().map(|(role, code)| (*role, &code[..])).chain(state::NEEDS.iter().map(|&n| (n, &[0xC3][..]))).collect();
        let (mut report, base) = image(&functions);
        let find = |role: &str| unsafe { Host { report: &report, base }.call::<usize>(role) }.unwrap();
        let hooked = ["presence.member", "presence.row", "names.message", "names.author", "names.profile", "presence.dm_name", "presence.friend_row"].map(find);
        FRIEND_NAME_AT.store(find("presence.friend_name"), Ordering::Relaxed);
        ROW_NAME_AT.store(find("presence.row_name"), Ordering::Relaxed);
        BADGES_AT.store(find("names.badges"), Ordering::Relaxed);
        let discord: Discord = unsafe { std::mem::transmute(hooked) };
        let theme = THEME.as_ptr() as usize;

        // A number is missing, or can't be one: nothing is changed.
        let constants = fakes::constants();
        report.constants.extend(constants);
        let numbers = [
            ("presence.row_user", MODEL_USER as u32),
            ("names.message_author", AUTHOR_AT as u32),
            ("names.profile_user", PROFILE_USER as u32),
            ("names.message_state", STATE_AT as u32),
            ("names.users", USERS as u32),
            ("names.bot", IS_BOT as u32),
            ("names.style_theme", 8),
            ("presence.channels", 0x98),
            ("presence.friend_user", FRIEND_USER as u32),
            ("theme.icon_status_dnd", 8),
            ("theme.icon_status_idle", 12),
            ("theme.icon_status_offline", 16),
            ("theme.icon_status_online", 20),
        ];
        let numbered = ICONS.iter().zip(101..).map(|((name, ..), n)| (*name, n));
        let all: Vec<_> = numbered.chain(numbers).collect();
        report.constants.extend(all.iter().map(|&(name, n)| (name.to_string(), n)));
        for (name, n) in &all {
            report.constants.remove(*name);
            let e = prepare(&Host { report: &report, base }).unwrap_err();
            assert!(e.contains(name), "{e}");
            for odd in [0x10_0002, 0x10_0000] {
                report.constants.insert(name.to_string(), odd);
                if !name.starts_with("icon.") {
                    let e = prepare(&Host { report: &report, base }).unwrap_err();
                    assert!(e.contains(name), "{e}");
                }
            }
            report.constants.insert(name.to_string(), *n);
        }
        discord.status(11, 0);
        assert_eq!(discord.row(11, 1, theme).unwrap(), "row 1 6[name crown]");

        prepare(&Host { report: &report, base }).unwrap();

        // The member list.
        let shown = |user, status| {
            discord.status(user, status);
            discord.row(user, 1, theme).unwrap()
        };
        let everywhere = [(0, 0x1D), (1, 0xD), (2, 0xF), (3, 0), (4, 0)];
        assert_eq!(shown(10, 0), format!("row 1 6[name {} crown]", icons("member", 10, 17, &[(0, 0)])), "only online on the computer");
        assert_eq!(shown(11, 2), format!("row 1 6[name {} crown]", icons("member", 11, 17, &everywhere)), "each in the colour of its status");
        assert_eq!(shown(13, 0), format!("row 1 6[name {} crown]", icons("member", 13, 17, &[(1, 0)])));
        assert_eq!(shown(12, 0), "row 1 6[name crown]", "no platform is known");
        assert_eq!(shown(99, 0), "row 1 6[name crown]", "not in the table");
        assert_eq!(shown(BOT, 0), "row 1 6[name crown]", "a bot");
        assert_eq!(shown(11, 4), "row 1 6[name crown]", "Discord says offline");
        assert_eq!(shown(11, 0xFF), "row 1 6[name crown]", "Discord says nothing");
        discord.status(11, 0);
        assert_eq!(discord.row(10, 1, theme).unwrap(), "row 1 6[name crown]", "somebody else's row");
        assert_eq!(discord.row(11, 1, theme).unwrap(), "row 1 6[name crown]", "not again later");
        discord.status(11, 0);
        assert_eq!(discord.row(11, 0, theme), None, "no element");
        discord.status(11, 0);
        assert_eq!(discord.row(11, 1, 0).unwrap(), "row 1 6[name crown]", "no theme");
        discord.status(11, 0);
        let other = std::thread::scope(|s| s.spawn(|| discord.row(11, 1, theme)).join().unwrap());
        assert_eq!(other.unwrap(), "row 1 6[name crown]", "another thread");

        // The chat.
        let state = STORE.as_ptr() as *const u8;
        assert_eq!(discord.author(10, 1).unwrap(), "name", "no message yet");
        for user in [10, 13, 12, BOT, 99] {
            discord.message(user, state);
        }
        let chat = |all: &[(usize, u32)]| format!("flex center gap 8[name {}]", icons("chat", MESSAGE, 20, all));
        let phone = chat(&[(1, 0)]);
        assert_eq!(discord.author(13, 1).unwrap(), phone);
        assert_eq!(discord.author(13, 1).unwrap(), phone, "as often as it is drawn");
        assert_eq!(discord.author(10, 1).unwrap(), chat(&[(0, 0)]));
        assert_eq!(discord.author(10, 0), None, "a message without a name");
        for user in [12, BOT, 99] {
            assert_eq!(discord.author(user, 1).unwrap(), "name", "{user}");
        }
        discord.message(11, std::ptr::null());
        assert_eq!(discord.author(11, 1).unwrap(), "name", "no state");
        // Someone who went offline since.
        AUTHORS.lock().unwrap().insert(12, [0; 5]);
        assert_ne!(discord.author(12, 1).unwrap(), "name");
        discord.message(12, state);
        assert_eq!(discord.author(12, 1).unwrap(), "name");
        AUTHORS.lock().unwrap().extend((1000..).take(MOST_AUTHORS).map(|n| (n, [0; 5])));
        discord.message(10, state);
        assert_eq!(AUTHORS.lock().unwrap().keys().collect::<Vec<_>>(), [&10], "it does not grow forever");

        // Profiles.
        let good = Themed { other: [8, 9], theme: Theme::new(0, theme) };
        let odd = Themed { other: [8, 9], theme: Theme::new(7, theme) };
        THEMED.set(&good as *const Themed as usize);
        let card = |tag, badges, room| Card { tag, badges, room, times: 1 };
        let computer = icons("profile", 10, 20, &[(0, 0)]);
        for room in [0, 1, 2, 3, 8] {
            assert_eq!(discord.profile(10, card(true, true, room)), format!("card[tag {computer} badges]"), "first, with room for {room}");
            assert_eq!(discord.profile(10, card(false, true, room)), format!("card[{computer} badges]"));
            assert_eq!(discord.profile(10, card(true, false, room)), format!("card[tag {computer}]"));
            assert_eq!(discord.profile(10, card(false, false, room)), format!("card[{computer}]"));
        }
        assert_eq!(discord.profile(10, Card { times: 2, ..card(true, true, 2) }), format!("card[tag {computer} badges tag badges]"), "once");
        assert_eq!(discord.profile(10, Card { times: 0, ..card(true, true, 2) }), "card", "without a place for badges");
        for user in [12, BOT, 99] {
            assert_eq!(discord.profile(user, card(true, true, 2)), "card[tag badges]", "{user}");
        }
        for theme in [0, &odd as *const Themed as usize] {
            THEMED.set(theme);
            assert_eq!(discord.profile(10, card(true, true, 2)), "card[tag badges]");
            assert_eq!(discord.dm(110), "dm 110[name]");
            assert_eq!(discord.friend(10, 1, 10), "friend[name @unique]");
        }
        THEMED.set(&good as *const Themed as usize);

        // Direct messages.
        let dm = |who, all: &[(usize, u32)]| {
            format!("dm 1{who}[div flex center[div narrow[name] host ruscord-devices-dm-{who}[flex center gap 8[ {}]]]]", icons("dm", who, 17, all))
        };
        fakes::CALLS.take();
        assert_eq!(discord.dm(110), dm(10, &[(0, 0)]));
        assert_eq!(fakes::CALLS.take(), ["lock", "unlock"]);
        assert_eq!(discord.dm(111), dm(11, &everywhere));
        for (channel, what) in [(112, "offline"), (114, "a bot"), (199, "a stranger"), (200, "a group"), (300, "not known")] {
            assert_eq!(discord.dm(channel), format!("dm {channel}[name]"), "{what}");
        }

        // The friends list.
        let friend = |who, all: &[(usize, u32)]| {
            format!("friend[name @unique[host ruscord-devices-friend-{who}[flex center gap 8[ {}]]]]", icons("friend", who, 17, all))
        };
        assert_eq!(discord.friend(10, 1, 10), friend(10, &[(0, 0)]));
        assert_eq!(discord.friend(11, 1, 11), friend(11, &everywhere));
        assert_eq!(discord.friend(12, 1, 12), "friend[name @unique]", "offline");
        assert_eq!(discord.friend(BOT, 1, BOT), "friend[name @unique]");
        assert_eq!(discord.friend(10, 1, 11), "friend[name @unique]", "somebody else's name");
        assert_eq!(discord.friend(10, 0, 10), "friend", "a row without a name");
        assert!(discord.friend(10, 2, 10).ends_with(" name @unique]"), "once");

        // The options.
        let look_at = |user| {
            [shown(user, 0), discord.author(user, 1).unwrap(), discord.profile(user, card(true, true, 2)), discord.dm(100 + user), discord.friend(user, 1, user)]
        };
        discord.message(10, state);
        let without = ["row 1 6[name crown]", "name", "card[tag badges]", "dm 110[name]", "friend[name @unique]"];
        for (n, option) in [&LIST, &MESSAGES, &BADGES_ON, &DMS, &FRIENDS].into_iter().enumerate() {
            assert!(option.set_json(&false.into()));
            for (at, (now, without)) in look_at(10).iter().zip(without).enumerate() {
                assert_eq!(now == without, at == n, "{}: {now}", option.key);
            }
            option.reset();
        }
        assert!(look_at(11)[0].contains("[ruscord-phone-17-D]"));
        COLOR_MOBILE.set_json(&false.into());
        let now = look_at(11)[0].clone();
        assert!(now.contains("[ruscord-phone-17-0]") && now.contains("[ruscord-monitor-17-1D]"), "only the phone is always green: {now}");
        COLOR_MOBILE.reset();
        assert!(PLATFORM_INDICATORS.options.iter().all(|o| o.on()), "all are on at first");

        // A status changes: the chat knows at once, and all is drawn again.
        let changed = |json: &str| heard(&Event::new("PRESENCE_UPDATE", &serde_json::from_str(json).unwrap()));
        CHANGED.store(false, Ordering::Release);
        let tick = || {
            REFRESHED.set(0);
            unsafe { look(APP, 0, 0) };
            REFRESHED.get()
        };
        assert_eq!(tick(), 0, "nothing changed");
        changed(r#"{"user":{"id":"10"},"status":"dnd","client_status":{"mobile":"dnd","web":"idle","desktop":"offline"}}"#);
        assert_eq!(discord.author(10, 1).unwrap(), chat(&[(1, 0xD), (2, 0x1D)]));
        assert_eq!((tick(), tick()), (1, 0), "once");
        changed(r#"{"user":{"id":"10"},"status":"offline","client_status":{}}"#);
        assert_eq!(discord.author(10, 1).unwrap(), "name");
        assert_eq!(tick(), 1);
        changed(r#"{"user":{"id":"12"},"client_status":{"embedded":"online","vr":"online"}}"#);
        assert_eq!(discord.author(12, 1).unwrap(), chat(&[(3, 0), (4, 0)]), "someone who was offline");
        assert_eq!(tick(), 1);
        changed(r#"{"user":{"id":"555"},"client_status":{"web":"online"}}"#);
        changed(r#"{"user":{"id":"14"},"client_status":{"web":"online"}}"#);
        assert_eq!(tick(), 0, "nobody whose name was drawn, and a bot");
        assert_eq!(discord.author(BOT, 1).unwrap(), "name");
        lock(&SHOWN_USERS).extend((1000..).take(MOST_SHOWN));
        discord.message(10, state);
        assert_eq!(lock(&SHOWN_USERS).len(), 1, "it does not grow forever");
    }

    // For the test below: elements as those of `heading::testing`.
    unsafe extern "C-unwind" fn text_icon(el: El, _: *mut Icon) -> El {
        el
    }
    unsafe extern "C-unwind" fn text_tooltip(el: El, text: *mut SmolStr, _: usize, _: usize, _: usize) -> El {
        let [_, text, len] = *(text as *const [usize; 3]);
        texts::el(format!("{}'{}'", texts::take(el), std::str::from_utf8(std::slice::from_raw_parts(text as *const u8, len)).unwrap()))
    }
    unsafe extern "C-unwind" fn text_narrow(out: *mut Div, div: *mut Div) -> *mut Div {
        out.write(div.read());
        out
    }
    unsafe extern "C-unwind" fn text_friend_name(out: *mut Div, line: *mut Div, _: *const *const u64) -> *mut Div {
        out.cast::<String>().write(line.cast::<String>().read() + " @unique");
        out
    }
    unsafe extern "C-unwind" fn text_friend_row(out: *mut AnyEl, person: *const *const u8, _: *mut c_void, _: *mut c_void) -> *mut AnyEl {
        let user = (*person).add(FRIEND_USER) as *const u64;
        let (mut line, mut named) = (MaybeUninit::<Div>::uninit(), MaybeUninit::<Div>::uninit());
        line.as_mut_ptr().cast::<String>().write(format!("friend {}", *user));
        let draw: FriendName = if ON.get() { friend_name } else { text_friend_name };
        draw(named.as_mut_ptr(), line.as_mut_ptr(), [std::ptr::null(), user].as_ptr());
        out.write(texts::any(&named.as_mut_ptr().cast::<String>().read()));
        out
    }
    unsafe extern "C-unwind" fn text_dm_name(
        out: *mut AnyEl, channel: u64, _: usize, el: *mut AnyEl, _: usize, _: *mut c_void, _: *mut c_void,
    ) -> *mut AnyEl {
        out.write(texts::any(&format!("dm {channel} {}", texts::said(el.read()))));
        out
    }

    thread_local!(static ON: Cell<bool> = const { Cell::new(false) });

    /// Rows 1, 2 and 4 are of people who are online.
    fn friend_in_row(index: usize) -> AnyEl {
        let record = [0, 0, 0, 9 + index as u64];
        let (mut out, person) = (MaybeUninit::uninit(), [record.as_ptr() as *const u8]);
        let draw: FriendRow = if ON.get() { friend_row } else { text_friend_row };
        unsafe {
            draw(out.as_mut_ptr(), person.as_ptr(), window(), APP);
            out.assume_init()
        }
    }

    fn name_in_row(channel: u64) -> AnyEl {
        let (mut out, mut name) = (MaybeUninit::uninit(), MaybeUninit::new(texts::any("name")));
        let draw: DmName = if ON.get() { dm_name } else { text_dm_name };
        unsafe {
            draw(out.as_mut_ptr(), channel, 3, name.as_mut_ptr(), 5, window(), APP);
            out.assume_init()
        }
    }

    /// BetterFriendList and PinDMs change the rows in which our icons are: the
    /// hooks of all three run inside each other, with each plugin on and off.
    #[test]
    fn three_plugins_draw_in_the_same_rows() {
        const ALONE: &str = "RUSCORD_TEST_ROWS";
        // In a process of its own: the parts can be set only once.
        if std::env::var_os(ALONE).is_none() {
            let name = "plugins::platform_indicators::tests::three_plugins_draw_in_the_same_rows";
            let run = std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", name]).env(ALONE, "1").output().unwrap();
            let said = String::from_utf8_lossy(&run.stdout);
            assert!(run.status.success() && said.contains("1 passed"), "{said}{}", String::from_utf8_lossy(&run.stderr));
            return;
        }
        fakes::init_fakes();
        let parts = Parts {
            entry,
            row_user: MODEL_USER,
            message_author: AUTHOR_AT,
            profile_user: PROFILE_USER,
            message_state: STATE_AT,
            users: USERS,
            bot: IS_BOT,
            style_theme: 8,
            colors: [20, 12, 8, 16],
            channels: 0x98,
            friend_user: FRIEND_USER,
            user,
            channel,
            person,
            refresh,
            narrow: text_narrow,
            rows: texts::PARTS_ANYWHERE,
            store,
            theme: themed,
            grow,
            icon: text_icon,
            new: texts::new,
            flex: texts::same,
            center: texts::same,
            px: texts::px,
            gap: texts::gap,
            child: texts::child,
            id: texts::id,
            tooltip: text_tooltip,
        };
        assert!(PARTS.set(parts).is_ok());
        DM_NAME.store(text_dm_name as DmName as usize, Ordering::Release);
        FRIEND_ROW.store(text_friend_row as FriendRow as usize, Ordering::Release);
        FRIEND_NAME.store(text_friend_name as FriendName as usize, Ordering::Release);
        let good = Themed { other: [8, 9], theme: Theme::new(0, THEME.as_ptr() as usize) };
        THEMED.set(&good as *const Themed as usize);

        for on in 0..8u64 {
            let [list, pins, icons] = [1, 2, 4].map(|bit| on & bit != 0);
            ON.set(icons);
            let what = format!("BetterFriendList {list}, PinDMs {pins}, PlatformIndicators {icons}");

            let rows = better_friend_list::tests::rows_with(list, friend_in_row);
            for ((index, row), beside) in (1..).zip(&rows).zip([Some(2), None, Some(1), None]) {
                let inside = unsafe { texts::said(friend_in_row(index)) };
                assert_eq!(inside.matches("ruscord-devices-friend-").count(), usize::from(icons && index != 3), "{what}: {inside}");
                match beside.filter(|_| list) {
                    Some(id) => assert!(row.starts_with(&format!("{inside}<ruscord-friend-{id}: ")), "{what}: {row}"),
                    None => assert_eq!(*row, format!("{inside}buttons"), "{what}"),
                }
            }

            let rows = pin_dms::tests::rows_with(pins, 900 + on, name_in_row);
            let all = rows.concat();
            for channel in [110, 111, 113] {
                let inside = unsafe { texts::said(name_in_row(channel)) };
                assert_eq!(inside.matches("ruscord-devices-dm-").count(), usize::from(icons), "{what}: {inside}");
                assert_eq!(all.matches(&inside).count(), 1, "{what}: each once: {all}");
            }
            assert_eq!(all.matches("Heroes").count(), usize::from(pins), "{what}: {all}");
        }
    }
}
