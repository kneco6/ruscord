//! SplitLargeMessages: a message that is too long goes out in parts.
//!
//! Discord's own code sends every part, as if the person had pressed Enter.
//! The box always holds what is not sent yet, and the next part waits until
//! Discord's server took the one before. So if anything goes wrong, the rest
//! is still in the box, and nothing is sent twice.
//!
//! All but `poll` runs on Discord's UI thread.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use super::split_text::{count, Plan, MAX_PARTS};
use super::{Origin, Plugin};
use crate::host::Host;
use crate::log;

pub const SPLIT_LARGE_MESSAGES: Plugin = Plugin {
    id: "split-large-messages",
    name: "SplitLargeMessages",
    origin: Origin::better_discord("https://github.com/mwittrien/BetterDiscordAddons", &["DevilBro"]),
    description: "Sends a message that is too long as up to five messages, one after the other. The character counter's tooltip says how many. If one is not accepted, for example because of slow mode, the rest stays in the text box.",
    needs: &[
        "composer.counter",
        "composer.counter_text",
        "composer.submit",
        "composer.too_long",
        "composer.send_task",
        "composer.send_poll",
        "composer.replace",
        "composer.entity",
        "composer.update",
        "composer.next_frame",
    ],
    notice: None,
    options: &[],
    start,
    status: Some(status),
};

/// How long the server may take for one part. After that the person has
/// surely moved on, and a late part would surprise.
const WAIT: Duration = Duration::from_secs(30);
/// How long an accepted part may stay in the box.
const CLEARING: Duration = Duration::from_secs(2);
/// Much longer than what five parts hold.
const MAX_TEXT: usize = 1 << 20;

type Submit = unsafe extern "C-unwind" fn(*mut u8, u8, *mut u8, *const Context);
type TooLong = unsafe extern "C-unwind" fn(*mut u8, *const Length, *const Context);
type Spawn = unsafe extern "C-unwind" fn(usize, usize, *const u8, usize) -> usize;
type Poll = unsafe extern "C-unwind" fn(*const i32, *const u8, usize) -> usize;
type Replace = unsafe extern "C-unwind" fn(*mut u8, usize, usize, *const u8, usize, *const Context);
pub(super) type GetEntity = unsafe extern "C-unwind" fn(*mut u8, u32, u32) -> *mut u8;
pub(super) type Update = unsafe extern "C-unwind" fn(*mut u8, *const Handle, *const u8, usize, *mut c_void, *const Closure);
type NextFrame = unsafe extern "C-unwind" fn(*mut u8);
type Counter = unsafe extern "C-unwind" fn(usize, *mut u8, usize, *const Context) -> usize;
type CounterText = unsafe extern "C-unwind" fn(*mut ShortText, i64) -> *mut ShortText;

/// Discord's 24-byte string with the text itself in it. Nothing is allocated,
/// so nothing is freed.
#[repr(C, align(8))]
struct ShortText {
    len: u8,
    text: [u8; 23],
}

/// GPUI's weak reference to an entity. A strong one starts the same way.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Handle {
    pub id: u64,
    pub counts: *const AtomicUsize,
    pub kind: [u64; 2],
}

/// GPUI's `Context<T>`.
#[repr(C)]
pub(super) struct Context {
    pub app: *mut u8,
    pub this: Handle,
}

/// What Discord says about a text that is too long.
#[repr(C)]
struct Length {
    len: usize,
    max: usize,
}

/// The vtable of a `&mut dyn FnMut(&mut dyn Any, &mut App)`.
#[repr(C)]
pub(super) struct Closure {
    drop: usize,
    size: usize,
    align: usize,
    once: OnEntity,
    call: OnEntity,
}

pub(super) type OnEntity = unsafe extern "C-unwind" fn(*mut c_void, *mut u8, *const c_void, *mut u8);

/// The window's list of callbacks for the next frame, behind its `Rc`.
#[repr(C)]
struct Callbacks {
    counts: [usize; 2],
    borrowed: usize,
    room: usize,
    list: *mut Callback,
    len: usize,
}

/// A `Box<dyn FnOnce(&mut Window, &mut App)>`.
#[repr(C)]
struct Callback {
    data: *mut c_void,
    /// Drop, size, alignment, call.
    vtable: *const [usize; 4],
}

/// Discord's functions, and where its structs have what we need.
#[derive(Clone, Copy)]
struct Api {
    replace: Replace,
    entity: GetEntity,
    update: Update,
    next_frame: NextFrame,
    /// In the app.
    entities: usize,
    /// In the chat pane.
    text_box: usize,
    channel: usize,
    /// In the box: the text's pointer, then its length.
    text: usize,
    /// In the state of the task that sends.
    nonce: usize,
    task_channel: usize,
    /// In the window.
    callbacks: usize,
    wait: Duration,
}

static API: Mutex<Option<Api>> = Mutex::new(None);

fn api() -> Option<Api> {
    *API.lock().unwrap_or_else(PoisonError::into_inner)
}

static SUBMIT: AtomicUsize = AtomicUsize::new(0);
static TOO_LONG: AtomicUsize = AtomicUsize::new(0);
static SPAWN: AtomicUsize = AtomicUsize::new(0);
static POLL: AtomicUsize = AtomicUsize::new(0);
static COUNTER: AtomicUsize = AtomicUsize::new(0);
static COUNTER_TEXT: AtomicUsize = AtomicUsize::new(0);

/// The nonce of the part that is on its way, and the last ones that the
/// server took or refused.
static AWAITED: AtomicU64 = AtomicU64::new(0);
static TAKEN: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);

static SPLIT: AtomicUsize = AtomicUsize::new(0);
static PARTS: AtomicUsize = AtomicUsize::new(0);
static STOPPED: AtomicUsize = AtomicUsize::new(0);

fn status() -> String {
    let get = |n: &AtomicUsize| n.load(Ordering::Relaxed);
    format!("split {} messages into {} parts so far, stopped early {} times", get(&SPLIT), get(&PARTS), get(&STOPPED))
}

