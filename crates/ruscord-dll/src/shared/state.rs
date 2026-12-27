//! What Discord knows at this moment: who is signed in, servers, their roles
//! and members. Only reads what is already in memory; nothing is sent.
//!
//! ```ignore
//! needs: state::NEEDS,
//! // in `start`:
//! state::init(host)?;             // for `account_id`
//! state::init_guilds(host)?;      // for `State::guild` and `State::member_roles` too
//! state::init_people(host)?;      // for everything else, and `Client::of_click`
//! // in a hook, before the original:
//! let client = Client::of_context(context)?;
//! let me = state::account_id(client)?;
//! let server = state::read(client, |s| s.guild(id))??;
//! ```
//!
//! Every window can belong to another account, so there is no "the" state: a
//! hook makes a `Client` from what Discord passes it, and forgets it when it
//! returns.
//!
//! Call this only on the UI thread, where Discord does not hold its own lock:
//! it ends the program if that is taken twice on one thread. Such places are a
//! hook before the original runs, outside of `catch_unwind`, and a function
//! given to `menus::add`: Discord has just taken and released the same lock to
//! build its own entries. There the client is `Client::of_target(target)`.
//!
//! In a click on a menu's entry the client is `Client::of_click(click)`; list
//! `state::CLICK` in `needs` for it.
//!
//! `None` always means "not known", never "no" or "nothing": Discord loads
//! members only when it needs them.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::host::Host;
use crate::shared::menus::{Click, Target};
use crate::{log, mem};

/// What a plugin that uses this lists in its `needs`.
pub const NEEDS: &[&str] = &["channels.workspace", "channels.lock", "channels.unlock"];

/// And one that uses `Client::of_click`.
pub const CLICK: &[&str] = &["media.window_session", "media.menu_client"];

/// `core::panic::Location`, as Discord passes one along with every lock.
#[repr(C)]
pub struct Place {
    file: *const u8,
    len: usize,
    line: u32,
    column: u32,
}

// SAFETY: it never changes.
unsafe impl Sync for Place {}

const FILE: &str = "ruscord\0";
pub static PLACE: Place = Place { file: FILE.as_ptr(), len: FILE.len() - 1, line: 1, column: 1 };

/// A read lock, on the stack. The first word leads to the state.
type Guard = [usize; 4];

struct Api {
    workspace: unsafe extern "C-unwind" fn(*const usize) -> *const u8,
    lock: unsafe extern "C-unwind" fn(*mut Guard, *const usize, *const Place) -> *mut Guard,
    unlock: unsafe extern "C-unwind" fn(*mut Guard),
    client: usize,
    state: usize,
    account_tag: usize,
    account_id: usize,
}

/// Offsets: in the state, in a server's, a role's and a member's record.
struct Layout {
    guilds: usize,
    guild_size: usize,
    guild_id: usize,
    guild_name: usize,
    guild_owner: usize,
    guild_locale: usize,
    guild_vanity: usize,
    guild_verification: usize,
    guild_boosts: usize,
    guild_boost_level: usize,
    guild_roles: usize,
    guild_members: usize,
    role_size: usize,
    role_name: usize,
    role_permissions: usize,
    member_size: usize,
    member_id: usize,
    member_roles: usize,
}

/// The same for what is only shown if it was found.
#[derive(Default)]
struct More {
    pictures: Option<Pictures>,
    /// A role's colour and position.
    ranks: Option<[usize; 2]>,
    /// The name of its picture, and its emoji.
    role_icons: Option<[usize; 2]>,
    users: Option<Users>,
    channels: Option<Channels>,
    rules: Option<Rules>,
    relations: Option<Relations>,
    /// When a member joined.
    joined: Option<usize>,
    dms: Option<Dms>,
}

struct Dms {
    /// Where in a channel's entry its id is.
    id: usize,
    /// Discord's own look at who a channel's entry is a DM with: 1 and the
    /// person, or 0. Rust's own calling convention, which returns both in rax
    /// and rdx.
    user: unsafe fn(*const u8) -> (u64, u64),
}

struct Pictures {
    icon: usize,
    banner: usize,
    description: usize,
}

struct Users {
    list: usize,
    size: usize,
    id: usize,
    name: usize,
    shown_name: usize,
    avatar: usize,
}

struct Channels {
    list: usize,
    size: usize,
    kind: usize,
    guild: usize,
}

/// Where a channel has the rest of what `State::channel` tells.
struct Rules {
    id: usize,
    name: usize,
    flags: usize,
    /// A pointer, 0 without rules, and where the list is in what is there.
    rules: usize,
    list: usize,
}

struct Relations {
    table: usize,
    kind: usize,
    ignored: usize,
}

/// From a click's window and app to the session, and from there to the client.
struct FromClick {
    session: unsafe extern "C-unwind" fn(*mut c_void, *mut c_void) -> *const c_void,
    client: unsafe extern "C-unwind" fn(*const c_void) -> *const c_void,
}

static API: OnceLock<Api> = OnceLock::new();
static MORE: OnceLock<More> = OnceLock::new();
static FROM_CLICK: OnceLock<FromClick> = OnceLock::new();
static LAYOUT: OnceLock<Layout> = OnceLock::new();

fn offset(host: &Host, name: &str) -> Result<usize, String> {
    host.constant(&format!("channels.{name}")).map(|at| at as usize)
}

/// Makes `Client`, `account_id` and `read` work. Only from a plugin's `start`;
/// any number of plugins may call it.
pub fn init(host: &Host) -> Result<(), String> {
    let at = |name| offset(host, name);
    // SAFETY: the types are those of the functions.
    let api = unsafe {
        Api {
            workspace: host.call("channels.workspace")?,
            lock: host.call("channels.lock")?,
            unlock: host.call("channels.unlock")?,
            client: at("client")?,
            state: at("state")?,
            account_tag: at("account_tag")?,
            account_id: at("account_id")?,
        }
    };
    let _ = API.set(api);
    Ok(())
}

/// The same, and makes `State::guild` and `State::member_roles` work.
pub fn init_guilds(host: &Host) -> Result<(), String> {
    let at = |name| offset(host, name);
    let layout = Layout {
        guilds: at("guilds")?,
        guild_size: at("guild_size")?,
        guild_id: at("guild_id")?,
        guild_name: at("guild_name")?,
        guild_owner: at("guild_owner")?,
        guild_locale: at("guild_locale")?,
        guild_vanity: at("guild_vanity")?,
        guild_verification: at("guild_verification")?,
        guild_boosts: at("guild_boosts")?,
        guild_boost_level: at("guild_boost_level")?,
        guild_roles: at("guild_roles")?,
        guild_members: at("guild_members")?,
        role_size: at("role_size")?,
        role_name: at("role_name")?,
        role_permissions: at("role_permissions")?,
        member_size: at("member_size")?,
        member_id: at("member_id")?,
        member_roles: at("member_roles")?,
    };
    init(host)?;
    let _ = LAYOUT.set(layout);
    Ok(())
}

