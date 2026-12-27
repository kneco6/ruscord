use super::*;
use crate::shared::modal::NEEDS as WINDOWS;
use std::mem::{offset_of, size_of};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// For tests that change what is shown.
pub(super) fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

#[test]
fn it_needs_all_that_its_parts_need_and_starts_with_no_notice() {
    for role in WINDOWS.iter().chain(crate::shared::tree::NEEDS).chain(panel_part::NEEDS).chain(&["own_icons.load", "presence.icon"]) {
        assert!(MUSIC_CONTROLS.needs.contains(role), "{role}");
    }
    assert!(MUSIC_CONTROLS.notice.is_none(), "it contacts nobody");
    assert!(!BROWSERS.on() && !HOVER_CONTROLS.on() && RESTARTS.on());
}

#[test]
fn everything_is_where_the_scanner_looks() {
    assert_eq!((size_of::<Part>(), offset_of!(Parts, parts), size_of::<Parts>()), (0x168, 0x18, 0x18 + 11 * 0x168));
    assert_eq!((offset_of!(Context, view), offset_of!(Themed, theme)), (8, 0x10));
}

/// Makes a part with the first word of its element, or none if that is 0.
unsafe extern "C-unwind" fn make_part(out: *mut Part, name: *const u8, len: usize, element: *mut c_void) -> *mut Part {
    assert_eq!(std::slice::from_raw_parts(name, len), b"ruscord-music");
    let first = element.cast::<usize>().read();
    out.write(Part([if first == 0 { NO_PART } else { first }; 45]));
    out
}

fn element(first: usize) -> AnyEl {
    // SAFETY: four words, as the scanner checks.
    unsafe { std::mem::transmute([first, 1, 2, 3]) }
}

fn parts(there: [usize; PLACES]) -> Parts {
    Parts { any: 1, first: 0, end: PLACES, parts: there.map(|word| Part([word; 45])) }
}

#[test]
fn it_stands_above_all_others_and_none_is_lost() {
    const NO: usize = NO_PART;
    let _one = alone();
    // The fake of CollapsibleUI's tests has the same place.
    let _other = crate::plugins::collapsible_ui::tests::one();
    panel_part::set(make_part);
    let with = |there, first: usize| {
        let mut all = parts(there);
        unsafe { add(&mut all, || Some(element(first))) };
        assert!(all.parts.iter().all(|p| p.0.iter().all(|w| *w == p.0[0])), "moved whole");
        all.parts.map(|p| p.0[0])
    };
    assert_eq!(with([NO; 11], 99), [99, NO, NO, NO, NO, NO, NO, NO, NO, NO, NO]);
    assert_eq!(with([NO, NO, NO, NO, 5, NO, NO, NO, NO, NO, 11], 99), [99, NO, NO, NO, 5, NO, NO, NO, NO, NO, 11]);
    assert_eq!(with([1, 2, NO, NO, 5, NO, NO, NO, NO, NO, 11], 99), [99, 1, 2, NO, 5, NO, NO, NO, NO, NO, 11]);
    assert_eq!(with([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, NO], 99), [99, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
    let left_out = [1, NO, NO, NO, 5, NO, NO, NO, NO, NO, 11];
    assert_eq!(with(left_out, 0), left_out, "CollapsibleUI hides the panel");
}

#[test]
fn nothing_is_made_if_there_is_no_place_for_it() {
    let never = || -> Option<AnyEl> { panic!("nobody would drop it") };
    let mut full = parts([7; 11]);
    unsafe { add(&mut full, never) };
    for change in [|p: &mut Parts| p.any = 0, |p: &mut Parts| p.first = 1, |p: &mut Parts| p.end = 10] {
        let mut other = parts([NO_PART; 11]);
        change(&mut other);
        unsafe { add(&mut other, never) };
    }
    let mut none = parts([NO_PART; 11]);
    unsafe { add(&mut none, || None) };
    assert!(none.parts.iter().all(|p| p.0[0] == NO_PART));
}

/// Discord may panic through the drawing; nothing may stay as if it still drew.
#[test]
fn only_while_the_panel_is_drawn_anything_is_added() {
    thread_local!(static SEEN: Cell<Option<bool>> = const { Cell::new(None) });
    unsafe extern "C-unwind" fn original(_: *mut c_void, view: *mut c_void, window: *mut c_void, _: *const Context) -> *mut c_void {
        assert_eq!((view as usize, window as usize), (2, 3));
        SEEN.set(Some(DRAWING.get().is_some_and(|p| (p.window as usize, p.view) == (3, [7, 8]))));
        panic!("on purpose");
    }
    DRAW_PANEL.store(original as DrawPanel as usize, Ordering::Release);
    TIMER.set(1);
    let context = Context { app: 4 as _, view: [7, 8] };
    assert!(std::panic::catch_unwind(|| unsafe { draw_panel(1 as _, 2 as _, 3 as _, &context) }).is_err());
    assert_eq!((SEEN.get(), DRAWING.get().is_none(), LAST.get().map(|p| p.app as usize)), (Some(true), true, Some(4)));
}
