//! BiggerStreamPreview: opens the small preview of somebody's stream in
//! Discord's large view, from the person's menu.
//!
//! Discord loads a preview when it shows one, for example when the mouse is
//! over the person in the voice channel. Its address is remembered then, in
//! memory only. Nothing is loaded before the click.

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use super::{Origin, Plugin};
use crate::host::Host;
use crate::shared::menus::{self, Action, Click, Item, Menu, Target};

pub const BIGGER_STREAM_PREVIEW: Plugin = Plugin {
    id: "bigger-stream-preview",
    name: "BiggerStreamPreview",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/biggerStreamPreview", &["phil"]),
    description: "Right-click a person who streams to open the stream's preview picture large, without joining. Only after Discord has shown the small preview, and it is a still picture that can be out of date.",
    needs: &[
        "preview.picture",
        "preview.alloc",
        "preview.open_list",
        // As in menus::USER.
        "media.menu_user",
        "media.menu_body",
        "media.menu_id",
        "media.menu_icon",
        "media.menu_grow",
    ],
    notice: None,
    options: &[],
    start,
    status: None,
};

/// Rust's `String` and `Vec` as Discord's build lays them out.
#[repr(C)]
struct Text {
    cap: usize,
    ptr: *mut u8,
    len: usize,
}

#[repr(C)]
struct List {
    cap: usize,
    ptr: *mut Picture,
    len: usize,
}

/// First word of an `Option<String>` without one.
const NONE: usize = usize::MAX;

/// One picture for the large view.
#[repr(C)]
struct Picture {
    file_size: [u64; 2],
    address: Text,
    file_name: Text,
    file_type: Text,
    description: [usize; 3],
    /// Two `Option<u32>`.
    size: [u64; 2],
}

/// The stream as text and its length, the address, which it takes over, and the
/// app. Returns whether there is a picture, and that, in rax and rdx. Of the
/// conventions that keep a Windows caller's registers only Rust's own does
/// that, and Discord uses it here for the same reason. It is not fixed by the
/// language, so a test checks it against machine code.
type MakePicture = unsafe fn(*const u8, usize, *const Text, usize) -> (usize, usize);
/// Size and alignment. What it gives, Discord can free.
type Alloc = unsafe extern "C-unwind" fn(usize, usize) -> *mut u8;
/// Takes the list over. Which one is first, a name, window, app.
type OpenList = unsafe extern "C-unwind" fn(*mut List, usize, *const u8, usize, *mut c_void, *mut c_void) -> u8;

struct Discord {
    alloc: Alloc,
    open_list: OpenList,
}

static DISCORD: OnceLock<Discord> = OnceLock::new();
static MAKE_PICTURE: AtomicUsize = AtomicUsize::new(0);

/// Discord counts what it opens under this name. It is the one it uses for
/// such lists itself; another would only stand out.
const NAME: &str = "GameProfileMedia";
const FILE_NAME: &str = "stream-preview.jpg";
const FILE_TYPE: &str = "image/jpeg";
/// Far longer than any address, and than what names a stream.
const MAX_ADDRESS: usize = 0x2000;
const MAX_STREAM: usize = 0x100;
/// More people than stream at a time around one person.
const MAX_KNOWN: usize = 64;
/// Later the stream is probably over, or the picture gone.
const KEEP: Duration = Duration::from_secs(10 * 60);

struct Preview {
    user: u64,
    address: String,
    seen: Instant,
}

/// The newest preview of each person.
static KNOWN: Mutex<Vec<Preview>> = Mutex::new(Vec::new());

fn known() -> MutexGuard<'static, Vec<Preview>> {
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner)
}

fn start(host: &Host) -> Result<(), String> {
    // SAFETY: the types fit, and plugins start before Discord's own code.
    unsafe {
        let _ = DISCORD.set(Discord { alloc: host.call("preview.alloc")?, open_list: host.call("preview.open_list")? });
        host.hook("preview.picture", make_picture as MakePicture as usize, &MAKE_PICTURE)?;
    }
    menus::add(host, Menu::User, entry)
}

/// Runs each time a preview is drawn. The address is gone afterwards.
unsafe fn make_picture(stream: *const u8, len: usize, address: *const Text, app: usize) -> (usize, usize) {
    let _ = catch_unwind(AssertUnwindSafe(|| note(stream, len, address)));
    let original: MakePicture = std::mem::transmute(MAKE_PICTURE.load(Ordering::Acquire));
    original(stream, len, address, app)
}