/// The same, and makes the rest of `State` and `Client::of_click` work. What
/// the scanner did not find of it stays `None` there.
pub fn init_people(host: &Host) -> Result<(), String> {
    init_guilds(host)?;
    init_windows(host)?;
    let at = |name: &str| host.constant(&format!("people.{name}")).ok().map(|at| at as usize);
    let more = More {
        pictures: (|| Some(Pictures { icon: at("guild_icon")?, banner: at("guild_banner")?, description: at("guild_description")? }))(),
        ranks: (|| Some([at("role_color")?, at("role_position")?]))(),
        role_icons: (|| Some([at("role_icon")?, at("role_emoji")?]))(),
        users: (|| {
            Some(Users {
                list: at("users")?,
                size: at("user_size")?,
                id: at("user_id")?,
                name: at("user_name")?,
                shown_name: at("user_shown_name")?,
                avatar: at("user_avatar")?,
            })
        })(),
        channels: (|| Some(Channels { list: at("channels")?, size: at("channel_size")?, kind: at("channel_type")?, guild: at("channel_guild")? }))(),
        rules: (|| Some(Rules { id: at("channel_id")?, name: at("channel_name")?, flags: at("channel_flags")?, rules: at("channel_rules")?, list: at("channel_rules_list")? }))(),
        relations: (|| {
            let table = host.constant("lists.relationships").ok()? as usize;
            Some(Relations { table, kind: at("relation_kind")?, ignored: at("relation_ignored")? })
        })(),
        // SAFETY: the type is that of the function.
        dms: (|| Some(Dms { id: at("channel_id")?, user: unsafe { host.call("people.dm_user") }.ok()? }))(),
        joined: at("member_joined").filter(|at| host.constant("channels.member_size").is_ok_and(|size| at + 8 <= size as usize)),
    };
    let _ = MORE.set(more);
    Ok(())
}

/// The same as `init`, and makes `Client::of_window` and `Client::of_click`
/// work, for which `needs` has `CLICK`.
pub fn init_windows(host: &Host) -> Result<(), String> {
    init(host)?;
    // SAFETY: the types are those of the functions.
    let from_click = unsafe { FromClick { session: host.call("media.window_session")?, client: host.call("media.menu_client")? } };
    let _ = FROM_CLICK.set(from_click);
    Ok(())
}

/// One window's connection to Discord. Valid only inside the hook that made it.
#[derive(Clone, Copy)]
pub struct Client(*const usize);

impl Client {
    /// `record` is what `channels.workspace` gives: Discord's record of the
    /// window. It is not the `&Workspace` that a view's functions get, which
    /// has no client there.
    fn of_record(record: *const u8) -> Option<Client> {
        let place = (record as usize).checked_add(API.get()?.client).filter(|_| !record.is_null())?;
        Client::at(place)
    }

    /// `place` holds the pointer to the client.
    fn at(place: usize) -> Option<Client> {
        let core: usize = value(place)?;
        mem::readable_at(core, 8).then_some(Client(place as *const usize))
    }

    /// # Safety
    ///
    /// `handle` must be what Discord passes as `&Client`: it points to the
    /// pointer to the client.
    pub unsafe fn of_handle(handle: *const usize) -> Option<Client> {
        API.get()?;
        Client::at(handle as usize)
    }

    /// The client of the window that a menu opens in.
    ///
    /// # Safety
    ///
    /// Only in a function given to `menus::add`, with the target it gets.
    pub unsafe fn of_target(target: &Target) -> Option<Client> {
        API.get()?;
        Client::at(target.client? as usize)
    }

    /// The client of the window with a menu whose entry was clicked.
    ///
    /// # Safety
    ///
    /// Only in the function of an `Action::Run`, with the click it gets.
    pub unsafe fn of_click(click: &Click) -> Option<Client> {
        Client::of_window(click.window, click.app)
    }

    /// The client of a window.
    ///
    /// # Safety
    ///
    /// Only in a hook that gets both from Discord.
    pub unsafe fn of_window(window: *mut c_void, app: *mut c_void) -> Option<Client> {
        API.get()?;
        let d = FROM_CLICK.get()?;
        let session = Some((d.session)(window, app)).filter(|s| !s.is_null())?;
        Client::at((d.client)(session) as usize)
    }

    /// # Safety
    ///
    /// `context` must be the `&mut Context<Workspace>` that Discord passes to
    /// its views and menus (three words: app, entity, and a third).
    pub unsafe fn of_context(context: *const u8) -> Option<Client> {
        Client::of_record((API.get()?.workspace)(context.cast()))
    }
}

thread_local! {
    static READING: Cell<bool> = const { Cell::new(false) };
}

/// Runs `look` while the state cannot change, and returns what it copied out.
/// Keep it short: Discord waits. `None` if `look` panicked, or inside another
/// `read`.
///
/// # Safety
///
/// Only on the UI thread, while Discord does not hold its lock, and with a
/// client made in the same hook.
pub unsafe fn read<R: 'static>(client: Client, look: impl FnOnce(&State) -> R) -> Option<R> {
    let api = API.get()?;
    if READING.replace(true) {
        return None;
    }
    let mut guard: Guard = [0; 4];
    (api.lock)(&mut guard, client.0, &PLACE);
    // Only our own code runs in here, so the lock is always released.
    let result = catch_unwind(AssertUnwindSafe(|| look(&State(guard[0] + api.state))));
    (api.unlock)(&mut guard);
    READING.set(false);
    result.inspect_err(|_| log::append("reading Discord's state panicked")).ok()
}

/// The account that the client's window belongs to. `None` if nobody is
/// signed in, or if what is there doesn't look like an account's id.
///
/// # Safety
///
/// As for `read`.
pub unsafe fn account_id(client: Client) -> Option<u64> {
    read(client, |s| s.account_id())?
}

/// The same from the state itself, where Discord holds the lock already.
///
/// # Safety
///
/// `state` must be the address of the state that Discord reads right now.
pub unsafe fn account_in(state: usize) -> Option<u64> {
    State(state).account_id()
}

/// Discord's ids start at 2015 and count milliseconds in the upper 42 bits.
const EPOCH: u64 = 1_420_070_400_000;

/// When the thing with this id was made, in ms since 1970. `None` if this
/// can't be an id: too small, as pointers and counters are, or not made yet.
pub fn created(id: u64) -> Option<u64> {
    const DAY: u64 = 86_400_000;
    let made = (id >> 22) + EPOCH;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_millis() as u64;
    // Clocks may be a little wrong.
    (id >= 1 << 48 && made <= now + DAY).then_some(made)
}

/// The value at `at`, if there is readable memory.
fn value<T: Copy>(at: usize) -> Option<T> {
    // SAFETY: just checked, and only used for plain numbers.
    mem::readable_at(at, size_of::<T>()).then(|| unsafe { (at as *const T).read_unaligned() })
}

fn id(at: usize) -> Option<u64> {
    value(at).filter(|&id| created(id).is_some())
}

fn text(at: usize, len: usize) -> Option<String> {
    const LONGEST: usize = 4096;
    match len {
        0 => Some(String::new()),
        1..=LONGEST => String::from_utf8(mem::read_live(at, len)?).ok(),
        _ => None,
    }
}

