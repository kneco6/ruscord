//! A round lens on an opened picture, while the left button is held on it.
//!
//! Discord's own function for painting a picture gets the part to show and the
//! bounds of the whole picture separately. So right after Discord has painted
//! the picture, the same function paints it once more: enlarged, cut to the
//! lens, with corners that make it round. A move only stores where the pointer
//! is and asks for a new drawing of the part that Discord itself draws anew
//! while a picture is dragged.
//!
//! A click beside the picture closes the viewer. Discord gives a picture whose
//! size it was not told a room that is larger, and takes a click anywhere in
//! that for one on the picture. So a press there is kept from Discord's
//! picture, and what is around gets it, as further outside.
//!
//! All of this runs on Discord's UI thread. Nothing here is borrowed while
//! Discord's code runs.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, KillTimer, SetTimer, ShowCursor, SM_SWAPBUTTON};

use super::{INVERT, SAVE, SIZE, SPEED, SQUARE, ZOOM};
use crate::host::Host;
use crate::plugins::options::{Kind, Opt};
use crate::shared::later::{self, Notify};

/// Left, top, width, height.
type Bounds = [f32; 4];

/// The start of a view's context.
#[repr(C)]
struct Context {
    app: *mut c_void,
    view: [u32; 2],
}

/// Out, the view, window, context.
type DrawStage = unsafe extern "C-unwind" fn(*mut c_void, *mut c_void, *mut c_void, *const Context) -> *mut c_void;
/// Out, the viewer, where the picture goes, opacity, a flag, the video (0: it
/// is a picture), window, context.
type DrawPicture = unsafe extern "C-unwind" fn(*mut c_void, *mut u8, *const Bounds, f32, u8, *mut u32, *mut c_void, *const Context) -> *mut c_void;
/// What it keeps, the event, the phase, the hitbox, window, app.
type Listener = unsafe extern "C-unwind" fn(*const c_void, *const u8, u8, *const c_void, *mut c_void, *mut c_void);
type Hovered = unsafe extern "C-unwind" fn(*const c_void, *mut c_void) -> bool;
/// Window, the part to show, the picture's bounds, corners, the picture, which
/// frame, whether without colours. Takes over one count of the picture's `Arc`,
/// which starts with the counter. Gives 0 or an error, which the caller frees.
type PaintPicture = unsafe extern "C-unwind" fn(*mut u8, *const Bounds, *const Bounds, *const [f32; 4], *const AtomicUsize, usize, u8) -> usize;
type PaintBox = unsafe extern "C-unwind" fn(*mut u8, *const PaintedBox);

/// A box to paint. All zeros is one without a background.
#[repr(C)]
struct PaintedBox {
    background: [u32; 19],
    bounds: Bounds,
    corners: [f32; 4],
    border: [f32; 4],
    /// Hue, saturation, lightness, alpha.
    color: [f32; 4],
    style: u32,
}

const BUBBLE: u8 = 0;
const LEFT: u8 = 2;
/// In a button's event, which starts with the position; and its size.
const EVENT_BUTTON: usize = 0x10;
const EVENT_WORDS: usize = 3;
/// In a wheel's event: whether it counts lines, how far, and Shift.
const WHEEL_BY: usize = 0x04;
const WHEEL_SHIFT: usize = 0x16;
/// Discord makes this of a line. Browsers, which the lens' steps are made for,
/// count 100 for one step of the wheel, which is three lines.
const LINE: f32 = 20.0;
const STEP: f64 = 100.0 / (3.0 * LINE as f64);

const RING: f32 = 2.0;
/// CSS "grey", without its alpha.
const GREY: [f32; 3] = [0.0, 0.0, 0.502];
/// The original's ring has a soft glow. This is how strong it is in each pixel
/// outside of the ring, measured in a picture of it.
const GLOW: [f32; 6] = [0.385, 0.208, 0.094, 0.042, 0.02, 0.01];
/// So that no gap shows between the picture and the ring around it.
const UNDER_RING: f32 = 1.0;
/// Up to here Discord counts a picture as not zoomed.
const NOT_ZOOMED: f32 = 1.001;
/// Which zoom Discord loads a sharper picture for: that of its own click, or
/// as large as it gets.
const SHARP: f32 = 2.5;
const SHARPEST: f32 = 10.0;

/// A shorter press without a move is a click for Discord.
const CLICK: Duration = Duration::from_millis(300);
const CLICK_MOVES: f32 = 4.0;
/// How often to look whether the button is still down: nobody tells if it goes
/// up outside of the picture.
const LOOK: u32 = 50;
/// Far from any place where a press can begin.
const FAR: f32 = 1e6;

