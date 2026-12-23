//! ReverseImageSearch: "Search Image" in the menu of a picture, opened or in a
//! message, with sites that look it up.

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use super::{Origin, Plugin};
use crate::host::Host;
use crate::log;
#[cfg(not(test))]
use crate::shared::http;
use crate::shared::http::Found;
use crate::shared::site_icon;
use crate::shared::menus::{self, Action, Click, Item, Menu, Place, Target};

pub const REVERSE_IMAGE_SEARCH: Plugin = Plugin {
    id: "reverse-image-search",
    name: "ReverseImageSearch",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/reverseImageSearch", &["V (Vendicated)", "Nuckyz"]),
    description: "Right-click a picture and choose \"Search Image\" to look it up in your browser: on Google, Yandex, SauceNAO, IQDB, Bing, TinEye or ImgOps, or on all of them at once. The icons of the sites come from DuckDuckGo.",
    needs: &[
        "media.open_link",
        // As in menus::IMAGE.
        "media.menu_image",
        "media.menu_body",
        "media.menu_id",
        "media.menu_icon",
        "media.menu_grow",
        // Without it there would be no entry.
        "media.menu_submenu",
    ],
    notice: Some("When you open \"Search Image\", the icons of the sites are loaded from DuckDuckGo (icons.duckduckgo.com). It sees your IP address, but nothing about the picture. When you click a site (Google, Yandex, SauceNAO, IQDB, Bing, TinEye or ImgOps), it gets the address of the picture and can open it. \"All\" gives it to all of them."),
    options: &[],
    start,
    status: None,
};

/// Each address ends where the picture's goes.
const SITES: [(&str, &str); 7] = [
    ("Google", "https://lens.google.com/uploadbyurl?url="),
    ("Yandex", "https://yandex.com/images/search?rpt=imageview&url="),
    ("SauceNAO", "https://saucenao.com/search.php?url="),
    ("IQDB", "https://iqdb.org/?url="),
    ("Bing", "https://www.bing.com/images/search?view=detailv2&iss=sbi&q=imgurl:"),
    ("TinEye", "https://www.tineye.com/search?url="),
    ("ImgOps", "https://imgops.com/start?url="),
];
/// Where the original has the icons of these sites from, in their order:
/// `https://icons.duckduckgo.com/ip3/<host>.ico`. Never made from anything
/// else.
const ICON_SERVER: &str = "icons.duckduckgo.com";
const HOSTS: [&str; SITES.len()] = ["lens.google.com", "yandex.com", "saucenao.com", "iqdb.org", "www.bing.com", "www.tineye.com", "imgops.com"];
/// The largest is 15 KB.
const ICON_BYTES: usize = 256 << 10;
/// Before an icon that did not come is asked for again.
const PAUSE: Duration = Duration::from_secs(60);
/// Instead of a site's number.
const ALL: u64 = SITES.len() as u64;

/// Address and its length, 0, window, app.
type OpenLink = unsafe extern "C-unwind" fn(*const u8, usize, u32, *mut c_void, *mut c_void);

static OPEN_LINK: AtomicUsize = AtomicUsize::new(0);
static ICON: OnceLock<u16> = OnceLock::new();
/// Of "All". The sites have their own.
static OPEN_ICON: OnceLock<u16> = OnceLock::new();

fn start(host: &Host) -> Result<(), String> {
    // SAFETY: this is the function's type.
    let open = unsafe { host.call::<OpenLink>("media.open_link") }?;
    OPEN_LINK.store(open as usize, Ordering::Release);
    for (name, slot) in [("icon.MagnifyingGlass", &ICON), ("icon.LinkExternalSmall", &OPEN_ICON)] {
        if let Some(icon) = host.constant(name).ok().and_then(|n| n.try_into().ok()) {
            let _ = slot.set(icon);
        }
    }
    menus::add(host, Menu::Image, entries)?;
    // Opened pictures are enough to be of use.
    if let Err(e) = menus::add(host, Menu::Message, entries) {
        log::append(&format!("reverse-image-search: only for opened pictures: {e}"));
    }
    Ok(())
}