/// An `Arc<str>` at `at`: two counters, then the text.
fn shared_text(at: usize) -> Option<String> {
    text(value::<usize>(at)?.checked_add(0x10)?, value(at + 8)?)
}

/// An `Option<String>` at `at`; the outer `None` if it is neither.
fn maybe_text(at: usize) -> Option<Option<String>> {
    match value::<u64>(at)? {
        u64::MAX => Some(None),
        _ => text(value(at + 8)?, value(at + 16)?).map(Some),
    }
}

/// An `Option<u32>` at `at`; the outer `None` if it is neither.
fn maybe_number(at: usize) -> Option<Option<u32>> {
    match value::<u32>(at)? {
        0 => Some(None),
        1 => value(at + 4).map(Some),
        _ => None,
    }
}

/// An `Option<Arc<str>>` at `at`; the outer `None` if it is neither.
fn maybe_shared_text(at: usize) -> Option<Option<String>> {
    match value::<usize>(at)? {
        0 => Some(None),
        _ => shared_text(at).map(Some),
    }
}

/// The addresses of the entries, `size` bytes each, of the list whose address
/// and length are at `at`. All of it is readable.
fn listed(at: usize, size: usize) -> Option<impl Iterator<Item = usize>> {
    const MOST: usize = 1 << 22;
    let [start, count]: [usize; 2] = value(at)?;
    (count <= MOST && mem::readable_at(start, count * size)).then(|| (0..count).map(move |n| start + n * size))
}

/// The addresses of the entries, `size` bytes each, of the hash table whose
/// fields are at `at`: they lie below its control bytes, of which a full place
/// has one without the top bit. The third field is the room that is left.
fn entries(at: usize, size: usize) -> Option<Vec<usize>> {
    const MOST: usize = 1 << 20;
    let [control, mask, _, count]: [usize; 4] = value(at)?;
    let places = mask.checked_add(1).filter(|p| p.is_power_of_two() && *p <= MOST)?;
    let start = control.checked_sub(places * size)?;
    if count > places || !mem::readable_at(start, places * size) {
        return None;
    }
    let full = mem::read_live(control, places)?.into_iter().enumerate().filter(|(_, c)| c & 0x80 == 0);
    let found: Vec<usize> = full.map(|(n, _)| control - (n + 1) * size).collect();
    (found.len() == count).then_some(found)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guild {
    pub id: u64,
    pub name: String,
    pub owner: u64,
    pub locale: Option<String>,
    /// The end of the server's own invite link.
    pub vanity: Option<String>,
    /// 0 (none) to 4 (highest).
    pub verification: u8,
    pub boost_level: u8,
    pub boosts: Option<u32>,
    /// Names of pictures, see `icon_url` and `banner_url`.
    pub icon: Option<String>,
    pub banner: Option<String>,
    pub description: Option<String>,
    /// With @everyone, whose id is the server's. In no order.
    pub roles: Vec<Role>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Role {
    pub id: u64,
    pub name: String,
    pub permissions: u64,
    /// `0xRRGGBB`; 0 if it has none, or if that isn't known.
    pub color: u32,
    /// The higher, the more important. 0 if that isn't known.
    pub position: i32,
    /// The name of its picture, and the emoji it has instead. Both `None` too
    /// if that isn't known.
    pub icon: Option<String>,
    pub emoji: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub id: u64,
    pub name: String,
    /// What they are called instead.
    pub shown_name: Option<String>,
    /// The name of a picture, see `picture_url`.
    pub avatar: Option<String>,
}

/// A channel or a category in a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    pub guild: u64,
    pub name: Option<String>,
    /// Its own rules. `None` if Discord's server keeps them to itself.
    pub rules: Option<Vec<Rule>>,
}

/// What a channel allows or denies a role, or a person, whatever the server
/// says. A permission in neither is as in the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    pub id: u64,
    pub person: bool,
    pub allow: u64,
    pub deny: u64,
}

/// What somebody is to the person who is signed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Relation {
    pub user: u64,
    pub friend: bool,
    pub blocked: bool,
    pub ignored: bool,
}

/// Only what Discord calls a picture itself may become part of an address.
fn picture(kind: &str, id: u64, name: &str, size: u32) -> Option<String> {
    is_picture(name).then(|| format!("https://cdn.discordapp.com/{kind}/{id}/{name}.png?size={size}"))
}