fn start(host: &Host) -> Result<(), String> {
    let offset = |name: &str| {
        let at = host.constant(name)? as usize;
        if at < 0x1_0000 && at % 8 == 0 { Ok(at) } else { Err(format!("{name} makes no sense: {at:#x}")) }
    };
    // SAFETY: these are the types of those functions.
    let api = unsafe {
        Api {
            replace: host.call("composer.replace")?,
            entity: host.call("composer.entity")?,
            update: host.call("composer.update")?,
            next_frame: host.call("composer.next_frame")?,
            entities: offset("composer.entities")?,
            text_box: offset("composer.box")?,
            channel: offset("composer.channel")?,
            text: offset("composer.text")?,
            nonce: offset("composer.nonce")?,
            task_channel: offset("composer.task_channel")?,
            callbacks: offset("composer.callbacks")?,
            wait: WAIT,
        }
    };
    // SAFETY: plugins start before Discord's own code, and the hooks have the
    // types of their functions. Until `API` is set they only pass calls on.
    unsafe {
        host.hook("composer.send_poll", poll as Poll as usize, &POLL)?;
        host.hook("composer.send_task", spawn as Spawn as usize, &SPAWN)?;
        host.hook("composer.too_long", too_long as TooLong as usize, &TOO_LONG)?;
        host.hook("composer.submit", submit as Submit as usize, &SUBMIT)?;
        host.hook("composer.counter_text", counter_text as CounterText as usize, &COUNTER_TEXT)?;
        host.hook("composer.counter", counter as Counter as usize, &COUNTER)?;
    }
    *API.lock().unwrap_or_else(PoisonError::into_inner) = Some(api);
    Ok(())
}

/// A message that is being sent in parts.
struct Run {
    plan: Plan,
    /// What is not sent yet.
    rest: String,
    /// Whether the box holds it already.
    shown: bool,
    /// The part on its way, and since when.
    nonce: u64,
    since: Instant,
    pane: Pane,
}

/// The chat it goes to, to be found again in a later frame.
struct Pane {
    handle: Held,
    channel: u64,
    window: *mut u8,
    app: *mut u8,
}

/// A weak reference of our own. If it is the last one, its counter leaks.
struct Held(Handle);

impl Held {
    /// # Safety
    ///
    /// `handle` must be a live one of Discord's.
    unsafe fn new(handle: Handle) -> Held {
        if let Some(weak) = weak(&handle) {
            weak.fetch_add(1, Ordering::Relaxed);
        }
        Held(handle)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: our own count keeps the counter alive.
        if let Some(weak) = unsafe { weak(&self.0) } {
            weak.fetch_sub(1, Ordering::Release);
        }
    }
}

unsafe fn weak(handle: &Handle) -> Option<&AtomicUsize> {
    let none = handle.counts.is_null() || handle.counts as usize == usize::MAX;
    (!none).then(|| &*handle.counts.add(1))
}

thread_local! {
    /// The person's Enter is being handled, and may be split.
    static ASKED: Cell<bool> = const { Cell::new(false) };
    /// What `too_long` decided for it: the whole text and how to cut it.
    static PLANNED: RefCell<Option<(String, Plan)>> = const { RefCell::new(None) };
    /// We are sending a part.
    static SENDING: Cell<bool> = const { Cell::new(false) };
    /// Nonce and channel of the message that Discord just started to send.
    static STARTED: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
    static RUN: RefCell<Option<Run>> = const { RefCell::new(None) };
    /// The app and the pane whose counter Discord draws right now.
    static COUNTING: Cell<Option<(*mut u8, *mut u8)>> = const { Cell::new(None) };
    /// The last text and limit that the counter asked about, and the answer.
    static COUNTED: RefCell<Option<(String, usize, Option<usize>)>> = const { RefCell::new(None) };
}

/// Runs our own code. A panic must not reach Discord.
fn guarded<T>(f: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(f)).inspect_err(|_| log::append("plugin split-large-messages: it panicked")).ok()
}

/// The person pressed Enter.
unsafe extern "C-unwind" fn submit(pane: *mut u8, flag: u8, window: *mut u8, cx: *const Context) {
    let original: Submit = std::mem::transmute(SUBMIT.load(Ordering::Acquire));
    // Now the person sends what is in the box, not we. A rest that is not in
    // it yet would be lost.
    let left = RUN.take().filter(|r| !r.shown);
    PLANNED.take();
    SENDING.set(false);
    // With a flag it is not a plain Enter.
    ASKED.set(flag == 0);
    original(pane, flag, window, cx);
    ASKED.set(false);
    if let Some((text, plan)) = PLANNED.take() {
        guarded(|| {
            let Some(api) = api() else { return };
            SPLIT.fetch_add(1, Ordering::Relaxed);
            let pane_info = Pane { handle: Held::new((*cx).this), channel: read(pane, api.channel), window, app: (*cx).app };
            let run = Run { plan, rest: text, shown: true, nonce: 0, since: Instant::now(), pane: pane_info };
            send_part(&api, run, pane, cx);
        });
    }
    if let Some(left) = left {
        guarded(|| keep_rest(&left, pane, &*cx));
    }
}

/// Puts back what is left of a run that the person ended, if its chat is still
/// there. `pane` is in use by us, and so cannot be looked up.
unsafe fn keep_rest(run: &Run, pane: *mut u8, cx: &Context) {
    let Some(api) = api() else { return };
    let its = if run.pane.handle.0.id == cx.this.id { pane } else { get(api.entity, api.entities, run.pane.app, &run.pane.handle.0) };
    if its.is_null() || read::<u64>(its, api.channel) != run.pane.channel {
        return stop("the chat was left");
    }
    give_back(&api, run, its, "the person pressed Enter");
}

/// Discord would now say that the text is too long. It has sent nothing.
unsafe extern "C-unwind" fn too_long(pane: *mut u8, length: *const Length, cx: *const Context) {
    let original: TooLong = std::mem::transmute(TOO_LONG.load(Ordering::Acquire));
    if ASKED.get() {
        if let Some(Some(planned)) = guarded(|| plan(pane, &*length, &*cx)) {
            PLANNED.set(Some(planned));
            return;
        }
    }
    original(pane, length, cx);
}

