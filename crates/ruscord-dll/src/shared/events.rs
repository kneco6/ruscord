//! What Discord's server tells the app: new messages, changed friends, and so
//! on. A plugin asks for events by name in its `start`:
//!
//! ```ignore
//! needs: events::NEEDS,
//! events::on(host, "GUILD_DELETE", |e| if e.flag("unavailable") != Some(true) { left(e.id("id")) })?;
//! ```
//!
//! Listeners run one after the other, in the order of the events, on a thread
//! of Ruscord's own, soon after Discord has applied the event. They get a copy
//! and may take their time, but must not call Discord's functions from there.
//!
//! Events hold private messages, and READY also holds login data: never log or
//! save more than the few fields a plugin is for.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock, PoisonError, RwLock};

use serde_json::Value;

use crate::host::Host;
use crate::log;

/// What a plugin that calls `on` lists in its `needs`.
pub const NEEDS: &[&str] = &["history.dispatch", "history.payload"];

/// An event's data, or one object inside it.
///
/// A path names a field, or one inside another with dots: `"author.id"`. What
/// is not there, or is something else, is `None`.
#[derive(Clone, Copy)]
pub struct Event<'a> {
    pub name: &'static str,
    data: &'a Value,
}

impl<'a> Event<'a> {
    /// For tests of plugins too.
    pub fn new(name: &'static str, data: &'a Value) -> Event<'a> {
        Event { name, data }
    }

    fn value(&self, path: &str) -> Option<&'a Value> {
        path.split('.').try_fold(self.data, |value, key| value.get(key))
    }

    /// What is there, to be asked like an event. `null` counts as nothing.
    pub fn at(&self, path: &str) -> Option<Event<'a>> {
        let data = self.value(path).filter(|v| !v.is_null())?;
        Some(Event { name: self.name, data })
    }

    /// Discord writes ids as text.
    pub fn id(&self, path: &str) -> Option<u64> {
        match self.value(path)? {
            Value::String(s) => s.parse().ok(),
            value => value.as_u64(),
        }
    }

    pub fn text(&self, path: &str) -> Option<&'a str> {
        self.value(path)?.as_str()
    }

    pub fn number(&self, path: &str) -> Option<i64> {
        self.value(path)?.as_i64()
    }

    pub fn flag(&self, path: &str) -> Option<bool> {
        self.value(path)?.as_bool()
    }

    /// The items of a list, each to be asked like an event.
    pub fn each(&self, path: &str) -> Option<impl Iterator<Item = Event<'a>>> {
        let name = self.name;
        Some(self.value(path)?.as_array()?.iter().map(move |data| Event { name, data }))
    }
}

pub type Listener = fn(&Event);