fn is_picture(name: &str) -> bool {
    let hash = name.strip_prefix("a_").unwrap_or(name);
    (8..=64).contains(&hash.len()) && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Guild {
    /// `size`: a power of two, as everywhere at Discord.
    pub fn icon_url(&self, size: u32) -> Option<String> {
        picture("icons", self.id, self.icon.as_ref()?, size)
    }

    pub fn banner_url(&self, size: u32) -> Option<String> {
        picture("banners", self.id, self.banner.as_ref()?, size)
    }
}

impl Role {
    /// The address that Discord itself uses for the picture beside names.
    pub fn icon_url(&self, size: u32) -> Option<String> {
        let name = self.icon.as_ref().filter(|name| is_picture(name))?;
        Some(format!("https://cdn.discordapp.com/role-icons/{}/{name}.webp?size={size}&quality=lossless", self.id))
    }
}

impl Person {
    pub fn shown(&self) -> &str {
        self.shown_name.as_ref().unwrap_or(&self.name)
    }

    /// Their picture, or the one Discord gives people without.
    pub fn picture_url(&self, size: u32) -> String {
        let own = self.avatar.as_ref().and_then(|name| picture("avatars", self.id, name, size));
        own.unwrap_or_else(|| plain_picture(self.id))
    }
}

/// What Discord shows for somebody without a picture.
pub fn plain_picture(user: u64) -> String {
    format!("https://cdn.discordapp.com/embed/avatars/{}.png", (user >> 22) % 6)
}

/// The state's address, while it is locked.
pub struct State(usize);

impl State {
    /// For Discord's functions that take the state.
    pub fn address(&self) -> *const u8 {
        self.0 as *const u8
    }

    pub fn account_id(&self) -> Option<u64> {
        const NOBODY: u32 = 2;
        let api = API.get()?;
        let signed_in = value::<u32>(self.0 + api.account_tag)? < NOBODY;
        id(self.0 + api.account_id).filter(|_| signed_in)
    }

    /// The address of a server's record, if its own copy of the id agrees.
    fn record(&self, guild: u64) -> Option<usize> {
        let l = LAYOUT.get()?;
        let records = entries(self.0 + l.guilds, l.guild_size)?;
        let found = records.into_iter().find(|&r| value(r) == Some(guild))?;
        (created(guild).is_some() && value(found + l.guild_id) == Some(guild)).then_some(found)
    }

    /// A server that the person is in. `None` too if anything in it doesn't
    /// look as it should.
    pub fn guild(&self, guild: u64) -> Option<Guild> {
        let l = LAYOUT.get()?;
        let at = self.record(guild)?;
        // The roles are behind the two counters of an `Arc`.
        let roles = entries(value::<usize>(at + l.guild_roles)?.checked_add(0x10)?, l.role_size)?;
        let more = MORE.get();
        let ranks = more.and_then(|m| m.ranks);
        let own = |r: usize, n: usize| maybe_shared_text(r + more?.role_icons?[n]).flatten().filter(|s| !s.is_empty());
        let role = |r: usize| {
            Some(Role {
                icon: own(r, 0),
                emoji: own(r, 1),
                id: id(r)?,
                name: shared_text(r + l.role_name)?,
                permissions: value(r + l.role_permissions)?,
                color: ranks.map_or(Some(0), |[color, _]| value(r + color))? & 0xFF_FFFF,
                position: ranks.map_or(Some(0), |[_, position]| value(r + position))?,
            })
        };
        let roles: Vec<Role> = roles.into_iter().map(role).collect::<Option<_>>()?;
        // Every server has it; without it nobody's permissions add up.
        roles.iter().any(|r| r.id == guild).then_some(())?;
        let shown = |pick: fn(&Pictures) -> usize| maybe_text(at + pick(more?.pictures.as_ref()?)).flatten();
        Some(Guild {
            icon: shown(|p| p.icon),
            banner: shown(|p| p.banner),
            description: shown(|p| p.description).filter(|d| !d.is_empty()),
            id: guild,
            name: shared_text(at + l.guild_name)?,
            owner: id(at + l.guild_owner)?,
            locale: maybe_text(at + l.guild_locale)?,
            vanity: maybe_text(at + l.guild_vanity)?,
            verification: value(at + l.guild_verification)?,
            boost_level: value(at + l.guild_boost_level)?,
            boosts: maybe_number(at + l.guild_boosts)?,
            roles,
        })
    }

    /// The address of a member's record.
    fn member(&self, guild: u64, user: u64) -> Option<usize> {
        let l = LAYOUT.get()?;
        let mut members = listed(self.record(guild)? + l.guild_members, l.member_size)?;
        // SAFETY: the whole list was just checked.
        members.find(|m| unsafe { ((m + l.member_id) as *const u64).read_unaligned() == user })
    }

    /// When somebody joined this server, in ms since 1970. `None` too if it
    /// is before the server was made or in the future.
    pub fn joined(&self, guild: u64, user: u64) -> Option<u64> {
        /// The time is kept in µs with this bit turned around, so 0 is none.
        const TURNED: u64 = 1 << 63;
        /// How far two clocks may be apart.
        const DAY: u64 = 86_400_000;
        let kept: u64 = value(self.member(guild, user)? + MORE.get()?.joined?)?;
        let ms = u64::try_from((kept ^ TURNED) as i64).ok()? / 1000;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_millis() as u64;
        (ms + DAY >= created(guild)? && ms <= now + DAY).then_some(ms)
    }

    /// The ids of a member's roles, without @everyone. `None` if Discord has
    /// not loaded this member, which says nothing about their roles.
    pub fn member_roles(&self, guild: u64, user: u64) -> Option<Vec<u64>> {
        const MOST_ROLES: usize = 1000;
        let l = LAYOUT.get()?;
        let member = self.member(guild, user)?;
        let [roles, count]: [usize; 2] = value(member + l.member_roles)?;
        (count <= MOST_ROLES).then_some(())?;
        (0..count).map(|n| id(roles.checked_add(n * 8)?)).collect()
    }

    /// Those of `users` that Discord has loaded as members of this server.
    /// Others can be members too.
    pub fn members_among(&self, guild: u64, users: &BTreeSet<u64>) -> Option<BTreeSet<u64>> {
        let l = LAYOUT.get()?;
        let members = listed(self.record(guild)? + l.guild_members, l.member_size)?;
        // SAFETY: the whole list was just checked.
        let ids = members.map(|m| unsafe { ((m + l.member_id) as *const u64).read_unaligned() });
        Some(ids.filter(|id| users.contains(id)).collect())
    }

    /// Those of `users` that Discord knows, the signed-in person included, in
    /// no order.
    pub fn people(&self, users: &BTreeSet<u64>) -> Option<Vec<Person>> {
        let u = MORE.get()?.users.as_ref()?;
        let known = |at: usize| value::<u64>(at + u.id).is_some_and(|id| users.contains(&id));
        let person = |at: usize| {
            Some(Person {
                id: id(at + u.id)?,
                name: shared_text(at + u.name).filter(|n| !n.is_empty())?,
                shown_name: maybe_shared_text(at + u.shown_name)?.filter(|n| !n.is_empty()),
                avatar: maybe_shared_text(at + u.avatar)?,
            })
        };
        let me = self.account_id().and_then(|_| Some(self.0 + API.get()?.account_tag));
        let mut found: Vec<Person> = listed(self.0 + u.list, u.size)?.chain(me).filter(|&at| known(at)).filter_map(person).collect();
        found.sort_by_key(|p| p.id);
        found.dedup_by_key(|p| p.id);
        Some(found)
    }

    /// Everyone who is or was more than a stranger.
    pub fn relations(&self) -> Option<Vec<Relation>> {
        const FRIEND: u8 = 1;
        const BLOCKED: u8 = 2;
        /// From the kind to the entry's end.
        const REST: usize = 5;
        let r = MORE.get()?.relations.as_ref()?;
        let relation = |at: usize| {
            let kind: u8 = value(at + r.kind)?;
            Some(Relation { user: id(at)?, friend: kind == FRIEND, blocked: kind == BLOCKED, ignored: value::<u8>(at + r.ignored)? == 1 })
        };
        entries(self.0 + r.table, r.kind + REST)?.into_iter().map(relation).collect()
    }

    /// `None` too if anything in it doesn't look as it should.
    pub fn channel(&self, channel: u64) -> Option<Channel> {
        /// Discord's server hides what such a channel is about.
        const HIDDEN: u32 = 1 << 17;
        const RULE: usize = 0x20;
        const MOST: usize = 2000;
        let (c, r) = (MORE.get()?.channels.as_ref()?, MORE.get()?.rules.as_ref()?);
        // SAFETY: the whole list was just checked.
        let at = listed(self.0 + c.list, c.size)?.find(|at| unsafe { ((at + r.id) as *const u64).read_unaligned() } == channel)?;
        (created(channel).is_some() && value::<u32>(at + c.guild)? == 1).then_some(())?;
        let guild = id(at + c.guild + 8)?;
        if value::<u32>(at + r.flags)? & HIDDEN != 0 {
            return Some(Channel { guild, name: None, rules: None });
        }
        let rule = |at: usize| {
            let person = match value::<u8>(at + 0x18)? {
                0 => false,
                1 => true,
                _ => return None,
            };
            Some(Rule { id: id(at)?, person, allow: value(at + 8)?, deny: value(at + 0x10)? })
        };
        let rules = match value::<usize>(at + r.rules)? {
            0 => vec![],
            shared => {
                let list = shared.checked_add(r.list)?;
                (value::<usize>(list + 8)? <= MOST).then_some(())?;
                listed(list, RULE)?.map(rule).collect::<Option<_>>()?
            }
        };
        Some(Channel { guild, name: maybe_shared_text(at + r.name)?, rules: Some(rules) })
    }

    /// The conversation with only this person: `Some(None)` if there is none,
    /// which is also so after it was closed.
    pub fn dm_with(&self, user: u64) -> Option<Option<u64>> {
        const DM: u16 = 1;
        let more = MORE.get()?;
        let (c, d) = (more.channels.as_ref()?, more.dms.as_ref()?);
        // SAFETY: the whole list was just checked, and Discord's function gets
        // an entry of it, of the only kind that it looks into.
        let with_them = |at: &usize| unsafe { ((at + c.kind) as *const u16).read_unaligned() == DM && (d.user)(*at as *const u8) == (1, user) };
        match listed(self.0 + c.list, c.size)?.find(with_them) {
            Some(at) => id(at + d.id).map(Some),
            None => Some(None),
        }
    }

    /// How many channels a server has that Discord knows, with categories and
    /// without threads.
    pub fn channel_count(&self, guild: u64) -> Option<usize> {
        const THREADS: std::ops::RangeInclusive<u16> = 10..=12;
        let c = MORE.get()?.channels.as_ref()?;
        self.record(guild)?;
        let here = |at: &usize| {
            // SAFETY: the whole list was just checked. The id follows its tag.
            let (tag, id, kind) = unsafe {
                (((at + c.guild) as *const u32).read_unaligned(), ((at + c.guild + 8) as *const u64).read_unaligned(), ((at + c.kind) as *const u16).read_unaligned())
            };
            tag == 1 && id == guild && !THREADS.contains(&kind)
        };
        // Every server that has loaded has a channel.
        Some(listed(self.0 + c.list, c.size)?.filter(here).count()).filter(|&n| n > 0)
    }
}

#[cfg(test)]
pub(crate) mod testing {
    //! A small state in memory, laid out differently from Discord's own.

    use super::*;
    use crate::host::testing::image;
    use std::cell::RefCell;

    thread_local! {
        /// What was called: "lock" and "unlock".
        pub static CALLS: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
    }

    unsafe extern "C-unwind" fn workspace(context: *const usize) -> *const u8 {
        *context as *const u8
    }

    unsafe extern "C-unwind" fn lock(out: *mut [usize; 4], client: *const usize, place: *const Place) -> *mut [usize; 4] {
        assert_eq!((*place).line, 1);
        CALLS.with_borrow_mut(|c| c.push("lock"));
        let core = *client as *const usize;
        *out = [*core, 1, 2, 3];
        out
    }

    unsafe extern "C-unwind" fn unlock(guard: *mut [usize; 4]) {
        let [_, rest @ ..] = *guard;
        assert_eq!(rest, [1, 2, 3], "the guard comes back as it was");
        CALLS.with_borrow_mut(|c| c.push("unlock"));
    }

    /// Who a channel's entry is a DM with.
    unsafe fn dm_user(entry: *const u8) -> (u64, u64) {
        let entry = &*entry.cast::<[u64; 4]>();
        assert_eq!(entry[2] as u16, 1, "asked only about DMs");
        CALLS.with_borrow_mut(|c| c.push("dm"));
        (1, entry[1])
    }

    const PEOPLE: [(&str, u32); 25] = [
        ("channel_flags", 0x38),
        ("channel_guild", 0),
        ("channel_id", 0x18),
        ("channel_name", 0x20),
        ("channel_rules", 0x30),
        ("channel_rules_list", 0x08),
        ("channel_size", 0x40),
        ("channel_type", 0x10),
        ("channels", 0xB0),
        ("guild_banner", 0xB8),
        ("guild_description", 0xD0),
        ("guild_icon", 0xA0),
        ("member_joined", 0x10),
        ("relation_ignored", 0x0A),
        ("relation_kind", 0x0B),
        ("role_color", 0x18),
        ("role_emoji", 0x40),
        ("role_icon", 0x30),
        ("role_position", 0x28),
        ("user_avatar", 0x30),
        ("user_id", 0x08),
        ("user_name", 0x10),
        ("user_shown_name", 0x20),
        ("user_size", 0x40),
        ("users", 0xA0),
    ];
    const RELATIONSHIPS: usize = 0xC0;

    const CONSTANTS: [(&str, u32); 22] = [
        ("client", 0x18),
        ("state", 0x20),
        ("account_tag", 0x40),
        ("account_id", 0x48),
        ("guilds", GUILDS as u32),
        ("guild_size", GUILD_SIZE as u32),
        ("guild_id", 0x08),
        ("guild_name", 0x10),
        ("guild_owner", 0x20),
        ("guild_locale", 0x28),
        ("guild_vanity", 0x40),
        ("guild_verification", 0x58),
        ("guild_boost_level", 0x59),
        ("guild_boosts", 0x60),
        ("guild_roles", 0x70),
        ("guild_members", 0x80),
        ("role_size", 0x50),
        ("role_name", 0x08),
        ("role_permissions", 0x20),
        ("member_size", 0x20),
        ("member_id", 0x18),
        ("member_roles", 0x00),
    ];

    /// What the scanner would say about the state below.
    pub fn constants() -> impl Iterator<Item = (String, u32)> {
        CONSTANTS.iter().map(|(name, at)| (format!("channels.{name}"), *at))
    }

    pub const GUILDS: usize = 0x80;
    pub const GUILD_SIZE: usize = 0xE8;

    unsafe extern "C-unwind" fn session(window: *mut c_void, _: *mut c_void) -> *const c_void {
        window
    }

    unsafe extern "C-unwind" fn session_client(session: *const c_void) -> *const c_void {
        session.wrapping_byte_add(0x18)
    }

    /// Sets the reader up with the functions above, once for all tests.
    pub fn init_fakes() {
        // mov rax,function; jmp rax
        let jump = |f: usize| [&[0x48, 0xB8][..], &f.to_le_bytes(), &[0xFF, 0xE0]].concat();
        let functions = [workspace as *const () as usize, lock as *const () as usize, unlock as *const () as usize, session as *const () as usize, session_client as *const () as usize, dm_user as *const () as usize];
        let code = functions.map(jump);
        let functions: Vec<_> = NEEDS.iter().chain(CLICK).chain(&["people.dm_user"]).zip(&code).map(|(name, code)| (*name, &code[..])).collect();
        let (mut report, base) = image(&functions);
        report.constants = constants().collect();
        report.constants.extend(PEOPLE.iter().map(|(name, at)| (format!("people.{name}"), *at)));
        report.constants.insert("lists.relationships".into(), RELATIONSHIPS as u32);
        init_people(&Host { report: &report, base }).unwrap();
    }

    #[derive(Clone)]
    pub struct FakeGuild {
        pub id: u64,
        /// What the record itself says its id is.
        pub inner_id: u64,
        pub name: &'static str,
        pub owner: u64,
        pub vanity: Option<&'static str>,
        pub boosts: Option<u32>,
        pub roles: Vec<(u64, &'static str, u64)>,
        /// The picture and the emoji of each of them, as far as it goes.
        pub role_icons: Vec<[Option<&'static str>; 2]>,
        /// Of each member, in ms since 1970.
        pub joined: Option<u64>,
        /// Members and their roles.
        pub members: Vec<(u64, Vec<u64>)>,
        pub icon: Option<&'static str>,
        pub banner: Option<&'static str>,
        pub description: Option<&'static str>,
    }

    /// Memory that lives as long as the tests.
    fn leak(words: Vec<u64>) -> usize {
        words.leak().as_ptr() as usize
    }

    fn arc_str(text: &str) -> u64 {
        let mut words = vec![1, 1];
        words.extend(text.as_bytes().chunks(8).map(|c| c.iter().rev().fold(0, |w, &b| w << 8 | u64::from(b))));
        leak(words) as u64
    }

    fn plain(text: &str) -> u64 {
        arc_str(text) + 0x10
    }

    /// Entries below the control bytes, from the first one downwards; every
    /// second place stays empty. Returns its address and mask.
    fn table(entries: &[Vec<u64>], size: usize) -> [u64; 4] {
        let places = (entries.len() * 2).next_power_of_two().max(4);
        let mut words = vec![0xDEAD_u64; places * size / 8];
        let mut control = vec![0xFF_u8; (places + 16).next_multiple_of(8)];
        for (n, entry) in entries.iter().enumerate() {
            control[n * 2] = 0x11;
            let at = (places - n * 2 - 1) * size / 8;
            words[at..at + entry.len()].copy_from_slice(entry);
        }
        words.extend(control.chunks(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())));
        [(leak(words) + places * size) as u64, places as u64 - 1, 0, entries.len() as u64]
    }

    pub fn guild(g: &FakeGuild) -> Vec<u64> {
        let own = |n: u64, which: usize| g.role_icons.get(n as usize).and_then(|i| i[which]).map_or([0, 7], |t| [arc_str(t), t.len() as u64]);
        let role = |(&(id, name, bits), n): (&(u64, &str, u64), u64)| {
            let mut words = vec![id, arc_str(name), name.len() as u64, 0x7_0000_0000 | n * 0xAA, bits, 0x7_0000_0000 | n];
            words.extend([own(n, 0), own(n, 1)].concat());
            words
        };
        let roles: Vec<_> = g.roles.iter().zip(0..).map(role).collect();
        let mut arc = vec![1, 1];
        arc.extend(table(&roles, 0x50));
        let joined = g.joined.map_or(0, |ms| (ms * 1000 + 7) ^ 1 << 63);
        let members: Vec<u64> = g.members.iter().flat_map(|(id, roles)| [leak([&roles[..], &[0]].concat()) as u64, roles.len() as u64, joined, *id]).collect();
        let maybe = |t: Option<&str>| t.map_or([u64::MAX, 7, 7], |v| [9, plain(v), v.len() as u64]);
        let vanity = maybe(g.vanity);
        let boosts = g.boosts.map_or(0, |n| 1 | u64::from(n) << 32);
        let members_len = g.members.len() as u64;
        let mut r = vec![g.id, g.inner_id, arc_str(g.name), g.name.len() as u64, g.owner];
        r.extend([5, plain("de"), 2]);
        r.extend(vanity);
        r.extend([0x0203, boosts, 7, leak(arc) as u64, 7, leak([&members[..], &[0]].concat()) as u64, members_len, 7, 7]);
        r.extend([g.icon, g.banner, g.description].into_iter().flat_map(maybe));
        r
    }

    fn person(id: u64, name: &str, shown: Option<&str>, avatar: Option<&str>) -> Vec<u64> {
        let maybe = |t: Option<&str>| t.map_or([0, 7], |t| [arc_str(t), t.len() as u64]);
        [vec![1, id, arc_str(name), name.len() as u64], maybe(shown).to_vec(), maybe(avatar).to_vec()].concat()
    }

    fn list(entries: &[Vec<u64>]) -> [u64; 2] {
        [leak([entries.concat(), vec![0]].concat()) as u64, entries.len() as u64]
    }

    /// A context in a window of `account`.
    pub fn context(account: Option<u64>, guilds: &[FakeGuild]) -> *const u8 {
        init_fakes();
        CALLS.take();
        let mut state = vec![7_u64; 0x100 / 8];
        state[0x40 / 8..0x80 / 8].copy_from_slice(&person(ME, "dio", None, None));
        let people = [person(FRIEND, "jotaro", Some("Jotaro"), Some(AVATAR)), person(STRANGER, "kira", None, None)];
        state[0xA0 / 8..0xB0 / 8].copy_from_slice(&list(&people));
        // Text, voice, category, thread; another server's; a group and a DM.
        let channels = [(1, SERVER, 0), (1, SERVER, 2), (1, SERVER, 4), (1, SERVER, 11), (1, FRIEND, 0), (0, STRANGER, 3), (0, FRIEND, 1)];
        // The third word of each: whom it is for, with more above it.
        let rules = [(SERVER, 0x700, 0, 0x400), (MODERATOR, 0x700, 0x2400, 0), (STRANGER, 0x701, 0x800, 0), (IGNORED, 0x701, 0, 1 << 60)];
        let rules = list(&rules.map(|(id, kind, allow, deny)| vec![id, allow, deny, kind]));
        let wrong = list(&[vec![SERVER, 0, 0, 2]]);
        let shared = |list: [u64; 2]| leak(vec![7, list[0], list[1]]) as u64;
        // One with rules, one without, one that hides them, one gone wrong.
        let of = [(arc_str("general"), shared(rules), 7), (arc_str("general"), 0, 7), (arc_str("general"), shared(rules), 0x2_0007), (0, shared(wrong), 7), (0, 0, 7), (0, 0, 7), (0, 0, 7)];
        let mut n = 0;
        let channels = channels.map(|(tag, id, kind)| {
            let (name, rules, flags) = of[n];
            n += 1;
            let own = if kind == 1 { DM } else { CHANNEL + n as u64 - 1 };
            vec![0x7_0000_0000 | tag, id, 0x7_0000 | kind, own, name, 7, rules, flags]
        });
        state[0xB0 / 8..0xC0 / 8].copy_from_slice(&list(&channels));
        // The kind, and below it whether they are ignored.
        let relations = [(FRIEND, 1, 0), (STRANGER, 2, 0), (IGNORED, 0, 1)];
        let relations = relations.map(|(id, kind, ignored)| vec![id, kind << 24 | ignored << 16 | 7]);
        state[RELATIONSHIPS / 8..RELATIONSHIPS / 8 + 4].copy_from_slice(&table(&relations, 0x10));
        state[0x40 / 8] = if account.is_some() { 0xFFFF_FFFF_0000_0001 } else { 2 };
        state[0x48 / 8] = account.unwrap_or(ME);
        let guilds: Vec<_> = guilds.iter().map(guild).collect();
        state[GUILDS / 8..GUILDS / 8 + 4].copy_from_slice(&table(&guilds, GUILD_SIZE));
        let core = leak(vec![leak(state) as u64 - 0x20]);
        let workspace = leak(vec![7, 7, 7, core as u64]);
        leak(vec![workspace as u64]) as *const u8
    }

    /// What a menu in such a window is opened on.
    pub fn target(account: Option<u64>, guilds: &[FakeGuild]) -> Target {
        let workspace = unsafe { *(context(account, guilds) as *const *const u8) };
        Target { client: Some(workspace.wrapping_add(0x18).cast()), ..Target::default() }
    }

    pub const ME: u64 = 80_351_110_224_678_912;
    pub const FRIEND: u64 = 143_091_449_188_057_088;
    pub const STRANGER: u64 = 143_091_449_188_057_999;
    /// The conversation with `FRIEND`.
    pub const DM: u64 = 143_091_449_188_055_555;
    /// Not among the people that Discord knows.
    pub const IGNORED: u64 = 143_091_449_188_057_777;
    pub const AVATAR: &str = "a_0123456789abcdef0123456789abcdef";
    /// The first channel; the others follow, see `context`.
    pub const CHANNEL: u64 = 197_038_439_483_320_000;
    pub const SERVER: u64 = 197_038_439_483_310_086;
    /// A year or so after the server was made.
    pub const JOINED: u64 = 1_500_000_000_123;
    pub const MODERATOR: u64 = 197_038_439_483_310_999;

    pub fn server() -> FakeGuild {
        FakeGuild {
            id: SERVER,
            inner_id: SERVER,
            name: "Stardust Crusaders",
            owner: FRIEND,
            vanity: Some("stardust"),
            boosts: Some(14),
            roles: vec![(SERVER, "@everyone", 0x400), (MODERATOR, "Moderator", 0x2000)],
            role_icons: vec![],
            joined: Some(JOINED),
            members: vec![(FRIEND, vec![]), (ME, vec![MODERATOR])],
            icon: Some("0123456789abcdef0123456789abcdef"),
            banner: None,
            description: Some("Rocks"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    fn client(account: Option<u64>, guilds: &[FakeGuild]) -> Client {
        unsafe { Client::of_context(context(account, guilds)) }.unwrap()
    }

    #[test]
    fn tells_who_is_signed_in() {
        assert_eq!(unsafe { account_id(client(Some(ME), &[])) }, Some(ME));
        assert_eq!(CALLS.take(), ["lock", "unlock"]);
        assert_eq!(unsafe { account_id(client(None, &[])) }, None, "signed out");
    }

    #[test]
    fn an_account_must_have_a_real_id() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
        let from = |ms: u64| (ms - 1_420_070_400_000) << 22;
        assert_eq!(unsafe { account_id(client(Some(from(now)), &[])) }, Some(from(now)));
        for wrong in [0, 1, 0x3870, from(now + 10 * 86_400_000), u64::MAX, 0x7FF6_0000_1000] {
            assert_eq!(unsafe { account_id(client(Some(wrong), &[])) }, None, "{wrong:#x}");
        }
    }

    #[test]
    fn a_channel_has_rules_or_hides_them() {
        let c = client(Some(ME), &[server()]);
        let channel = |n: u64| unsafe { read(c, move |s| s.channel(CHANNEL + n)) }.unwrap();
        let general = channel(0).unwrap();
        assert_eq!((general.guild, general.name.as_deref()), (SERVER, Some("general")));
        let rules = general.rules.unwrap();
        assert_eq!(rules[0], Rule { id: SERVER, person: false, allow: 0, deny: 0x400 });
        assert_eq!(rules[2], Rule { id: STRANGER, person: true, allow: 0x800, deny: 0 });
        assert_eq!((rules.len(), channel(1).unwrap().rules), (4, Some(vec![])));
        assert_eq!(channel(2), Some(Channel { guild: SERVER, name: None, rules: None }));
        assert_eq!([3, 5, 6].map(channel), [None, None, None], "another kind of rule, a group, a DM");
    }

    #[test]
    fn a_record_leads_to_the_same_client() {
        let context = context(Some(ME), &[]);
        let workspace = unsafe { *(context as *const *const u8) };
        assert_eq!(unsafe { account_id(Client::of_record(workspace).unwrap()) }, Some(ME));
        assert!(Client::of_record(std::ptr::null()).is_none());
        let empty = [7_u64, 7, 7, 0];
        assert!(Client::of_record(empty.as_ptr().cast()).is_none(), "no client in it");
    }

    #[test]
    fn a_menu_leads_to_the_same_client() {
        assert_eq!(unsafe { account_id(Client::of_target(&target(Some(ME), &[])).unwrap()) }, Some(ME));
        assert!(unsafe { Client::of_target(&Target::default()) }.is_none(), "the menu doesn't know it");
        let null = Target { client: Some(std::ptr::null()), ..Target::default() };
        assert!(unsafe { Client::of_target(&null) }.is_none());
    }

    #[test]
    fn roles_can_have_a_picture_or_an_emoji() {
        const HASH: &str = "0123456789abcdef0123456789abcdef";
        let c = client(Some(ME), &[FakeGuild { role_icons: vec![[None, Some("\u{1F525}")], [Some(HASH), Some("")]], ..server() }]);
        let g = unsafe { read(c, |s| s.guild(SERVER)) }.unwrap().unwrap();
        assert_eq!((g.roles[0].icon_url(64), g.roles[0].emoji.as_deref()), (None, Some("\u{1F525}")));
        let url = format!("https://cdn.discordapp.com/role-icons/{MODERATOR}/{HASH}.webp?size=64&quality=lossless");
        assert_eq!((g.roles[1].icon_url(64), g.roles[1].emoji.as_deref()), (Some(url), None));
        let odd = Role { icon: Some("../../x".into()), ..g.roles[1].clone() };
        assert_eq!(odd.icon_url(64), None);
    }

    #[test]
    fn copies_a_server() {
        let other = FakeGuild { id: ME, inner_id: ME, vanity: None, boosts: None, ..server() };
        let c = client(Some(ME), &[other, server()]);
        let g = unsafe { read(c, |s| s.guild(SERVER)) }.unwrap().unwrap();
        let role = |id, name: &str, permissions, position: i32| Role { id, name: name.into(), permissions, color: position as u32 * 0xAA, position, icon: None, emoji: None };
        assert_eq!(
            g,
            Guild {
                icon: Some("0123456789abcdef0123456789abcdef".into()),
                banner: None,
                description: Some("Rocks".into()),
                id: SERVER,
                name: "Stardust Crusaders".into(),
                owner: FRIEND,
                locale: Some("de".into()),
                vanity: Some("stardust".into()),
                verification: 3,
                boost_level: 2,
                boosts: Some(14),
                roles: vec![role(SERVER, "@everyone", 0x400, 0), role(MODERATOR, "Moderator", 0x2000, 1)],
            }
        );
        let g = unsafe { read(c, |s| s.guild(ME)) }.unwrap();
        // Its @everyone role would have the server's id.
        assert_eq!(g, None);
        assert_eq!(unsafe { read(c, |s| s.guild(FRIEND)) }, Some(None), "not a server");
    }

    #[test]
    fn finds_the_conversation_with_somebody() {
        let c = client(Some(ME), &[]);
        let dm = |user| unsafe { read(c, move |s| s.dm_with(user)) }.unwrap();
        assert_eq!(dm(FRIEND), Some(Some(DM)));
        assert_eq!(dm(STRANGER), Some(None), "only a group");
    }

    #[test]
    fn a_member_that_is_not_loaded_is_unknown() {
        let c = client(Some(ME), &[server()]);
        let roles = |user| unsafe { read(c, move |s| s.member_roles(SERVER, user)) }.unwrap();
        assert_eq!(roles(ME), Some(vec![MODERATOR]));
        assert_eq!(roles(FRIEND), Some(vec![]), "loaded, without roles");
        assert_eq!(roles(MODERATOR), None, "not loaded");
        assert_eq!(unsafe { read(c, |s| s.member_roles(ME, ME)) }, Some(None), "no such server");
    }

    #[test]
    fn knows_when_somebody_joined() {
        let joined = |g: FakeGuild, user| unsafe { read(client(Some(ME), &[g]), move |s| s.joined(SERVER, user)) }.unwrap();
        assert_eq!(joined(server(), ME), Some(JOINED));
        assert_eq!(joined(server(), STRANGER), None, "not loaded");
        assert_eq!(joined(FakeGuild { joined: None, ..server() }, ME), None);
        let made = created(SERVER).unwrap();
        assert_eq!(joined(FakeGuild { joined: Some(made), ..server() }, ME), Some(made), "its owner");
        assert_eq!(joined(FakeGuild { joined: Some(made - 2 * 86_400_000), ..server() }, ME), None, "before it was made");
        assert_eq!(joined(FakeGuild { joined: Some(1 << 52), ..server() }, ME), None, "in the future");
    }

    #[test]
    fn knows_people_and_what_they_are_to_the_account() {
        let c = client(Some(ME), &[server()]);
        let all = BTreeSet::from([ME, FRIEND, STRANGER, IGNORED]);
        let (people, members, relations) = unsafe { read(c, move |s| (s.people(&all), s.members_among(SERVER, &all), s.relations())) }.unwrap();
        let shown: Vec<_> = people.as_ref().unwrap().iter().map(|p| (p.id, p.name.as_str(), p.shown())).collect();
        assert_eq!(shown, [(ME, "dio", "dio"), (FRIEND, "jotaro", "Jotaro"), (STRANGER, "kira", "kira")]);
        assert_eq!(members, Some(BTreeSet::from([ME, FRIEND])));
        let mut relations: Vec<_> = relations.unwrap().iter().map(|r| (r.user, r.friend, r.blocked, r.ignored)).collect();
        relations.sort();
        assert_eq!(relations, [(FRIEND, true, false, false), (IGNORED, false, false, true), (STRANGER, false, true, false)]);
    }

    #[test]
    fn counts_channels_but_no_threads() {
        let c = client(Some(ME), &[server(), FakeGuild { id: STRANGER, inner_id: STRANGER, ..server() }]);
        let count = |id| unsafe { read(c, move |s| s.channel_count(id)) }.unwrap();
        assert_eq!(count(SERVER), Some(3));
        assert_eq!(count(STRANGER), None, "none is unknown");
        assert_eq!(count(FRIEND), None, "not one of the servers");
    }

    #[test]
    fn addresses_only_lead_to_pictures() {
        let person = |avatar: Option<&str>| Person { id: FRIEND, name: "x".into(), shown_name: None, avatar: avatar.map(Into::into) };
        assert_eq!(person(Some(AVATAR)).picture_url(64), format!("https://cdn.discordapp.com/avatars/{FRIEND}/{AVATAR}.png?size=64"));
        let default = format!("https://cdn.discordapp.com/embed/avatars/{}.png", (FRIEND >> 22) % 6);
        for wrong in [None, Some(""), Some("../../x"), Some("0123456789abcdef?x=1"), Some("a_")] {
            assert_eq!(person(wrong).picture_url(64), default, "{wrong:?}");
        }
        let g = unsafe { read(client(None, &[server()]), |s| s.guild(SERVER)) }.unwrap().unwrap();
        assert_eq!(g.icon_url(128), Some(format!("https://cdn.discordapp.com/icons/{SERVER}/0123456789abcdef0123456789abcdef.png?size=128")));
        assert_eq!(g.banner_url(1024), None);
    }

    #[test]
    fn a_click_leads_to_the_same_client() {
        let workspace = unsafe { *(context(Some(ME), &[]) as *const *mut c_void) };
        let click = |window| Click { data: [0; 2], window, app: std::ptr::null_mut() };
        assert_eq!(unsafe { account_id(Client::of_click(&click(workspace)).unwrap()) }, Some(ME));
        assert!(unsafe { Client::of_click(&click(std::ptr::null_mut())) }.is_none());
    }

    #[test]
    fn what_looks_wrong_is_unknown() {
        for (what, g) in [
            ("another id inside", FakeGuild { inner_id: ME, ..server() }),
            ("no everyone role", FakeGuild { roles: vec![(MODERATOR, "Moderator", 0)], ..server() }),
            ("no roles", FakeGuild { roles: vec![], ..server() }),
            ("an owner that is no id", FakeGuild { owner: 7, ..server() }),
        ] {
            assert_eq!(unsafe { read(client(Some(ME), &[g]), |s| s.guild(SERVER)) }, Some(None), "{what}");
        }
        // Every word of the record in turn is not what it should be.
        let good = client(Some(ME), &[server()]);
        for word in 0..GUILD_SIZE / 8 {
            for bad in [1, 0x7FFF_FFFF_FFFF, u64::MAX - 1] {
                let read = unsafe {
                    read(good, move |s| {
                        let record = s.record(SERVER).unwrap() as *mut u64;
                        let old = record.add(word).replace(bad);
                        let _ = (s.guild(SERVER), s.member_roles(SERVER, ME));
                        record.add(word).write(old);
                    })
                };
                assert!(read.is_some(), "no panic: word {word}, {bad:#x}");
            }
        }
        assert!(unsafe { read(good, |s| s.guild(SERVER)) }.unwrap().is_some());
    }

    #[test]
    fn a_table_of_an_impossible_size_is_not_walked() {
        let c = client(Some(ME), &[server()]);
        for (at, bad) in [(0, 0), (0, 1), (1, 6), (1, u64::MAX), (3, 1 << 40)] {
            let g = unsafe {
                read(c, |s| {
                    let word = (s.0 + GUILDS + at * 8) as *mut u64;
                    let old = word.replace(bad);
                    let g = s.guild(SERVER);
                    word.write(old);
                    g
                })
            };
            assert_eq!(g, Some(None), "{at} {bad:#x}");
        }
    }

    #[test]
    fn the_lock_is_always_released_and_never_taken_twice() {
        let c = client(Some(ME), &[]);
        assert_eq!(unsafe { read(c, |_| panic!("on purpose")) }, None::<()>);
        assert_eq!(CALLS.take(), ["lock", "unlock"]);
        assert_eq!(unsafe { read(c, |_| account_id(c)) }, Some(None), "refused inside another read");
        assert_eq!(CALLS.take(), ["lock", "unlock"]);
        assert_eq!(unsafe { account_id(c) }, Some(ME));
    }

    #[test]
    fn an_id_tells_when_it_was_made() {
        assert_eq!(created(SERVER), Some(1_467_048_024_770));
        assert_eq!(created(7), None);
    }
}
