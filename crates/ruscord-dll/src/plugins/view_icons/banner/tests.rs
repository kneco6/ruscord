use super::super::tests::{ready, OPENED};
use super::*;
use std::cell::Cell;
use std::mem::{offset_of, MaybeUninit};

const SMALL: &str = "https://cdn.discordapp.com/banners/11/a_beef.png?size=600";
const LARGE: &str = "https://cdn.discordapp.com/banners/11/a_beef.webp?size=1024&animated=true";
const APP: *mut c_void = 9 as _;

thread_local! {
    /// What the profile being drawn shows as its banner.
    static BANNER: Cell<Option<&'static str>> = const { Cell::new(None) };
    /// Each part put on the page: its element, listener and vtable.
    static PUTS: RefCell<Vec<(usize, *const Listener, *const Vtable)>> = const { RefCell::new(Vec::new()) };
}

fn key(name: &'static str) -> Key {
    Key { kind: KEY_TEXT, pad: [0; 7], text: NOT_COPIED, pad_text: [0; 7], ptr: name.as_ptr(), len: name.len() }
}

unsafe extern "C-unwind" fn cursor(el: El) -> El {
    el.wrapping_byte_add(1)
}
unsafe extern "C-unwind" fn clickable(el: El) -> El {
    el.wrapping_byte_add(0x10)
}
unsafe extern "C-unwind" fn fake_address(out: *mut Text, client: *const c_void, user: u64, hash: *const u8, len: usize, how: *mut c_void) -> *mut Text {
    assert_eq!((client as usize, user, len, how as usize), (0x720, 11, 6, 0x30));
    out.write(Text { cap: 0, ptr: hash.cast_mut(), len: BANNER.get().unwrap().len() });
    out
}
unsafe extern "C-unwind" fn fake_put(out: *mut c_void, _: *const Key, el: El, listener: *const Listener, vtable: *const Vtable) -> *mut c_void {
    PUTS.with_borrow_mut(|p| p.push((el as usize, listener, vtable)));
    out
}
const THEIRS: *const Listener = 0x500 as _;
unsafe fn ask(shown: &'static str) {
    let mut out = MaybeUninit::uninit();
    assert_eq!(address(out.as_mut_ptr(), 0x720 as _, 11, shown.as_ptr(), 6, 0x30 as _), out.as_mut_ptr());
}
unsafe extern "C-unwind" fn fake_draw(out: *mut c_void, view: *mut c_void, theme: *mut c_void, window: *mut c_void, cx: *const *mut c_void) -> *mut c_void {
    assert_eq!([theme, window].map(|p| p as usize), [2, 3]);
    assert!(!view.is_null());
    assert_eq!(*cx, APP);
    if let Some(shown) = BANNER.get() {
        ask(shown);
    }
    put(5 as _, &key(NAME), 0x100 as _, std::ptr::null(), std::ptr::null());
    put(5 as _, &key("profile-avatar-host"), 0x200 as _, THEIRS, std::ptr::null());
    out
}

fn set_up() {
    ready();
    DRAW.store(fake_draw as Draw as usize, Ordering::Release);
    ADDRESS.store(fake_address as Address as usize, Ordering::Release);
    later::testing::run_due();
    PUT.store(fake_put as Put as usize, Ordering::Release);
    KIT.get_or_init(|| Discord { cursor, clickable, hits: 0x18, boxes: 0x78 });
    PERSON.get_or_init(|| Person { id: 0, profile: 8, hash: 0x10 });
}

fn drawn(banner: Option<&'static str>) -> Vec<(usize, *const Listener, *const Vtable)> {
    drawn_of(12, 1, banner, 0)
}

/// A profile of this person, loaded or not, with this pointer to a hash.
fn drawn_of(user: u64, loaded: u64, banner: Option<&'static str>, hash: u64) -> Vec<(usize, *const Listener, *const Vtable)> {
    BANNER.set(banner);
    let app = APP;
    let mut view = [user, loaded, hash];
    assert_eq!(unsafe { draw(7 as _, view.as_mut_ptr().cast(), 2 as _, 3 as _, &app) } as usize, 7);
    assert!(DRAWN.take().is_none(), "nothing stays after the draw");
    PUTS.take()
}

