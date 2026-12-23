//! Discord's functions are fakes that write down their calls.

use super::*;
use serde_json::json;
use std::sync::atomic::AtomicU8;
use std::sync::{Mutex, MutexGuard, PoisonError};

const WINDOW_SIZE: usize = 0x40;
const MASKS: usize = 0x10;
const ZOOM_AT: usize = 0x20;
const APP: *mut c_void = &raw const APP_BYTES as _;
/// In the app: whether what is around the picture gets the event too.
const PROPAGATES: usize = 0x18;
static APP_BYTES: [AtomicU8; 0x20] = [const { AtomicU8::new(1) }; 0x20];
const HITBOX: *const c_void = 0x7000 as _;
/// As Discord decides it, then as it paints it: 1.5 times larger.
const DRAWN_AT: Bounds = [100.0, 40.0, 400.0, 200.0];
const PAINTED_AT: Bounds = [150.0, 60.0, 600.0, 300.0];
const CORNERS: [f32; 4] = [8.0; 4];

#[derive(Debug, Clone, PartialEq)]
enum Did {
    Paint { part: Bounds, picture: Bounds, corners: [f32; 4], frame: usize, grey: u8, masks: usize },
    Ring { bounds: Bounds, corners: [f32; 4], width: f32, alpha: f32, masks: usize },
    Notify([u32; 2]),
    Listen(&'static str, [f32; 2], u8),
    /// The zoom that Discord saw while it drew the picture.
    Draw(f32),
    Cursor(bool),
    Save(&'static str, f64),
}

thread_local! {
    static DID: RefCell<Vec<Did>> = const { RefCell::new(Vec::new()) };
    static ON_PICTURE: Cell<bool> = const { Cell::new(true) };
    static BUTTON: Cell<bool> = const { Cell::new(true) };
    static ERROR: Cell<usize> = const { Cell::new(0) };
    static PANICS: Cell<bool> = const { Cell::new(false) };
}

fn did(what: Did) {
    DID.with_borrow_mut(|d| d.push(what));
}

unsafe extern "C-unwind" fn notify(app: *mut c_void, index: u32, version: u32) {
    assert_eq!(app, APP);
    did(Did::Notify([index, version]));
}
unsafe extern "C-unwind" fn hovered(hitbox: *const c_void, _: *mut c_void) -> bool {
    assert_eq!(hitbox, HITBOX);
    ON_PICTURE.get()
}
unsafe extern "C-unwind" fn paint_box(window: *mut u8, b: *const PaintedBox) {
    let b = &*b;
    assert_eq!((b.background, b.border, &b.color[..3], b.style), ([0; 19], [b.border[0]; 4], &GREY[..], 0));
    did(Did::Ring { bounds: b.bounds, corners: b.corners, width: b.border[0], alpha: b.color[3], masks: window.add(MASKS).cast::<usize>().read() });
}
/// Takes one count, as Discord's does, also when it fails.
unsafe extern "C-unwind" fn paint(window: *mut u8, part: *const Bounds, picture: *const Bounds, corners: *const [f32; 4], image: *const AtomicUsize, frame: usize, grey: u8) -> usize {
    assert!((*image).fetch_sub(1, Ordering::Relaxed) > 0, "used after it was freed");
    did(Did::Paint { part: *part, picture: *picture, corners: *corners, frame, grey, masks: window.add(MASKS).cast::<usize>().read() });
    assert!(!PANICS.get(), "as asked");
    ERROR.get()
}
unsafe extern "C-unwind" fn draw(out: *mut c_void, viewer: *mut u8, _: *const Bounds, opacity: f32, flag: u8, _: *mut u32, _: *mut c_void, _: *const Context) -> *mut c_void {
    assert_eq!((opacity, flag), (0.5, 1));
    did(Did::Draw(viewer.add(ZOOM_AT).cast::<f32>().read()));
    out
}
/// What it keeps says what is drawn in it.
unsafe extern "C-unwind" fn stage(out: *mut c_void, view: *mut c_void, _: *mut c_void, _: *const Context) -> *mut c_void {
    (*view.cast::<Box<dyn Fn()>>())();
    out
}
macro_rules! listeners {
    ($($name:ident)*) => {$(
        unsafe extern "C-unwind" fn $name(_: *const c_void, event: *const u8, phase: u8, hitbox: *const c_void, _: *mut c_void, app: *mut c_void) {
            assert_eq!((hitbox, app), (HITBOX, APP));
            did(Did::Listen(stringify!($name), position(event), phase));
        }
    )*};
}
listeners!(on_down on_up_click on_up_pan on_move on_wheel);

/// The options and what is thread-local belong to one test at a time.
pub fn one_test() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    for opt in super::super::IMAGE_ZOOM.options {
        opt.reset();
    }
    one
}

struct Test {
    window: Box<[usize; WINDOW_SIZE / 8]>,
    viewer: Box<[f32; 16]>,
    image: Box<AtomicUsize>,
    video: [u32; 8],
    _one: MutexGuard<'static, ()>,
}

impl Test {
    fn new() -> Test {
        let one = one_test();
        for (slot, f) in [
            (&STAGE, stage as DrawStage as usize),
            (&PICTURE, draw as DrawPicture as usize),
            (&DOWN, on_down as Listener as usize),
            (&UP_CLICK, on_up_click as Listener as usize),
            (&UP_PAN, on_up_pan as Listener as usize),
            (&MOVE, on_move as Listener as usize),
            (&WHEEL, on_wheel as Listener as usize),
            (&PAINT, paint as PaintPicture as usize),
        ] {
            slot.store(f, Ordering::Release);
        }
        let system = System { cursor: |show| did(Did::Cursor(show)), left_down: || BUTTON.get(), save: |opt, value| did(Did::Save(opt.key, value)) };
        let _ = DISCORD.set(Discord { notify, hovered, paint_box, zoom: ZOOM_AT, masks: MASKS, propagates: Some(PROPAGATES), system });
        propagated();
        let mut t = Test { window: Box::new([0; WINDOW_SIZE / 8]), viewer: Box::new([0.0; 16]), image: Box::new(AtomicUsize::new(1)), video: [0; 8], _one: one };
        t.window[MASKS / 8] = 3;
        t.viewer[ZOOM_AT / 4] = 1.0;
        t
    }
    fn window(&mut self) -> *mut c_void {
        self.window.as_mut_ptr().cast()
    }
    fn zoom(&self) -> f32 {
        self.viewer[ZOOM_AT / 4]
    }
    fn draw(&mut self) -> Vec<Did> {
        let cx = Context { app: APP, view: [5, 6] };
        let (window, video) = (self.window(), self.video.as_mut_ptr());
        let out = unsafe { draw_picture(0x44 as _, self.viewer.as_mut_ptr().cast(), &DRAWN_AT, 0.5, 1, video, window, &cx) };
        assert_eq!(out as usize, 0x44);
        DID.take()
    }
    fn paint(&mut self, picture: Bounds) -> Vec<Did> {
        self.paint_in(picture, picture)
    }
    /// Discord shows a picture without a known size in the middle of a room.
    fn paint_in(&mut self, room: Bounds, picture: Bounds) -> Vec<Did> {
        *self.image = AtomicUsize::new(1);
        let window = self.window().cast();
        assert_eq!(unsafe { paint_picture(window, &room, &picture, &CORNERS, &*self.image, 2, 1) }, ERROR.get());
        assert_eq!(self.window[MASKS / 8], 3, "as it was");
        DID.take()
    }
    fn send(&mut self, f: Listener, event: &[u8; 0x18], phase: u8) -> Vec<Did> {
        let mut words = [0u64; 3];
        unsafe { std::ptr::copy_nonoverlapping(event.as_ptr(), words.as_mut_ptr().cast(), 0x18) };
        let window = self.window();
        unsafe { f(std::ptr::null(), words.as_ptr().cast(), phase, HITBOX, window, APP) };
        DID.take()
    }
    fn button(&mut self, f: Listener, at: [f32; 2]) -> Vec<Did> {
        self.send(f, &event(at, LEFT), BUBBLE)
    }
    /// An opened picture with the button down on it.
    fn held(at: [f32; 2]) -> Test {
        let mut t = Test::new();
        t.draw();
        assert_eq!(t.button(down, at), [Did::Listen("on_down", at, 0), Did::Notify([5, 6])]);
        t
    }
    fn turn(&mut self, lines: f32, shift: bool) -> Vec<Did> {
        let mut e = [0; 0x18];
        e[0] = 1;
        e[8..12].copy_from_slice(&lines.to_le_bytes());
        e[WHEEL_SHIFT] = shift as u8;
        self.send(wheel, &e, BUBBLE)
    }
    fn longer(&self) {
        PRESS.with_borrow_mut(|p| p.as_mut().unwrap().since -= CLICK);
    }
}

/// Whether Discord passes the last event on, and sets it back.
fn propagated() -> bool {
    APP_BYTES[PROPAGATES].swap(1, Ordering::Relaxed) == 1
}

fn event(at: [f32; 2], button: u8) -> [u8; 0x18] {
    let mut e = [0; 0x18];
    e[..4].copy_from_slice(&at[0].to_le_bytes());
    e[4..8].copy_from_slice(&at[1].to_le_bytes());
    e[EVENT_BUTTON] = button;
    e
}

fn discords(picture: Bounds) -> Did {
    Did::Paint { part: picture, picture, corners: CORNERS, frame: 2, grey: 1, masks: 3 }
}

const MIDDLE: [f32; 2] = [450.0, 210.0];

#[test]
fn a_box_is_laid_out_as_discords() {
    use std::mem::offset_of;
    let at = [offset_of!(PaintedBox, bounds), offset_of!(PaintedBox, corners), offset_of!(PaintedBox, border), offset_of!(PaintedBox, color), offset_of!(PaintedBox, style)];
    assert_eq!((at, size_of::<PaintedBox>()), ([0x4C, 0x5C, 0x6C, 0x7C, 0x8C], 0x90));
}

#[test]
fn while_the_button_is_held_the_picture_is_painted_again_in_a_round_lens() {
    let mut t = Test::held(MIDDLE);
    let mut painted = t.paint(PAINTED_AT);
    // From the outside in, one pixel each: the glow of the original.
    let glow: Vec<Did> = painted.drain(2..8).collect();
    for (did, (n, alpha)) in glow.iter().zip([0.01, 0.02, 0.042, 0.094, 0.208, 0.385].into_iter().enumerate()) {
        let size = 116.0 - 2.0 * n as f32;
        assert_eq!(*did, Did::Ring { bounds: [450.0 - size / 2.0, 210.0 - size / 2.0, size, size], corners: [size / 2.0; 4], width: 1.0, alpha, masks: 0 });
    }
    let want = [
        discords(PAINTED_AT),
        // Twice as large, and the point under the pointer stays there.
        Did::Paint { part: [399.0, 159.0, 102.0, 102.0], picture: [-150.0, -90.0, 1200.0, 600.0], corners: [51.0; 4], frame: 2, grey: 1, masks: 0 },
        // 100 pixels inside, and the ring around them.
        Did::Ring { bounds: [398.0, 158.0, 104.0, 104.0], corners: [52.0; 4], width: 2.0, alpha: 1.0, masks: 0 },
        Did::Cursor(false),
    ];
    assert_eq!(painted, want);
    assert_eq!(t.image.load(Ordering::Relaxed), 0, "each call took over one count");
    assert_eq!(t.paint(PAINTED_AT).len(), 9, "the pointer is hidden once");
}

#[test]
fn other_pictures_and_windows_get_no_lens() {
    let mut t = Test::held(MIDDLE);
    for other in [[150.0, 60.0, 600.0, 400.0], [250.0, 60.0, 600.0, 300.0], [150.0, 260.0, 600.0, 300.0], [0.0, 0.0, 40.0, 40.0], [0.0; 4]] {
        assert_eq!(t.paint(other), [discords(other)], "{other:?}");
        assert_eq!(t.image.load(Ordering::Relaxed), 0);
    }
    let mut second = Box::new([0usize; WINDOW_SIZE / 8]);
    unsafe { paint_picture(second.as_mut_ptr().cast(), &PAINTED_AT, &PAINTED_AT, &CORNERS, &AtomicUsize::new(1), 0, 0) };
    assert_eq!(DID.take().len(), 1);
}

/// Discord gives a large picture whose size it was not told all of the room,
/// and shows it in the middle of that: a server's icon.
#[test]
fn a_picture_that_does_not_fill_its_room_gets_a_lens() {
    let mut t = Test::held(MIDDLE);
    let square = [300.0, 60.0, 300.0, 300.0];
    assert!(t.paint(square).contains(&Did::Paint { part: [399.0, 159.0, 102.0, 102.0], picture: [150.0, -90.0, 600.0, 600.0], corners: [51.0; 4], frame: 2, grey: 1, masks: 0 }));
    let flat = [150.0, 160.0, 600.0, 100.0];
    assert_eq!(t.paint(flat).len(), 9);
    for elsewhere in [[150.0, 60.0, 300.0, 300.0], [450.0, 60.0, 300.0, 300.0], [150.0, 0.0, 600.0, 100.0]] {
        assert_eq!(t.paint(elsewhere), [discords(elsewhere)], "{elsewhere:?}");
    }
}

/// A picture in its room, its zoom, and points beside and on it.
const ROOMS: [(Bounds, f32, [f32; 2], [f32; 2]); 6] = [
    ([150.0, 160.0, 600.0, 100.0], 1.0, [450.0, 100.0], [450.0, 210.0]),
    ([150.0, 160.0, 600.0, 100.0], 2.5, [160.0, 270.0], [160.0, 250.0]),
    ([400.0, 60.0, 100.0, 300.0], 1.0, [390.0, 200.0], [405.0, 70.0]),
    ([400.0, 60.0, 100.0, 300.0], 2.5, [510.0, 200.0], [490.0, 350.0]),
    // Not made larger than it is.
    ([440.0, 200.0, 20.0, 20.0], 1.0, [430.0, 210.0], [450.0, 210.0]),
    ([440.0, 200.0, 20.0, 20.0], 2.5, [470.0, 210.0], [442.0, 218.0]),
];

/// What is around the picture closes the viewer with a click, if the picture's
/// room does not take the button.
#[test]
fn a_click_beside_the_picture_is_not_for_it() {
    for (picture, zoom, beside, on) in ROOMS {
        let mut t = Test::new();
        t.viewer[ZOOM_AT / 4] = zoom;
        t.draw();
        t.paint_in(PAINTED_AT, picture);
        assert_eq!(t.button(down, beside), [], "{picture:?}");
        assert_eq!(t.paint_in(PAINTED_AT, picture).len(), 1, "no lens");
        assert_eq!(t.button(up_click, [beside[0] + 3.0, beside[1]]), [], "no zoom");
        assert!(propagated(), "{picture:?}");
        assert_eq!(t.button(up_pan, beside), [Did::Listen("on_up_pan", beside, 0)]);
        // On the picture all is as before.
        assert_eq!(t.button(down, on), [Did::Listen("on_down", on, 0), Did::Notify([5, 6])]);
        assert_eq!(t.button(up_click, on), [Did::Notify([5, 6]), Did::Listen("on_up_click", on, 0)]);
        assert_eq!(t.button(up_pan, on), [Did::Listen("on_up_pan", on, 0)]);
        assert!(propagated());
    }
}

#[test]
fn a_drag_does_not_close_the_viewer() {
    let (picture, _, beside, on) = ROOMS[0];
    let mut t = Test::new();
    t.draw();
    t.paint_in(PAINTED_AT, picture);
    // Discord's own function has taken the press, wherever it ends.
    t.button(down, on);
    t.send(moved, &event(beside, 0), BUBBLE);
    assert_eq!(t.button(up_click, beside), [Did::Notify([5, 6])]);
    let Did::Listen("on_up_pan", at, 0) = t.button(up_pan, beside)[0] else { panic!("the end of the drag") };
    assert_eq!(at, [FAR; 2]);
    // From beside the picture onto it, or back to where it began.
    for back in [on, beside] {
        assert_eq!(t.button(down, beside), []);
        assert_eq!(t.send(moved, &event(on, 0), BUBBLE), [Did::Listen("on_move", on, 0)]);
        assert_eq!(t.button(up_click, back), []);
        assert!(!propagated(), "{back:?}");
    }
    t.button(down, beside);
    assert_eq!(t.button(up_click, on), [], "without a move in between");
    assert!(!propagated());
}

#[test]
fn only_a_press_beside_a_picture_that_shows_is_left_out() {
    let (picture, _, beside, _) = ROOMS[0];
    let mut t = Test::new();
    let taken = |t: &mut Test, why: &str| {
        assert_eq!(t.button(down, beside)[0], Did::Listen("on_down", beside, 0), "{why}");
        t.button(up_click, beside);
    };
    t.draw();
    taken(&mut t, "not painted yet");
    t.paint_in([0.0, 0.0, 90.0, 30.0], [10.0, 0.0, 30.0, 30.0]);
    taken(&mut t, "another picture");
    t.paint_in(PAINTED_AT, picture);
    t.video[0] = 9;
    t.draw();
    t.paint_in(PAINTED_AT, picture);
    taken(&mut t, "a video");
    t.video[0] = 0;
    t.draw();
    t.paint_in(PAINTED_AT, picture);
    assert_eq!(t.send(down, &event(beside, 3), BUBBLE), [Did::Listen("on_down", beside, 0)], "the right button");
    assert_eq!(t.send(down, &event(beside, LEFT), 1), [Did::Listen("on_down", beside, 1)], "on the way in");
    ON_PICTURE.set(false);
    assert_eq!(t.button(down, beside), [Did::Listen("on_down", beside, 0)], "a button over it");
    ON_PICTURE.set(true);
    assert_eq!(t.button(down, beside), []);
}

#[test]
fn only_the_left_button_on_a_picture_starts_it() {
    let mut t = Test::new();
    let nothing = |t: &mut Test, why: &str| {
        assert_eq!(t.paint(PAINTED_AT).len(), 1, "{why}");
    };
    assert_eq!(t.button(down, MIDDLE), [Did::Listen("on_down", MIDDLE, 0)]);
    nothing(&mut t, "nothing is open");
    t.video[0] = 9;
    t.draw();
    t.button(down, MIDDLE);
    nothing(&mut t, "a video");
    t.video[0] = 0;
    t.draw();
    t.send(down, &event(MIDDLE, 3), BUBBLE);
    nothing(&mut t, "the right button");
    t.send(down, &event(MIDDLE, LEFT), 1);
    nothing(&mut t, "on the way in");
    ON_PICTURE.set(false);
    t.button(down, MIDDLE);
    nothing(&mut t, "beside it");
}

#[test]
fn it_follows_the_pointer_and_only_asks_for_a_new_drawing() {
    let mut t = Test::held(MIDDLE);
    t.paint(PAINTED_AT);
    let to = [300.0, 200.0];
    assert_eq!(t.send(moved, &event(to, 0), 1), [Did::Listen("on_move", to, 1)]);
    assert_eq!(t.send(moved, &event(to, 0), BUBBLE), [Did::Listen("on_move", to, 0), Did::Notify([5, 6])]);
    let Did::Paint { part, .. } = t.paint(PAINTED_AT)[1] else { panic!("a lens") };
    assert_eq!(part, [249.0, 149.0, 102.0, 102.0]);
    // Beside the picture there is no lens, so the pointer is back.
    let beside = [100.0, 200.0];
    assert_eq!(t.send(moved, &event(beside, 0), BUBBLE), [Did::Listen("on_move", beside, 0), Did::Cursor(true), Did::Notify([5, 6])]);
    assert_eq!(t.paint(PAINTED_AT), [discords(PAINTED_AT)]);
}

#[test]
fn a_square_lens_has_a_square_ring() {
    let mut t = Test::held(MIDDLE);
    SQUARE.set_json(&json!(true));
    let painted = t.paint(PAINTED_AT);
    assert!(painted[1..9].iter().all(|d| matches!(d, Did::Paint { corners: [0.0, ..], .. } | Did::Ring { corners: [0.0, ..], .. })), "{painted:?}");
}

#[test]
fn at_an_edge_the_lens_stays_full() {
    let at = |at, zoom| lens(at, &PAINTED_AT, zoom, 100.0, false).picture;
    assert_eq!(at([150.0, 60.0], 2.0), [100.0, 10.0, 1200.0, 600.0]);
    assert_eq!(at([750.0, 360.0], 2.0), [800.0 - 1200.0, 410.0 - 600.0, 1200.0, 600.0]);
}

/// Discord stretches a picture that is smaller than the part to paint.
#[test]
fn the_lens_is_not_larger_than_the_enlarged_picture() {
    let small = |at, square| lens(at, &[0.0, 0.0, 40.0, 20.0], 2.0, 100.0, square);
    assert_eq!(small([20.0, 10.0], true), Lens { bounds: [0.0, -10.0, 40.0, 40.0], picture: [-20.0, -10.0, 80.0, 40.0], corners: [0.0; 4] });
    assert_eq!(small([5.0, 5.0], false), Lens { bounds: [-15.0, -15.0, 40.0, 40.0], picture: [-15.0, -15.0, 80.0, 40.0], corners: [20.0; 4] });
    for at in [[0.0, 0.0], [40.0, 20.0], [31.0, 3.0]] {
        let Lens { bounds: b, picture: p, .. } = small(at, false);
        assert!((0..2).all(|n| p[n] <= b[n] && p[n] + p[n + 2] >= b[n] + b[n + 2]), "{b:?} in {p:?}");
    }
}

#[test]
fn the_wheel_zooms_and_with_shift_changes_the_size() {
    let mut t = Test::held(MIDDLE);
    let now = || PRESS.with_borrow(|p| p.map(|p| (p.zoom, p.size)).unwrap());
    let near = |a: (f64, f64), b: (f64, f64)| assert!((a.0 - b.0).abs() < 1e-4 && (a.1 - b.1).abs() < 1e-4, "{a:?} {b:?}");
    assert_eq!(t.turn(3.0, false), [Did::Notify([5, 6])], "Discord does not get it");
    near(now(), (2.5, 100.0));
    t.turn(3.0, true);
    near(now(), (2.5, 150.0));
    t.turn(-3000.0, false);
    t.turn(-3000.0, true);
    near(now(), (1.0, 50.0));
    t.turn(9000.0, false);
    t.turn(9000.0, true);
    near(now(), (50.0, 1000.0));
    t.turn(f32::NAN, false);
    near(now(), (2.0, 1000.0));
    INVERT.set_json(&json!(false));
    t.turn(3.0, false);
    near(now(), (1.5, 1000.0));
    t.button(up_click, MIDDLE);
    assert_eq!(t.turn(3.0, false), [Did::Listen("on_wheel", [f32::from_bits(1), 0.0], 0)], "Discord's again");
}

#[test]
fn a_change_with_the_wheel_is_saved_if_wanted() {
    let mut t = Test::held(MIDDLE);
    t.turn(3.0, false);
    let saved = t.button(up_click, MIDDLE);
    assert!(matches!(saved[..], [Did::Save("zoom", z), Did::Notify(_)] if (z - 2.5).abs() < 1e-4), "{saved:?}");
    SAVE.set_json(&json!(false));
    t.button(down, MIDDLE);
    t.turn(3.0, true);
    assert_eq!(t.button(up_click, MIDDLE), [Did::Notify([5, 6])]);
}

#[test]
fn a_short_click_is_still_discords() {
    let mut t = Test::held(MIDDLE);
    t.paint(PAINTED_AT);
    assert_eq!(t.button(up_click, MIDDLE), [Did::Cursor(true), Did::Notify([5, 6]), Did::Listen("on_up_click", MIDDLE, 0)]);
    assert_eq!(t.button(up_pan, MIDDLE), [Did::Listen("on_up_pan", MIDDLE, 0)]);
    assert_eq!(t.paint(PAINTED_AT), [discords(PAINTED_AT)], "no lens any more");
}

#[test]
fn after_the_lens_discord_does_not_take_it_for_a_click() {
    let uses: [fn(&mut Test); 3] = [|t| t.longer(), |t| drop(t.turn(3.0, false)), |t| drop(t.send(moved, &event([460.0, 210.0], 0), BUBBLE))];
    for used in uses {
        let mut t = Test::held(MIDDLE);
        used(&mut t);
        let up = t.button(up_click, MIDDLE);
        assert!(!up.iter().any(|d| matches!(d, Did::Listen(..))), "{up:?}");
        // Dragging still ends, but nowhere near its start.
        assert_eq!(t.button(up_pan, MIDDLE), [Did::Listen("on_up_pan", [FAR; 2], 0)]);
        // The next press is a new one.
        t.button(down, MIDDLE);
        assert_eq!(t.button(up_pan, MIDDLE).last(), Some(&Did::Listen("on_up_pan", MIDDLE, 0)));
    }
    let mut t = Test::held(MIDDLE);
    t.longer();
    assert_eq!(t.send(up_click, &event(MIDDLE, 3), BUBBLE), [Did::Listen("on_up_click", MIDDLE, 0)], "the right button");
    assert!(HELD.get());
}

#[test]
fn it_ends_when_the_button_went_up_elsewhere() {
    let mut t = Test::held(MIDDLE);
    t.paint(PAINTED_AT);
    let timer = TIMER.get();
    assert_ne!(timer, 0);
    let look = || unsafe { look(std::ptr::null_mut(), 0, timer, 0) };
    look();
    assert!(DID.take().is_empty() && HELD.get());
    BUTTON.set(false);
    look();
    assert_eq!(DID.take(), [Did::Cursor(true), Did::Notify([5, 6])]);
    assert!(!HELD.get() && TIMER.get() == 0);
    look();
    assert!(DID.take().is_empty());
}

#[test]
fn a_sharper_picture_is_asked_for_only_while_the_lens_is_there() {
    let mut t = Test::new();
    assert_eq!(t.draw(), [Did::Draw(1.0)]);
    t.button(down, MIDDLE);
    assert_eq!(t.draw(), [Did::Draw(SHARP)]);
    assert_eq!(t.zoom(), 1.0, "as it was");
    t.turn(30.0, false);
    assert_eq!(t.draw(), [Did::Draw(SHARPEST)]);
    t.viewer[ZOOM_AT / 4] = 1.5;
    assert_eq!(t.draw(), [Did::Draw(1.5)], "Discord's own zoom");
    t.viewer[ZOOM_AT / 4] = 1.0;
    t.button(up_click, MIDDLE);
    assert_eq!(t.draw(), [Did::Draw(1.0)]);
}

#[test]
fn it_draws_the_part_anew_that_discord_drags() {
    let t = RefCell::new(Test::new());
    let window = t.borrow_mut().window();
    let mut view: Box<dyn Fn() + '_> = Box::new(|| drop(t.borrow_mut().draw()));
    let cx = Context { app: APP, view: [7, 8] };
    unsafe { draw_stage(std::ptr::null_mut(), (&mut view as *mut Box<dyn Fn() + '_>).cast(), window, &cx) };
    assert_eq!(DRAWN.get(), None);
    assert_eq!(t.borrow_mut().button(down, MIDDLE).last(), Some(&Did::Notify([7, 8])));
}

#[test]
fn an_error_goes_on_to_discord() {
    let mut t = Test::held(MIDDLE);
    ERROR.set(0x33);
    assert_eq!(t.paint(PAINTED_AT), [discords(PAINTED_AT)]);
}

/// Something else still shows the picture, so it has two counts.
#[test]
fn the_extra_count_goes_back_if_discord_does_not_paint() {
    let mut t = Test::held(MIDDLE);
    let window = t.window().cast();
    let left = |picture: &Bounds| {
        let image = AtomicUsize::new(2);
        let run = catch_unwind(AssertUnwindSafe(|| unsafe { paint_picture(window, picture, picture, &CORNERS, &image, 2, 1) }));
        (run.ok(), image.load(Ordering::Relaxed), DID.take().len())
    };
    assert_eq!(left(&PAINTED_AT), (Some(0), 1, 9 + 1), "with the lens");
    ERROR.set(0x33);
    assert_eq!(left(&PAINTED_AT), (Some(0x33), 1, 1));
    PANICS.set(true);
    assert_eq!(left(&PAINTED_AT), (None, 1, 1));
    PANICS.set(false);
    ERROR.set(0);
    // The picture changed meanwhile: no lens, and no count of ours.
    assert_eq!(left(&[0.0, 0.0, 40.0, 40.0]), (Some(0), 1, 1));
    assert_eq!(left(&PAINTED_AT).1, 1, "and goes on after that");
}
