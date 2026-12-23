//! The user panel, with the parts of a call in it, while a list is hidden.
//!
//! Discord draws it at the bottom left, over both lists and as wide as they are
//! together, and then the page beside the lists, over all that sticks out. Its
//! contents ask for the widths of the lists themselves. So while a list is
//! hidden, both the panel and its contents get the real widths, and the panel
//! is painted after the page, over its corner. Only the message box makes room
//! for it. What stands above the name and the buttons, as for a call, is left
//! out until the pointer is on the panel, or it would cover messages.
//!
//! While both lists are shown, nothing here changes anything. If the window is
//! laid out in another way than expected, both lists are shown.

use std::cell::Cell;
use std::ffi::c_void;
use std::panic::Location;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use super::{List, Pointer, CHANNELS, SERVERS, WIDTHS};
use crate::host::Host;
use crate::log;
use crate::settings::draw::El;
use crate::shared::later;

#[cfg(test)]
pub(super) const NEEDS: [&str; 12] = [
    "panel.layout",
    "panel.view",
    "panel.width",
    "panel.part",
    "panel.drop_part",
    "panel.box",
    "panel.div_left",
    "kit.px",
    "lists.div",
    "lists.div_child",
    "lists.div_into",
    "app.notify",
];

/// Out, the view, its style, and whether to draw it anew.
type DrawView = unsafe extern "C-unwind" fn(*mut c_void, *const View, *mut Style, u8) -> *mut c_void;
/// What a view draws: out, the view, the window, the app.
type Contents = unsafe extern "C-unwind" fn(*mut c_void, *const View, *mut c_void, *mut c_void) -> *mut c_void;
/// The element to fill, the parts, the theme.
type Layout = unsafe extern "C-unwind" fn(El, *mut Parts, *mut c_void) -> El;
/// The width of both lists as it was kept for this drawing: the workspace, the app.
type Kept = unsafe extern "C-unwind" fn(*const u8, *const u8) -> f32;
/// Makes a part above the name: out, its name and how long that is, the
/// element, which it takes over.
type MakePart = unsafe extern "C-unwind" fn(*mut Part, *const u8, usize, *mut c_void) -> *mut Part;
/// Draws the message box: out, the pane, two more, the window, the context.
type DrawBox = unsafe extern "C-unwind" fn(*mut AnyEl, *const u8, usize, usize, *mut c_void, *mut c_void) -> *mut AnyEl;

/// The scanner checks where all of these are.
#[repr(C)]
#[derive(Clone, Copy)]
struct View {
    entity: [usize; 4],
    draw: usize,
    /// The name of its type.
    name: *const u8,
    name_len: usize,
}

#[repr(C)]
struct Style {
    before: [u8; 0x1E8],
    width: Length,
    height: Length,
    after: [u8; 0x280 - 0x1F8],
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug)]
struct Length {
    /// 0 for pixels.
    kind: u32,
    value: f32,
}

#[repr(C)]
struct Parts {
    before: [u8; 0xB8],
    panel: Child,
    after: [u8; 0xE8 - 0xD8],
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug)]
struct Child {
    kind: u32,
    /// For an element.
    element: El,
    other: [usize; 2],
}
const ELEMENT: u32 = 0;
/// The page: something of gpui's in a box.
const BOXED: u32 = 0xA;
const LEFT_OUT: u32 = u32::MAX;

/// An element points at this.
#[repr(C)]
struct Node {
    strong: usize,
    weak: usize,
    before: [usize; 0xB0 / 8],
    /// One child, or where they are and how many.
    children: [usize; 4],
    /// Up to 1, this is how many there are, and they are in place.
    room: usize,
}

/// A part above the name. There is none if the first word says so.
#[repr(C)]
struct Part([usize; 0x168 / 8]);
const NO_PART: usize = usize::MAX;
/// These two are no parts of a call or a notice, but belong to the panel.
const STAY: [&[u8]; 2] = [b"panels-fill", b"clips-nothing-probe"];

/// The sizes of gpui's `Div` and of any element, as in `format_bar`.
#[repr(C, align(16))]
struct Div([usize; 0x88 / 8]);
#[repr(C, align(16))]
#[derive(Clone, Copy, PartialEq, Debug)]
struct AnyEl([usize; 4]);

const PANEL: &[u8] = b"discord_desktop_workspace::frame_regions::user_panel::PanelView";
/// The kind of the pane beside the lists. Threads and the chat of a call have others.
const MAIN_PANE: u8 = 0;