#[test]
fn layouts_are_those_of_discord() {
    assert_eq!((offset_of!(Key, text), offset_of!(Key, ptr), offset_of!(Key, len)), (8, 0x10, 0x18));
    assert_eq!((offset_of!(Listener, weak), offset_of!(Listener, address)), (8, 0x10));
    assert_eq!((offset_of!(Vtable, calls) + 8, size_of::<Vtable>()), (0x20, 0x30));
    assert_eq!((offset_of!(Shown, at), offset_of!(Shown, size), size_of::<Shown>()), (8, 0x10, 0x30));
}

#[test]
fn the_large_address_is_of_the_same_banner() {
    let of = |a: &str| large(a);
    assert_eq!(of(SMALL).as_deref(), Some(LARGE));
    assert_eq!(of("https://cdn.discordapp.com/banners/11/beef.png?size=600").unwrap(), "https://cdn.discordapp.com/banners/11/beef.png?size=1024");
    assert_eq!(of("https://cdn.discordapp.com/guilds/5/users/11/banners/a_1.png").unwrap(), "https://cdn.discordapp.com/guilds/5/users/11/banners/a_1.webp?size=1024&animated=true");
    for other in ["https://cdn.discordapp.com/avatars/11/beef.png?size=600", "https://cdn.discordapp.com/banners/11/v_1.mp4", "file:///banners/11/a.png", "", "x"] {
        assert_eq!(of(other), None, "{other}");
    }
}

#[test]
fn only_the_banner_gets_our_listener() {
    set_up();
    let [banner, picture] = drawn(Some(SMALL))[..] else { panic!() };
    assert_eq!((banner.0, banner.2), (0x111, &raw const VTABLE), "a hand, then clickable");
    let listener = unsafe { &*banner.1 };
    assert_eq!((listener.address.as_str(), listener.strong), (LARGE, 2), "one count is Discord's");
    assert_eq!(picture, (0x200, THEIRS, std::ptr::null()));
    // Drawn again, it is the same one with one more count.
    assert_eq!(drawn(Some(SMALL))[0].1, banner.1);
    assert_eq!(unsafe { &*banner.1 }.strong, 3);
}

#[test]
fn a_profile_without_a_banner_stays_as_it_is() {
    set_up();
    assert_eq!(drawn(None)[0], (0x100, std::ptr::null(), std::ptr::null()));
    assert_eq!(drawn(Some("https://cdn.discordapp.com/avatars/11/beef.png"))[0].0, 0x100);
    // An address made elsewhere is not one of the next profile.
    BANNER.set(Some(SMALL));
    unsafe { ask(SMALL) };
    assert_eq!(drawn(None)[0].0, 0x100);
}

/// A window with one box on top of the banner's.
fn click(ids: &[u64], top: (f32, f32)) -> Vec<String> {
    let boxes = [(3, (300.0, 700.0)), (4, (300.0, 105.0)), (5, top)].map(|(id, size)| Shown { id, at: [0.0; 2], size: [size.0, size.1], rest: [0; 3] });
    let mut window = [0u64; 0x20];
    if ids.len() > INLINE {
        window[3] = ids.as_ptr() as u64;
        window[4] = ids.len() as u64;
        window[11] = ids.len() as u64;
    } else {
        window[3..3 + ids.len()].copy_from_slice(ids);
        window[11] = INLINE as u64;
    }
    window[12] = ids.len() as u64;
    (window[15], window[16]) = (boxes.as_ptr() as u64, boxes.len() as u64);
    let address = LARGE.to_owned();
    unsafe { clicked(&address, std::ptr::null(), window.as_mut_ptr().cast(), APP) };
    OPENED.take().into_iter().map(|o| o.split(' ').take(3).collect::<Vec<_>>().join(" ")).collect()
}

