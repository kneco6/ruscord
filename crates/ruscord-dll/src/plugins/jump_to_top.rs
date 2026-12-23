//! JumpToTop: a button in the header of a channel that goes to its first
//! message.
//!
//! The header knows the channel, but not the view with its messages, which is
//! what Discord's own jump takes. So every such view is remembered, weakly,
//! when it is drawn.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{Origin, Plugin};
use crate::host::Host;
use crate::shared::header::{self, Button, Click};

/// Discord's weak reference to a view.
#[repr(C)]
#[derive(Clone, Copy)]
struct Weak {
    ids: [u32; 2],
    /// To the counts; -1 if it refers to nothing.
    counts: usize,
    kind: [u64; 2],
}

/// What Discord's own jump takes over.
#[repr(C)]
struct Destination {
    pane: Weak,
    channel: u64,
    message: u64,
}

/// What Discord passes on when it draws a view.
#[repr(C)]
struct Cx {
    app: *mut c_void,
    view: Weak,
}

type Jump = unsafe extern "C-unwind" fn(*mut Destination, *mut c_void);
type Clone = unsafe extern "C-unwind" fn(*mut Weak, *const Weak) -> usize;
/// Takes the address of `counts`.
type Drop = unsafe extern "C-unwind" fn(*mut usize);
/// Out, the pane, the window and the pane's context. The pane starts with
/// whether it has a channel, and which.
type DrawPane = unsafe extern "C-unwind" fn(*mut c_void, *const [u64; 2], *mut c_void, *const Cx) -> *mut c_void;

static JUMP: AtomicUsize = AtomicUsize::new(0);
static CLONE: AtomicUsize = AtomicUsize::new(0);
static DROP: AtomicUsize = AtomicUsize::new(0);
static PANE: AtomicUsize = AtomicUsize::new(0);

const NEEDS: &[&str] = &[
    "navigation.jump",
    "navigation.weak_clone",
    "navigation.weak_drop",
    "navigation.pane",
    // As in header::NEEDS.
    "navigation.toolbar",
    "navigation.toolbar_first",
    "navigation.toolbar_button",
    "navigation.toolbar_element",
    "read-state.div_child",
    "app.notify",
];

pub const JUMP_TO_TOP: Plugin = Plugin {
    id: "jump-to-top",
    name: "JumpToTop",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/jumpToTop", &["Kaerion"]),
    description: "Adds a button with an arrow to the top of a channel. It takes you to the first message there.",
    needs: NEEDS,
    notice: None,
    options: &[],
    start,
    status: None,
};

fn start(host: &Host) -> Result<(), String> {
    prepare(host)?;
    // SAFETY: the type is that of the role, and plugins start before Discord's
    // own code. The hook stays in.
    unsafe { host.hook("navigation.pane", draw_pane as DrawPane as usize, &PANE) }?;
    header::add(host, Button { id: "ruscord-jump-to-top", icon: "ArrowLargeUp", tooltip: "Jump To Top", lit: None, shown: |_| true, action: clicked })
}

/// Looks up Discord's functions, all of them or none.
fn prepare(host: &Host) -> Result<(), String> {
    // SAFETY: these are the types of the three.
    let (clone, drop, jump) = unsafe {
        (host.call::<Clone>("navigation.weak_clone")?, host.call::<Drop>("navigation.weak_drop")?, host.call::<Jump>("navigation.jump")?)
    };
    CLONE.store(clone as usize, Ordering::Release);
    DROP.store(drop as usize, Ordering::Release);
    JUMP.store(jump as usize, Ordering::Release);
    Ok(())
}

/// More than anyone has open at once.
const MOST: usize = 8;

thread_local! {
    /// The panes and their channels, the one drawn last at the end. Each weak
    /// reference counts, and is given up by `forget` or Discord's jump.
    static PANES: RefCell<Vec<(Weak, u64)>> = const { RefCell::new(Vec::new()) };
}

unsafe fn copy(pane: &Weak) -> Weak {
    let clone: Clone = std::mem::transmute(CLONE.load(Ordering::Acquire));
    let mut kept = Weak { ids: [0; 2], counts: usize::MAX, kind: [0; 2] };
    clone(&mut kept, pane);
    kept
}

unsafe fn forget(mut pane: Weak) {
    let drop: Drop = std::mem::transmute(DROP.load(Ordering::Acquire));
    drop(&mut pane.counts);
}

