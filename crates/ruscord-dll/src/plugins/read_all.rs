//! ReadAllNotificationsButton: "Read All" in the server list, below the round
//! Discord button. It marks all servers as read, with what Discord's own "Mark
//! Folder As Read" does. Discord sends the requests, up to 100 channels in
//! each. It takes only channels whose own server is one of the ids it is
//! given, so never a direct message, a group or a message request.

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe, Location};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

use super::{Origin, Plugin};
use crate::host::Host;
use crate::log;
use crate::mem::read_live;
use crate::settings::draw::{El, SmolStr};
use crate::shared::theme::{color_offset, Theme};
use crate::shared::tree::{AnyEl, Carried, Listen, Trees};

pub const READ_ALL: Plugin = Plugin {
    id: "read-all-notifications-button",
    name: "ReadAllNotificationsButton",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/readAllNotificationsButton", &["kemo"]),
    description: "Adds \"Read All\" to the server list, below the Discord button. One click marks all your servers as read, on all your devices. Direct messages stay unread. This can't be undone.",
    needs: &[
        "rail.row",
        "rail.theme",
        "kit.new",
        "kit.id",
        "kit.flex",
        "kit.text_style",
        "kit.text_color",
        "kit.text",
        "kit.child",
        "kit.on_click",
        "lists.div",
        "lists.div_child",
        "lists.div_into",
        "lists.tree",
        "lists.tree_host",
        "read-state.session",
        "read-state.session_key",
        "read-state.store_lock",
        "read-state.store_unlock",
        "read-state.mark_servers",
    ],
    notice: None,
    options: &[],
    start,
    status: None,
};

/// Where a click came from.
struct Click {
    app: *mut c_void,
    /// The id of the view that was drawn: its window's account is the one.
    view: [u32; 2],
}

/// Out, the list, the row's number, three about its looks, the window, the
/// list's context.
type Row = unsafe extern "C-unwind" fn(*mut AnyEl, *const u8, usize, u32, usize, usize, *mut c_void, *const Context) -> *mut AnyEl;
type Plain = unsafe extern "C-unwind" fn(El) -> El;

/// gpui's `Context`: the app and the id of the view it is for.
#[repr(C)]
struct Context {
    app: *mut c_void,
    view: [u32; 2],
}

/// What Discord's getter gives; the theme is in it.
#[repr(C)]
struct Themed {
    other: [usize; 2],
    theme: Theme,
}

/// Discord's text style with 14 pixels, normal weight.
const SMALL: u16 = 0x0F;
/// Bytes of a row's description, which starts with its kind.
const ROW_SIZE: usize = 16;
const ID: &str = "ruscord-read-all";

/// What draws the button.
struct Parts {
    /// Where the list has its rows, with their number right behind, and the
    /// kind of the one with the round Discord button.
    rows: usize,
    home: u32,
    /// Where a theme has the text's colour.
    color: usize,
    theme: unsafe extern "C-unwind" fn(*mut c_void) -> *const Themed,
    new: unsafe extern "C-unwind" fn() -> El,
    id: unsafe extern "C-unwind" fn(El, *const u8, usize) -> El,
    flex: Plain,
    text_style: unsafe extern "C-unwind" fn(El, u16) -> El,
    text_color: unsafe extern "C-unwind" fn(El, u32) -> El,
    /// Moves the text out of the pointer.
    text: unsafe extern "C-unwind" fn(El, *mut SmolStr) -> El,
    child: unsafe extern "C-unwind" fn(El, El) -> El,
    /// Only for the looks.
    center: Option<Plain>,
    pointer: Option<Plain>,
    trees: Trees,
}

static PARTS: OnceLock<Parts> = OnceLock::new();
static ROW: AtomicUsize = AtomicUsize::new(0);
static LISTEN: Listen = Listen::new(clicked);

