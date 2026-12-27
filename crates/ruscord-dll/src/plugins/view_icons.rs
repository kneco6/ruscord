//! ViewIcons: menu entries that open the picture or the banner of a person or
//! server in Discord's large view, and a click on the banner in a profile that
//! does the same. Clicks on the picture in a profile are left to Discord: the
//! first opens the full profile, and there the next the picture.
//!
//! For such pictures the viewer keeps a mark that they have no menu: a right
//! click gives nothing. The mark is taken away while the menu asks for the
//! picture's address, so it is the same menu as for any other picture.

use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;

use super::{Origin, Plugin};
use crate::host::Host;
use crate::log;
use crate::shared::menus::{self, Action, Click, Item, Menu, Place, Target};

mod banner;

pub const VIEW_ICONS: Plugin = Plugin {
    id: "view-icons",
    name: "ViewIcons",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/viewIcons", &["V (Vendicated)", "TheKodeToad", "Nuckyz", "verticalsync"]),
    description: "Opens profile pictures, server icons and banners in full size, from the menu of a person or server. A click on the banner in a profile opens it too.",
    needs: &[
        "media.viewer_table",
        "media.open_avatar",
        "media.open_list",
        "media.server_info",
        "media.server_info_drop",
        "media.alloc",
        "media.window_session",
        "media.menu_client",
        "media.viewer_address",
        // As in menus::USER and menus::SERVER.
        "media.menu_user",
        "media.menu_server",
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
struct List<T> {
    cap: usize,
    ptr: *mut T,
    len: usize,
}

/// A line of what "Copy Server Info" copies.
#[repr(C)]
struct Line {
    kind: u8,
    text: Text,
}

const ICON: u8 = 1;
const BANNER: u8 = 2;
/// The list's first word if Discord doesn't know the server.
const UNKNOWN: usize = usize::MAX;
/// An `Option<String>` without one.
const NONE: usize = usize::MAX;

/// One picture for the viewer.
#[repr(C)]
struct Picture {
    file_size: [u64; 2],
    address: Text,
    /// The viewer leaves out what neither this nor the type makes a picture.
    file_name: Text,
    file_type: Text,
    description: [usize; 3],
    /// Two `Option<u32>`.
    size: [u64; 2],
}

/// What Discord's app has registered as its viewer.
type Table = [usize; 10];
/// The entry that opens a person's picture.
const TABLE_AVATAR: usize = 8;

type ViewerTable = unsafe extern "C-unwind" fn(*mut Table, *mut c_void) -> *mut Table;
/// Person, whether there is a server, the server, window, app.
type OpenAvatar = unsafe extern "C-unwind" fn(u64, u64, u64, *mut c_void, *mut c_void) -> u8;
/// Takes the list over. Which one is first, a name, window, app.
type OpenList = unsafe extern "C-unwind" fn(*mut List<Picture>, usize, *const u8, usize, *mut c_void, *mut c_void) -> u8;
/// Out, client, server.
type ServerInfo = unsafe extern "C-unwind" fn(*mut List<Line>, *const c_void, u64) -> *mut List<Line>;

struct Discord {
    viewer_table: ViewerTable,
    open_avatar: OpenAvatar,
    open_list: OpenList,
    server_info: ServerInfo,
    drop_info: unsafe extern "C-unwind" fn(*mut List<Line>),
    alloc: unsafe extern "C-unwind" fn(usize, usize) -> *mut u8,
    session: unsafe extern "C-unwind" fn(*mut c_void, *mut c_void) -> *const c_void,
    client: unsafe extern "C-unwind" fn(*const c_void) -> *const c_void,
}

static DISCORD: OnceLock<Discord> = OnceLock::new();

fn start(host: &Host) -> Result<(), String> {
    // SAFETY: these are the types of the functions.
    let found = unsafe {
        Discord {
            viewer_table: host.call("media.viewer_table")?,
            open_avatar: host.call("media.open_avatar")?,
            open_list: host.call("media.open_list")?,
            server_info: host.call("media.server_info")?,
            drop_info: host.call("media.server_info_drop")?,
            alloc: host.call("media.alloc")?,
            session: host.call("media.window_session")?,
            client: host.call("media.menu_client")?,
        }
    };
    let _ = DISCORD.set(found);
    if let Some(icon) = host.constant("icon.Image").ok().and_then(|n| n.try_into().ok()) {
        let _ = ICON_NUMBER.set(icon);
    }
    let _ = NO_MENU.set(host.constant("viewer.no_menu")? as usize);
    // SAFETY: the type is that of the role. The hook stays in.
    unsafe { host.hook("media.viewer_address", address as Address as usize, &ADDRESS)? };
    // Without it the rest still works.
    if let Err(e) = banner::start(host) {
        log::append(&format!("view-icons: no click on banners in profiles: {e}"));
    } else if let Err(e) = banner::start_menu(host) {
        log::append(&format!("view-icons: no banners in the menus of people: {e}"));
    }
    menus::add(host, Menu::User, of_person)?;
    menus::add(host, Menu::Server, of_server)
}

/// Out, the viewer. Gives the address of the opened picture, for its menu.
type Address = unsafe extern "C-unwind" fn(*mut Text, *mut u8) -> *mut Text;
static ADDRESS: AtomicUsize = AtomicUsize::new(0);
/// In the viewer: whether the picture has no menu.
static NO_MENU: OnceLock<usize> = OnceLock::new();

/// Puts the mark back, also if Discord's code panics.
struct Mark(*mut u8, u8);

impl Drop for Mark {
    fn drop(&mut self) {
        // SAFETY: the viewer is there as long as the call.
        unsafe { self.0.write(self.1) }
    }
}

unsafe extern "C-unwind" fn address(out: *mut Text, viewer: *mut u8) -> *mut Text {
    static TOLD: AtomicBool = AtomicBool::new(false);
    let original: Address = std::mem::transmute(ADDRESS.load(Ordering::Acquire));
    let mark = NO_MENU.get().map(|&at| viewer.add(at)).filter(|at| at.read() == 1);
    let _after = mark.map(|at| Mark(at, at.replace(0)));
    if mark.is_some() && !TOLD.swap(true, Ordering::Relaxed) {
        log::append("view-icons: a picture without a menu got one");
    }
    original(out, viewer)
}

static ICON_NUMBER: OnceLock<u16> = OnceLock::new();

fn entry(label: &str, action: Action) -> Item {
    Item::new(label, ICON_NUMBER.get().copied(), action).place(Place::AboveCopyId)
}

/// Discord's ids are never 0, so that says "no server".
fn of_person(t: &Target) -> Vec<Item> {
    let Some(user) = t.user_id else { return vec![] };
    let of = [user, t.server_id.unwrap_or(0)];
    let banner = banner::action(of).map(|a| entry("View Banner", a));
    [entry("View Avatar", Action::run(open_person, of))].into_iter().chain(banner).collect()
}

fn of_server(t: &Target) -> Vec<Item> {
    let (Some(server), Some(client), Some(d)) = (t.server_id, t.client, DISCORD.get()) else { return vec![] };
    let pictures = unsafe { d.pictures(client, server) };
    let view = |(kind, _): (u8, String)| {
        entry(if kind == ICON { "View Icon" } else { "View Banner" }, Action::run(open_server, [server, kind.into()]))
    };
    pictures.into_iter().map(view).collect()
}

fn open_person(click: &Click) {
    let ([user, server], Some(d)) = (click.data, DISCORD.get()) else { return };
    unsafe { d.open_person(user, Some(server).filter(|&s| s != 0), click.window, click.app) };
}

fn open_server(click: &Click) {
    let ([server, kind], Some(d)) = (click.data, DISCORD.get()) else { return };
    unsafe {
        let client = (d.client)((d.session)(click.window, click.app));
        let picture = d.pictures(client, server).into_iter().find(|p| u64::from(p.0) == kind);
        if let Some((_, address)) = picture {
            d.open(&address, click);
        }
    }
}

/// Discord counts what it opens under this name. It is the one it uses for
/// such lists itself; another would only stand out.
const NAME: &str = "GameProfileMedia";
/// Far longer than any address.
const MAX_ADDRESS: usize = 0x2000;

/// The file's name and type, if the viewer can show it.
fn file(address: &str) -> Option<(&str, &'static str)> {
    let path = address.strip_prefix("https://")?.split(['?', '#']).next()?;
    let name = path.rsplit_once('/')?.1;
    let kind = match name.rsplit_once('.')?.1 {
        "webp" => "image/webp",
        "png" => "image/png",
        "gif" => "image/gif",
        "jpg" | "jpeg" => "image/jpeg",
        _ => return None,
    };
    Some((name, kind))
}

impl Discord {
    /// Whether the viewer opened.
    unsafe fn open_person(&self, user: u64, server: Option<u64>, window: *mut c_void, app: *mut c_void) -> bool {
        let mut table = MaybeUninit::<Table>::uninit();
        (self.viewer_table)(table.as_mut_ptr(), app);
        // Only the first word is set if there is no viewer.
        let table = table.as_ptr() as *const usize;
        *table != 0
            && *table.add(TABLE_AVATAR) == self.open_avatar as usize
            && (self.open_avatar)(user, server.is_some().into(), server.unwrap_or(0), window, app) != 0
    }

    /// The addresses of the server's icon and banner, as far as it has them.
    unsafe fn pictures(&self, client: *const c_void, server: u64) -> Vec<(u8, String)> {
        let mut lines = MaybeUninit::uninit();
        (self.server_info)(lines.as_mut_ptr(), client, server);
        let mut lines = lines.assume_init();
        if lines.cap == UNKNOWN {
            return vec![];
        }
        let picture = |line: &Line| {
            if !matches!(line.kind, ICON | BANNER) || line.text.len > MAX_ADDRESS {
                return None;
            }
            let address = std::slice::from_raw_parts(line.text.ptr, line.text.len);
            let address = std::str::from_utf8(address).ok().filter(|a| file(a).is_some())?;
            Some((line.kind, address.to_owned()))
        };
        let found = std::slice::from_raw_parts(lines.ptr, lines.len).iter().filter_map(picture).collect();
        (self.drop_info)(&mut lines);
        found
    }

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
        let (name, kind) = file(address)?;
        let picture = Picture {
            file_size: [0; 2],
            address: self.text(address)?,
            file_name: self.text(name)?,
            file_type: self.text(kind)?,
            description: [NONE, 0, 0],
            size: [0; 2],
        };
        let ptr = (self.alloc)(size_of::<Picture>(), align_of::<Picture>()) as *mut Picture;
        if ptr.is_null() {
            return None;
        }
        ptr.write(picture);
        let mut list = List { cap: 1, ptr, len: 1 };
        (self.open_list)(&mut list, 0, NAME.as_ptr(), NAME.len(), click.window, click.app);
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::mem::offset_of;

    thread_local! {
        pub(super) static OPENED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        /// What `alloc` gave out and nothing freed yet.
        static LIVE: Cell<isize> = const { Cell::new(0) };
        static VIEWER: Cell<Table> = const { Cell::new([1; 10]) };
        static LINES: RefCell<Option<Vec<(u8, &'static str)>>> = const { RefCell::new(None) };
    }

    unsafe extern "C-unwind" fn alloc(size: usize, align: usize) -> *mut u8 {
        LIVE.set(LIVE.get() + 1);
        std::alloc::alloc(std::alloc::Layout::from_size_align(size, align).unwrap())
    }
    unsafe fn free(ptr: *mut u8, size: usize, align: usize) {
        LIVE.set(LIVE.get() - 1);
        std::alloc::dealloc(ptr, std::alloc::Layout::from_size_align(size, align).unwrap());
    }
    unsafe fn take(text: &Text) -> String {
        let s = std::str::from_utf8(std::slice::from_raw_parts(text.ptr, text.len)).unwrap().to_owned();
        free(text.ptr, text.cap, 1);
        s
    }

    unsafe extern "C-unwind" fn viewer_table(out: *mut Table, _app: *mut c_void) -> *mut Table {
        out.write(VIEWER.get());
        out
    }
    unsafe extern "C-unwind" fn open_avatar(user: u64, in_server: u64, server: u64, window: *mut c_void, app: *mut c_void) -> u8 {
        OPENED.with_borrow_mut(|o| o.push(format!("{user} {in_server} {server} {window:?} {app:?}")));
        1
    }
    unsafe extern "C-unwind" fn open_list(list: *mut List<Picture>, first: usize, name: *const u8, len: usize, window: *mut c_void, app: *mut c_void) -> u8 {
        let list = &*list;
        assert_eq!((list.cap, list.len, first), (1, 1, 0));
        assert_eq!(std::slice::from_raw_parts(name, len), NAME.as_bytes());
        let p = &*list.ptr;
        assert_eq!((p.file_size[0], p.description[0], p.size), (0, NONE, [0; 2]));
        let seen = format!("{} {} {} {window:?} {app:?}", take(&p.address), take(&p.file_name), take(&p.file_type));
        free(list.ptr as *mut u8, 0x80, 8);
        OPENED.with_borrow_mut(|o| o.push(seen));
        1
    }
    unsafe extern "C-unwind" fn server_info(out: *mut List<Line>, client: *const c_void, server: u64) -> *mut List<Line> {
        assert_eq!((client as usize, server), (0x720, 42));
        let Some(lines) = LINES.with_borrow(Clone::clone) else {
            (out as *mut usize).write(UNKNOWN);
            return out;
        };
        let ptr = alloc(lines.len() * 0x20, 8) as *mut Line;
        for (n, (kind, text)) in lines.iter().enumerate() {
            let bytes = alloc(text.len(), 1);
            bytes.copy_from_nonoverlapping(text.as_ptr(), text.len());
            ptr.add(n).write(Line { kind: *kind, text: Text { cap: text.len(), ptr: bytes, len: text.len() } });
        }
        out.write(List { cap: lines.len(), ptr, len: lines.len() });
        out
    }
    unsafe extern "C-unwind" fn drop_info(list: *mut List<Line>) {
        let list = &*list;
        std::slice::from_raw_parts(list.ptr, list.len).iter().for_each(|l| drop(take(&l.text)));
        free(list.ptr as *mut u8, list.cap * 0x20, 8);
    }
    unsafe extern "C-unwind" fn session(window: *mut c_void, app: *mut c_void) -> *const c_void {
        assert_eq!((window as usize, app as usize), (8, 9));
        0x700 as *const c_void
    }
    unsafe extern "C-unwind" fn client(session: *const c_void) -> *const c_void {
        session.wrapping_byte_add(0x20)
    }

    pub(super) fn ready() {
        DISCORD.get_or_init(|| Discord { viewer_table, open_avatar, open_list, server_info, drop_info, alloc, session, client });
        VIEWER.set({
            let mut table = [1; 10];
            table[TABLE_AVATAR] = open_avatar as OpenAvatar as usize;
            table
        });
    }

    /// Clicks every entry. Its labels, and what was opened.
    fn click_all(items: Vec<Item>) -> (Vec<String>, Vec<String>) {
        assert!(items.iter().all(|i| i.place == Place::AboveCopyId));
        let labels = items.iter().map(|i| i.label.clone()).collect();
        for item in items {
            let Action::Run(run, data) = item.action else { continue };
            run(&Click { data, window: 8 as *mut c_void, app: 9 as *mut c_void });
        }
        (labels, OPENED.take())
    }

    #[test]
    fn layouts_are_those_of_discord() {
        assert_eq!((size_of::<Line>(), offset_of!(Line, text)), (0x20, 8));
        assert_eq!((size_of::<Picture>(), align_of::<Picture>()), (0x80, 8));
        assert_eq!((offset_of!(Picture, address), offset_of!(Picture, file_name), offset_of!(Picture, file_type)), (0x10, 0x28, 0x40));
        assert_eq!((offset_of!(Picture, description), offset_of!(Picture, size)), (0x58, 0x70));
    }

    #[test]
    fn opens_the_picture_a_person_has_there() {
        ready();
        let person = |server_id| Target { user_id: Some(11), server_id, ..Target::default() };
        assert_eq!(click_all(of_person(&person(Some(22)))), (vec!["View Avatar".into()], vec!["11 1 22 0x8 0x9".into()]));
        assert_eq!(click_all(of_person(&person(None))).1, ["11 0 0 0x8 0x9"]);
        assert!(of_person(&Target::default()).is_empty());
    }

    #[test]
    fn opens_nothing_without_a_known_viewer() {
        ready();
        let person = Target { user_id: Some(11), ..Target::default() };
        let mut none = VIEWER.get();
        none[0] = 0;
        VIEWER.set(none);
        assert_eq!(click_all(of_person(&person)).1.len(), 0);
        VIEWER.set([1; 10]);
        assert_eq!(click_all(of_person(&person)).1.len(), 0, "another function in its place");
    }

    #[test]
    fn a_server_gets_an_entry_for_each_picture_it_has() {
        ready();
        let server = Target { server_id: Some(42), client: Some(0x720 as *const c_void), ..Target::default() };
        let open = |lines: Option<&[(u8, &'static str)]>| {
            LINES.set(lines.map(<[_]>::to_vec));
            let seen = click_all(of_server(&server));
            assert_eq!(LIVE.get(), 0, "all is freed once");
            seen
        };
        const A: &str = "https://cdn.discordapp.com/icons/42/abc.webp?size=1024";
        const B: &str = "https://cdn.discordapp.com/banners/42/a_x.gif";
        let (labels, opened) = open(Some(&[(0, "42"), (ICON, A), (BANNER, B)]));
        assert_eq!(labels, ["View Icon", "View Banner"]);
        assert_eq!(opened, [format!("{A} abc.webp image/webp 0x8 0x9"), format!("{B} a_x.gif image/gif 0x8 0x9")]);
        assert_eq!(open(Some(&[(0, "42"), (BANNER, B)])).0, ["View Banner"]);
        assert_eq!(open(Some(&[(0, "42")])).0.len(), 0);
        assert_eq!(open(Some(&[(ICON, "file:///abc.png"), (BANNER, "https://x/abc.exe")])).0.len(), 0);
        assert_eq!(open(None).0.len(), 0, "a server Discord does not know");
        assert!(of_server(&Target { client: None, ..server.clone() }).is_empty());
    }

    /// As Discord's: no address if the viewer says that there is no menu.
    unsafe extern "C-unwind" fn viewer_address(out: *mut Text, viewer: *mut u8) -> *mut Text {
        let none = viewer.add(3).read() != 0;
        out.write(Text { cap: if none { NONE } else { 5 }, ptr: viewer, len: 5 });
        out
    }

    #[test]
    fn every_opened_picture_has_a_menu() {
        ADDRESS.store(viewer_address as Address as usize, Ordering::Release);
        NO_MENU.set(3).unwrap();
        // Other values are not a mark that is known here.
        for (mark, has) in [(1u8, true), (0, true), (2, false)] {
            let mut viewer = [7, 7, 7, mark, 7];
            let mut out = MaybeUninit::uninit();
            let given = unsafe { address(out.as_mut_ptr(), viewer.as_mut_ptr()) };
            assert_eq!(given, out.as_mut_ptr());
            assert_eq!(unsafe { out.assume_init() }.cap != NONE, has, "{mark}");
            assert_eq!(viewer, [7, 7, 7, mark, 7], "the mark is back");
        }
    }

    #[test]
    fn needs_what_its_menus_need() {
        for role in [menus::USER, menus::SERVER].concat() {
            assert!(VIEW_ICONS.needs.contains(&role), "{role}");
        }
    }
}