/// The pane is drawn, with this channel or 0 for none.
///
/// # Safety
///
/// Runs on the UI thread, after `prepare`.
unsafe fn seen(pane: &Weak, channel: u64) {
    if matches!(pane.counts, 0 | usize::MAX) {
        return;
    }
    let known = PANES.with_borrow_mut(|all| {
        let at = all.iter().position(|(p, _)| p.ids == pane.ids)?;
        let (weak, _) = all.remove(at);
        all.push((weak, channel));
        Some(())
    });
    if known.is_some() || channel == 0 {
        return;
    }
    let kept = copy(pane);
    let oldest = PANES.with_borrow_mut(|all| {
        all.push((kept, channel));
        (all.len() > MOST).then(|| all.remove(0).0)
    });
    if let Some(oldest) = oldest {
        forget(oldest);
    }
}

unsafe extern "C-unwind" fn draw_pane(out: *mut c_void, pane: *const [u64; 2], window: *mut c_void, cx: *const Cx) -> *mut c_void {
    if let (Some(&[has, channel]), Some(cx)) = (pane.as_ref(), cx.as_ref()) {
        seen(&cx.view, if has == 1 { channel } else { 0 });
    }
    let original: DrawPane = std::mem::transmute(PANE.load(Ordering::Acquire));
    original(out, pane, window, cx)
}