type Loc = *const Location<'static>;
type SessionOf = unsafe extern "C-unwind" fn(u32, u32, *mut c_void) -> *const u8;
type KeyPart = unsafe extern "C-unwind" fn(*const u8) -> u64;
type Lock = unsafe extern "C-unwind" fn(*mut Guard, *const u8, Loc) -> *mut Guard;
type Unlock = unsafe extern "C-unwind" fn(*mut Guard);
type MarkServers = unsafe extern "C-unwind" fn(*const u8, u64, u64, *const u64, usize, *mut c_void);

/// Discord's read lock on its store. The first word leads to the store.
#[repr(C, align(16))]
struct Guard([usize; 4]);

struct Discord {
    session: SessionOf,
    key_part: KeyPart,
    lock: Lock,
    unlock: Unlock,
    mark_servers: MarkServers,
    /// Where a session has its client and its key.
    client: usize,
    key: usize,
    /// Where the store is behind the lock.
    store: usize,
    servers: ServerMap,
}

/// Where the store has its hash map of servers.
#[derive(Clone, Copy)]
struct ServerMap {
    control: usize,
    mask: usize,
    count: usize,
    /// Bytes for one server.
    size: usize,
}

static DISCORD: OnceLock<Discord> = OnceLock::new();

fn start(host: &Host) -> Result<(), String> {
    let discord = Discord::load(host)?;
    let parts = Parts::load(host)?;
    DISCORD.set(discord).map_err(|_| "started twice")?;
    PARTS.set(parts).map_err(|_| "started twice")?;
    // SAFETY: the type is that of the role. Plugins start before Discord's own
    // code, and the hook stays in.
    unsafe { host.hook("rail.row", row as Row as usize, &ROW) }?;
    Ok(())
}

impl Parts {
    fn load(host: &Host) -> Result<Parts, String> {
        const COLOR: &str = "theme.interactive_icon_default";
        let rows = host.constant("rail.rows")? as usize;
        if rows % 8 != 0 || rows >= 0x1000 {
            return Err(format!("rail.rows is not plausible: {rows:#x}"));
        }
        // SAFETY: each type is that of its role.
        unsafe {
            Ok(Parts {
                rows,
                home: host.constant("rail.home")?,
                color: color_offset(COLOR, host.constant(COLOR)?)?,
                theme: host.call("rail.theme")?,
                new: host.call("kit.new")?,
                id: host.call("kit.id")?,
                flex: host.call("kit.flex")?,
                text_style: host.call("kit.text_style")?,
                text_color: host.call("kit.text_color")?,
                text: host.call("kit.text")?,
                child: host.call("kit.child")?,
                center: host.call("kit.justify_center").ok(),
                pointer: host.call("kit.cursor_pointer").ok(),
                trees: Trees::load(host)?,
            })
        }
    }

    /// Whether this is the row with the round Discord button.
    unsafe fn is_home(&self, list: *const u8, number: usize) -> bool {
        let [rows, count] = *(list.add(self.rows) as *const [usize; 2]);
        number < count && *((rows + number * ROW_SIZE) as *const u32) == self.home
    }

    /// "Read All" in the middle of the list's width, all of which can be clicked.
    unsafe fn button(&self, color: u32, view: [u32; 2]) -> El {
        let plain = |part: Option<Plain>, el: El| match part {
            Some(f) => unsafe { f(el) },
            None => el,
        };
        let text = (self.text_color)((self.text_style)((self.new)(), SMALL), color);
        let text = (self.text)(text, &mut SmolStr::new("Read All"));
        let all = (self.flex)((self.id)((self.new)(), ID.as_ptr(), ID.len()));
        let all = plain(self.pointer, plain(self.center, all));
        self.trees.on_click((self.child)(all, text), u64::from(view[0]) | u64::from(view[1]) << 32)
    }
}

unsafe extern "C-unwind" fn row(
    out: *mut AnyEl,
    list: *const u8,
    number: usize,
    a4: u32,
    a5: usize,
    a6: usize,
    window: *mut c_void,
    cx: *const Context,
) -> *mut AnyEl {
    let original: Row = std::mem::transmute(ROW.load(Ordering::Acquire));
    let home = PARTS.get().filter(|p| p.is_home(list, number));
    let result = original(out, list, number, a4, a5, a6, window, cx);
    let Some(parts) = home else { return result };
    let Context { app, view } = *cx;
    let Some(color) = (parts.theme)(app).as_ref().and_then(|t| t.theme.color(parts.color)) else { return result };
    let button = parts.button(color, view);
    out.write(parts.trees.below(out.read(), button, ID, &LISTEN, window, app));
    result
}