/// Discord's functions. All take over what they are given.
struct Discord {
    drop_part: unsafe extern "C-unwind" fn(*mut Part),
    div: unsafe extern "C-unwind" fn(*mut Div, *const Location<'static>) -> *mut Div,
    /// The space at the left inside of it: out, the element, pixels.
    div_left: unsafe extern "C-unwind" fn(*mut Div, *mut Div, f32) -> *mut Div,
    div_child: unsafe extern "C-unwind" fn(*mut Div, *mut Div, *mut AnyEl) -> *mut Div,
    div_into: unsafe extern "C-unwind" fn(*mut AnyEl, *mut Div) -> *mut AnyEl,
    px: unsafe extern "C-unwind" fn(u8) -> f32,
    notify: unsafe extern "C-unwind" fn(*mut c_void, u32, u32),
    /// Where a pane has its kind.
    pane_kind: usize,
}

static DISCORD: OnceLock<Discord> = OnceLock::new();
static DRAW_VIEW: AtomicUsize = AtomicUsize::new(0);
static LAYOUT: AtomicUsize = AtomicUsize::new(0);
static KEPT: AtomicUsize = AtomicUsize::new(0);
static MAKE_PART: AtomicUsize = AtomicUsize::new(0);
static DRAW_BOX: AtomicUsize = AtomicUsize::new(0);
/// What Discord draws the panel with.
static CONTENTS: AtomicUsize = AtomicUsize::new(0);

/// How wide and high the floating panel is, as `f32` bits, in the window's pixels.
static SIZE: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];
/// Whether the window has the panel; in full screen it doesn't.
static THERE: AtomicBool = AtomicBool::new(false);
/// The pointer is on the panel, or was a moment ago.
static OPEN: AtomicBool = AtomicBool::new(false);
/// It was so at the last look.
static WAS_ON: AtomicBool = AtomicBool::new(false);
/// The window was laid out in another way: hide nothing from then on.
static UNKNOWN: AtomicBool = AtomicBool::new(false);
/// That was just found out, so what was drawn is wrong.
static AGAIN: AtomicBool = AtomicBool::new(false);
/// The app and the id of the panel's view.
static VIEW: Mutex<Option<(usize, [u32; 2])>> = Mutex::new(None);
/// The last state in the log.
static LOGGED: Mutex<String> = Mutex::new(String::new());

/// How the panel was last drawn.
#[derive(Clone, Copy, PartialEq)]
enum Look {
    /// As Discord does it.
    Own,
    /// Only the name and the buttons.
    Closed,
    Open,
}

thread_local! {
    /// While the panel's contents are drawn.
    static DRAWING: Cell<bool> = const { Cell::new(false) };
    static LOOK: Cell<Look> = const { Cell::new(Look::Own) };
    /// The panel was made wide for the layout that comes next.
    static WIDE: Cell<bool> = const { Cell::new(false) };
}

/// # Safety
///
/// Before Discord runs.
pub(super) unsafe fn start(host: &Host) -> Result<(), String> {
    let _ = DISCORD.set(Discord {
        drop_part: host.call("panel.drop_part")?,
        div: host.call("lists.div")?,
        div_left: host.call("panel.div_left")?,
        div_child: host.call("lists.div_child")?,
        div_into: host.call("lists.div_into")?,
        px: host.call("kit.px")?,
        notify: host.call("app.notify")?,
        pane_kind: host.constant("panel.pane_kind")? as usize,
    });
    host.hook("panel.width", kept as Kept as usize, &KEPT)?;
    host.hook("panel.part", make_part as MakePart as usize, &MAKE_PART)?;
    host.hook("panel.box", draw_box as DrawBox as usize, &DRAW_BOX)?;
    host.hook("panel.layout", layout as Layout as usize, &LAYOUT)?;
    host.hook("panel.view", draw_view as DrawView as usize, &DRAW_VIEW)?;
    Ok(())
}

/// Whether nothing may be hidden, because the panel would break.
pub(super) fn unknown() -> bool {
    UNKNOWN.load(Ordering::Relaxed)
}

/// Whether the one who asks for a width is in the panel, which keeps its own.
pub(super) fn drawing() -> bool {
    DRAWING.get()
}

/// Whether the panel covers a corner of the page.
fn floats() -> bool {
    !SERVERS.visible() || !CHANNELS.visible()
}

fn number(at: &AtomicU32) -> f32 {
    f32::from_bits(at.load(Ordering::Relaxed))
}

/// Both lists as they really are.
fn both() -> f32 {
    WIDTHS.iter().map(number).sum()
}

/// What can be seen of them.
fn seen() -> f32 {
    let width = |(list, width): (&List, &AtomicU32)| if list.visible() { number(width) } else { 0.0 };
    [&SERVERS, &CHANNELS].into_iter().zip(&WIDTHS).map(width).sum()
}

/// A number of pixels that can be a size.
fn pixels(length: Length) -> Option<f32> {
    (length.kind == 0 && length.value.is_finite() && length.value >= 0.0).then_some(length.value)
}

unsafe fn is_panel(view: *const View) -> bool {
    let View { name, name_len, .. } = &*view;
    *name_len == PANEL.len() && !name.is_null() && std::slice::from_raw_parts(*name, *name_len) == PANEL
}