/// Every message is newer than its channel, so Discord goes to the first one
/// after that time. A forum post's first message has the id of the post
/// itself, and Discord does nothing if it has that message at hand: hence one
/// less. If the pane is closed or shows another channel, nothing happens.
fn clicked(click: &Click) {
    let pane = PANES.with_borrow(|all| all.iter().rev().find(|(_, channel)| *channel == click.channel).map(|(pane, _)| *pane));
    let Some(pane) = pane.filter(|_| click.channel != 0 && !click.app.is_null()) else { return };
    // SAFETY: clicks come on the UI thread, with Discord's app.
    unsafe {
        let jump: Jump = std::mem::transmute(JUMP.load(Ordering::Acquire));
        // It drops the pane it is given; ours is kept for the next click.
        jump(&mut Destination { pane: copy(&pane), channel: click.channel, message: click.channel - 1 }, click.app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use std::mem::{offset_of, size_of};

    const APP: *mut c_void = 0x1230 as *mut c_void;

    thread_local!(static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) });

    fn log(line: String) {
        LOG.with_borrow_mut(|l| l.push(line));
    }

    /// Counts the weak references like Discord does.
    unsafe extern "C-unwind" fn clone(out: *mut Weak, from: *const Weak) -> usize {
        *((*from).counts as *mut isize) += 1;
        *out = *from;
        out as usize
    }

    unsafe extern "C-unwind" fn drop_weak(counts: *mut usize) {
        *(*counts as *mut isize) -= 1;
        assert!(*(*counts as *mut isize) > 0, "Discord's own count is gone");
    }

    unsafe extern "C-unwind" fn jump(to: *mut Destination, app: *mut c_void) {
        let Destination { pane, channel, message } = &mut *to;
        log(format!("jump pane {:?} channel {channel} message {message} app {app:?}", pane.ids));
        drop_weak(&mut pane.counts);
    }

    unsafe extern "C-unwind" fn discords_pane(out: *mut c_void, pane: *const [u64; 2], window: *mut c_void, cx: *const Cx) -> *mut c_void {
        assert_eq!((window as usize, (*cx).app), (2, APP));
        log(format!("draws {:?}", *pane));
        out
    }

    /// `mov rax, <function>; jmp rax`
    fn to(function: usize) -> Vec<u8> {
        [&[0x48, 0xB8][..], &function.to_le_bytes(), &[0xFF, 0xE0]].concat()
    }

    fn prepared() {
        let codes = [to(jump as Jump as usize), to(clone as Clone as usize), to(drop_weak as Drop as usize)];
        let functions: Vec<_> = NEEDS.iter().zip(&codes).map(|(role, code)| (*role, &code[..])).collect();
        let (report, base) = image(&functions);
        prepare(&Host { report: &report, base }).unwrap();
        PANE.store(discords_pane as DrawPane as usize, Ordering::Release);
    }

    /// Draws the pane `id` with this channel, as Discord does.
    fn draw(id: u32, counts: &mut isize, channel: Option<u64>) {
        let view = Weak { ids: [id, 1], counts: counts as *mut isize as usize, kind: [5, 6] };
        let pane = [channel.is_some() as u64, channel.unwrap_or(77)];
        assert_eq!(unsafe { draw_pane(9 as _, &pane, 2 as _, &Cx { app: APP, view }) }, 9 as _);
        assert_eq!(LOG.with_borrow_mut(|l| l.pop()), Some(format!("draws {pane:?}")));
    }

    fn click(channel: u64) {
        clicked(&Click { app: APP, view: [3, 4], channel });
    }

    #[test]
    fn layout_is_discords() {
        assert_eq!((size_of::<Weak>(), offset_of!(Weak, counts), offset_of!(Weak, kind)), (0x20, 8, 0x10));
        assert_eq!((size_of::<Destination>(), offset_of!(Destination, channel), offset_of!(Destination, message)), (0x30, 0x20, 0x28));
        assert_eq!(offset_of!(Cx, view), 8);
    }

    #[test]
    fn click_goes_before_the_first_message_of_that_channel() {
        prepared();
        let (mut one, mut two) = (1, 1);
        click(700); // nothing was drawn
        draw(8, &mut one, Some(600));
        draw(9, &mut two, Some(700));
        assert_eq!(LOG.take(), [""; 0]);
        for _ in 0..3 {
            click(700);
            assert_eq!(LOG.take(), ["jump pane [9, 1] channel 700 message 699 app 0x1230"]);
        }
        assert_eq!((one, two), (2, 2), "each is kept once");
        click(600);
        assert_eq!(LOG.take(), ["jump pane [8, 1] channel 600 message 599 app 0x1230"]);
        clicked(&Click { app: std::ptr::null_mut(), view: [3, 4], channel: 600 });
        click(0);
        assert_eq!(LOG.take(), [""; 0]);
    }

    #[test]
    fn a_pane_is_kept_once_with_the_channel_it_shows() {
        prepared();
        let mut counts = 1;
        for channel in 600..700 {
            draw(8, &mut counts, Some(channel));
        }
        assert_eq!(counts, 2);
        click(650);
        assert_eq!(LOG.take(), [""; 0], "it shows another one now");
        draw(8, &mut counts, None);
        click(699);
        click(77);
        assert_eq!(LOG.take(), [""; 0], "and now none");
        assert_eq!(counts, 2);
    }

    #[test]
    fn the_pane_drawn_last_comes_first() {
        prepared();
        let (mut one, mut two) = (1, 1);
        draw(8, &mut one, Some(600));
        draw(9, &mut two, Some(600));
        draw(8, &mut one, Some(600));
        click(600);
        assert_eq!(LOG.take(), ["jump pane [8, 1] channel 600 message 599 app 0x1230"]);
    }

    #[test]
    fn old_panes_are_given_up() {
        prepared();
        let mut counts = [1isize; 20];
        for (id, count) in counts.iter_mut().enumerate() {
            draw(id as u32, count, Some(600 + id as u64));
        }
        assert_eq!(counts[..12], [1; 12]);
        assert_eq!(counts[12..], [2; 8]);
    }

    #[test]
    fn a_pane_that_refers_to_nothing_is_not_kept() {
        prepared();
        for counts in [0, usize::MAX] {
            unsafe { seen(&Weak { ids: [1, 1], counts, kind: [5, 6] }, 600) };
        }
        assert!(PANES.with_borrow(|p| p.is_empty()));
    }

    #[test]
    fn needs_all_three_functions_and_changes_nothing_without() {
        prepared();
        let before = [&CLONE, &DROP, &JUMP].map(|f| f.load(Ordering::Acquire));
        for missing in 0..3 {
            let some: Vec<(&str, &[u8])> = (0..3).filter(|n| *n != missing).map(|n| (NEEDS[n], &[][..])).collect();
            let (report, base) = image(&some);
            assert!(prepare(&Host { report: &report, base }).unwrap_err().contains(NEEDS[missing]));
            assert!([&CLONE, &DROP, &JUMP].iter().all(|f| !(base..base + 0x1000).contains(&f.load(Ordering::Acquire))));
        }
        assert!(before.iter().all(|f| *f != 0));
    }

    #[test]
    fn it_needs_all_of_the_header() {
        assert!(header::NEEDS.iter().all(|r| NEEDS.contains(r)));
    }
}