unsafe extern "C-unwind" fn clicked(_: *const c_void, message: *const Carried, _window: *mut c_void, app: *mut c_void) {
    let Some(view) = (*message).word() else { return };
    let Some(discord) = DISCORD.get() else { return };
    // This is a click, so Discord's UI thread, with its own app.
    let said = discord.mark(&Click { app, view: [view as u32, (view >> 32) as u32] });
    let _ = catch_unwind(|| log::append(&format!("plugin {}: {said}", READ_ALL.id)));
}

impl Discord {
    fn load(host: &Host) -> Result<Discord, String> {
        let at = |name: &str| host.constant(&format!("read-state.{name}")).map(|n| n as usize);
        let servers = ServerMap {
            control: at("servers")?,
            mask: at("servers_mask")?,
            count: at("servers_count")?,
            size: at("server_size")?,
        };
        // SAFETY: each type is that of its role.
        unsafe {
            Ok(Discord {
                session: host.call("read-state.session")?,
                key_part: host.call("read-state.session_key")?,
                lock: host.call("read-state.store_lock")?,
                unlock: host.call("read-state.store_unlock")?,
                mark_servers: host.call("read-state.mark_servers")?,
                client: at("client")?,
                key: at("key")?,
                store: at("store")?,
                servers,
            })
        }
    }

    /// Marks all servers as read, for the account of the window that was
    /// clicked. What it did, for the log.
    ///
    /// # Safety
    ///
    /// Only for a click, on Discord's UI thread.
    unsafe fn mark(&self, click: &Click) -> String {
        let session = (self.session)(click.view[0], click.view[1], click.app);
        if session.is_null() {
            return "nothing was marked: no account in this window".into();
        }
        let client = session.add(self.client);
        let ids = match self.servers(client) {
            Ok(ids) => ids,
            Err(e) => return format!("nothing was marked: {e}"),
        };
        if ids.is_empty() {
            return "nothing was marked: no servers".into();
        }
        let key = *(session.add(self.key) as *const u64);
        (self.mark_servers)(client, key, (self.key_part)(client), ids.as_ptr(), ids.len(), click.app);
        format!("{} servers were marked as read", ids.len())
    }

    /// The ids of all servers. The store is locked only while they are copied:
    /// marking needs it too.
    unsafe fn servers(&self, client: *const u8) -> Result<Vec<u64>, String> {
        let mut guard = Guard([0; 4]);
        (self.lock)(&mut guard, client, Location::caller());
        // A bug of ours must not leave it locked.
        let ids = catch_unwind(AssertUnwindSafe(|| server_ids(guard.0[0].wrapping_add(self.store), self.servers)));
        (self.unlock)(&mut guard);
        ids.unwrap_or_else(|_| Err("reading the servers panicked".into()))
    }
}

/// Far more servers than an account can be in.
const MAX_SLOTS: usize = 0x1_0000;
/// Ids hold a time in their upper bits, so real ones are never this small.
const MIN_ID: u64 = 1 << 22;