/// `None`: Discord's message about the length is the better answer.
unsafe fn plan(pane: *mut u8, length: &Length, cx: &Context) -> Option<(String, Plan)> {
    let api = api()?;
    let text = box_text(&api, cx.app, pane)?;
    let plan = plan_text(&text, length.len, length.max)?;
    Some((text, plan))
}

/// `len` is how long Discord says that `text` is.
fn plan_text(text: &str, len: usize, max: usize) -> Option<Plan> {
    if !(500..=20_000).contains(&max) || len <= max {
        return None;
    }
    // A command takes one message.
    if text.trim_start().starts_with('/') || count(text) > max * MAX_PARTS {
        return None;
    }
    // A name in the box becomes a longer id when it is sent. All of that may
    // end up in one part.
    let longer = len.saturating_sub(count(text));
    let max = max.checked_sub(longer).filter(|m| *m >= max / 2)?;
    Plan::new(text, max).filter(|p| p.parts > 1)
}

/// Discord draws the character counter of a chat.
unsafe extern "C-unwind" fn counter(out: usize, pane: *mut u8, channel: usize, cx: *const Context) -> usize {
    let original: Counter = std::mem::transmute(COUNTER.load(Ordering::Acquire));
    COUNTING.set(cx.as_ref().map(|cx| (cx.app, pane)));
    let result = original(out, pane, channel, cx);
    COUNTING.set(None);
    result
}

/// What a counter says when the pointer is on it. Other text boxes have
/// counters too, and their texts stay.
unsafe extern "C-unwind" fn counter_text(out: *mut ShortText, left: i64) -> *mut ShortText {
    let original: CounterText = std::mem::transmute(COUNTER_TEXT.load(Ordering::Acquire));
    if left < 0 {
        if let Some((app, pane)) = COUNTING.get() {
            if let Some(Some(parts)) = guarded(|| parts(app, pane, left)) {
                out.write(messages(parts));
                return out;
            }
        }
    }
    original(out, left)
}

/// How many messages the text in the box will become, if Enter splits it.
unsafe fn parts(app: *mut u8, pane: *mut u8, left: i64) -> Option<usize> {
    let api = api()?;
    let text = box_text(&api, app, pane)?;
    let max = usize::try_from(i64::try_from(count(&text)).ok()?.checked_add(left)?).ok()?;
    // Discord asks for every draw, and a long text takes a while to plan.
    if let Some(parts) = COUNTED.with_borrow(|c| c.as_ref().filter(|c| c.0 == text && c.1 == max).map(|c| c.2)) {
        return parts;
    }
    let parts = plan_text(&text, count(&text), max).map(|p| p.parts);
    COUNTED.set(Some((text, max, parts)));
    parts
}

fn messages(parts: usize) -> ShortText {
    let from = format!("{parts} Messages");
    let mut text = [0; 23];
    let len = from.len().min(text.len());
    text[..len].copy_from_slice(&from.as_bytes()[..len]);
    ShortText { len: len as u8, text }
}

/// Sends the next part of `run`, whose rest is in the box. `pane` is in use by
/// us, as when the person presses Enter.
unsafe fn send_part(api: &Api, mut run: Run, pane: *mut u8, cx: *const Context) {
    let app = run.pane.app;
    let Some(cut) = run.plan.cut(&run.rest) else { return stop("the rest cannot be cut") };
    if !set_box_text(api, app, pane, &cut.part) {
        set_box_text(api, app, pane, &run.rest);
        return stop("the text box cannot be changed");
    }
    STARTED.take();
    SENDING.set(true);
    let original: Submit = std::mem::transmute(SUBMIT.load(Ordering::Acquire));
    original(pane, 0, run.pane.window, cx);
    SENDING.set(false);
    let started = STARTED.take();

    let left = box_text(api, app, pane).unwrap_or_default();
    if started.is_none() && left == cut.part {
        set_box_text(api, app, pane, &run.rest);
        return stop("Discord did not take a part");
    }
    PARTS.fetch_add(1, Ordering::Relaxed);
    if cut.rest.is_empty() {
        return;
    }
    run.rest = cut.rest;
    run.shown = left.is_empty() && set_box_text(api, app, pane, &run.rest);
    run.since = Instant::now();
    // Without its nonce we would never hear how it went. That is so with files.
    let watched = started.filter(|(_, channel)| *channel == run.pane.channel);
    match watched {
        Some((nonce, _)) if on_next_frame(api, run.pane.window) => {
            run.nonce = nonce;
            RUN.set(Some(run));
        }
        _ => give_back(api, &run, pane, "a part cannot be watched"),
    }
}

/// Ends `run` with its rest in the box, whatever else is there.
unsafe fn give_back(api: &Api, run: &Run, pane: *mut u8, why: &str) {
    if !run.shown {
        let there = box_text(api, run.pane.app, pane).unwrap_or_default();
        let text = if there.is_empty() { run.rest.clone() } else { format!("{there}\n{}", run.rest) };
        if !set_box_text(api, run.pane.app, pane, &text) {
            log::append("plugin split-large-messages: the rest could not be put back");
        }
    }
    stop(why);
}

fn stop(why: &str) {
    STOPPED.fetch_add(1, Ordering::Relaxed);
    log::append(&format!("plugin split-large-messages: stopped: {why}"));
}

/// Our callback: a new frame, with nothing of Discord's in use.
unsafe extern "C-unwind" fn on_frame(_data: *mut c_void, window: *mut u8, app: *mut u8) {
    guarded(|| {
        let (Some(api), Some(run)) = (api(), RUN.take()) else { return };
        if (window, app) != (run.pane.window, run.pane.app) {
            return stop("the window is not the same");
        }
        go_on(&api, run);
    });
}

