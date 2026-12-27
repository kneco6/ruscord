//! "Share Spotify Activity", the menu behind a right click on the button.
//! As in the original, it is only there with exactly one connection to Spotify
//! that was not revoked.
//!
//! An element has a list of what to do when a mouse button is pressed on it.
//! Discord hands that on to gpui when it draws the element, and gpui checks the
//! button and whether the mouse is there. The menu opens in the window's
//! workspace, like Discord's own.
//!
//! A choice starts what Discord's own switch in a server's privacy settings
//! starts: it goes through the account's connections, takes those to Spotify
//! that were not revoked and are not yet as chosen, and has Discord change them.

use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::host::Host;
use crate::mem;
use crate::settings::draw::El;
use crate::shared::menus::{Action, Click, Item, Weak};
use crate::shared::state::{self, Client, Place, PLACE};

pub const LABEL: &str = "Share Spotify Activity";
const TYPE: &str = "spotify";

/// What this needs besides an `Opener` and what the plugin needs anyway.
/// Without any of it there is only the button.
#[cfg(test)]
const ROLES: [&str; 7] =
    ["spotify.slots", "spotify.workspace", "spotify.connections", "spotify.share", "spotify.session_key", "lists.event_at", "lists.entity_drop"];

/// More than any of the offsets, except for the window's and the state's.
const MAX_AT: u32 = 0x400;
/// Nobody has more connections.
const MAX_CONNECTIONS: usize = 1000;
/// The right button, as gpui counts them.
const RIGHT: usize = 3;
/// The room of a list that is not there.
const NO_LIST: usize = usize::MAX;

/// Rust's `Vec` as Discord's build lays it out.
#[repr(C)]
struct List<T> {
    cap: usize,
    ptr: *mut T,
    len: usize,
}

/// A button, and what is called: a counted closure and its vtable.
#[repr(C)]
struct Press {
    button: usize,
    closure: *const Closure,
    vtable: *const PressVtable,
}

/// The insides of an `Rc` around a closure without data. Discord counts it up
/// and down on its UI thread, and it never gets to 0.
#[repr(C)]
struct Closure(UnsafeCell<[usize; 2]>);

// SAFETY: only used on Discord's UI thread.
unsafe impl Sync for Closure {}

static PRESSED: Closure = Closure(UnsafeCell::new([1 << 40; 2]));

/// The closure's data, the event, the window, the app.
pub type OnPress = unsafe extern "C-unwind" fn(*const c_void, *const u8, *mut c_void, *mut c_void);

/// The vtable of a `dyn Fn` that has no data.
#[repr(C)]
pub struct PressVtable {
    drop: usize,
    size: usize,
    align: usize,
    calls: [OnPress; 3],
}

impl PressVtable {
    pub const fn new(call: OnPress) -> PressVtable {
        PressVtable { drop: 0, size: 0, align: 1, calls: [call; 3] }
    }
}

/// Room for the task that a choice starts. It has 0x80 bytes in Discord.
type Task = [u64; 32];
/// The future of Discord's switch, before it runs for the first time.
type Choice = [u64; CHOICE / 8];
const CHOICE: usize = 0x78;

pub struct Spotify {
    /// Gives the insides of an element, and from there its rarely used part.
    fields: unsafe extern "C-unwind" fn(*mut El) -> *mut c_void,
    slots: unsafe extern "C-unwind" fn(*mut c_void) -> *mut c_void,
    alloc: unsafe extern "C-unwind" fn(usize, usize) -> *mut c_void,
    /// Out, the event, the window: the place comes first.
    event_at: unsafe extern "C-unwind" fn(*mut [f32; 6], *const u8, *const c_void) -> *mut [f32; 6],
    /// Out, both halves of the window's number, the app. The first half of what
    /// it gives is 0 if there is none; else it has to be given up.
    workspace: unsafe extern "C-unwind" fn(*mut Weak, u32, u32, *mut c_void) -> *mut Weak,
    drop: unsafe extern "C-unwind" fn(*mut Weak),
    session: unsafe extern "C-unwind" fn(*mut c_void, *mut c_void) -> *const c_void,
    client: unsafe extern "C-unwind" fn(*const c_void) -> *const usize,
    session_key: unsafe extern "C-unwind" fn(*const c_void) -> u64,
    /// From their place in the state, while that is locked; null if they are
    /// not there yet.
    connections: unsafe extern "C-unwind" fn(usize) -> *const List<u8>,
    /// Out, the session's number and key, the app, the future (moved), where
    /// in the code.
    share: unsafe extern "C-unwind" fn(*mut Task, u64, u64, *mut c_void, *mut Choice, *const Place) -> *mut Task,