unsafe fn note(stream: *const u8, len: usize, address: *const Text) -> Option<()> {
    let text = |ptr: *const u8, len, max| {
        let fits = !ptr.is_null() && (1..=max).contains(&len);
        fits.then(|| std::str::from_utf8(std::slice::from_raw_parts(ptr, len)).ok()).flatten()
    };
    let user = streamer(text(stream, len, MAX_STREAM)?)?;
    if (*address).cap == NONE {
        return None;
    }
    let address = text((*address).ptr, (*address).len, MAX_ADDRESS).filter(|a| a.starts_with("https://"))?;
    remember(user, address, Instant::now());
    Some(())
}

/// Who streams in "guild:<server>:<channel>:<person>" or
/// "call:<channel>:<person>".
fn streamer(stream: &str) -> Option<u64> {
    let mut parts = stream.split(':');
    let ids = match parts.next()? {
        "guild" => 3,
        "call" => 2,
        _ => return None,
    };
    let ids_there: Vec<u64> = parts.map(|p| p.parse().ok()).collect::<Option<_>>()?;
    (ids_there.len() == ids).then(|| ids_there[ids - 1])
}

fn remember(user: u64, address: &str, now: Instant) {
    let mut known = known();
    if let Some(p) = known.iter_mut().find(|p| p.user == user) {
        if p.address != address {
            p.address = address.into();
        }
        p.seen = now;
        return;
    }
    if known.len() == MAX_KNOWN {
        let oldest = known.iter().enumerate().min_by_key(|(_, p)| p.seen).map(|(n, _)| n);
        oldest.map(|n| known.swap_remove(n));
    }
    known.push(Preview { user, address: address.into(), seen: now });
}

fn preview(user: u64, now: Instant) -> Option<String> {
    let mut known = known();
    known.retain(|p| now.saturating_duration_since(p.seen) < KEEP);
    known.iter().find(|p| p.user == user).map(|p| p.address.clone())
}

fn entry(t: &Target) -> Vec<Item> {
    let user = t.user_id.filter(|&user| preview(user, Instant::now()).is_some());
    user.map(|user| Item::new("View stream preview", None, Action::run(open, [user, 0]))).into_iter().collect()
}

fn open(click: &Click) {
    let (Some(d), Some(address)) = (DISCORD.get(), preview(click.data[0], Instant::now())) else { return };
    // SAFETY: on Discord's UI thread, with the window and app of the click.
    unsafe { d.open(&address, click) };
}

impl Discord {
    /// A copy that Discord can free.
    unsafe fn text(&self, text: &str) -> Option<Text> {
        let ptr = (self.alloc)(text.len(), 1);
        if ptr.is_null() {
            return None;
        }
        ptr.copy_from_nonoverlapping(text.as_ptr(), text.len());
        Some(Text { cap: text.len(), ptr, len: text.len() })
    }

    unsafe fn open(&self, address: &str, click: &Click) -> Option<()> {
        let picture = Picture {
            file_size: [0; 2],
            address: self.text(address)?,
            file_name: self.text(FILE_NAME)?,
            file_type: self.text(FILE_TYPE)?,
            description: [NONE, 0, 0],
            size: [0; 2],
        };
        let ptr = (self.alloc)(size_of::<Picture>(), align_of::<Picture>()) as *mut Picture;
        if ptr.is_null() {
            return None;
        }
        ptr.write(picture);
        let mut list = List { cap: 1, ptr, len: 1 };
        // If there is no large view, it frees the list.
        (self.open_list)(&mut list, 0, NAME.as_ptr(), NAME.len(), click.window, click.app);
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use std::mem::offset_of;

    /// The remembered previews belong to one test at a time.
    static ONE: Mutex<()> = Mutex::new(());
    static OPENED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    const A: &str = "https://images.example/streams/1.jpg?x=1";
    const B: &str = "https://images.example/streams/2.jpg";

    fn fresh() -> MutexGuard<'static, ()> {
        let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        known().clear();
        one
    }

    fn text(s: &str) -> Text {
        Text { cap: s.len(), ptr: s.as_ptr() as *mut u8, len: s.len() }
    }

    unsafe extern "C-unwind" fn alloc(size: usize, align: usize) -> *mut u8 {
        std::alloc::alloc(std::alloc::Layout::from_size_align(size, align).unwrap())
    }

    unsafe fn take(ptr: *mut u8, size: usize, align: usize) {
        std::alloc::dealloc(ptr, std::alloc::Layout::from_size_align(size, align).unwrap());
    }

    unsafe extern "C-unwind" fn open_list(list: *mut List, first: usize, name: *const u8, len: usize, window: *mut c_void, app: *mut c_void) -> u8 {
        let list = &*list;
        assert_eq!((list.cap, list.len, first), (1, 1, 0));
        assert_eq!(std::slice::from_raw_parts(name, len), NAME.as_bytes());
        let p = &*list.ptr;
        assert_eq!((p.file_size, p.description[0], p.size), ([0; 2], NONE, [0; 2]));
        let texts = [&p.address, &p.file_name, &p.file_type].map(|t| {
            let s = std::str::from_utf8(std::slice::from_raw_parts(t.ptr, t.len)).unwrap().to_owned();
            take(t.ptr, t.cap, 1);
            s
        });
        take(list.ptr as *mut u8, 0x80, 8);
        OPENED.lock().unwrap().push(format!("{} {window:?} {app:?}", texts.join(" ")));
        1
    }