static STAGE: AtomicUsize = AtomicUsize::new(0);
static PICTURE: AtomicUsize = AtomicUsize::new(0);
static DOWN: AtomicUsize = AtomicUsize::new(0);
static UP_CLICK: AtomicUsize = AtomicUsize::new(0);
static UP_PAN: AtomicUsize = AtomicUsize::new(0);
static MOVE: AtomicUsize = AtomicUsize::new(0);
static WHEEL: AtomicUsize = AtomicUsize::new(0);
static PAINT: AtomicUsize = AtomicUsize::new(0);

struct Discord {
    notify: Notify,
    hovered: Hovered,
    paint_box: PaintBox,
    /// In the viewer: its zoom.
    zoom: usize,
    /// In the window: how many areas cut what is painted.
    masks: usize,
    /// In the app: whether what is around gets the event too. Unknown: nothing
    /// is different beside the picture.
    propagates: Option<usize>,
    system: System,
}

/// What Windows and the settings do; tests have their own.
struct System {
    cursor: fn(bool),
    left_down: fn() -> bool,
    save: fn(&'static Opt, f64),
}

/// Set once every hook is in. Before that each only calls the original.
static DISCORD: OnceLock<Discord> = OnceLock::new();

/// The opened picture, as Discord drew it last.
#[derive(Clone, Copy)]
struct Shown {
    window: *mut c_void,
    app: *mut c_void,
    /// What to draw anew.
    view: [u32; 2],
    /// Not in the window's units, but in proportion to them.
    bounds: Bounds,
}

/// The left button went down on the picture, and has not again since.
#[derive(Clone, Copy)]
struct Press {
    shown: Shown,
    start: [f32; 2],
    at: [f32; 2],
    since: Instant,
    held: bool,
    /// Whether the lens was really used, so this is no click for Discord.
    used: bool,
    zoom: f64,
    size: f64,
    /// Where the picture was painted last.
    painted: Option<Bounds>,
}

/// The left button went down in the picture's room, but beside the picture.
#[derive(Clone, Copy)]
struct Beside {
    start: [f32; 2],
    dragged: bool,
}

thread_local! {
    /// Where Discord painted the opened picture last, the picture itself.
    static PAINTED: Cell<Option<Bounds>> = const { Cell::new(None) };
    static BESIDE: Cell<Option<Beside>> = const { Cell::new(None) };
    /// Whether the button is held on a picture, for a quick look.
    static HELD: Cell<bool> = const { Cell::new(false) };
    static SHOWN: Cell<Option<Shown>> = const { Cell::new(None) };
    static PRESS: RefCell<Option<Press>> = const { RefCell::new(None) };
    /// The part of the viewer that Discord draws now.
    static DRAWN: Cell<Option<[u32; 2]>> = const { Cell::new(None) };
    static HIDDEN: Cell<bool> = const { Cell::new(false) };
    static TIMER: Cell<usize> = const { Cell::new(0) };
}

pub fn start(host: &Host) -> Result<(), String> {
    later::init(host);
    // SAFETY: the types are those of the roles, from Discord's own code, and
    // plugins start before it runs. The hooks stay in.
    unsafe {
        let new = Discord {
            notify: host.call("app.notify")?,
            hovered: host.call("lens.hovered")?,
            paint_box: host.call("lens.paint_box")?,
            zoom: host.constant("lens.zoom")? as usize,
            masks: host.constant("lens.masks")? as usize,
            propagates: host.constant("lens.propagates").ok().map(|at| at as usize),
            system: System { cursor: show_cursor, left_down, save: |opt, value| super::save(opt, value.into()) },
        };
        for (role, detour, slot) in [
            ("lens.stage", draw_stage as DrawStage as usize, &STAGE),
            ("lens.picture", draw_picture as DrawPicture as usize, &PICTURE),
            ("lens.down", down as Listener as usize, &DOWN),
            ("lens.up_click", up_click as Listener as usize, &UP_CLICK),
            ("lens.up_pan", up_pan as Listener as usize, &UP_PAN),
            ("lens.move", moved as Listener as usize, &MOVE),
            ("lens.wheel", wheel as Listener as usize, &WHEEL),
            ("lens.paint_picture", paint_picture as PaintPicture as usize, &PAINT),
        ] {
            host.hook(role, detour, slot)?;
        }
        let _ = DISCORD.set(new);
    }
    Ok(())
}

pub fn works() -> bool {
    DISCORD.get().is_some()
}

/// Runs our own code. After a panic there is no lens until the next press.
fn ours<R>(run: impl FnOnce(&'static Discord) -> R) -> Option<R> {
    let d = DISCORD.get()?;
    catch_unwind(AssertUnwindSafe(|| run(d))).inspect_err(|_| HELD.set(false)).ok()
}

/// Runs something when it goes, also if Discord's code panics.
struct Finally<F: FnMut()>(F);

impl<F: FnMut()> Drop for Finally<F> {
    fn drop(&mut self) {
        (self.0)()
    }
}

/// Our count of a picture, given back also if Discord's code panics.
struct Spare(*const AtomicUsize);

impl Drop for Spare {
    fn drop(&mut self) {
        // Only Discord can free a picture, so the last count stays.
        // SAFETY: the count is ours, so the picture is still there.
        let _ = unsafe { &*self.0 }.try_update(Ordering::Release, Ordering::Relaxed, |n| (n > 1).then(|| n - 1));
    }
}

unsafe extern "C-unwind" fn draw_stage(out: *mut c_void, view: *mut c_void, window: *mut c_void, cx: *const Context) -> *mut c_void {
    let original: DrawStage = std::mem::transmute(STAGE.load(Ordering::Acquire));
    let before = DRAWN.replace(Some((*cx).view));
    let _after = Finally(|| DRAWN.set(before));
    original(out, view, window, cx)
}

unsafe extern "C-unwind" fn draw_picture(out: *mut c_void, viewer: *mut u8, bounds: *const Bounds, opacity: f32, flag: u8, video: *mut u32, window: *mut c_void, cx: *const Context) -> *mut c_void {
    let original: DrawPicture = std::mem::transmute(PICTURE.load(Ordering::Acquire));
    let sharp = ours(|d| {
        let context = &*cx;
        let view = DRAWN.get().unwrap_or(context.view);
        // Videos are painted in another way.
        PAINTED.set(None);
        SHOWN.set((*video == 0).then_some(Shown { window, app: context.app, view, bounds: *bounds }));
        let zoom = held(window).filter(|_| *video == 0)?.zoom;
        let at = viewer.add(d.zoom).cast::<f32>();
        (*at <= NOT_ZOOMED).then_some((at, if zoom <= SHARP as f64 { SHARP } else { SHARPEST }))
    });
    // Discord loads a sharper picture when it is zoomed, and shows the one it
    // has until then. It believes that only while it draws the picture: where
    // that goes was decided before.
    let _after = sharp.flatten().map(|(at, zoom)| {
        let before = at.replace(zoom);
        Finally(move || unsafe { at.write(before) })
    });
    original(out, viewer, bounds, opacity, flag, video, window, cx)
}

fn held(window: *mut c_void) -> Option<Press> {
    HELD.get().then(|| PRESS.with_borrow(|p| p.filter(|p| p.held && p.shown.window == window)))?
}

unsafe extern "C-unwind" fn paint_picture(window: *mut u8, part: *const Bounds, picture: *const Bounds, corners: *const [f32; 4], image: *const AtomicUsize, frame: usize, grey: u8) -> usize {
    let original: PaintPicture = std::mem::transmute(PAINT.load(Ordering::Acquire));
    ours(|_| {
        // Discord's own cutting: the part is the room.
        let is_it = |s: &Shown| s.window == window.cast() && (is_same(&s.bounds, &*part) || is_same(&s.bounds, &*picture));
        if SHOWN.get().is_some_and(|s| is_it(&s)) {
            PAINTED.set(Some(*picture));
        }
    });
    let lens = HELD.get().then(|| ours(|d| Some((d, lens_on(window.cast(), &*picture)?)))).flatten().flatten();
    let Some((d, lens)) = lens else {
        return original(window, part, picture, corners, image, frame, grey);
    };
    // One count for each of the two calls. Without the second it goes back.
    (*image).fetch_add(1, Ordering::Relaxed);
    let spare = Spare(image);
    let error = original(window, part, picture, corners, image, frame, grey);
    if error != 0 {
        return error;
    }
    std::mem::forget(spare);
    // Nothing around the picture cuts the lens.
    let masks = window.add(d.masks).cast::<usize>();
    let before = masks.replace(0);
    let _after = Finally(|| unsafe { masks.write(before) });
    let (inside, corners) = lens.around(UNDER_RING);
    let error = original(window, &inside, &lens.picture, &corners, image, frame, grey);
    if error == 0 {
        for (n, alpha) in GLOW.iter().enumerate().rev() {
            (d.paint_box)(window, &lens.ring(RING + n as f32, 1.0, *alpha));
        }
        (d.paint_box)(window, &lens.ring(0.0, RING, 1.0));
        ours(|d| hide_cursor(d, true));
    }
    error
}

#[derive(Debug, PartialEq)]
struct Lens {
    bounds: Bounds,
    /// The enlarged picture.
    picture: Bounds,
    corners: [f32; 4],
}

/// The lens, if Discord paints the opened picture now, and the pointer is on it.
fn lens_on(window: *mut c_void, picture: &Bounds) -> Option<Lens> {
    let press = held(window).filter(|p| is_same(&p.shown_now().bounds, picture))?;
    PRESS.with_borrow_mut(|p| p.as_mut().map(|p| p.painted = Some(*picture)));
    contains(picture, press.at).then(|| lens(press.at, picture, press.zoom as f32, press.size as f32, SQUARE.on()))
}

impl Press {
    /// It moves while it is dragged.
    fn shown_now(&self) -> Shown {
        SHOWN.get().filter(|s| s.window == self.shown.window).unwrap_or(self.shown)
    }
}

/// Whether `painted` is what was to be drawn at `drawn`, which has another
/// scale. A picture of another shape fills it one way and is in the middle the
/// other way. A bar above the view may move it down.
fn is_same(drawn: &Bounds, painted: &Bounds) -> bool {
    const BAR: f32 = 100.0;
    let scale = (painted[2] / drawn[2]).max(painted[3] / drawn[3]);
    let middle = |b: &Bounds, n: usize| b[n] + b[n + 2] / 2.0;
    let off = |n: usize| middle(painted, n) - middle(drawn, n) * scale;
    let near = (painted[2] / 100.0).max(2.0);
    (0.25..=8.0).contains(&scale) && off(0).abs() <= near && (-near..=BAR).contains(&off(1))
}

fn contains(b: &Bounds, at: [f32; 2]) -> bool {
    (0..2).all(|n| at[n] >= b[n] && at[n] <= b[n] + b[n + 2])
}

/// The middle of the lens shows what is under the pointer, except where the
/// picture would end inside of the lens: then it shows up to the edge. The
/// original leaves the rest empty, but Discord stretches the picture over a
/// part that goes beyond it. So the lens is not larger than the picture either.
fn lens(at: [f32; 2], picture: &Bounds, zoom: f32, size: f32, square: bool) -> Lens {
    let long = [picture[2] * zoom, picture[3] * zoom];
    let size = size.min(long[0]).min(long[1]);
    let start = at.map(|at| at - size / 2.0);
    let place = |n: usize| {
        let from = at[n] - (at[n] - picture[n]) * zoom;
        // Not `clamp`: rounding could put its limits the wrong way round.
        from.max(start[n] + size - long[n]).min(start[n])
    };
    Lens {
        bounds: [start[0], start[1], size, size],
        picture: [place(0), place(1), long[0], long[1]],
        corners: [if square { 0.0 } else { size / 2.0 }; 4],
    }
}

impl Lens {
    /// Its shape, this much larger on each side.
    fn around(&self, by: f32) -> (Bounds, [f32; 4]) {
        let [x, y, width, height] = self.bounds;
        ([x - by, y - by, width + 2.0 * by, height + 2.0 * by], self.corners.map(|c| if c > 0.0 { c + by } else { 0.0 }))
    }

    /// A ring around it: where it begins, how wide, how strong.
    fn ring(&self, from: f32, width: f32, alpha: f32) -> PaintedBox {
        let (bounds, corners) = self.around(from + width);
        let [hue, saturation, lightness] = GREY;
        PaintedBox { background: [0; 19], bounds, corners, border: [width; 4], color: [hue, saturation, lightness, alpha], style: 0 }
    }
}

unsafe fn position(event: *const u8) -> [f32; 2] {
    event.cast::<[f32; 2]>().read()
}

unsafe fn is_left(event: *const u8, phase: u8) -> bool {
    phase == BUBBLE && event.add(EVENT_BUTTON).read() == LEFT
}

unsafe extern "C-unwind" fn down(data: *const c_void, event: *const u8, phase: u8, hitbox: *const c_void, window: *mut c_void, app: *mut c_void) {
    let original: Listener = std::mem::transmute(DOWN.load(Ordering::Acquire));
    let begins = is_left(event, phase) && DISCORD.get().is_some_and(|d| (d.hovered)(hitbox, window));
    let at = position(event);
    if begins && ours(|d| begins_beside(d, window, at)) == Some(true) {
        return;
    }
    original(data, event, phase, hitbox, window, app);
    if begins {
        ours(|_| begin(window, at));
        redraw(app);
    }
}

unsafe extern "C-unwind" fn moved(data: *const c_void, event: *const u8, phase: u8, hitbox: *const c_void, window: *mut c_void, app: *mut c_void) {
    let original: Listener = std::mem::transmute(MOVE.load(Ordering::Acquire));
    let at = position(event);
    original(data, event, phase, hitbox, window, app);
    BESIDE.set(BESIDE.get().map(|b| Beside { dragged: b.dragged || far(b.start, at), ..b }));
    if phase == BUBBLE && HELD.get() && ours(|d| go_to(d, window, at)) == Some(true) {
        redraw(app);
    }
}

unsafe extern "C-unwind" fn wheel(data: *const c_void, event: *const u8, phase: u8, hitbox: *const c_void, window: *mut c_void, app: *mut c_void) {
    if phase == BUBBLE && HELD.get() {
        let by = event.add(WHEEL_BY).cast::<[f32; 2]>().read();
        // With Shift, some mice and Windows itself turn it sideways.
        let by = if by[1] != 0.0 { by[1] } else { by[0] };
        let pixels = if event.read() != 0 { by * LINE } else { by };
        let shift = event.add(WHEEL_SHIFT).read() != 0;
        if ours(|_| turn(window, pixels, shift)) == Some(true) {
            return redraw(app);
        }
    }
    let original: Listener = std::mem::transmute(WHEEL.load(Ordering::Acquire));
    original(data, event, phase, hitbox, window, app)
}

/// Discord's click: zooms in.
unsafe extern "C-unwind" fn up_click(data: *const c_void, event: *const u8, phase: u8, hitbox: *const c_void, window: *mut c_void, app: *mut c_void) {
    if is_left(event, phase) {
        if let Some(beside) = BESIDE.take() {
            // Only a click closes the viewer.
            let stop = DISCORD.get().and_then(|d| d.propagates).filter(|_| beside.dragged || far(beside.start, position(event)));
            if let Some(at) = stop {
                app.cast::<u8>().add(at).write(0);
            }
            return;
        }
        if release(app) {
            return;
        }
    }
    let original: Listener = std::mem::transmute(UP_CLICK.load(Ordering::Acquire));
    original(data, event, phase, hitbox, window, app)
}

/// Discord ends dragging here, and takes a press that ends where it began for
/// a click, which zooms out.
unsafe extern "C-unwind" fn up_pan(data: *const c_void, event: *const u8, phase: u8, hitbox: *const c_void, window: *mut c_void, app: *mut c_void) {
    let original: Listener = std::mem::transmute(UP_PAN.load(Ordering::Acquire));
    if !is_left(event, phase) || !release(app) {
        return original(data, event, phase, hitbox, window, app);
    }
    let mut elsewhere = event.cast::<[u64; EVENT_WORDS]>().read();
    elsewhere.as_mut_ptr().cast::<[f32; 2]>().write([FAR; 2]);
    original(data, elsewhere.as_ptr().cast(), phase, hitbox, window, app)
}

/// Discord draws the picture anew, with the lens or without. Only where
/// Discord itself could ask for that.
unsafe fn redraw(app: *mut c_void) {
    let view = PRESS.with_borrow(|p| p.map(|p| p.shown_now().view));
    if let Some((d, view)) = DISCORD.get().zip(view) {
        (d.notify)(app, view[0], view[1]);
    }
}

/// Whether a press in the picture's room is beside the picture. If it is not
/// known where that is, Discord decides.
fn begins_beside(d: &'static Discord, window: *mut c_void, at: [f32; 2]) -> bool {
    let picture = PAINTED.get().filter(|_| d.propagates.is_some() && SHOWN.get().is_some_and(|s| s.window == window));
    let beside = picture.is_some_and(|p| !contains(&p, at));
    BESIDE.set(beside.then_some(Beside { start: at, dragged: false }));
    if beside {
        end(d);
        PRESS.set(None);
    }
    beside
}

fn far(from: [f32; 2], to: [f32; 2]) -> bool {
    (0..2).any(|n| (to[n] - from[n]).abs() >= CLICK_MOVES)
}

fn begin(window: *mut c_void, at: [f32; 2]) {
    let shown = SHOWN.get().filter(|s| s.window == window);
    let new = shown.map(|shown| Press {
        shown,
        start: at,
        at,
        since: Instant::now(),
        held: true,
        used: false,
        zoom: ZOOM.value(),
        size: SIZE.value(),
        painted: None,
    });
    HELD.set(new.is_some());
    PRESS.set(new);
    if new.is_some() && TIMER.get() == 0 {
        // SAFETY: the timer runs on this thread, from a message loop.
        TIMER.set(unsafe { SetTimer(std::ptr::null_mut(), 0, LOOK, Some(look)) });
    }
}

/// Whether the lens moves.
fn go_to(d: &Discord, window: *mut c_void, at: [f32; 2]) -> bool {
    let outside = PRESS.with_borrow_mut(|p| {
        let p = p.as_mut().filter(|p| p.held && p.shown.window == window)?;
        p.at = at;
        p.used |= far(p.start, at);
        Some(p.painted.is_some_and(|b| !contains(&b, at)))
    });
    if outside == Some(true) {
        hide_cursor(d, false);
    }
    outside.is_some()
}

/// Whether the wheel was for the lens. Up is a larger number.
fn turn(window: *mut c_void, pixels: f32, shift: bool) -> bool {
    let up = pixels as f64 * STEP * SPEED.value() * if INVERT.on() { 1.0 } else { -1.0 };
    PRESS.with_borrow_mut(|p| {
        let Some(p) = p.as_mut().filter(|p| p.held && p.shown.window == window) else { return false };
        p.used = true;
        if shift {
            p.size = fit(&SIZE, p.size + up);
        } else {
            p.zoom = fit(&ZOOM, p.zoom + up / 100.0);
        }
        true
    })
}

fn fit(opt: &Opt, value: f64) -> f64 {
    let Kind::Slider { marks: [min, .., max], .. } = opt.kind else { return value };
    if value.is_finite() { value.clamp(*min, *max) } else { opt.value() }
}

/// The button went up. Whether the press was for the lens and not for Discord.
unsafe fn release(app: *mut c_void) -> bool {
    if ours(end) == Some(true) {
        redraw(app);
    }
    PRESS.with_borrow(|p| p.is_some_and(|p| p.used))
}

/// Whether there was a lens until now.
fn end(d: &'static Discord) -> bool {
    HELD.set(false);
    let timer = TIMER.take();
    if timer != 0 {
        // SAFETY: it is ours.
        unsafe { KillTimer(std::ptr::null_mut(), timer) };
    }
    hide_cursor(d, false);
    let ended = PRESS.with_borrow_mut(|p| {
        let p = p.as_mut().filter(|p| p.held)?;
        p.held = false;
        p.used |= p.since.elapsed() >= CLICK;
        Some(*p)
    });
    let Some(press) = ended else { return false };
    if SAVE.on() {
        for (opt, value) in [(&ZOOM, press.zoom), (&SIZE, press.size)] {
            if opt.value() != value {
                (d.system.save)(opt, value);
            }
        }
    }
    true
}

/// While the button is held. It may have gone up where Discord does not tell.
unsafe extern "system" fn look(_: HWND, _: u32, timer: usize, _: u32) {
    if timer != TIMER.get() {
        KillTimer(std::ptr::null_mut(), timer);
        return;
    }
    let app = PRESS.with_borrow(|p| p.filter(|p| p.held).map(|p| p.shown.app));
    let over = DISCORD.get().is_none_or(|d| !(d.system.left_down)());
    // In the middle of an update of the app this looks again a moment later.
    if over && !app.is_some_and(|app| later::busy(app)) && ours(end) == Some(true) {
        if let Some(app) = app {
            redraw(app);
        }
    }
}

fn hide_cursor(d: &Discord, hide: bool) {
    if HIDDEN.replace(hide) != hide {
        (d.system.cursor)(!hide);
    }
}

/// Windows counts these calls, so each one that hides needs one that shows.
fn show_cursor(show: bool) {
    // SAFETY: takes no memory.
    unsafe { ShowCursor(show as i32) };
}

fn left_down() -> bool {
    // SAFETY: neither takes memory. This one asks for the button itself, which
    // the person may have swapped.
    unsafe { GetAsyncKeyState(if GetSystemMetrics(SM_SWAPBUTTON) != 0 { VK_RBUTTON } else { VK_LBUTTON } as i32) < 0 }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use tests::one_test;