unsafe extern "C-unwind" fn draw_view(out: *mut c_void, view: *const View, style: *mut Style, fresh: u8) -> *mut c_void {
    let original: DrawView = std::mem::transmute(DRAW_VIEW.load(Ordering::Acquire));
    let Some(discord) = DISCORD.get().filter(|_| is_panel(view)) else {
        return original(out, view, style, fresh);
    };
    // Discord's sizes grow with its zoom.
    let width = both() * (discord.px)(1);
    let wide = floats() && width > 0.0 && pixels((*style).width).is_some() && (*view).draw != 0;
    WIDE.set(wide);
    let look = match wide {
        false => Look::Own,
        true if OPEN.load(Ordering::Relaxed) => Look::Open,
        true => Look::Closed,
    };
    // Discord keeps what it drew as long as only we know that it changed.
    let fresh = if LOOK.replace(look) == look { fresh } else { 1 };
    if !wide {
        return original(out, view, style, fresh);
    }
    (*style).width.value = width;
    SIZE[0].store(width.to_bits(), Ordering::Relaxed);
    // In the first picture Discord doesn't know the height yet.
    if let Some(height) = pixels((*style).height) {
        SIZE[1].store(height.to_bits(), Ordering::Relaxed);
    }
    CONTENTS.store((*view).draw, Ordering::Release);
    // Borrowed: Discord makes its own copy, with its own count.
    let ours = View { draw: draw_contents as Contents as usize, ..*view };
    original(out, &ours, style, fresh)
}

unsafe extern "C-unwind" fn draw_contents(out: *mut c_void, view: *const View, window: *mut c_void, app: *mut c_void) -> *mut c_void {
    /// Discord may panic through us.
    struct Done(bool);
    impl Drop for Done {
        fn drop(&mut self) {
            DRAWING.set(self.0);
        }
    }
    let id = (*view).entity[0] as u64;
    *VIEW.lock().unwrap_or_else(PoisonError::into_inner) = Some((app as usize, [id as u32, (id >> 32) as u32]));
    note();
    let _done = Done(DRAWING.replace(LOOK.get() != Look::Own));
    let original: Contents = std::mem::transmute(CONTENTS.load(Ordering::Acquire));
    original(out, view, window, app)
}

/// Discord keeps the visible width for all who ask later; the panel needs the real one.
unsafe extern "C-unwind" fn kept(workspace: *const u8, app: *const u8) -> f32 {
    let original: Kept = std::mem::transmute(KEPT.load(Ordering::Acquire));
    let width = original(workspace, app);
    if DRAWING.get() { both() } else { width }
}

unsafe extern "C-unwind" fn make_part(out: *mut Part, name: *const u8, len: usize, element: *mut c_void) -> *mut Part {
    let original: MakePart = std::mem::transmute(MAKE_PART.load(Ordering::Acquire));
    let made = original(out, name, len, element);
    let hides = DRAWING.get() && LOOK.get() == Look::Closed && !name.is_null() && !STAY.contains(&std::slice::from_raw_parts(name, len));
    if let (true, Some(discord)) = (hides && (*out).0[0] != NO_PART, DISCORD.get()) {
        (discord.drop_part)(out);
        (*out).0[0] = NO_PART;
    }
    made
}

unsafe extern "C-unwind" fn layout(all: El, parts: *mut Parts, theme: *mut c_void) -> El {
    // Discord takes the parts over.
    let there = (*parts).panel.kind != LEFT_OUT;
    let wide = WIDE.take();
    let original: Layout = std::mem::transmute(LAYOUT.load(Ordering::Acquire));
    let all = original(all, parts, theme);
    THERE.store(there, Ordering::Relaxed);
    if there && floats() {
        match last_two(all).filter(|_| wide) {
            // The panel has a fixed place, so only what covers what changes.
            Some(last) => last.reverse(),
            None => {
                UNKNOWN.store(true, Ordering::Relaxed);
                AGAIN.store(true, Ordering::Relaxed);
                log::append(&format!("CollapsibleUI: the window is not laid out as expected (panel made wide: {wide}), so both lists are shown again and stay so until the restart"));
            }
        }
    }
    all
}

/// The children of an element that nobody else has.
unsafe fn children<'a>(element: El) -> Option<&'a mut [Child]> {
    let node = element.cast::<Node>();
    if node.is_null() || (*node).strong != 1 {
        return None;
    }
    let children = &raw mut (*node).children;
    let (first, count) = match (*node).room {
        room @ 0..=1 => (children.cast::<Child>(), room),
        _ => ((*children)[0] as *mut Child, (*children)[1]),
    };
    Some(std::slice::from_raw_parts_mut(first, count))
}

fn element(child: &Child) -> Option<El> {
    (child.kind == ELEMENT).then_some(child.element)
}

/// The panel and the page. After the servers comes a column, and in it, last,
/// the row with the lists, the panel and the page.
unsafe fn last_two<'a>(all: El) -> Option<&'a mut [Child; 2]> {
    let column = element(children(all)?.get(1)?)?;
    let row = element(children(column)?.last()?)?;
    let last = children(row)?.last_chunk_mut::<2>()?;
    ((last[0].kind, last[1].kind) == (ELEMENT, BOXED)).then_some(last)
}