    #[test]
    fn the_layout_is_that_of_discord() {
        assert_eq!((size_of::<Picture>(), align_of::<Picture>()), (0x80, 8));
        assert_eq!((offset_of!(Picture, address), offset_of!(Picture, file_name), offset_of!(Picture, file_type)), (0x10, 0x28, 0x40));
        assert_eq!((offset_of!(Picture, description), offset_of!(Picture, size)), (0x58, 0x70));
    }

    #[test]
    fn only_known_streams_have_a_streamer() {
        assert_eq!(streamer("guild:1:2:3"), Some(3));
        assert_eq!(streamer("call:2:3"), Some(3));
        for other in ["", "guild", "guild:1:2", "guild:1:2:3:4", "guild:1:2:x", "call:1:2:3", "call:3", "stage:2:3"] {
            assert_eq!(streamer(other), None, "{other}");
        }
    }

    #[test]
    fn only_https_addresses_are_remembered() {
        let _one = fresh();
        let seen = |address: &Text| unsafe { note(b"call:2:3".as_ptr(), 8, address) };
        for bad in ["", "http://images.example/1.jpg", "data:image/jpeg;base64,AA", "file:///c:/1.jpg"] {
            assert_eq!(seen(&text(bad)), None, "{bad}");
        }
        assert_eq!(seen(&Text { cap: NONE, ptr: 1 as *mut u8, len: 40 }), None, "none at all");
        assert!(known().is_empty());
        assert_eq!(seen(&text(A)), Some(()));
        assert_eq!(preview(3, Instant::now()).as_deref(), Some(A));
    }

    #[test]
    fn keeps_the_newest_for_a_while_and_not_too_many() {
        let _one = fresh();
        let t = Instant::now();
        remember(1, A, t);
        remember(1, B, t + Duration::from_secs(60));
        assert_eq!(known().len(), 1);
        assert_eq!(preview(1, t + KEEP).as_deref(), Some(B));
        assert_eq!(preview(1, t + KEEP + Duration::from_secs(60)), None);
        for user in 0..=MAX_KNOWN as u64 {
            remember(user, A, t + Duration::from_secs(user));
        }
        assert_eq!(known().len(), MAX_KNOWN);
        assert!(!known().iter().any(|p| p.user == 0), "the oldest had to go");
    }

    #[test]
    fn the_menu_has_an_entry_only_for_a_known_preview() {
        let _one = fresh();
        let _ = DISCORD.set(Discord { alloc, open_list });
        let person = |id| Target { user_id: id, ..Target::default() };
        remember(3, A, Instant::now());
        assert!(entry(&person(Some(4))).is_empty() && entry(&person(None)).is_empty());
        let items = entry(&person(Some(3)));
        assert_eq!(items.iter().map(|i| &i.label).collect::<Vec<_>>(), ["View stream preview"]);
        let Action::Run(run, data) = items[0].action else { panic!() };
        run(&Click { data, window: 8 as *mut c_void, app: 9 as *mut c_void });
        run(&Click { data: [4, 0], window: 8 as *mut c_void, app: 9 as *mut c_void });
        assert_eq!(*OPENED.lock().unwrap(), [format!("{A} stream-preview.jpg image/jpeg 0x8 0x9")]);
    }

    #[test]
    fn the_hook_passes_everything_on() {
        let _one = fresh();
        // lea rax,[rcx+rdx*2]; lea rdx,[r8+r9*2]; ret
        let (report, base) = image(&[("preview.picture", &[0x48, 0x8D, 0x04, 0x51, 0x4B, 0x8D, 0x14, 0x48, 0xC3])]);
        let host = Host { report: &report, base };
        let stream = "guild:1:2:3";
        let address = text(A);
        unsafe {
            host.hook("preview.picture", make_picture as MakePicture as usize, &MAKE_PICTURE).unwrap();
            let make: MakePicture = std::mem::transmute(base);
            let got = make(stream.as_ptr(), stream.len(), &address, 0x100);
            assert_eq!(got, (stream.as_ptr() as usize + 2 * stream.len(), &address as *const Text as usize + 0x200));
        }
        assert_eq!(preview(3, Instant::now()).as_deref(), Some(A));
    }

    #[test]
    fn needs_what_its_menu_needs() {
        assert!(menus::USER.iter().all(|role| BIGGER_STREAM_PREVIEW.needs.contains(role)));
    }
}