    presses_at: usize,
    window_id: usize,
    connections_at: usize,
    size: usize,
    /// In a connection.
    kind: usize,
    revoked: usize,
    shown: usize,
    /// Where the future has its state. The client is before it, and what was
    /// chosen behind it.
    state_at: usize,
    id_at: usize,
    key_at: usize,
}

impl Spotify {
    /// Looks everything up, and changes nothing.
    pub fn load(host: &Host) -> Result<Spotify, String> {
        let any = |name: &str| host.constant(name).map(|v| v as usize);
        let at = |name: &str| any(name).and_then(|v| if v < MAX_AT as usize { Ok(v) } else { Err(format!("{name} is too large: {v:#x}")) });
        let is = |name: &str, fits: bool| if fits { Ok(()) } else { Err(format!("{name} is not as known")) };
        let (size, kind) = (at("spotify.connection_size")?, at("spotify.connection_type")?);
        let [revoked, shown] = [at("spotify.connection_revoked")?, at("spotify.connection_shown")?];
        is("spotify.connection_type", kind + size_of::<List<u8>>() <= size)?;
        is("spotify.connection_size", revoked < size && shown < size)?;
        is("spotify.choice_size", at("spotify.choice_size")? == CHOICE)?;
        let state_at = at("spotify.choice_state")?;
        is("spotify.choice_state", state_at % 8 == 0 && (8..CHOICE - 1).contains(&state_at))?;
        // SAFETY: the scanner finds these roles only where the types fit.
        unsafe {
            Ok(Spotify {
                fields: host.call("modal.hover_fields")?,
                slots: host.call("spotify.slots")?,
                alloc: host.call("modal.alloc")?,
                event_at: host.call("lists.event_at")?,
                workspace: host.call("spotify.workspace")?,
                drop: host.call("lists.entity_drop")?,
                session: host.call("media.window_session")?,
                client: host.call("media.menu_client")?,
                session_key: host.call("spotify.session_key")?,
                connections: host.call("spotify.connections")?,
                share: host.call("spotify.share")?,
                presses_at: at("spotify.presses_at")?,
                window_id: any("spotify.window_id")?,
                connections_at: any("spotify.connections_at")?,
                size,
                kind,
                revoked,
                shown,
                state_at,
                id_at: at("spotify.session_id_at")?,
                key_at: at("spotify.session_key_at")?,
            })
        }
    }

    /// Has `vtable` called on a right click on the element.
    ///
    /// # Safety
    ///
    /// `el` must be a new element of Discord's, on the UI thread.
    pub unsafe fn listens(&self, mut el: El, vtable: &'static PressVtable) -> El {
        let list = (self.slots)((self.fields)(&mut el)).byte_add(self.presses_at).cast::<List<Press>>();
        // Our element has none yet. If it does, it is not what we think.
        if (*list).cap != NO_LIST {
            return el;
        }
        let press = (self.alloc)(size_of::<Press>(), align_of::<Press>()).cast::<Press>();
        if !press.is_null() {
            press.write(Press { button: RIGHT, closure: &PRESSED, vtable });
            list.write(List { cap: 1, ptr: press, len: 1 });
        }
        el
    }

    /// Whether the activity of the only connection to Spotify is shown; `None`
    /// with none, or with several.
    ///
    /// # Safety
    ///
    /// With the window and the app of an event that Discord handles.
    unsafe fn only_one(&self, window: *mut c_void, app: *mut c_void) -> Option<bool> {
        let session = Some((self.session)(window, app)).filter(|s| !s.is_null())?;
        state::read(Client::of_handle((self.client)(session))?, |state| {
            // SAFETY: the state is locked, and all of it was checked.
            let list = unsafe { (self.connections)(state.address() as usize + self.connections_at).as_ref() }?;
            if list.len > MAX_CONNECTIONS || !mem::readable_at(list.ptr as usize, list.len * self.size) {
                return None;
            }
            let mut ours = (0..list.len).map(|n| unsafe { list.ptr.add(n * self.size) }).filter(|&c| unsafe { self.is_ours(c) });
            let one = ours.next().filter(|_| ours.next().is_none())?;
            Some(unsafe { one.add(self.shown).read() } != 0)
        })?
    }