/// How far the panel reaches over the page, in the window's pixels.
unsafe fn overlap(discord: &Discord) -> f32 {
    if THERE.load(Ordering::Relaxed) && floats() { (both() - seen()) * (discord.px)(1) } else { 0.0 }
}

unsafe extern "C-unwind" fn draw_box(out: *mut AnyEl, pane: *const u8, a: usize, b: usize, window: *mut c_void, cx: *mut c_void) -> *mut AnyEl {
    let original: DrawBox = std::mem::transmute(DRAW_BOX.load(Ordering::Acquire));
    let result = original(out, pane, a, b, window, cx);
    let Some(discord) = DISCORD.get().filter(|d| !pane.is_null() && pane.add(d.pane_kind).read() == MAIN_PANE) else { return result };
    let by = overlap(discord);
    if by > 0.0 {
        // Discord's place for it may be less aligned than ours.
        let mut drawn = out.read_unaligned();
        let [mut new, mut moved, mut full] = [const { Div([0; 0x88 / 8]) }; 3];
        (discord.div)(&mut new, Location::caller());
        (discord.div_left)(&mut moved, &mut new, by);
        (discord.div_child)(&mut full, &mut moved, &mut drawn);
        (discord.div_into)(out, &mut full);
    }
    result
}

/// Whether the pointer is on the floating panel, as of the last look.
pub(super) fn open() -> bool {
    OPEN.load(Ordering::Relaxed)
}

/// Opens and closes what stands above the name; whether that changed. It closes
/// at the second look beside the panel: how high the open one is, is known only
/// after it was drawn, and the pointer may already be on its way up.
pub(super) fn look(at: Option<Pointer>) -> bool {
    let [width, height] = [0, 1].map(|n| number(&SIZE[n]));
    let on = |at: Pointer| (0.0..width).contains(&at.x) && (0.0..=height).contains(&at.up);
    let floats = floats() && THERE.load(Ordering::Relaxed);
    let on = at.is_some_and(on);
    let was_on = WAS_ON.swap(on, Ordering::Relaxed);
    let open = floats && (on || was_on && OPEN.load(Ordering::Relaxed));
    OPEN.swap(open, Ordering::Relaxed) != open
}

/// Whether the window must be drawn again without anyone's doing.
pub(super) fn again() -> bool {
    AGAIN.swap(false, Ordering::Relaxed)
}

fn view() -> Option<(*mut c_void, [u32; 2])> {
    let view = *VIEW.lock().unwrap_or_else(PoisonError::into_inner);
    view.map(|(app, id)| (app as *mut c_void, id))
}

/// Whether a timer must not call `redraw` now.
///
/// # Safety
///
/// Only on Discord's UI thread.
pub(super) unsafe fn busy() -> bool {
    view().is_some_and(|(app, _)| later::busy(app))
}

/// Draws the panel again.
///
/// # Safety
///
/// Only on Discord's UI thread, where Discord itself could be called.
pub(super) unsafe fn redraw() {
    if let (Some((app, id)), Some(discord)) = (view(), DISCORD.get()) {
        (discord.notify)(app, id[0], id[1]);
    }
}