/// The ids in the map `at` of the store, without those that can't be a
/// server's. If anything about the map itself looks wrong, none at all.
fn server_ids(store: usize, at: ServerMap) -> Result<Vec<u64>, String> {
    let word = |addr: usize| Some(u64::from_ne_bytes(read_live(addr, 8)?.try_into().ok()?));
    let field = |offset: usize| word(store.wrapping_add(offset)).map(|v| v as usize).ok_or("the servers could not be read");
    let (control, mask, count) = (field(at.control)?, field(at.mask)?, field(at.count)?);
    let slots = mask.checked_add(1).filter(|n| n.is_power_of_two() && *n <= MAX_SLOTS);
    let slots = slots.ok_or("the list of servers looks different")?;

    let used = read_live(control, slots).ok_or("the list of servers could not be read")?;
    // The upper bit marks a place without a server.
    let used: Vec<usize> = (0..slots).filter(|&slot| used[slot] & 0x80 == 0).collect();
    if used.len() != count {
        return Err(format!("found {} of {count} servers", used.len()));
    }
    let id = |slot: usize| word(control.wrapping_sub((slot + 1).wrapping_mul(at.size)));
    let mut ids: Vec<u64> = used.into_iter().map(id).collect::<Option<_>>().ok_or("a server could not be read")?;
    ids.retain(|&id| id >= MIN_ID);

    let mut different = ids.clone();
    different.sort_unstable();
    different.dedup();
    if different.len() != ids.len() {
        return Err("a server is there twice".into());
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use std::cell::{Cell, RefCell};

    use crate::shared::tree::testing::{self as trees, any, el, said as shown, take};

    const APP: *mut c_void = trees::APP as *mut c_void;
    const MAP: ServerMap = ServerMap { control: 0x40, mask: 0x48, count: 0x58, size: 0x28 };
    const STORE: usize = 0x10;
    const A: u64 = 100_000_000_000_000_001;
    const B: u64 = 100_000_000_000_000_002;
    const C: u64 = 100_000_000_000_000_003;

    /// A store with a hash map as Rust's: entries backwards from the control
    /// bytes, which are 0xFF (free) or 0x80 (deleted) where there is none.
    struct Store {
        words: Vec<u64>,
        _table: Vec<u64>,
    }

    impl Store {
        fn new(slots: usize, servers: &[(usize, u64)]) -> Store {
            let entry = MAP.size / 8;
            let mut table = vec![0xDEAD_u64; slots * entry];
            let mut control = vec![0xFFu8; slots + 16];
            if slots > 1 {
                control[slots - 1] = 0x80;
            }
            for &(slot, id) in servers {
                table[(slots - 1 - slot) * entry] = id;
                control[slot] = 0x33;
            }
            table.extend(control.chunks(8).map(|c| c.iter().rev().fold(0, |n, &b| n << 8 | b as u64)));
            let mut words = vec![0u64; 16];
            words[(STORE + MAP.control) / 8] = table.as_ptr() as u64 + (slots * MAP.size) as u64;
            words[(STORE + MAP.mask) / 8] = slots as u64 - 1;
            words[(STORE + MAP.count) / 8] = servers.len() as u64;
            Store { words, _table: table }
        }

        fn set(mut self, at: usize, value: u64) -> Store {
            self.words[(STORE + at) / 8] = value;
            self
        }

        fn ids(&self) -> Result<Vec<u64>, String> {
            server_ids(self.words.as_ptr() as usize + STORE, MAP)
        }
    }

    #[test]
    fn reads_every_server_once() {
        assert_eq!(Store::new(8, &[(0, A), (3, B), (6, C)]).ids().unwrap(), [A, B, C]);
        assert_eq!(Store::new(8, &[]).ids().unwrap(), [0; 0]);
    }

    #[test]
    fn a_map_that_looks_wrong_is_not_used() {
        let good = || Store::new(8, &[(0, A), (3, B)]);
        for (what, store) in [
            ("more than are there", good().set(MAP.count, 3)),
            ("fewer than are there", good().set(MAP.count, 1)),
            ("no power of two", good().set(MAP.mask, 6)),
            ("far too large", good().set(MAP.mask, 0x1_FFFF)),
            ("overflow", good().set(MAP.mask, u64::MAX)),
            ("nowhere", good().set(MAP.control, 0x10)),
            ("twice", Store::new(8, &[(0, A), (3, A)])),
        ] {
            assert!(store.ids().is_err(), "{what}");
        }
    }

    #[test]
    fn a_server_without_a_valid_id_is_left_out() {
        for missing in [0, 5, MIN_ID - 1] {
            assert_eq!(Store::new(8, &[(0, A), (3, missing), (6, B)]).ids().unwrap(), [A, B], "{missing}");
        }
        assert_eq!(Store::new(8, &[(0, 0), (3, 0)]).ids().unwrap(), [0; 0]);
    }

    thread_local! {
        static CALLS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        static STORE_AT: Cell<usize> = const { Cell::new(0) };
        static LOCKED: Cell<i32> = const { Cell::new(0) };
        static SESSION: RefCell<[u64; 8]> = const { RefCell::new([0; 8]) };
        static LOGGED_IN: Cell<bool> = const { Cell::new(true) };
    }

    fn call(what: String) {
        assert_eq!(LOCKED.get(), 0, "{what} while the store is locked");
        CALLS.with_borrow_mut(|c| c.push(what));
    }

    fn session_at() -> *const u8 {
        SESSION.with_borrow(|s| s.as_ptr() as *const u8)
    }

    unsafe extern "C-unwind" fn session(a: u32, b: u32, app: *mut c_void) -> *const u8 {
        assert_eq!((a, b, app), (3, 4, APP));
        if LOGGED_IN.get() { session_at() } else { std::ptr::null() }
    }

    unsafe extern "C-unwind" fn key_part(client: *const u8) -> u64 {
        assert_eq!(client, session_at().add(0x20));
        0xB
    }

    unsafe extern "C-unwind" fn lock(guard: *mut Guard, client: *const u8, loc: Loc) -> *mut Guard {
        assert_eq!(client, session_at().add(0x20));
        assert!((*loc).line() > 0);
        LOCKED.set(LOCKED.get() + 1);
        (*guard).0[0] = STORE_AT.get();
        guard
    }

    unsafe extern "C-unwind" fn unlock(guard: *mut Guard) {
        assert_eq!((*guard).0[0], STORE_AT.get());
        LOCKED.set(LOCKED.get() - 1);
    }

    unsafe extern "C-unwind" fn mark_servers(client: *const u8, a: u64, b: u64, ids: *const u64, len: usize, app: *mut c_void) {
        assert_eq!((client, a, b, app), (session_at().add(0x20), 0xA, 0xB, APP));
        call(format!("servers {:?}", std::slice::from_raw_parts(ids, len)));
    }

    /// Clicks with this store; what was called, and the line for the log.
    fn mark(store: &Store) -> (Vec<String>, String) {
        let discord = Discord {
            session,
            key_part,
            lock,
            unlock,
            mark_servers,
            client: 0x20,
            key: 0x30,
            store: STORE,
            servers: MAP,
        };
        SESSION.with_borrow_mut(|s| s[6] = 0xA);
        STORE_AT.set(store.words.as_ptr() as usize);
        let said = unsafe { discord.mark(&Click { app: APP, view: [3, 4] }) };
        assert_eq!(LOCKED.get(), 0, "unlocked");
        (CALLS.take(), said)
    }

    #[test]
    fn marks_all_servers_and_nothing_else() {
        let (calls, said) = mark(&Store::new(8, &[(0, A), (3, B), (6, C)]));
        assert_eq!(calls, [format!("servers [{A}, {B}, {C}]")]);
        assert!(said.contains("3 servers"), "{said}");
    }

    /// Discord takes the channels whose own server is the id it is given, so
    /// direct messages could only come in with an id that is no server's.
    #[test]
    fn nothing_without_a_server_is_marked() {
        assert_eq!(mark(&Store::new(8, &[(0, 0), (3, A)])).0, [format!("servers [{A}]")]);
        for none in [Store::new(4, &[]), Store::new(8, &[(0, 0)]), Store::new(8, &[(0, 0), (3, 5)])] {
            let (calls, said) = mark(&none);
            assert_eq!(calls, [""; 0]);
            assert!(said.contains("nothing"), "{said}");
        }
    }

    #[test]
    fn says_what_it_does_before_it_does_it() {
        for text in [READ_ALL.description] {
            let text = text.to_lowercase();
            for part in ["all", "servers", "direct messages stay unread", "can't be undone"] {
                assert!(text.contains(part), "{part}: {text}");
            }
        }
        assert!(!READ_ALL.needs.contains(&"read-state.center_update"), "that marks direct messages");
    }

    #[test]
    fn does_nothing_if_something_is_wrong() {
        let (calls, said) = mark(&Store::new(8, &[(0, A)]).set(MAP.count, 9));
        assert_eq!(calls, [""; 0]);
        assert!(said.contains("nothing"), "{said}");
        LOGGED_IN.set(false);
        assert_eq!(mark(&Store::new(8, &[(0, A)])).0, [""; 0]);
    }

    unsafe extern "C-unwind" fn themed(app: *mut c_void) -> *const Themed {
        assert_eq!(app, APP);
        THEMED.get() as *const Themed
    }
    unsafe extern "C-unwind" fn new() -> El {
        el(String::new())
    }
    unsafe extern "C-unwind" fn id(e: El, p: *const u8, n: usize) -> El {
        el(format!("{}#{}", take(e), std::str::from_utf8(std::slice::from_raw_parts(p, n)).unwrap()))
    }
    unsafe extern "C-unwind" fn flex(e: El) -> El {
        el(take(e) + " flex")
    }
    unsafe extern "C-unwind" fn center(e: El) -> El {
        el(take(e) + " center")
    }
    unsafe extern "C-unwind" fn pointer(e: El) -> El {
        el(take(e) + " pointer")
    }
    unsafe extern "C-unwind" fn text_style(e: El, style: u16) -> El {
        el(format!("{}{style:#x} ", take(e)))
    }
    unsafe extern "C-unwind" fn text_color(e: El, color: u32) -> El {
        el(format!("{}{color:#x} ", take(e)))
    }
    unsafe extern "C-unwind" fn text(e: El, t: *mut SmolStr) -> El {
        let [tag, ptr, len] = *(t as *const [usize; 3]);
        assert_eq!(tag as u8, 0x18, "a text that is never freed");
        el(take(e) + std::str::from_utf8(std::slice::from_raw_parts(ptr as *const u8, len)).unwrap())
    }
    unsafe extern "C-unwind" fn child(e: El, c: El) -> El {
        let c = take(c);
        el(format!("{} [{c}]", take(e)))
    }

    thread_local!(static THEMED: Cell<usize> = const { Cell::new(0) });

    /// Discord's row says its number, and checks what it gets.
    unsafe extern "C-unwind" fn fake_row(
        out: *mut AnyEl,
        list: *const u8,
        number: usize,
        a4: u32,
        a5: usize,
        a6: usize,
        window: *mut c_void,
        cx: *const Context,
    ) -> *mut AnyEl {
        assert_eq!((list.is_null(), a4, a5, a6, window as usize, (*cx).app), (false, 4, 5, 6, trees::WINDOW, APP));
        out.write(any(&format!("row {number}")));
        out
    }

    const ROWS: usize = 0x40;
    const CONSTANTS: [&str; 7] = ["client", "key", "store", "servers", "servers_mask", "servers_count", "server_size"];

    #[test]
    fn only_the_row_of_the_discord_button_gets_the_text() {
        let fakes = [
            ("rail.row", fake_row as *const ()),
            ("rail.theme", themed as *const ()),
            ("kit.new", new as *const ()),
            ("kit.id", id as *const ()),
            ("kit.flex", flex as *const ()),
            ("kit.text_style", text_style as *const ()),
            ("kit.text_color", text_color as *const ()),
            ("kit.text", text as *const ()),
            ("kit.child", child as *const ()),
            ("kit.justify_center", center as *const ()),
            ("kit.cursor_pointer", pointer as *const ()),
            ("read-state.session", session as *const ()),
            ("read-state.session_key", key_part as *const ()),
            ("read-state.store_lock", lock as *const ()),
            ("read-state.store_unlock", unlock as *const ()),
            ("read-state.mark_servers", mark_servers as *const ()),
        ];
        let code: Vec<(&str, Vec<u8>)> = fakes
            .into_iter()
            .chain(trees::FAKES)
            .map(|(role, f)| (role, [&[0x48, 0xB8][..], &(f as usize).to_le_bytes(), &[0x0F, 0x1F, 0x40, 0, 0xFF, 0xE0]].concat()))
            .collect();
        for role in READ_ALL.needs {
            assert!(code.iter().any(|c| c.0 == *role), "{role}");
        }
        let code: Vec<(&str, &[u8])> = code.iter().map(|(role, code)| (*role, &code[..])).collect();
        let (mut report, base) = image(&code);
        let values = [0x20, 0x30, STORE, MAP.control, MAP.mask, MAP.count, MAP.size];
        report.constants.extend(CONSTANTS.iter().zip(values).map(|(n, v)| (format!("read-state.{n}"), v as u32)));
        report.constants.extend([("rail.home".to_string(), 9), ("theme.interactive_icon_default".to_string(), 4)]);
        for odd in [None, Some(0x1000), Some(0x44)] {
            report.constants.extend(odd.map(|at| ("rail.rows".to_string(), at)));
            assert!(Parts::load(&Host { report: &report, base }).err().unwrap().contains("rail.rows"));
        }
        report.constants.insert("rail.rows".into(), ROWS as u32);
        start(&Host { report: &report, base }).unwrap();

        let row: Row = unsafe { std::mem::transmute(base) };
        let colors = [1u32, 0xAABB_CCFF];
        let theme = |form| Themed { other: [8, 9], theme: Theme::new(form, colors.as_ptr() as usize) };
        let (good, odd) = (theme(0), theme(7));
        // Kind and what belongs to it.
        let rows: [[u32; 4]; 3] = [[2, 9, 9, 9], [9, 0, 0, 0], [0, 9, 9, 9]];
        let mut list = [0usize; 0x10];
        list[ROWS / 8..][..2].copy_from_slice(&[rows.as_ptr() as usize, rows.len()]);
        let draw = |number, themed: *const Themed| unsafe {
            THEMED.set(themed as usize);
            // One word further, so that it is not at a multiple of 16.
            let mut place = [0usize; 6];
            let out = place.as_mut_ptr().add(if place.as_ptr() as usize % 16 == 0 { 1 } else { 0 }).cast::<AnyEl>();
            let cx = Context { app: APP, view: [3, 4] };
            assert_eq!(row(out, list.as_ptr().cast(), number, 4, 5, 6, trees::WINDOW as *mut c_void, &cx), out);
            let said = shown(out.read());
            assert_eq!(trees::LEFT.get(), 0, "each element has one owner");
            said
        };
        assert_eq!(
            draw(1, &good),
            "<row 1><ruscord-read-all: #ruscord-read-all flex center pointer [0xf 0xaabbccff Read All]>",
            "below the round button"
        );
        for other in [0, 2, 3, usize::MAX] {
            assert_eq!(draw(other, &good), format!("row {other}"));
        }
        assert_eq!(draw(1, &odd), "row 1", "an unknown theme");
        assert_eq!(draw(1, std::ptr::null()), "row 1");

        // One click is enough, and it is for the account of that view.
        let store = Store::new(8, &[(0, A), (3, B)]);
        SESSION.with_borrow_mut(|s| s[6] = 0xA);
        STORE_AT.set(store.words.as_ptr() as usize);
        trees::click();
        assert_eq!(CALLS.take(), [format!("servers [{A}, {B}]")]);
    }

    #[test]
    fn everything_must_be_found() {
        let code: Vec<(&str, &[u8])> = READ_ALL.needs.iter().map(|role| (*role, &[0x90u8][..])).collect();
        for role in crate::shared::tree::NEEDS {
            assert!(READ_ALL.needs.contains(role), "{role}");
        }
        let load = |without: &str| {
            let (mut report, base) = image(&code);
            report.constants.extend(CONSTANTS.iter().filter(|n| **n != without).map(|n| (format!("read-state.{n}"), 0x20)));
            Discord::load(&Host { report: &report, base })
        };
        for name in CONSTANTS {
            assert!(load(name).err().unwrap().contains(name), "{name}");
        }
        let all = load("").unwrap();
        assert_eq!((all.client, all.servers.size), (0x20, 0x20));
    }
}