static LISTENERS: RwLock<Vec<(&'static str, Listener)>> = RwLock::new(Vec::new());

/// Runs `run` for every event called `name`. Only from a plugin's `start`.
pub fn on(host: &Host, name: &'static str, run: Listener) -> Result<(), String> {
    hook(host)?;
    LISTENERS.write().unwrap_or_else(PoisonError::into_inner).push((name, run));
    Ok(())
}

type Dispatch = unsafe extern "C-unwind" fn(usize, usize, usize, usize, usize, usize, usize, usize) -> usize;

/// Takes rcx and returns a pointer in rax and a length in rdx. Of Rust's
/// calling conventions only this one returns two registers: it passes its
/// fourth parameter in rcx, and those after the sixth where a Windows function
/// expects 32 bytes it may write to.
type Payload = unsafe extern "sysv64-unwind" fn(usize, usize, usize, usize, usize, usize, usize, usize, usize, usize) -> Text;

#[repr(C)]
struct Text {
    ptr: *const u8,
    len: usize,
}

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static PAYLOAD_AT: AtomicUsize = AtomicUsize::new(0);
static HOOKED: Mutex<bool> = Mutex::new(false);

/// Far longer than any event's name.
const MAX_NAME: usize = 128;
/// Bytes of JSON that may wait for the listeners. READY can be several MB.
const MAX_WAITING: usize = 128 << 20;
static WAITING: AtomicUsize = AtomicUsize::new(0);

type Copied = (&'static str, Vec<u8>);
static QUEUE: OnceLock<Sender<Copied>> = OnceLock::new();

fn hook(host: &Host) -> Result<(), String> {
    let mut hooked = HOOKED.lock().unwrap_or_else(PoisonError::into_inner);
    if *hooked {
        return Ok(());
    }
    if QUEUE.get().is_none() {
        let (send, receive) = channel::<Copied>();
        let run = move || receive.iter().for_each(|(name, json)| tell(name, json));
        std::thread::Builder::new().name("ruscord events".into()).spawn(run).map_err(|e| format!("no thread for events: {e}"))?;
        let _ = QUEUE.set(send);
    }
    // SAFETY: the types fit, and plugins start before Discord's own code.
    unsafe {
        PAYLOAD_AT.store(host.call::<Payload>("history.payload")? as usize, Ordering::Release);
        host.hook("history.dispatch", dispatch as Dispatch as usize, &ORIGINAL)?;
    }
    *hooked = true;
    Ok(())
}

/// Every event from the server comes through here, after Discord applied it,
/// often and not on the UI thread. Some callers leave parts of the last
/// arguments unset, so all are passed on as they are.
unsafe extern "C-unwind" fn dispatch(client: usize, event: usize, a3: usize, a4: usize, a5: usize, a6: usize, a7: usize, a8: usize) -> usize {
    let _ = catch_unwind(AssertUnwindSafe(|| copy(event)));
    let original: Dispatch = std::mem::transmute(ORIGINAL.load(Ordering::Acquire));
    original(client, event, a3, a4, a5, a6, a7, a8)
}

/// Hands a copy of the event to the listeners' thread, if somebody wants it.
unsafe fn copy(event: usize) {
    if event == 0 {
        return;
    }
    let (name, len) = (*((event + 0x18) as *const *const u8), *((event + 0x20) as *const usize));
    if name.is_null() || !(1..=MAX_NAME).contains(&len) {
        return;
    }
    let name = std::slice::from_raw_parts(name, len);
    let wanted = LISTENERS.read().unwrap_or_else(PoisonError::into_inner).iter().map(|l| l.0).find(|n| n.as_bytes() == name);
    let (Some(name), Some(queue)) = (wanted, QUEUE.get()) else { return };
    let payload: Payload = std::mem::transmute(PAYLOAD_AT.load(Ordering::Acquire));
    let json = payload(0, 0, 0, event + 0x30, 0, 0, 0, 0, 0, 0);
    if json.ptr.is_null() || json.len == 0 {
        return;
    }
    if json.len > MAX_WAITING || WAITING.fetch_add(json.len, Ordering::AcqRel) > MAX_WAITING - json.len {
        if json.len <= MAX_WAITING {
            WAITING.fetch_sub(json.len, Ordering::AcqRel);
        }
        return log::append(&format!("events: {name} was left out, too much is waiting"));
    }
    let _ = queue.send((name, std::slice::from_raw_parts(json.ptr, json.len).to_vec()));
}

fn tell(name: &'static str, json: Vec<u8>) {
    let data = serde_json::from_slice::<Value>(&json);
    WAITING.fetch_sub(json.len(), Ordering::AcqRel);
    drop(json);
    // The reason says where in the text, never what is there.
    let Ok(data) = data.map_err(|e| log::append(&format!("events: {name} is not valid at column {}", e.column()))) else { return };
    let listeners: Vec<Listener> = LISTENERS.read().unwrap_or_else(PoisonError::into_inner).iter().filter(|l| l.0 == name).map(|l| l.1).collect();
    for run in listeners {
        if catch_unwind(AssertUnwindSafe(|| run(&Event::new(name, &data)))).is_err() {
            log::append(&format!("events: a listener for {name} panicked"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use serde_json::json;
    use std::sync::mpsc::{Receiver, RecvTimeoutError};
    use std::time::Duration;

    /// The hook and the listeners belong to one test at a time.
    static ONE: Mutex<()> = Mutex::new(());
    static HEARD: Mutex<Vec<String>> = Mutex::new(Vec::new());

    /// As Discord has it: the name at 18h, what holds the JSON at 30h.
    #[repr(C)]
    struct FakeEvent {
        _a: [usize; 3],
        name: *const u8,
        name_len: usize,
        _b: usize,
        json: *const u8,
        json_len: usize,
    }

    /// Writes to the 32 bytes above its return address, as a function may:
    /// mov [rsp+8],rcx; mov [rsp+20h],rcx; mov rax,[rcx]; mov rdx,[rcx+8]
    const PAYLOAD: &[u8] = &[0x48, 0x89, 0x4C, 0x24, 8, 0x48, 0x89, 0x4C, 0x24, 0x20, 0x48, 0x8B, 0x01, 0x48, 0x8B, 0x51, 8];
    /// mov rax,[rsp+40h]: returns its eighth parameter
    const DISPATCH: &[u8] = &[0x48, 0x8B, 0x44, 0x24, 0x40];

    type Dispatch = unsafe extern "C-unwind" fn(usize, usize, usize, usize, usize, usize, usize, usize) -> usize;

    /// A new hook in a new fake Discord, and no listeners.
    fn discord() -> (ruscord_scan::report::ScanReport, usize) {
        LISTENERS.write().unwrap().clear();
        *HOOKED.lock().unwrap_or_else(PoisonError::into_inner) = false;
        HEARD.lock().unwrap().clear();
        image(&[("history.dispatch", DISPATCH), ("history.payload", PAYLOAD)])
    }

    fn send(base: usize, name: &str, json: &str) {
        let event = FakeEvent { _a: [0; 3], name: name.as_ptr(), name_len: name.len(), _b: 0, json: json.as_ptr(), json_len: json.len() };
        let dispatch: Dispatch = unsafe { std::mem::transmute(base) };
        assert_eq!(unsafe { dispatch(1, &event as *const _ as usize, 3, 4, 5, 6, 7, 8) }, 8, "Discord's own function ran");
    }

    /// Waits until everything sent so far was heard.
    fn settle(base: usize) -> Vec<String> {
        static DONE: Mutex<Option<Sender<()>>> = Mutex::new(None);
        let (done, wait): (_, Receiver<()>) = channel();
        *DONE.lock().unwrap() = Some(done);
        LISTENERS.write().unwrap().push(("SETTLE", |_| drop(DONE.lock().unwrap().take())));
        send(base, "SETTLE", "{}");
        assert_eq!(wait.recv_timeout(Duration::from_secs(5)), Err(RecvTimeoutError::Disconnected), "the listener thread is stuck");
        std::mem::take(&mut HEARD.lock().unwrap())
    }

    fn hear(e: &Event) {
        HEARD.lock().unwrap().push(format!("{} {:?}", e.name, e.id("id")));
    }

    #[test]
    fn a_listener_gets_its_events_in_order() {
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        let (report, base) = discord();
        let host = Host { report: &report, base };
        on(&host, "GUILD_DELETE", hear).unwrap();
        on(&host, "MESSAGE_CREATE", hear).unwrap();
        for (name, json) in [("GUILD_DELETE", r#"{"id":"1"}"#), ("TYPING_START", r#"{"id":"2"}"#), ("MESSAGE_CREATE", r#"{"id":"3"}"#), ("GUILD_DELETE", r#"{"id":"4"}"#)] {
            send(base, name, json);
        }
        assert_eq!(settle(base), ["GUILD_DELETE Some(1)", "MESSAGE_CREATE Some(3)", "GUILD_DELETE Some(4)"]);
    }

    #[test]
    fn what_cannot_be_read_is_left_out() {
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        let (report, base) = discord();
        on(&Host { report: &report, base }, "A", hear).unwrap();
        send(base, "A", "{ half");
        send(base, "A", "");
        send(base, "", "{}");
        // Not an event at all, and names that cannot be one: nothing is read.
        let dispatch: Dispatch = unsafe { std::mem::transmute(base) };
        for (name, name_len) in [(0, 1), (8, usize::MAX), (8, 0)] {
            let event = FakeEvent { _a: [0; 3], name: name as _, name_len, _b: 0, json: 8 as _, json_len: 1 };
            assert_eq!(unsafe { dispatch(1, &event as *const _ as usize, 3, 4, 5, 6, 7, 8) }, 8);
        }
        assert_eq!(unsafe { dispatch(1, 0, 3, 4, 5, 6, 7, 8) }, 8);
        send(base, "A", r#"{"id":"9"}"#);
        assert_eq!(settle(base), ["A Some(9)"]);
    }

    #[test]
    fn a_panicking_listener_does_not_stop_the_others() {
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        let (report, base) = discord();
        let host = Host { report: &report, base };
        on(&host, "A", |_| panic!("on purpose")).unwrap();
        on(&host, "A", hear).unwrap();
        send(base, "A", r#"{"id":"1"}"#);
        send(base, "A", r#"{"id":"2"}"#);
        assert_eq!(settle(base), ["A Some(1)", "A Some(2)"]);
    }

    #[test]
    fn nobody_is_told_when_too_much_waits() {
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        let (report, base) = discord();
        on(&Host { report: &report, base }, "A", hear).unwrap();
        WAITING.fetch_add(MAX_WAITING, Ordering::SeqCst);
        send(base, "A", r#"{"id":"1"}"#);
        WAITING.fetch_sub(MAX_WAITING, Ordering::SeqCst);
        send(base, "A", r#"{"id":"2"}"#);
        assert_eq!(settle(base), ["A Some(2)"]);
        assert_eq!(WAITING.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn without_discords_functions_nothing_is_hooked() {
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        discord();
        let (report, base) = image(&[("history.dispatch", DISPATCH)]);
        let before = unsafe { *(base as *const [u8; 32]) };
        assert_eq!(on(&Host { report: &report, base }, "A", hear), Err("history.payload was not found".into()));
        assert_eq!(unsafe { *(base as *const [u8; 32]) }, before);
        assert!(LISTENERS.read().unwrap().is_empty());
    }

    #[test]
    fn fields_are_found_by_path() {
        let data = json!({ "id": "12", "n": 7, "big": 13, "author": { "id": "5", "name": "x" }, "gone": null, "on": true, "list": [{ "id": "1" }, 2] });
        let e = Event::new("E", &data);
        assert_eq!((e.id("id"), e.id("big"), e.id("author.id")), (Some(12), Some(13), Some(5)));
        assert_eq!((e.id("author"), e.id("author.name"), e.id("nope.id"), e.id("gone")), (None, None, None, None));
        assert_eq!((e.text("author.name"), e.text("n")), (Some("x"), None));
        assert_eq!((e.number("n"), e.number("id")), (Some(7), None));
        assert_eq!((e.flag("on"), e.flag("n"), e.flag("gone")), (Some(true), None, None));
        assert_eq!((e.at("author").and_then(|a| a.id("id")), e.at("gone").is_none(), e.at("nope").is_none()), (Some(5), true, true));
        let ids: Vec<_> = e.each("list").unwrap().map(|i| i.id("id")).collect();
        assert_eq!(ids, [Some(1), None]);
        assert!(e.each("author").is_none() && e.each("nope").is_none());
    }
}