    unsafe fn is_ours(&self, connection: *const u8) -> bool {
        let kind = connection.add(self.kind).cast::<List<u8>>().read();
        let is_spotify = kind.len == TYPE.len() && mem::readable_at(kind.ptr as usize, kind.len) && std::slice::from_raw_parts(kind.ptr, kind.len) == TYPE.as_bytes();
        is_spotify && connection.add(self.revoked).read() == 0
    }

    /// On a right click: hands `show` the window's workspace, the place, and
    /// what belongs into the menu, if there is to be one.
    ///
    /// # Safety
    ///
    /// With what Discord calls an `OnPress` with.
    pub unsafe fn offer(&self, event: *const u8, window: *mut c_void, app: *mut c_void, chosen: fn(&Click), show: impl FnOnce(&Weak, [f32; 2], Vec<Item>)) {
        let Some(shown) = self.only_one(window, app) else { return };
        let mut at = [0.0; 6];
        (self.event_at)(&mut at, event, window);
        let [low, high] = window.byte_add(self.window_id).cast::<[u32; 2]>().read_unaligned();
        let mut workspace = Weak { entity: [0; 2], counts: std::ptr::null(), type_id: [0; 2] };
        (self.workspace)(&mut workspace, low, high, app);
        if workspace.entity[0] != 0 {
            show(&workspace, [at[0], at[1]], vec![Item::new(LABEL, None, Action::run(chosen, [!shown as u64, 0])).checked(shown)]);
            (self.drop)(&mut workspace);
        }
    }