/// Logs the state, if it is another one than the last time.
fn note() {
    let list = |list: &List| match (list.hidden(), list.visible()) {
        (false, _) => "shown",
        (true, false) => "hidden",
        (true, true) => "open at the edge",
    };
    let [servers, channels] = [0, 1].map(|n| number(&WIDTHS[n]));
    let state = format!(
        "servers {} ({servers} wide), channels {} ({channels} wide), panel {} wide, call part {}",
        list(&SERVERS),
        list(&CHANNELS),
        number(&SIZE[0]),
        if LOOK.get() == Look::Closed { "closed" } else { "open" },
    );
    let mut last = LOGGED.lock().unwrap_or_else(PoisonError::into_inner);
    if *last != state {
        log::append(&format!("CollapsibleUI: {state}, {} high before", number(&SIZE[1])));
        *last = state;
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::tests::{set_up as set_up_lists, APP, WORKSPACE};
    use super::super::{servers_width, toggle, width};
    use super::*;
    use std::cell::RefCell;
    use std::mem::{offset_of, size_of};
    use std::sync::MutexGuard;

    const OUT: *mut c_void = 0x10 as _;
    const WINDOW: *mut c_void = 0x18 as _;
    const THEME: *mut c_void = 0x20 as _;
    const PIXELS: u32 = 0;
    const AUTO: u32 = 2;
    const ZOOM: f32 = 1.5;
    const ID: usize = 0x0000_0007_0000_0003;
    const KIND_AT: usize = 5;
    const PARTS: [&str; 4] = ["activity-card", "panels-fill", "clips-nothing-probe", "voice-panel"];

    /// What came out of one drawing of the panel's contents.
    #[derive(Clone, PartialEq, Debug, Default)]
    struct Drawn {
        /// As they ask: both as kept, both, the servers.
        widths: [f32; 3],
        parts: Vec<&'static str>,
    }

    thread_local! {
        static LAID_OUT: Cell<El> = const { Cell::new(std::ptr::null_mut()) };
        static CONTENT: RefCell<Drawn> = const { RefCell::new(Drawn { widths: [0.0; 3], parts: Vec::new() }) };
        static FRESH: Cell<u8> = const { Cell::new(9) };
        static PANICS: Cell<bool> = const { Cell::new(false) };
        /// The element of every part that Discord made and has not dropped.
        static ALIVE: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
        static NOTIFIED: Cell<Option<(usize, u32, u32)>> = const { Cell::new(None) };
        static BY: Cell<Option<f32>> = const { Cell::new(None) };
    }

    /// Discord keeps the view and asks it for its contents later.
    unsafe extern "C-unwind" fn discord_view(out: *mut c_void, view: *const View, style: *mut Style, fresh: u8) -> *mut c_void {
        assert_eq!((out, (*view).entity), (OUT, [ID, 1, 2, 3]));
        assert!((*style).before.iter().chain(&(*style).after).all(|b| *b == 0xEE), "the rest of the style");
        FRESH.set(fresh);
        let draw = std::mem::transmute::<usize, Contents>((*view).draw);
        assert_eq!(draw(0x99 as _, view, WINDOW, 0x20 as _), 0x99 as _);
        out
    }
    unsafe extern "C-unwind" fn contents(out: *mut c_void, view: *const View, window: *mut c_void, app: *mut c_void) -> *mut c_void {
        assert_eq!((out, (*view).entity[0], window, app as *const u8), (0x99 as _, ID, WINDOW, APP));
        let widths = [kept(WORKSPACE, APP), width(WORKSPACE, APP), servers_width()];
        let mut parts = Vec::new();
        for (n, name) in PARTS.into_iter().enumerate() {
            let mut part = Part([0; 45]);
            assert_eq!(make_part(&mut part, name.as_ptr(), name.len(), (n + 1) as _), &raw mut part);
            if part.0[0] != NO_PART {
                assert_eq!(part.0, [n + 1; 45]);
                parts.push(name);
            }
        }
        CONTENT.set(Drawn { widths, parts });
        if PANICS.get() {
            panic!("on purpose");
        }
        out
    }
    /// What Discord kept when it began to draw the window.
    unsafe extern "C-unwind" fn discord_kept(workspace: *const u8, app: *const u8) -> f32 {
        assert_eq!((workspace, app), (WORKSPACE, APP));
        seen()
    }
    unsafe extern "C-unwind" fn discord_part(out: *mut Part, _: *const u8, _: usize, element: *mut c_void) -> *mut Part {
        ALIVE.with_borrow_mut(|all| all.push(element as usize));
        out.write(Part([element as usize; 45]));
        out
    }
    unsafe extern "C-unwind" fn drop_part(part: *mut Part) {
        ALIVE.with_borrow_mut(|all| all.remove(all.iter().position(|e| *e == (*part).0[1]).expect("only once")));
    }
    unsafe extern "C-unwind" fn discord_layout(all: El, parts: *mut Parts, theme: *mut c_void) -> El {
        assert_eq!((all, theme), (0x30 as El, THEME));
        // Taken over: reading it later would be wrong.
        (*parts).panel.kind = 0x77;
        LAID_OUT.get()
    }
    unsafe extern "C-unwind" fn discord_px(px: u8) -> f32 {
        assert_eq!(px, 1);
        ZOOM
    }
    unsafe extern "C-unwind" fn discord_notify(app: *mut c_void, a: u32, b: u32) {
        NOTIFIED.set(Some((app as usize, a, b)));
    }

    // A `Div` is moved: the old place is never used again.
    unsafe fn moved(out: *mut Div, from: *mut Div, step: usize) -> *mut Div {
        assert_eq!((*from).0[0], step - 1);
        (*from).0[0] = 77;
        (*out).0[0] = step;
        out
    }
    unsafe extern "C-unwind" fn div(out: *mut Div, _: *const Location<'static>) -> *mut Div {
        (*out).0[0] = 1;
        out
    }
    unsafe extern "C-unwind" fn div_left(out: *mut Div, from: *mut Div, by: f32) -> *mut Div {
        BY.set(Some(by));
        moved(out, from, 2)
    }
    unsafe extern "C-unwind" fn div_child(out: *mut Div, from: *mut Div, child: *mut AnyEl) -> *mut Div {
        assert_eq!(*child, BOX);
        moved(out, from, 3)
    }
    unsafe extern "C-unwind" fn div_into(out: *mut AnyEl, from: *mut Div) -> *mut AnyEl {
        assert_eq!((*from).0[0], 3);
        out.write(AROUND);
        out
    }
    const BOX: AnyEl = AnyEl([1, 2, 3, 4]);
    const AROUND: AnyEl = AnyEl([5; 4]);
    unsafe extern "C-unwind" fn discord_box(out: *mut AnyEl, _: *const u8, a: usize, b: usize, window: *mut c_void, cx: *mut c_void) -> *mut AnyEl {
        assert_eq!((a, b, window, cx as usize), (6, 7, WINDOW, 8));
        out.write(BOX);
        out
    }

    fn set_up() -> MutexGuard<'static, ()> {
        let one = set_up_lists();
        DISCORD.get_or_init(|| Discord { drop_part, div, div_left, div_child, div_into, px: discord_px, notify: discord_notify, pane_kind: KIND_AT });
        DRAW_VIEW.store(discord_view as DrawView as usize, Ordering::Release);
        LAYOUT.store(discord_layout as Layout as usize, Ordering::Release);
        KEPT.store(discord_kept as Kept as usize, Ordering::Release);
        MAKE_PART.store(discord_part as MakePart as usize, Ordering::Release);
        DRAW_BOX.store(discord_box as DrawBox as usize, Ordering::Release);
        for flag in [&THERE, &OPEN, &WAS_ON, &UNKNOWN, &AGAIN] {
            flag.store(false, Ordering::Relaxed);
        }
        SIZE.iter().for_each(|at| at.store(0, Ordering::Relaxed));
        *VIEW.lock().unwrap_or_else(PoisonError::into_inner) = None;
        LOOK.set(Look::Own);
        WIDE.set(false);
        PANICS.set(false);
        // Discord asks for this first in every drawing of the window.
        unsafe { width(WORKSPACE, APP) };
        one
    }

    /// As if it had been drawn with this size.
    pub(in super::super) fn float(width: f32, height: f32) {
        THERE.store(true, Ordering::Relaxed);
        UNKNOWN.store(false, Ordering::Relaxed);
        OPEN.store(false, Ordering::Relaxed);
        WAS_ON.store(false, Ordering::Relaxed);
        SIZE.iter().zip([width, height]).for_each(|(at, size)| at.store(size.to_bits(), Ordering::Relaxed));
    }

    fn px(value: f32) -> Length {
        Length { kind: PIXELS, value }
    }

    fn draw(name: &[u8], width: Length, height: Length) -> [Length; 2] {
        let view = View { entity: [ID, 1, 2, 3], draw: contents as Contents as usize, name: name.as_ptr(), name_len: name.len() };
        let mut style = Style { before: [0xEE; 0x1E8], width, height, after: [0xEE; 0x88] };
        ALIVE.take();
        unsafe { assert_eq!(draw_view(OUT, &view, &mut style, 0), OUT) };
        assert_eq!(ALIVE.take().len(), CONTENT.with_borrow(|c| c.parts.len()), "nothing is lost or dropped twice");
        [style.width, style.height]
    }

    /// The panel as Discord wants it, and what came out: the outside and the contents.
    fn panel(height: f32) -> (Length, Drawn) {
        let [width, same] = draw(PANEL, px(seen() * ZOOM), px(height));
        assert_eq!(same, px(height), "its height is Discord's");
        (width, CONTENT.take())
    }

    fn child(kind: u32, element: El) -> Child {
        Child { kind, element, other: [5; 2] }
    }

    /// An element. Both ways of keeping children are used, as by Discord.
    fn node(children: &[Child]) -> El {
        let mut node = Node { strong: 1, weak: 1, before: [3; 0xB0 / 8], children: [0; 4], room: children.len() };
        if let [one] = children {
            node.children = unsafe { std::mem::transmute::<Child, [usize; 4]>(*one) };
        } else if !children.is_empty() {
            node.children[..2].copy_from_slice(&[children.to_vec().leak().as_mut_ptr() as usize, children.len()]);
            node.room = children.len() + 1;
        }
        Box::into_raw(Box::new(node)).cast()
    }

    const LIST: Child = Child { kind: BOXED, element: 1 as El, other: [5; 2] };
    const HOST: Child = Child { kind: ELEMENT, element: 0x40 as El, other: [6; 2] };
    const PAGE: Child = Child { kind: BOXED, element: 0x50 as El, other: [7; 2] };

    fn window(row: El) -> El {
        let column = node(&[LIST, child(ELEMENT, row)]);
        node(&[LIST, child(ELEMENT, column), child(BOXED, 2 as El)])
    }

    fn lay_out(all: El, panel: u32) {
        LAID_OUT.set(all);
        let mut parts = Parts { before: [0; 0xB8], panel: child(panel, HOST.element), after: [0; 0x10] };
        unsafe { assert_eq!(layout(0x30 as El, &mut parts, THEME), all) };
    }

    /// One picture: the panel's width and contents, and what is painted when.
    fn picture(height: f32) -> (Length, Drawn, Vec<Child>) {
        let (width, drawn) = panel(height);
        let row = node(&[LIST, HOST, PAGE]);
        lay_out(window(row), BOXED);
        (width, drawn, unsafe { children(row).unwrap().to_vec() })
    }

    fn message_box(kind: u8) -> Option<f32> {
        let mut pane = [9; 8];
        pane[KIND_AT] = kind;
        let mut out = AnyEl([0; 4]);
        unsafe { assert_eq!(draw_box(&mut out, pane.as_ptr(), 6, 7, WINDOW, 8 as _), &raw mut out) };
        let by = BY.take();
        assert_eq!(out, if by.is_some() { AROUND } else { BOX });
        by
    }

    fn at(x: f32, up: f32) -> Option<Pointer> {
        Some(Pointer { x, up })
    }

    #[test]
    fn everything_is_where_the_scanner_looks() {
        assert_eq!((offset_of!(View, draw), offset_of!(View, name), offset_of!(View, name_len)), (0x20, 0x28, 0x30));
        assert_eq!((offset_of!(Style, width), offset_of!(Style, height), size_of::<Style>()), (0x1E8, 0x1F0, 0x280));
        assert_eq!((offset_of!(Parts, panel), size_of::<Parts>(), size_of::<Child>()), (0xB8, 0xE8, 0x20));
        let data = offset_of!(Node, before);
        assert_eq!((data, offset_of!(Node, children) - data, offset_of!(Node, room) - data), (0x10, 0xB0, 0xD0));
        assert_eq!(size_of::<Part>(), 0x168);
    }

    /// Every state of the two lists, with and without a call.
    #[test]
    fn the_panel_is_never_narrower_and_the_page_never_shorter() {
        let real = [375.0, 375.0, 72.0];
        for (servers, channels) in [(true, true), (false, true), (true, false), (false, false)] {
            let _one = set_up();
            for (hide, list) in [(servers, &SERVERS), (channels, &CHANNELS)] {
                if hide {
                    toggle(list);
                }
            }
            let hides = servers || channels;
            for height in [90.0, 300.0] {
                let (width, drawn, row) = picture(height);
                let what = format!("servers {servers}, channels {channels}, {height}");
                assert_eq!((width, drawn.widths), (px(375.0 * ZOOM), real), "{what}");
                assert_eq!(drawn.parts, if hides { PARTS[1..3].to_vec() } else { PARTS.to_vec() }, "{what}");
                assert_eq!(row, if hides { [LIST, PAGE, HOST] } else { [LIST, HOST, PAGE] }, "{what}: only the order");
            }
            assert!(!unknown());
            let covered = [servers, channels].iter().zip([72.0, 303.0]).filter(|(h, _)| **h).map(|(_, w)| w).sum::<f32>();
            assert_eq!(message_box(0), hides.then_some(covered * ZOOM));
            assert_eq!([1, 2, 3, 4, 9].map(message_box), [None; 5], "a thread or the chat of a call");
            // Outside of the panel, what is hidden has no width.
            let shown = [(!servers, 72.0), (!channels, 303.0)].iter().filter(|(s, _)| *s).map(|(_, w)| w).sum::<f32>();
            unsafe { assert_eq!([kept(WORKSPACE, APP), width(WORKSPACE, APP)], [shown; 2]) };
        }
    }

    #[test]
    fn the_call_shows_while_the_pointer_is_on_the_panel() {
        let _one = set_up();
        toggle(&CHANNELS);
        picture(60.0);
        assert_eq!(FRESH.get(), 1, "Discord doesn't know that it changed");
        picture(60.0);
        assert_eq!(FRESH.get(), 0);
        let right = 375.0 * ZOOM;
        for away in [None, at(right, 5.0), at(5.0, 61.0), at(-1.0, 5.0), at(5.0, -1.0)] {
            assert!(!look(away), "{away:?}");
        }
        assert!(look(at(right - 1.0, 60.0)));
        assert_eq!((picture(60.0).1.parts, FRESH.get()), (PARTS.to_vec(), 1));
        // It has grown under the pointer, which now goes to a button of the call.
        picture(300.0);
        assert!(!look(at(20.0, 290.0)) && open());
        assert!(!look(at(20.0, 301.0)) && open(), "it may just be a moment");
        assert!(look(at(20.0, 301.0)) && !open());
        assert_eq!((picture(300.0).1.parts, FRESH.get()), (PARTS[1..3].to_vec(), 1));
    }

    #[test]
    fn it_stays_open_on_the_way_up_into_the_call() {
        let _one = set_up();
        toggle(&CHANNELS);
        picture(60.0);
        look(at(5.0, 30.0));
        // It is open, but Discord has not measured it yet.
        assert!(!look(at(5.0, 120.0)) && open());
        picture(300.0);
        assert!(!look(at(5.0, 120.0)) && open());
        assert!(!look(at(5.0, 310.0)) && open(), "the look before was on it, so this is the first one beside it");
        assert!(look(None) && !open());
    }

    #[test]
    fn an_open_list_has_the_panel_as_discord_draws_it() {
        let _one = set_up();
        toggle(&CHANNELS);
        picture(60.0);
        look(at(5.0, 5.0));
        CHANNELS.peeks.store(true, Ordering::Relaxed);
        let (width, drawn, row) = picture(60.0);
        assert_eq!((width, drawn.parts, row), (px(375.0 * ZOOM), PARTS.to_vec(), vec![LIST, HOST, PAGE]));
        assert_eq!(message_box(0), None);
        assert!(look(at(5.0, 5.0)) && !open(), "there is nothing to open");
    }

    #[test]
    fn without_a_panel_nothing_makes_room() {
        let _one = set_up();
        toggle(&CHANNELS);
        picture(60.0);
        let row = node(&[LIST, HOST, PAGE]);
        lay_out(window(row), LEFT_OUT);
        assert_eq!(unsafe { children(row).unwrap() }, [LIST, HOST, PAGE]);
        assert_eq!((message_box(0), unknown()), (None, false));
        assert!(!look(at(5.0, 5.0)));
    }

    #[test]
    fn only_the_panel_changes() {
        let _one = set_up();
        toggle(&CHANNELS);
        for name in [&b""[..], b"discord_desktop_workspace::frame_regions::user_panel::PanelVieW", b"x"] {
            assert_eq!(draw(name, px(108.0), px(90.0)), [px(108.0), px(90.0)]);
            assert_eq!(CONTENT.take(), Drawn { widths: [72.0, 72.0, 72.0], parts: PARTS.to_vec() });
        }
    }

    #[test]
    fn in_another_layout_nothing_is_hidden() {
        let shared = || {
            let row = node(&[LIST, HOST, PAGE]);
            unsafe { (*row.cast::<Node>()).strong = 2 };
            row
        };
        let cases: [(&str, El); 8] = [
            ("nothing", std::ptr::null_mut()),
            ("no column", node(&[LIST])),
            ("another kind of column", node(&[LIST, LIST])),
            ("an empty column", node(&[LIST, child(ELEMENT, node(&[]))])),
            ("a row of one", window(node(&[PAGE]))),
            ("no panel before the page", window(node(&[LIST, PAGE]))),
            ("another kind of page", window(node(&[HOST, HOST]))),
            ("a row someone else has", window(shared())),
        ];
        for (what, all) in cases {
            let _one = set_up();
            toggle(&SERVERS);
            toggle(&CHANNELS);
            panel(60.0);
            lay_out(all, BOXED);
            assert!(unknown() && again() && !again(), "{what}");
            let (width, drawn, row) = picture(60.0);
            assert_eq!((width, drawn.parts, row), (px(375.0 * ZOOM), PARTS.to_vec(), vec![LIST, HOST, PAGE]), "{what}");
            assert_eq!(unsafe { super::super::width(WORKSPACE, APP) }, 375.0, "{what}: the lists are back");
            assert_eq!(message_box(0), None, "{what}");
        }
    }

    #[test]
    fn a_panel_of_another_kind_is_another_layout() {
        for width in [Length { kind: AUTO, value: 1.0 }, px(f32::NAN)] {
            let _one = set_up();
            toggle(&CHANNELS);
            draw(PANEL, width, px(60.0));
            assert_eq!(FRESH.get(), 0);
            lay_out(window(node(&[LIST, HOST, PAGE])), BOXED);
            assert!(unknown());
        }
        let _one = set_up();
        toggle(&CHANNELS);
        lay_out(window(node(&[LIST, HOST, PAGE])), BOXED);
        assert!(unknown(), "the panel was never seen");
    }

    #[test]
    fn a_panic_of_discord_ends_the_drawing() {
        let _one = set_up();
        toggle(&CHANNELS);
        PANICS.set(true);
        assert!(std::panic::catch_unwind(|| panel(60.0)).is_err());
        assert!(!drawing());
        assert_eq!(unsafe { width(WORKSPACE, APP) }, 72.0);
    }

    #[test]
    fn it_is_drawn_again_by_its_id() {
        let _one = set_up();
        unsafe { redraw() };
        assert_eq!(NOTIFIED.take(), None, "not seen yet");
        toggle(&CHANNELS);
        picture(60.0);
        unsafe { redraw() };
        assert_eq!(NOTIFIED.take(), Some((APP as usize, 3, 7)));
    }

    #[test]
    fn the_log_says_what_was_found_once_for_each_state() {
        let _one = set_up();
        toggle(&SERVERS);
        toggle(&CHANNELS);
        LOGGED.lock().unwrap().clear();
        picture(60.0);
        let said = LOGGED.lock().unwrap().clone();
        assert_eq!(said, "servers hidden (72 wide), channels hidden (303 wide), panel 562.5 wide, call part closed");
        look(at(5.0, 5.0));
        picture(60.0);
        assert!(LOGGED.lock().unwrap().ends_with("call part open"));
    }
}