thread_local! {
    /// The picture whose menu was opened last. Only one menu can be open.
    static PICTURE: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Pictures that only Discord or this PC can open are of no use to a site.
fn entries(t: &Target) -> Vec<Item> {
    let address = t.image_url.as_deref().filter(|a| a.starts_with("https://"));
    PICTURE.set(address.unwrap_or_default().to_owned());
    if address.is_none() {
        return vec![];
    }
    let entry = |label: &str, icon, n: u64| Item::new(label, icon, Action::run(search, [n, 0]));
    let mut sites: Vec<Item> = SITES.iter().zip(0..).map(|(site, n)| entry(site.0, None, n).picture(icon, n)).collect();
    sites.push(entry("All", OPEN_ICON.get().copied(), ALL));
    vec![Item::new("Search Image", ICON.get().copied(), Action::Submenu(sites)).place(Place::AfterLink)]
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Icon {
    /// What is shown, if anything came yet.
    address: Option<&'static str>,
    next: Next,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Next {
    /// To be asked for, but not before this.
    After(Option<Instant>),
    Loading,
    /// It is the real one.
    Never,
}

/// Kept until Discord closes.
static ICONS: Mutex<[Icon; SITES.len()]> = Mutex::new([Icon { address: None, next: Next::After(None) }; SITES.len()]);

/// The icon of a site, for a row that is drawn now. Discord cannot read most of
/// these files itself, so they are loaded here, the first time the sites are
/// shown. Until then, and if one does not come, its place stays empty.
fn icon(n: u64) -> &'static str {
    static NOTHING: OnceLock<String> = OnceLock::new();
    let shown = icons().get(n as usize).and_then(|i| i.address);
    if to_load(n as usize, Instant::now()) {
        let load = move || loaded(n as usize, DOWNLOAD(ICON_SERVER, &path(n as usize), ICON_BYTES), Instant::now());
        if std::thread::Builder::new().spawn(load).is_err() {
            loaded(n as usize, Err("no thread".into()), Instant::now());
        }
    }
    shown.unwrap_or_else(|| NOTHING.get_or_init(site_icon::nothing))
}

#[cfg(not(test))]
const DOWNLOAD: fn(&str, &str, usize) -> Result<Found, String> = http::get;
#[cfg(test)]
const DOWNLOAD: fn(&str, &str, usize) -> Result<Found, String> = tests::download;

fn icons() -> MutexGuard<'static, [Icon; SITES.len()]> {
    ICONS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn path(n: usize) -> String {
    format!("/ip3/{}.ico", HOSTS[n])
}

/// Whether it is to be loaded now; then nobody else does.
fn to_load(n: usize, now: Instant) -> bool {
    let mut icons = icons();
    let due = matches!(icons.get(n), Some(Icon { next: Next::After(until), .. }) if until.is_none_or(|at| now >= at));
    if due {
        icons[n].next = Next::Loading;
    }
    due
}

/// With a 404 the server sends a picture that stands in for the icon. The
/// original shows that, so it is shown here too, until the real one comes.
fn loaded(n: usize, file: Result<Found, String>, now: Instant) {
    let found = file.and_then(|f| {
        let error = if f.missing { "status 404" } else { "not an icon" };
        Ok((site_icon::address(&f.bytes).ok_or(error)?, f.missing))
    });
    let mut icons = icons();
    let icon = &mut icons[n];
    icon.next = if matches!(found, Ok((_, false))) { Next::Never } else { Next::After(Some(now + PAUSE)) };
    match found {
        // The same one again would only use up memory.
        Ok((address, _)) if icon.address == Some(&*address) => {}
        Ok((address, _)) => icon.address = Some(Box::leak(address.into())),
        Err(e) => {
            drop(icons);
            log::append(&format!("reverse-image-search: no icon of {}: {e}", SITES[n].0));
        }
    }
}

fn search(click: &Click) {
    let open = OPEN_LINK.load(Ordering::Acquire);
    let address = PICTURE.with_borrow(Clone::clone);
    if open == 0 || address.is_empty() {
        return;
    }
    let clicked = |n: u64| click.data[0] == n || click.data[0] == ALL;
    for (_, site) in SITES.iter().zip(0..).filter(|(_, n)| clicked(*n)).map(|(site, _)| site) {
        let link = format!("{site}{}", encoded(&address));
        unsafe {
            let open: OpenLink = std::mem::transmute(open);
            open(link.as_ptr(), link.len(), 0, click.window, click.app);
        }
    }
}

/// As one value in the address of a search.
fn encoded(text: &str) -> String {
    let one = |b: u8| match b {
        b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
        _ => format!("%{b:02X}"),
    };
    text.bytes().map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    thread_local!(static OPENED: RefCell<Vec<(String, u32, usize, usize)>> = const { RefCell::new(Vec::new()) });

    unsafe extern "C-unwind" fn open_link(ptr: *const u8, len: usize, flag: u32, window: *mut c_void, app: *mut c_void) {
        let link = std::str::from_utf8(std::slice::from_raw_parts(ptr, len)).unwrap().to_owned();
        OPENED.with_borrow_mut(|o| o.push((link, flag, window as usize, app as usize)));
    }

    fn click(item: &Item) -> Vec<(String, u32, usize, usize)> {
        OPEN_LINK.store(open_link as OpenLink as usize, Ordering::Release);
        let Action::Run(run, data) = item.action else { panic!("{}", item.label) };
        run(&Click { data, window: 8 as *mut c_void, app: 9 as *mut c_void });
        OPENED.take()
    }

    fn menu_of(address: Option<&str>) -> Vec<Item> {
        entries(&Target { image_url: address.map(Into::into), ..Target::default() })
    }

    /// What is in the one entry.
    fn sites_of(address: &str) -> Vec<Item> {
        let items = menu_of(Some(address));
        let [Item { label, place: Place::AfterLink, action: Action::Submenu(sites), .. }] = &items[..] else { panic!("one submenu") };
        assert_eq!(label, "Search Image");
        sites.clone()
    }

    #[test]
    fn a_click_searches_for_the_picture() {
        let _ = OPEN_ICON.set(9);
        let sites = sites_of("https://cdn.discordapp.com/a b/ä.png?ex=1&is=2");
        assert!(OPENED.take().is_empty(), "nothing is sent before a click");
        let picture = "https%3A%2F%2Fcdn.discordapp.com%2Fa%20b%2F%C3%A4.png%3Fex%3D1%26is%3D2";
        let labels: Vec<&str> = sites.iter().map(|s| &*s.label).collect();
        assert_eq!(labels, ["Google", "Yandex", "SauceNAO", "IQDB", "Bing", "TinEye", "ImgOps", "All"]);
        assert_eq!(sites.iter().map(|s| s.icon).collect::<Vec<_>>(), [[None; 7].as_slice(), &[Some(9)]].concat());
        let link = |start: &str| (format!("{start}{picture}"), 0, 8, 9);
        assert_eq!(click(&sites[0]), [link("https://lens.google.com/uploadbyurl?url=")]);
        assert_eq!(click(&sites[4]), [link("https://www.bing.com/images/search?view=detailv2&iss=sbi&q=imgurl:")]);
        assert_eq!(click(&sites[6]), [link("https://imgops.com/start?url=")]);
        assert_eq!(click(&sites[7]), SITES.map(|(_, start)| link(start)));
    }

    static ASKED: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

    /// TinEye's never comes; all others are one white dot.
    pub(super) fn download(host: &str, path: &str, max: usize) -> Result<Found, String> {
        assert_eq!(max, 256 << 10);
        ASKED.lock().unwrap().push((host.into(), path.into()));
        if path.contains("tineye") {
            return Err("status 404".into());
        }
        Ok(Found { missing: false, bytes: dot(!0) })
    }

    fn dot(color: u32) -> Vec<u8> {
        let mut file = vec![0, 0, 1, 0, 1, 0, 1, 1, 0, 0, 1, 0, 32, 0, 48, 0, 0, 0, 22, 0, 0, 0];
        file.extend([40u32, 1, 2, 32 << 16 | 1, 0, 0, 0, 0, 0, 0, color, 0].map(u32::to_le_bytes).concat());
        file
    }

    fn drawn(sites: &[Item]) -> Vec<&'static str> {
        sites.iter().filter_map(|s| s.picture).map(|(address, n)| address(n)).collect()
    }

    /// The only test that loads icons: they are kept.
    #[test]
    fn the_sites_have_the_originals_icons() {
        let sites = sites_of("https://cdn.discordapp.com/secret.png");
        assert!(ASKED.lock().unwrap().is_empty(), "nothing is loaded before the sites are shown");
        assert_eq!(sites.iter().map(|s| s.picture.map(|p| p.1)).collect::<Vec<_>>(), [(0..7).map(Some).collect(), vec![None]].concat());

        let nothing = site_icon::nothing();
        assert_eq!(drawn(&sites), [&*nothing; 7], "their places are kept, and nothing waits");
        while icons().iter().any(|i| i.next == Next::Loading) {
            std::thread::yield_now();
        }
        let now = drawn(&sites);
        assert_eq!(now[5], nothing);
        for icon in [&now[..5], &now[6..]].concat() {
            assert!(icon.starts_with("data:image/png;base64,") && icon != nothing, "{icon}");
        }
        assert_eq!(drawn(&sites), now, "each is loaded once");
        let mut asked = std::mem::take(&mut *ASKED.lock().unwrap());
        asked.sort();
        let mut expected = ["lens.google.com", "yandex.com", "saucenao.com", "iqdb.org", "www.bing.com", "www.tineye.com", "imgops.com"]
            .map(|h| ("icons.duckduckgo.com".to_owned(), format!("/ip3/{h}.ico")));
        expected.sort();
        assert_eq!(asked, expected, "always these, whatever the picture is");

        // The one that did not come may be asked for again, but not at once.
        let Next::After(Some(at)) = icons()[5].next else { panic!() };
        assert!(!to_load(5, at - Duration::from_secs(1)));
        assert!(to_load(5, at));
        assert!(!to_load(5, at), "by one only");
        assert!(!to_load(0, at) && !to_load(7, at));
        loaded(5, Ok(Found { missing: false, bytes: b"<html>".to_vec() }), at);
        assert_eq!(icons()[5], Icon { address: None, next: Next::After(Some(at + PAUSE)) });

        // A picture that stands in for a missing one, as the original shows it.
        let mut at = at;
        let mut answer = |bytes: Result<(bool, Vec<u8>), String>| {
            at += PAUSE;
            assert!(!to_load(5, at - Duration::from_secs(1)) && to_load(5, at));
            loaded(5, bytes.map(|(missing, bytes)| Found { missing, bytes }), at);
            drawn(&sites)[5]
        };
        assert_eq!(answer(Ok((true, b"<html>".to_vec()))), nothing);
        let stand_in = answer(Ok((true, dot(!0))));
        assert_ne!(stand_in, nothing);
        assert!(std::ptr::eq(answer(Ok((true, dot(!0)))), stand_in), "the same one isn't kept twice");
        assert_eq!(answer(Err("no connection".into())), stand_in);
        assert_eq!(answer(Ok((true, b"<html>".to_vec()))), stand_in);
        let real = answer(Ok((false, dot(!0xff))));
        assert_ne!(real, stand_in);
        assert!(!to_load(5, at + 9 * PAUSE), "that one stays");
    }

    #[test]
    fn an_icon_is_of_the_site_it_stands_for() {
        for ((site, address), host) in SITES.iter().zip(HOSTS) {
            let of_search = address.strip_prefix("https://").unwrap().split('/').next().unwrap();
            assert_eq!(host, of_search, "{site}");
        }
    }

    /// Someone who agreed to the notice from before the icons is asked again.
    #[test]
    fn the_icons_need_a_new_yes() {
        let old = "When you click a site (Google, Yandex, SauceNAO, IQDB, Bing, TinEye or ImgOps), it gets the address of the picture and can open it. \"All\" gives it to all of them.";
        let new = REVERSE_IMAGE_SEARCH.notice.unwrap();
        assert!(new.contains(ICON_SERVER) && new.ends_with(old) && REVERSE_IMAGE_SEARCH.description.contains("DuckDuckGo"));
        let home = std::env::temp_dir().join(format!("ruscord-icons-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let runs = |agreed: &str| {
            let saved = serde_json::json!({ "plugins": { "reverse-image-search": true }, "agreed": { "reverse-image-search": agreed } });
            std::fs::write(home.join("ruscord.json"), saved.to_string()).unwrap();
            crate::plugins::choices::Choices::load(&home).runs(&REVERSE_IMAGE_SEARCH)
        };
        assert!(runs(new));
        assert!(!runs(old), "nothing of the plugin starts");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn the_notice_names_every_site() {
        for (site, address) in SITES {
            assert!(REVERSE_IMAGE_SEARCH.notice.unwrap().contains(site), "{site}");
            assert!(address.starts_with("https://"));
        }
    }

    #[test]
    fn only_pictures_on_the_web_can_be_searched() {
        let old = sites_of("https://x/a.png");
        for address in [None, Some(""), Some("file:///C:/a.png"), Some("data:image/png;base64,AA"), Some("http://x/a.png")] {
            assert!(menu_of(address).is_empty(), "{address:?}");
            assert!(click(&old[0]).is_empty(), "never the picture before");
        }
    }

    #[test]
    fn needs_what_its_menu_needs() {
        for role in menus::IMAGE {
            assert!(REVERSE_IMAGE_SEARCH.needs.contains(role), "{role}");
        }
    }
}