    /// Has Discord show the activity or hide it, and says whether it began.
    ///
    /// # Safety
    ///
    /// With the window and the app of a click on the entry.
    pub unsafe fn choose(&self, wanted: bool, window: *mut c_void, app: *mut c_void) -> bool {
        // It may have changed while the menu was open.
        if self.only_one(window, app) != Some(!wanted) {
            return false;
        }
        let session = (self.session)(window, app);
        if session.is_null() {
            return false;
        }
        // The future gets a count of the client, as in Discord's switch.
        let client = *(self.client)(session);
        (*(client as *const AtomicUsize)).fetch_add(1, Ordering::Relaxed);
        let mut choice: Choice = [0; CHOICE / 8];
        choice[self.state_at / 8 - 1] = client as u64;
        choice[self.state_at / 8] = u64::from_le_bytes([0, wanted as u8, 0, 0, 0, 0, 0, 0]);
        let id = session.byte_add(self.id_at).cast::<u64>().read();
        let key = (self.session_key)(session.byte_add(self.key_at));
        // Dropping the task would stop it, so it stays: a few bytes for a choice.
        let mut task: Task = [0; 32];
        (self.share)(&mut task, id, key, app, &mut choice, &PLACE);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use crate::shared::state::testing as fakes;
    use std::cell::{Cell, RefCell};

    const APP: *mut c_void = 0x88 as *mut c_void;
    const EVENT: *const u8 = 0x77 as *const u8;
    /// Other places than Discord's.
    const PRESSES_AT: usize = 0x18;
    const WINDOW_ID: usize = 0x20;
    const CONNECTIONS_AT: usize = 0x500;
    const SIZE: usize = 0x40;
    const KIND: usize = 0x10;
    const REVOKED: usize = 0x32;
    const SHOWN: usize = 0x31;
    const STATE_AT: usize = 0x60;
    const ID_AT: usize = 0x28;
    const KEY_AT: usize = 0x30;

    /// Also the window's session.
    #[repr(C)]
    struct Window {
        unused: [usize; 4],
        number: [u32; 2],
        id: u64,
        key: u64,
    }

    thread_local! {
        static DID: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        static LIST: Cell<*const List<u8>> = const { Cell::new(std::ptr::null()) };
        static WORKSPACE: Cell<u32> = const { Cell::new(5) };
        static STATE: Cell<usize> = const { Cell::new(0) };
        static CLIENT: Cell<*const usize> = const { Cell::new(std::ptr::null()) };
        static CHOSEN: Cell<bool> = const { Cell::new(false) };
        static COUNT: Cell<usize> = const { Cell::new(0) };
    }
    fn did(s: String) {
        DID.with_borrow_mut(|d| d.push(s));
    }

    /// An element here is a pointer to its rarely used part.
    unsafe extern "C-unwind" fn fields(el: *mut El) -> *mut c_void {
        el.cast()
    }
    unsafe extern "C-unwind" fn slots(fields: *mut c_void) -> *mut c_void {
        *fields.cast()
    }
    unsafe extern "C-unwind" fn alloc(size: usize, align: usize) -> *mut c_void {
        did(format!("alloc {size:#x} {align}"));
        std::alloc::alloc(std::alloc::Layout::from_size_align(size, align).unwrap()).cast()
    }
    unsafe extern "C-unwind" fn event_at(out: *mut [f32; 6], event: *const u8, window: *const c_void) -> *mut [f32; 6] {
        assert!(event == EVENT && !window.is_null());
        *out = [1.5, 2.5, 9.0, 9.0, 9.0, 9.0];
        out
    }
    unsafe extern "C-unwind" fn workspace(out: *mut Weak, low: u32, high: u32, app: *mut c_void) -> *mut Weak {
        assert_eq!((low, high, app), (7, 8, APP));
        out.write(Weak { entity: [WORKSPACE.get(), 6], counts: std::ptr::null(), type_id: [1, 2] });
        out
    }
    unsafe extern "C-unwind" fn drop_workspace(workspace: *mut Weak) {
        did(format!("drop {:?}", (*workspace).entity));
    }
    unsafe extern "C-unwind" fn session(window: *mut c_void, app: *mut c_void) -> *const c_void {
        assert_eq!(app, APP);
        window
    }
    unsafe extern "C-unwind" fn client(_: *const c_void) -> *const usize {
        CLIENT.get()
    }
    unsafe extern "C-unwind" fn session_key(at: *const c_void) -> u64 {
        *at.cast::<u64>() + 1
    }
    unsafe extern "C-unwind" fn connections(at: usize) -> *const List<u8> {
        assert_eq!(fakes::CALLS.with_borrow(|c| c.last().copied()), Some("lock"), "only while it is locked");
        assert_eq!(at, STATE.get() + CONNECTIONS_AT);
        LIST.get()
    }
    unsafe extern "C-unwind" fn share(out: *mut Task, id: u64, key: u64, app: *mut c_void, choice: *mut Choice, place: *const Place) -> *mut Task {
        assert_eq!(fakes::CALLS.with_borrow(|c| c.last().copied()), Some("unlock"), "it locks the state itself");
        assert_eq!((id, key, app, place), (0x11, 0x23, APP, &raw const PLACE));
        let choice = *choice;
        assert_eq!(choice[STATE_AT / 8 - 1], *CLIENT.get() as u64);
        let [state, wanted, ..] = choice[STATE_AT / 8].to_le_bytes();
        assert!(choice.iter().enumerate().all(|(n, &w)| w == 0 || n == STATE_AT / 8 - 1 || n == STATE_AT / 8));
        // The future has a count of its own, and gives it up in the end.
        let count = *CLIENT.get() as *mut usize;
        assert_eq!(*count, COUNT.get() + 1);
        *count -= 1;
        did(format!("state {state}: {wanted}"));
        out
    }

    /// `mov rax,to; jmp rax`
    fn jump(to: *const ()) -> Vec<u8> {
        [&[0x48, 0xB8][..], &(to as usize).to_le_bytes(), &[0xFF, 0xE0]].concat()
    }

    const CONSTANTS: [(&str, usize); 11] = [
        ("spotify.presses_at", PRESSES_AT),
        ("spotify.window_id", WINDOW_ID),
        ("spotify.connections_at", CONNECTIONS_AT),
        ("spotify.connection_size", SIZE),
        ("spotify.connection_type", KIND),
        ("spotify.connection_revoked", REVOKED),
        ("spotify.connection_shown", SHOWN),
        ("spotify.choice_size", CHOICE),
        ("spotify.choice_state", STATE_AT),
        ("spotify.session_id_at", ID_AT),
        ("spotify.session_key_at", KEY_AT),
    ];

    /// The fakes behind a host, without the role or the constant `without`,
    /// and with others for some constants.
    fn load(without: &str, other: &[(&str, usize)]) -> Result<Spotify, String> {
        let roles: [(&str, *const ()); 11] = [
            ("spotify.slots", slots as *const ()),
            ("spotify.workspace", workspace as *const ()),
            ("spotify.connections", connections as *const ()),
            ("spotify.share", share as *const ()),
            ("spotify.session_key", session_key as *const ()),
            ("lists.event_at", event_at as *const ()),
            ("lists.entity_drop", drop_workspace as *const ()),
            ("modal.hover_fields", fields as *const ()),
            ("modal.alloc", alloc as *const ()),
            ("media.window_session", session as *const ()),
            ("media.menu_client", client as *const ()),
        ];
        assert!(ROLES.iter().all(|role| roles.iter().any(|r| r.0 == *role)));
        let code: Vec<_> = roles.iter().filter(|r| r.0 != without).map(|&(role, at)| (role, jump(at))).collect();
        let functions: Vec<_> = code.iter().map(|(role, code)| (*role, &code[..])).collect();
        let (mut report, base) = image(&functions);
        let constants = CONSTANTS.iter().chain(other).filter(|c| c.0 != without);
        report.constants.extend(constants.map(|&(name, v)| (name.to_string(), v as u32)));
        Spotify::load(&Host { report: &report, base })
    }

    /// A connection's bytes: its type, whether it was revoked, and is shown.
    fn connection((kind, revoked, shown): (&'static str, bool, bool)) -> [u8; SIZE] {
        let mut bytes = [0xEE; SIZE];
        for (n, word) in [kind.len(), kind.as_ptr() as usize, kind.len()].into_iter().enumerate() {
            bytes[KIND + n * 8..][..8].copy_from_slice(&word.to_le_bytes());
        }
        (bytes[REVOKED], bytes[SHOWN]) = (revoked as u8, shown as u8);
        bytes
    }

    fn chosen(click: &Click) {
        assert_eq!(click.data, [3, 4]);
        CHOSEN.set(true);
    }

    #[test]
    fn without_a_part_there_is_no_menu() {
        assert!(load("", &[]).is_ok());
        for name in ROLES.into_iter().chain(CONSTANTS.map(|c| c.0)) {
            assert!(load(name, &[]).err().unwrap().contains(name), "{name}");
        }
        for odd in [
            ("spotify.presses_at", 0x400),
            ("spotify.connection_type", SIZE - 8),
            ("spotify.connection_revoked", SIZE),
            ("spotify.connection_shown", SIZE),
            ("spotify.choice_size", 0x80),
            ("spotify.choice_state", 0),
            ("spotify.choice_state", 0x5C),
            ("spotify.choice_state", CHOICE),
        ] {
            assert!(load("", &[odd]).is_err(), "{odd:?}");
        }
    }

    unsafe extern "C-unwind" fn presses(data: *const c_void, event: *const u8, window: *mut c_void, app: *mut c_void) {
        assert_eq!(data, (&raw const PRESSED).wrapping_byte_add(0x10).cast());
        did(format!("{} {} {}", event as usize, window as usize, app as usize));
    }
    static VTABLE: PressVtable = PressVtable::new(presses);

    #[test]
    fn the_button_hears_right_clicks() {
        let spotify = load("", &[]).unwrap();
        let mut part = [0usize; 8];
        part[PRESSES_AT / 8] = NO_LIST;
        let el = || -> El { part.as_ptr().cast_mut().cast::<c_void>() };
        unsafe {
            assert!(std::ptr::eq(spotify.listens(el(), &VTABLE), el()));
            assert_eq!(DID.take(), ["alloc 0x18 8"]);
            let list = &*(&raw const part).byte_add(PRESSES_AT).cast::<List<Press>>();
            assert_eq!((list.cap, list.len), (1, 1));
            // As gpui calls it: the data is behind the two counts.
            let press = &*list.ptr;
            assert_eq!(press.button as u8, 3);
            let words = &*press.vtable.cast::<[usize; 6]>();
            assert_eq!(words[..3], [0, 0, 1]);
            assert!((*press.closure).0.get().read().iter().all(|&n| n > 1 << 32));
            let call: OnPress = std::mem::transmute(words[5]);
            call(press.closure.byte_add(((words[2] - 1) & !0xF) + 0x10).cast(), 1 as *const u8, 2 as *mut c_void, 3 as *mut c_void);
            assert_eq!(DID.take(), ["1 2 3"]);
            // One that has a list keeps it.
            spotify.listens(el(), &VTABLE);
            assert!(DID.take().is_empty());
        }
    }

    #[test]
    fn a_right_click_offers_to_share_and_a_choice_has_discord_do_it() {
        fakes::init_fakes();
        let spotify = load("", &[]).unwrap();
        // The fakes of `state` have the client at 0x18 of this.
        let context = fakes::context(Some(fakes::ME), &[]);
        let record = unsafe { *(context as *const *const usize) };
        CLIENT.set(record.wrapping_byte_add(0x18));
        let count = || unsafe { *(*CLIENT.get() as *const usize) };
        COUNT.set(count());
        let mut window = Window { unused: [0; 4], number: [7, 8], id: 0x11, key: 0x22 };
        let window = (&raw mut window).cast::<c_void>();
        STATE.set(unsafe { state::read(Client::of_handle(CLIENT.get()).unwrap(), |s| s.address() as usize) }.unwrap());

        let offer = |connections: &[(&'static str, bool, bool)]| {
            let bytes: Vec<_> = connections.iter().map(|&c| connection(c)).collect();
            let list = List { cap: bytes.len(), ptr: bytes.as_ptr().cast_mut().cast::<u8>(), len: bytes.len() };
            LIST.set(&list);
            let mut offered = None;
            unsafe {
                spotify.offer(EVENT, window, APP, chosen, |workspace, at, items| {
                    assert_eq!((workspace.entity, workspace.type_id, at), ([5, 6], [1, 2], [1.5, 2.5]));
                    assert!(DID.with_borrow(|d| d.is_empty()), "the workspace is given up afterwards");
                    let [item] = &items[..] else { panic!("one entry") };
                    let Action::Run(run, [wanted, 0]) = item.action else { panic!("it does something") };
                    run(&Click { data: [3, 4], window, app: APP });
                    assert!(CHOSEN.take());
                    assert_eq!((&item.label[..], item.icon), ("Share Spotify Activity", None));
                    offered = Some((item.checked.unwrap(), wanted == 1));
                });
            }
            assert_eq!(DID.take().len(), offered.is_some() as usize, "given up once");
            LIST.set(std::ptr::null());
            offered
        };
        let (shown, hidden) = (("spotify", false, true), ("spotify", false, false));
        assert_eq!(offer(&[shown]), Some((true, false)));
        assert_eq!(offer(&[("steam", false, false), hidden, ("spotify", true, true)]), Some((false, true)), "only what was not revoked counts");
        assert_eq!(offer(&[]), None);
        assert_eq!(offer(&[("steam", false, true), ("spotifi", false, true), ("spotify2", false, true)]), None);
        assert_eq!(offer(&[("spotify", true, true)]), None);
        assert_eq!(offer(&[shown, hidden]), None, "nobody knows which one");
        WORKSPACE.set(0);
        assert_eq!(offer(&[shown]), None);
        WORKSPACE.set(5);
        // Not there yet.
        unsafe { spotify.offer(EVENT, window, APP, chosen, |_, _, _| unreachable!()) };

        let choose = |now: &[(&'static str, bool, bool)], wanted| {
            let bytes: Vec<_> = now.iter().map(|&c| connection(c)).collect();
            let list = List { cap: bytes.len(), ptr: bytes.as_ptr().cast_mut().cast::<u8>(), len: bytes.len() };
            LIST.set(&list);
            let began = unsafe { spotify.choose(wanted, window, APP) };
            assert_eq!(count(), COUNT.get());
            (began, DID.take())
        };
        assert_eq!(choose(&[shown], false), (true, vec!["state 0: 0".to_string()]));
        assert_eq!(choose(&[hidden], true), (true, vec!["state 0: 1".to_string()]));
        assert_eq!(choose(&[shown], true), (false, vec![]), "it is so already");
        assert_eq!(choose(&[shown, shown], false), (false, vec![]));
        assert_eq!(choose(&[], true), (false, vec![]));
    }
}