/// Waits, sends the next part, or stops.
unsafe fn go_on(api: &Api, mut run: Run) {
    let app = run.pane.app;
    let pane = get(api.entity, api.entities, app, &run.pane.handle.0);
    if pane.is_null() || read::<u64>(pane, api.channel) != run.pane.channel {
        return stop("the chat was left");
    }
    let Some(there) = box_text(api, app, pane) else { return stop("the text box is in use") };
    let waited = run.since.elapsed();
    if !run.shown {
        run.shown = there.is_empty() && set_box_text(api, app, pane, &run.rest);
        if !run.shown && waited > CLEARING.min(api.wait) {
            return give_back(api, &run, pane, "the text box did not empty");
        }
    } else if there != run.rest {
        return stop("the text was changed");
    }
    if REFUSED.load(Ordering::Acquire) == run.nonce {
        return give_back(api, &run, pane, "a part was refused");
    }
    if waited >= api.wait {
        return give_back(api, &run, pane, "a part took too long");
    }
    if run.shown && TAKEN.load(Ordering::Acquire) == run.nonce {
        let handle = run.pane.handle.0;
        let mut next = Next { api: *api, pane, run: Some(run) };
        return update(api.update, app, &handle, PANE, &mut next, send_next);
    }
    if on_next_frame(api, run.pane.window) {
        RUN.set(Some(run));
    } else {
        give_back(api, &run, pane, "no more frames");
    }
}

struct Next {
    api: Api,
    pane: *mut u8,
    run: Option<Run>,
}

unsafe extern "C-unwind" fn send_next(data: *mut c_void, pane: *mut u8, _vtable: *const c_void, app: *mut u8) {
    guarded(|| {
        let next = &mut *(data as *mut Next);
        let Some(run) = next.run.take() else { return };
        if (pane, app) != (next.pane, run.pane.app) {
            return stop("the chat is not the same");
        }
        let held = Held::new(run.pane.handle.0);
        let cx = Context { app, this: held.0 };
        send_part(&next.api, run, pane, &cx);
    });
}

/// Discord starts to send a text message.
unsafe extern "C-unwind" fn spawn(out: usize, cx: usize, state: *const u8, place: usize) -> usize {
    if SENDING.get() {
        if let Some(api) = api() {
            let nonce = read(state, api.nonce);
            if nonce != 0 {
                // Before the task can run, on whatever thread.
                AWAITED.store(nonce, Ordering::Release);
                STARTED.set(Some((nonce, read(state, api.task_channel))));
            }
        }
    }
    let original: Spawn = std::mem::transmute(SPAWN.load(Ordering::Acquire));
    original(out, cx, state, place)
}

/// The sending task runs, on any thread.
unsafe extern "C-unwind" fn poll(out: *const i32, task: *const u8, cx: usize) -> usize {
    const PENDING: i32 = -2;
    const OK: i32 = -1;
    let original: Poll = std::mem::transmute(POLL.load(Ordering::Acquire));
    let awaited = AWAITED.load(Ordering::Acquire);
    // Read first: the task cleans up when it is done.
    let nonce = match api() {
        Some(api) if awaited != 0 => read(task, api.nonce),
        _ => 0,
    };
    let result = original(out, task, cx);
    if nonce != 0 && nonce == awaited {
        match *out {
            PENDING => {}
            OK => TAKEN.store(nonce, Ordering::Release),
            _ => REFUSED.store(nonce, Ordering::Release),
        }
    }
    result
}

pub(super) unsafe fn read<T: Copy>(from: *const u8, at: usize) -> T {
    (from.add(at) as *const T).read_unaligned()
}

const PANE: &str = "discord_desktop_chat::chat::pane::ChatPaneView";
const BOX: &str = "mana_gpui::components::rich_text::state::RichTextState";

/// The entity, or null if it is gone or in use.
pub(super) unsafe fn get(entity: GetEntity, entities: usize, app: *mut u8, handle: &Handle) -> *mut u8 {
    entity(app.add(entities), handle.id as u32, (handle.id >> 32) as u32)
}

/// Runs `f` with `data` on an entity that `get` finds.
unsafe fn update<T>(update: Update, app: *mut u8, handle: &Handle, name: &str, data: &mut T, f: OnEntity) {
    // The closure lives on our stack, so Discord has nothing to free.
    let vtable = Closure { drop: 0, size: size_of::<T>(), align: align_of::<T>(), once: f, call: f };
    update(app, handle, name.as_ptr(), name.len(), data as *mut T as *mut c_void, &vtable);
}

/// The text of the message box with this state, whose pointer is at `at`.
pub(super) unsafe fn text_of(state: *const u8, at: usize) -> Option<String> {
    let (ptr, len) = (read::<*const u8>(state, at), read::<usize>(state, at + 8));
    if len == 0 {
        return Some(String::new());
    }
    if ptr.is_null() || len > MAX_TEXT {
        return None;
    }
    std::str::from_utf8(std::slice::from_raw_parts(ptr, len)).ok().map(Into::into)
}

unsafe fn box_text(api: &Api, app: *mut u8, pane: *const u8) -> Option<String> {
    let state = get(api.entity, api.entities, app, &read(pane, api.text_box));
    if state.is_null() { None } else { text_of(state, api.text) }
}

/// What `on_box` runs: with the box's state and its context.
type OnBox<'a> = &'a mut dyn FnMut(*mut u8, &Context);

struct Boxed<'a> {
    handle: Handle,
    run: OnBox<'a>,
}

unsafe extern "C-unwind" fn boxed(data: *mut c_void, state: *mut u8, _vtable: *const c_void, app: *mut u8) {
    let Boxed { handle, run } = &mut *(data as *mut Boxed);
    let held = Held::new(*handle);
    run(state, &Context { app, this: held.0 });
}

/// Runs `run` on the message box with this handle, which must not be in use.
pub(super) unsafe fn on_box(run_on: Update, app: *mut u8, handle: &Handle, run: OnBox) {
    update(run_on, app, handle, BOX, &mut Boxed { handle: *handle, run }, boxed);
}

/// Puts `text` in the box. False if the box holds something else afterwards.
unsafe fn set_box_text(api: &Api, app: *mut u8, pane: *const u8, text: &str) -> bool {
    let Some(there) = box_text(api, app, pane) else { return false };
    if there != text {
        let handle = read(pane, api.text_box);
        on_box(api.update, app, &handle, &mut |state, cx| unsafe { (api.replace)(state, 0, read(state, api.text + 8), text.as_ptr(), text.len(), cx) });
    }
    box_text(api, app, pane).as_deref() == Some(text)
}