#[test]
fn a_click_opens_the_banner_but_not_through_what_lies_on_it() {
    set_up();
    let opened = [format!("{LARGE} a_beef.webp image/webp")];
    assert_eq!(click(&[4, 3], (0.0, 0.0)), opened);
    assert_eq!(click(&[5, 4, 3], (300.0, 105.0)), opened, "the art over all of it");
    let many: Vec<u64> = [4].into_iter().chain(10..20).collect();
    assert_eq!(click(&many, (0.0, 0.0)), opened);
    assert!(click(&[5, 4, 3], (80.0, 80.0)).is_empty(), "the picture");
    assert!(click(&[5, 4, 3], (240.0, 32.0)).is_empty(), "a row of buttons");
    assert!(click(&[], (0.0, 0.0)).is_empty());
    assert!(click(&[77], (0.0, 0.0)).is_empty(), "a box that is not there");
}

const NOT_YET: u64 = NOT_LOADED as u64;

/// What the entry for this person would do: open it, load the profile, or not be there.
fn entry(of: [u64; 2]) -> &'static str {
    match action(of) {
        Some(Action::Run(..)) => "open",
        Some(Action::InWorkspace(..)) => "load",
        Some(_) => panic!(),
        None => "none",
    }
}

#[test]
fn the_menu_knows_the_banners_of_drawn_profiles() {
    set_up();
    assert_eq!(entry([21, 0]), "none", "no way to open a profile");
    profiles::testing::ready();
    assert_eq!(entry([21, 0]), "load");
    drawn_of(21, NOT_YET, None, 0);
    assert_eq!(entry([21, 0]), "load", "not loaded says nothing");
    drawn_of(21, 1, None, 0x99);
    assert_eq!(entry([21, 0]), "load", "there is one, but it was not shown");
    drawn_of(21, 1, Some(SMALL), 0x99);
    let Some(Action::Run(run, data)) = action([21, 5]) else { panic!() };
    run(&Click { data, window: 3 as _, app: APP });
    let opened = OPENED.take();
    assert!(opened.len() == 1 && opened[0].starts_with(LARGE), "{opened:?}");
    drawn_of(21, 1, None, 0);
    assert_eq!(entry([21, 0]), "none", "it was taken away");
    drawn_of(22, 1, Some("https://cdn.discordapp.com/guilds/5/users/22/banners/beef.png"), 0x99);
    assert_eq!([[22, 5], [22, 55], [22, 0]].map(entry), ["open", "load", "load"]);
}

#[test]
fn an_unknown_banner_opens_once_the_profile_is_loaded() {
    set_up();
    profiles::testing::ready();
    let ask = |user| {
        let Some(Action::InWorkspace(run, data)) = action([user, 5]) else { panic!() };
        run(&Click { data, window: 3 as _, app: APP }, profiles::testing::FROM.workspace);
        let (app, from, whose) = profiles::testing::ASKED.take().unwrap();
        assert_eq!((app, from.window as usize, from.workspace), (APP as usize, 3, profiles::testing::FROM.workspace));
        assert_eq!(whose, Whose { user, server: Some(5) });
    };
    ask(31);
    drawn_of(32, 1, Some(SMALL), 0x99);
    drawn_of(31, NOT_YET, Some(SMALL), 0x99);
    assert_eq!(AWAITED.get().map(|a| a.0), Some(31), "not somebody else's, not before it is loaded");
    assert!(later::testing::run_due().is_empty());
    drawn_of(31, 1, Some(SMALL), 0x99);
    assert!(OPENED.take().is_empty(), "not while drawing");
    assert_eq!(later::testing::run_due(), [(3, APP as usize)]);
    assert_eq!(OPENED.take().len(), 1);
    drawn_of(31, 1, Some(SMALL), 0x99);
    assert!(later::testing::run_due().is_empty(), "only once");
    // One without a banner: the profile stays, and the entry goes.
    ask(33);
    drawn_of(33, 1, None, 0);
    assert!(AWAITED.get().is_none() && later::testing::run_due().is_empty());
    assert_eq!(entry([33, 5]), "none");
    // Loaded far too late.
    ask(34);
    AWAITED.set(Instant::now().checked_sub(PATIENCE * 2).map(|t| (34, t)));
    drawn_of(34, 1, Some(SMALL), 0x99);
    assert!(later::testing::run_due().is_empty());
}