/// Has `on_frame` called on the window's next frame. Discord adds a callback
/// of its own and asks for the frame; we only put our function into it. Its
/// data stays, and Discord frees it.
unsafe fn on_next_frame(api: &Api, window: *mut u8) -> bool {
    static OURS: OnceLock<[usize; 4]> = OnceLock::new();
    let callbacks: *mut Callbacks = read(window, api.callbacks);
    if callbacks.is_null() || (*callbacks).borrowed != 0 {
        return false;
    }
    let before = (*callbacks).len;
    (api.next_frame)(window);
    let Callbacks { borrowed, list, len, .. } = callbacks.read();
    if borrowed != 0 || list.is_null() || len != before + 1 {
        return false;
    }
    let added = &mut *list.add(before);
    let [drop, size, align, _] = *added.vtable;
    let ours = OURS.get_or_init(|| [drop, size, align, on_frame as unsafe extern "C-unwind" fn(_, _, _) as usize]);
    if drop != 0 || ours[..3] != [drop, size, align] {
        return false;
    }
    added.vtable = ours;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use std::sync::MutexGuard;

    /// The statics belong to one test at a time.
    static ONE: Mutex<()> = Mutex::new(());

    const MAX: usize = 500;
    const PANE_ID: u64 = 0x0000_0007_0000_0003;
    const BOX_ID: u64 = 0x0000_0009_0000_0004;
    const CHANNEL: u64 = 77;

    /// Where the fakes have things; not where Discord has them.
    fn fake_api() -> Api {
        Api {
            replace,
            entity,
            update: run_update,
            next_frame,
            entities: 0x18,
            text_box: 0x40,
            channel: 0x10,
            text: 0x20,
            nonce: 0x30,
            task_channel: 0x38,
            callbacks: 0x50,
            wait: WAIT,
        }
    }

    /// What Discord does with a part.
    #[derive(Clone, Copy, PartialEq)]
    enum Takes {
        Yes,
        /// Another reason than the length, for example slow mode.
        No,
        /// Empties the box only later.
        Late,
        /// With files: sent by another task.
        WithFiles,
    }

    /// A little Discord. The first words of everything are found by offset.
    struct World {
        app: Box<[u64; 32]>,
        pane: Box<[u64; 32]>,
        window: Box<[u64; 32]>,
        state: Box<[u64; 32]>,
        /// The box's text; `state` points to it.
        text: String,
        counts: Box<[AtomicUsize; 2]>,
        callbacks: Box<Callbacks>,
        _list: Vec<Callback>,
        /// The pane or the box is in use, or gone.
        no_pane: bool,
        no_box: bool,
        takes: Vec<Takes>,
        sent: Vec<String>,
        alerts: usize,
        /// Discord's length says this much more than the box.
        longer: usize,
        nonce: u64,
        leased: Vec<u64>,
    }

    thread_local!(static WORLD: Cell<*mut World> = const { Cell::new(std::ptr::null_mut()) });

    /// Never held across a call to the plugin.
    #[allow(clippy::mut_from_ref)]
    fn world() -> &'static mut World {
        unsafe { &mut *WORLD.get() }
    }

    impl World {
        fn show(&mut self, text: &str) {
            self.text = text.into();
            self.state[4] = self.text.as_ptr() as u64;
            self.state[5] = self.text.len() as u64;
        }
    }

    fn handle(id: u64) -> Handle {
        Handle { id, counts: world().counts.as_ptr(), kind: [5, 6] }
    }

    struct Test {
        _one: MutexGuard<'static, ()>,
        world: *mut World,
    }

    impl Drop for Test {
        fn drop(&mut self) {
            drop(RUN.take());
            *API.lock().unwrap_or_else(PoisonError::into_inner) = None;
            if !std::thread::panicking() {
                assert_eq!(world().counts[1].load(Ordering::Relaxed), 1, "all references are given back");
            }
            drop(unsafe { Box::from_raw(self.world) });
        }
    }

    fn discord(takes: &[Takes]) -> Test {
        let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        SUBMIT.store(real_submit as Submit as usize, Ordering::Release);
        TOO_LONG.store(real_too_long as TooLong as usize, Ordering::Release);
        SPAWN.store(real_spawn as Spawn as usize, Ordering::Release);
        POLL.store(real_poll as Poll as usize, Ordering::Release);
        COUNTER.store(real_counter as Counter as usize, Ordering::Release);
        COUNTER_TEXT.store(real_counter_text as CounterText as usize, Ordering::Release);
        COUNTED.take();
        // Real nonces never come twice.
        for n in [&AWAITED, &TAKEN, &REFUSED] {
            n.store(0, Ordering::Release);
        }
        *API.lock().unwrap_or_else(PoisonError::into_inner) = Some(fake_api());
        let mut list = Vec::with_capacity(16);
        let callbacks = Callbacks { counts: [1, 1], borrowed: 0, room: 16, list: list.as_mut_ptr(), len: 0 };
        let world_at = Box::into_raw(Box::new(World {
            app: Box::new([0; 32]),
            pane: Box::new([0; 32]),
            window: Box::new([0; 32]),
            state: Box::new([0; 32]),
            text: String::new(),
            counts: Box::new([AtomicUsize::new(1), AtomicUsize::new(1)]),
            callbacks: Box::new(callbacks),
            _list: list,
            no_pane: false,
            no_box: false,
            takes: takes.to_vec(),
            sent: vec![],
            alerts: 0,
            longer: 0,
            nonce: 1000,
            leased: vec![],
        }));
        WORLD.set(world_at);
        let w = world();
        w.pane[2] = CHANNEL;
        w.window[10] = &mut *w.callbacks as *mut Callbacks as u64;
        let text_box = handle(BOX_ID);
        unsafe { (w.pane.as_mut_ptr().add(8) as *mut Handle).write(text_box) };
        w.show("");
        Test { _one: one, world: world_at }
    }

    // Discord's functions.

    unsafe extern "C-unwind" fn entity(entities: *mut u8, low: u32, high: u32) -> *mut u8 {
        let w = world();
        assert_eq!(entities as usize, w.app.as_ptr() as usize + 0x18);
        let id = low as u64 | (high as u64) << 32;
        let (gone, at) = match id {
            PANE_ID => (w.no_pane, w.pane.as_mut_ptr()),
            BOX_ID => (w.no_box, w.state.as_mut_ptr()),
            _ => panic!("no such entity: {id:#x}"),
        };
        if gone || w.leased.contains(&id) { std::ptr::null_mut() } else { at as *mut u8 }
    }

    unsafe extern "C-unwind" fn run_update(app: *mut u8, id: *const Handle, name: *const u8, len: usize, data: *mut c_void, vtable: *const Closure) {
        let id = (*id).id;
        let name = std::str::from_utf8(std::slice::from_raw_parts(name, len)).unwrap();
        assert_eq!(name, if id == PANE_ID { PANE } else { BOX });
        let at = entity(app.add(0x18), id as u32, (id >> 32) as u32);
        assert!(!at.is_null(), "Discord would panic");
        world().leased.push(id);
        ((*vtable).call)(data, at, std::ptr::null(), app);
        assert_eq!(world().leased.pop(), Some(id));
    }

    unsafe fn check_context(cx: *const Context, id: u64) {
        assert_eq!((*cx).app, world().app.as_mut_ptr() as *mut u8);
        assert_eq!((*cx).this.id, id);
        assert!(world().counts[1].load(Ordering::Relaxed) > 1, "a context has its own reference");
    }

    unsafe extern "C-unwind" fn replace(state: *mut u8, start: usize, end: usize, text: *const u8, len: usize, cx: *const Context) {
        check_context(cx, BOX_ID);
        let w = world();
        assert_eq!((state, w.leased.last()), (w.state.as_mut_ptr() as *mut u8, Some(&BOX_ID)));
        let new = std::str::from_utf8(std::slice::from_raw_parts(text, len)).unwrap();
        let mut now = w.text.clone();
        now.replace_range(start..end, new);
        w.show(&now);
    }

    unsafe extern "C-unwind" fn real_submit(pane: *mut u8, flag: u8, window: *mut u8, cx: *const Context) {
        check_context(cx, PANE_ID);
        let w = world();
        assert_eq!((pane, window), (w.pane.as_mut_ptr() as *mut u8, w.window.as_mut_ptr() as *mut u8));
        if w.text.trim().is_empty() {
            return;
        }
        let length = Length { len: count(&w.text) + w.longer, max: MAX };
        assert!(flag < 2);
        if length.len > MAX {
            return too_long(pane, &length, cx);
        }
        let takes = if w.takes.is_empty() { Takes::Yes } else { w.takes.remove(0) };
        if takes == Takes::No {
            return;
        }
        let text = w.text.clone();
        w.sent.push(text);
        if takes != Takes::Late {
            w.show("");
        }
        if takes != Takes::WithFiles {
            w.nonce += 1;
            let mut state = [0u64; 16];
            (state[6], state[7]) = (w.nonce, w.pane[2]);
            assert_eq!(spawn(11, cx as usize, state.as_ptr() as *const u8, 14), 11);
        }
    }

    unsafe extern "C-unwind" fn real_too_long(_pane: *mut u8, _length: *const Length, _cx: *const Context) {
        world().alerts += 1;
    }

    unsafe extern "C-unwind" fn real_spawn(out: usize, _cx: usize, _state: *const u8, place: usize) -> usize {
        assert_eq!(place, 14);
        out
    }

    unsafe extern "C-unwind" fn real_poll(out: *const i32, task: *const u8, cx: usize) -> usize {
        *(out as *mut i32) = cx as i32;
        // It is done with its state.
        (task as *mut [u64; 16]).write([!0; 16]);
        out as usize
    }

    /// Asks for the text as often as Discord does, and answers with it.
    unsafe extern "C-unwind" fn real_counter(out: usize, pane: *mut u8, channel: usize, _cx: *const Context) -> usize {
        assert_eq!((pane, channel as u64), (world().pane.as_mut_ptr() as *mut u8, CHANNEL));
        let left = MAX as i64 - count(&world().text) as i64;
        for _ in 0..2 {
            assert_eq!(counter_text(out as *mut ShortText, left) as usize, out);
        }
        out
    }

    unsafe extern "C-unwind" fn real_counter_text(out: *mut ShortText, left: i64) -> *mut ShortText {
        out.write(ShortText { len: 7, text: [b'd'; 23] });
        assert_ne!(left, 1);
        out
    }

    unsafe fn said(out: &ShortText) -> &str {
        std::str::from_utf8(&out.text[..out.len as usize]).unwrap()
    }

    /// What the counter says about `text`.
    fn counted(text: &str) -> String {
        world().show(text);
        let mut out = ShortText { len: 0, text: [0; 23] };
        let cx = Context { app: world().app.as_mut_ptr() as *mut u8, this: handle(PANE_ID) };
        let at = &raw mut out as usize;
        assert_eq!(unsafe { counter(at, world().pane.as_mut_ptr() as *mut u8, CHANNEL as usize, &cx) }, at);
        unsafe { said(&out) }.into()
    }

    unsafe extern "C-unwind" fn theirs(_: *mut c_void, _: *mut u8, _: *mut u8) {
        panic!("not ours");
    }

    static THEIRS: OnceLock<[usize; 4]> = OnceLock::new();

    unsafe extern "C-unwind" fn next_frame(window: *mut u8) {
        let w = world();
        assert_eq!(window, w.window.as_mut_ptr() as *mut u8);
        assert_eq!(w.callbacks.borrowed, 0);
        let vtable = THEIRS.get_or_init(|| [0, 4, 4, theirs as unsafe extern "C-unwind" fn(_, _, _) as usize]);
        let data = Box::into_raw(Box::new(5u32)) as *mut c_void;
        w.callbacks.list.add(w.callbacks.len).write(Callback { data, vtable });
        w.callbacks.len += 1;
    }

    // What happens to it.

    /// Discord takes the list, then runs it. Returns how many there were.
    fn frame() -> usize {
        let w = world();
        let due: Vec<Callback> = (0..w.callbacks.len).map(|n| unsafe { w.callbacks.list.add(n).read() }).collect();
        w.callbacks.len = 0;
        let (window, app) = (w.window.as_mut_ptr() as *mut u8, w.app.as_mut_ptr() as *mut u8);
        for c in &due {
            unsafe {
                let call: unsafe extern "C-unwind" fn(*mut c_void, *mut u8, *mut u8) = std::mem::transmute((*c.vtable)[3]);
                call(c.data, window, app);
                assert_eq!(c.vtable.read()[..3], [0, 4, 4], "Discord frees the data by it");
                drop(Box::from_raw(c.data as *mut u32));
            }
        }
        due.len()
    }

    fn enter_with(flag: u8) {
        let w = world();
        w.counts[1].fetch_add(1, Ordering::Relaxed);
        let cx = Context { app: w.app.as_mut_ptr() as *mut u8, this: handle(PANE_ID) };
        w.leased.push(PANE_ID);
        unsafe { submit(w.pane.as_mut_ptr() as *mut u8, flag, w.window.as_mut_ptr() as *mut u8, &cx) };
        world().leased.pop();
        w.counts[1].fetch_sub(1, Ordering::Relaxed);
    }

    /// The person types `text` and presses Enter.
    fn enter(text: &str) {
        world().show(text);
        enter_with(0);
    }

    /// The task with this nonce runs: -2 waits, -1 is done, all else failed.
    fn server(nonce: u64, result: i32) {
        let mut out = 0i32;
        let mut task = [0u64; 16];
        task[6] = nonce;
        let out_at = &mut out as *mut i32;
        assert_eq!(unsafe { poll(out_at, task.as_mut_ptr() as *const u8, result as usize) }, out_at as usize);
    }

    fn words(n: usize) -> String {
        (0..n).map(|n| format!("word{n:05}")).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_long_message_goes_out_in_order() {
        let _t = discord(&[]);
        let text = words(120);
        enter(&text);
        assert_eq!(world().sent.len(), 1);
        let mut frames = 0;
        for n in 2..=3 {
            // Not before the server took the one before.
            assert_eq!(frame(), 1);
            server(world().nonce, -2);
            assert_eq!(frame(), 1);
            assert_eq!(world().sent.len(), n - 1);
            assert_eq!(format!("{} {}", world().sent.join(" "), world().text), text, "the rest is in the box");
            server(world().nonce, -1);
            frames += frame();
            assert_eq!(world().sent.len(), n);
        }
        assert_eq!(frames, 2);
        assert_eq!((world().text.as_str(), world().alerts), ("", 0));
        assert_eq!(world().sent.join(" "), text);
        assert!(world().sent.iter().all(|s| count(s) <= MAX));
        assert_eq!(frame(), 0, "nothing goes on");
    }

    #[test]
    fn the_counter_says_how_many_messages() {
        const DISCORDS: &str = "ddddddd";
        let _t = discord(&[]);
        assert_eq!((size_of::<ShortText>(), align_of::<ShortText>()), (24, 8));
        for text in [words(80), words(120), words(150)] {
            let hint = counted(&text);
            enter(&text);
            while frame() > 0 {
                server(world().nonce, -1);
            }
            assert_eq!(hint, format!("{} Messages", std::mem::take(&mut world().sent).len()), "as many as are sent");
        }
        assert_eq!(counted(&words(80)), "2 Messages");
        // Not too long, too many, and a command: these are not split.
        for text in ["a".repeat(MAX), words(400), format!("/say {}", words(80)), String::new()] {
            assert_eq!(counted(&text), DISCORDS);
        }
        world().no_box = true;
        assert_eq!(counted(&words(80)), DISCORDS);
        world().no_box = false;
        // Another text box's counter.
        world().show(&words(80));
        let mut out = ShortText { len: 0, text: [0; 23] };
        unsafe { counter_text(&mut out, -5) };
        assert_eq!(unsafe { said(&out) }, DISCORDS);
        assert!(world().sent.is_empty(), "only drawn");
    }

    #[test]
    fn other_messages_are_left_alone() {
        let _t = discord(&[]);
        enter("hello");
        enter(&"a".repeat(MAX));
        assert_eq!((world().sent.len(), frame(), world().alerts), (2, 0, 0));
        // Too many parts, a command, and a flag: Discord answers as ever.
        for text in [words(400), format!("/say {}", words(80))] {
            enter(&text);
            assert_eq!(world().text, text);
        }
        assert_eq!((world().sent.len(), frame(), world().alerts), (2, 0, 2));
        world().show(&words(80));
        enter_with(1);
        assert_eq!((world().sent.len(), frame(), world().alerts), (2, 0, 3));
    }

    #[test]
    fn a_refused_part_stops_the_rest() {
        let _t = discord(&[]);
        let text = words(120);
        enter(&text);
        server(world().nonce, -1);
        // Another message that goes out meanwhile says nothing about ours.
        server(5, 3);
        server(5, -1);
        frame();
        assert_eq!(world().sent.len(), 2);
        server(5, 3);
        server(5, -1);
        assert_eq!(frame(), 1);
        server(world().nonce, 3);
        frame();
        assert_eq!((world().sent.len(), frame()), (2, 0));
        assert_eq!(format!("{} {}", world().sent.join(" "), world().text), text);
    }

    #[test]
    fn a_part_that_discord_does_not_take_goes_back() {
        for (takes, sent) in [(&[Takes::No][..], 0), (&[Takes::Yes, Takes::No], 1)] {
            let _t = discord(takes);
            let text = words(120);
            enter(&text);
            server(world().nonce, -1);
            frame();
            assert_eq!((world().sent.len(), frame()), (sent, 0));
            let all: Vec<&str> = world().sent.iter().map(String::as_str).chain([world().text.as_str()]).collect();
            assert_eq!(all.join(" "), text);
        }
    }

    #[test]
    fn the_person_can_stop_it() {
        // By a change in the box.
        let _t = discord(&[]);
        enter(&words(120));
        let changed = format!("{}!", world().text);
        world().show(&changed);
        server(world().nonce, -1);
        frame();
        assert_eq!((world().sent.len(), frame()), (1, 0));
        assert_eq!(world().text, changed);
        drop(_t);
        // By another Enter, which sends the rest itself.
        let _t = discord(&[]);
        enter(&words(80));
        let first = world().nonce;
        enter_with(0);
        assert_eq!((world().sent.len(), world().text.as_str()), (2, ""));
        server(first, -1);
        frame();
        assert_eq!((world().sent.join(" "), frame()), (words(80), 0));
        drop(_t);
        // Also if Discord does not take that.
        let _t = discord(&[Takes::Yes, Takes::No]);
        enter(&words(80));
        enter_with(0);
        server(world().nonce, -1);
        frame();
        assert_eq!((world().sent.len(), frame()), (1, 0));
        assert_eq!(format!("{} {}", world().sent[0], world().text), words(80));
    }

    #[test]
    fn nothing_goes_to_another_chat() {
        for change in [|w: &mut World| w.pane[2] = 78, |w: &mut World| w.no_pane = true, |w: &mut World| w.no_box = true] {
            let _t = discord(&[]);
            enter(&words(120));
            change(world());
            server(world().nonce, -1);
            frame();
            assert_eq!((world().sent.len(), frame()), (1, 0));
        }
    }

    #[test]
    fn a_slow_answer_stops_it() {
        let _t = discord(&[]);
        *API.lock().unwrap() = Some(Api { wait: Duration::ZERO, ..fake_api() });
        enter(&words(120));
        server(world().nonce, -1);
        frame();
        assert_eq!((world().sent.len(), frame()), (1, 0));
        assert_eq!(format!("{} {}", world().sent[0], world().text), words(120));
    }

    #[test]
    fn the_rest_waits_for_an_empty_box() {
        let _t = discord(&[Takes::Late]);
        enter(&words(80));
        let first = world().sent[0].clone();
        assert_eq!(world().text, first, "not overwritten");
        server(world().nonce, -1);
        frame();
        assert_eq!(world().text, first);
        world().show("");
        frame();
        assert_eq!((world().sent.join(" "), world().text.as_str()), (words(80), ""));
        drop(_t);
        // It never empties: the rest is added.
        let _t = discord(&[Takes::Late]);
        *API.lock().unwrap() = Some(Api { wait: Duration::ZERO, ..fake_api() });
        enter(&words(80));
        frame();
        assert_eq!(world().text.replace('\n', " "), words(80));
        assert_eq!((world().sent.len(), frame()), (1, 0));
    }

    #[test]
    fn a_rest_that_is_not_in_the_box_yet_is_never_lost() {
        let text = words(100);
        let rest = |sent: &str| text[sent.len()..].trim_start().to_owned();
        // The person presses Enter before Discord empties the box.
        let t = discord(&[Takes::Late]);
        enter(&text);
        let first = world().sent[0].clone();
        assert_eq!(world().text, first);
        enter_with(0);
        assert_eq!(world().text, rest(&first));
        frame();
        assert_eq!((world().sent.len(), world().text.as_str()), (2, rest(&first).as_str()), "nothing goes out by itself");
        drop(t);
        // The part is refused before that.
        let _t = discord(&[Takes::Late]);
        enter(&text);
        server(world().nonce, 3);
        frame();
        assert_eq!(world().text, format!("{first}\n{}", rest(&first)));
        assert_eq!((world().sent.len(), frame()), (1, 0));
    }

    #[test]
    fn with_files_only_the_first_part_goes() {
        let _t = discord(&[Takes::WithFiles]);
        enter(&words(80));
        assert_eq!((world().sent.len(), frame()), (1, 0));
        assert_eq!(format!("{} {}", world().sent[0], world().text), words(80));
    }

    #[test]
    fn names_count_as_long_as_discord_says() {
        let _t = discord(&[]);
        world().longer = 60;
        enter(&words(48));
        server(world().nonce, -1);
        frame();
        assert_eq!((world().sent.len(), world().alerts), (2, 0));
        // More than half would be ids: not for us.
        world().longer = 300;
        enter(&words(48));
        assert_eq!((world().sent.len(), world().alerts), (2, 1));
    }

    #[test]
    fn an_unknown_callback_is_left_alone() {
        let _t = discord(&[]);
        world().callbacks.borrowed = 1;
        enter(&words(80));
        assert_eq!((world().sent.len(), world().callbacks.len), (1, 0));
        assert_eq!(format!("{} {}", world().sent[0], world().text), words(80));
    }

    #[test]
    fn start_needs_every_place() {
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        let names = ["entities", "box", "channel", "text", "nonce", "task_channel", "callbacks"];
        let roles: Vec<(&str, &[u8])> = SPLIT_LARGE_MESSAGES.needs.iter().map(|r| (*r, &[][..])).collect();
        let new = |without: &str, at: u32| {
            let (mut report, base) = image(&roles);
            report.constants.extend(names.iter().filter(|n| **n != without).map(|n| (format!("composer.{n}"), at)));
            (report, base)
        };
        for (without, at) in names.iter().map(|n| (*n, 8)).chain([("", 7), ("", 0x1_0000)]) {
            let (report, base) = new(without, at);
            assert!(start(&Host { report: &report, base }).unwrap_err().contains("composer."), "{without} {at}");
            assert!(api().is_none());
            let bytes = unsafe { std::slice::from_raw_parts(base as *const u8, 32 * roles.len()) };
            assert!(bytes.chunks(32).all(|f| f[0] == 0x90), "nothing is hooked");
        }
        let (report, base) = new("", 8);
        start(&Host { report: &report, base }).unwrap();
        assert!(API.lock().unwrap().take().is_some());
        let hooked = |n: usize| unsafe { *((base + 32 * n) as *const [u8; 2]) == [0xFF, 0x25] };
        assert_eq!((0..roles.len()).filter(|n| hooked(*n)).collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5]);
    }
}
