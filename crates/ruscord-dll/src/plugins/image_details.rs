//! ImageDetails: a small grey line below every picture, GIF and video of the
//! chat with its name, dimensions and size. A click on it downloads the file.
//!
//! Only what Discord already has is shown; nothing is asked for. Discord's
//! pictures of a message no longer say how large the file is, so that is noted
//! where Discord makes them out of the message's files. The click is one of
//! Discord's own messages, the one that the name on a file's card sends, and
//! Discord opens the address as it does there. For a picture the address has a
//! mark at its end, and then Discord's own "Save Image" gets it instead.

use std::collections::hash_map::{DefaultHasher, RandomState};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use super::options::Opt;
use super::{Origin, Plugin};
use crate::host::Host;
use crate::log;
use crate::settings::draw::{El, SmolStr};

pub const IMAGE_DETAILS: Plugin = Plugin {
    id: "image-details",
    name: "ImageDetails",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/imageFilename", &["V (Vendicated)"]),
    description: "A small grey line below every picture, GIF and video in the chat, with its name, dimensions and size. Click it to download the file. What Discord doesn't know is left out, and links from other websites can't be clicked. Other files have no such line, because Discord shows their name and size already.",
    needs: &[
        "details.build",
        "details.attachments",
        "details.embed",
        "details.press",
        "details.open",
        "details.save",
        "history.new_text",
        "lists.truncate",
        "media.menu_client",
        "media.window_session",
        "modal.alloc",
        "modal.full_width",
        "kit.new",
        "kit.id",
        "kit.flex",
        "kit.flex_col",
        "kit.min_w_0",
        "kit.cursor_pointer",
        "kit.text_style",
        "kit.text_color",
        "kit.text",
        "kit.child",
    ],
    notice: None,
    options: &[&NAME, &DIMENSIONS, &SIZE, &LINKS, &DOWNLOAD],
    start,
    status: Some(status),
};

static NAME: Opt = Opt::switch("name", "Name", "Shows the file's name, or the website if the name says nothing.", true);
static DIMENSIONS: Opt = Opt::switch("dimensions", "Dimensions", "Shows width and height in pixels.", true);
static SIZE: Opt = Opt::switch("size", "Size", "Shows how large the file is. Discord knows that only for uploaded files.", true);
static LINKS: Opt = Opt::switch("links", "Links", "Also below pictures and GIFs that come from a link.", true);
static DOWNLOAD: Opt = Opt::switch("download", "Click To Download", "A click on the line saves a picture, and opens another file in the browser.", true);

/// Grey, readable on light and dark, and Discord's "body-xs/normal".
const GREY: u32 = 0x8084_8EFF;
const SMALL: u16 = 0x0C;
/// How many characters of a name are shown, and how many a saved file may have.
const MAX_NAME: usize = 48;
const MAX_FILE_NAME: usize = 120;
/// Far more than there can be: anything above is not what it was taken for.
const MAX_TEXT: usize = 0x2000;
const MAX_ITEMS: usize = 100;
/// How many files are remembered.
const MAX_FILES: usize = 3000;

/// Rust's `String` as Discord's build lays it out: capacity, address, length.
type Text = [usize; 3];

/// Discord's list of what a message has: its files, as the server sent them.
#[repr(C)]
struct Given {
    _before: [usize; 2],
    files: *const u8,
    count: usize,
}

/// In a file. The name and the address are counted texts, whose characters
/// start behind the two counts.
const FILE: usize = 0x230;
const FILE_ID: usize = 0x1F0;
const FILE_FLAGS: usize = 0x1F8;
const FILE_NAME: usize = 0x1D0;
const FILE_URL: usize = 0x1E0;
const FILE_SIZE: usize = 0x210;
const COUNTS: usize = 0x10;
const SPOILER: u64 = 1 << 3;

/// In a picture.
const ITEM: usize = 0x2D8;
const ITEM_ID: usize = 8;
const ITEM_URL: usize = 0x20;
const ITEM_NATURAL: usize = 0x2C0;
const ITEM_OBSCURE: usize = 0x2D1;
/// The first word of a picture that belongs to a file of the message, and of
/// none at all.
const IS_FILE: u32 = 1;
const NO_ITEM: u32 = 2;
const NOT_OBSCURED: u8 = 0xFF;

/// In what a message's files are drawn from.
const DRAWN: usize = 0xA8;
const DRAWN_ITEMS: usize = 0x08;
const DRAWN_FILES: usize = 0x20;

/// In a link preview.
const PREVIEW_MANY: usize = 0x768;
const PREVIEW_ITEM: usize = 0x300;
const PREVIEW_SPOILER: usize = 0x98B;
/// The kinds of what a link shows.
const PREVIEW: u8 = 0;
const PICTURE: u8 = 1;

type Plain = unsafe extern "C-unwind" fn(El) -> El;
/// Out, the message's lists, two more.
type Build = unsafe extern "C-unwind" fn(*mut c_void, *const Given, usize, usize) -> *mut c_void;
/// Message, what to draw, one more.
type Attachments = unsafe extern "C-unwind" fn(u64, *const u8, usize) -> El;
/// Message, the kind and its data, two more.
type Embed = unsafe extern "C-unwind" fn(usize, *const u8, usize, usize) -> El;
/// The address, which it takes over, window, app.
type Open = unsafe extern "C-unwind" fn(*mut Text, *mut c_void, *mut c_void) -> usize;
/// The same, and the name with the client. It takes over both.
type Save = unsafe extern "C-unwind" fn(*mut Text, *mut c_void, *mut c_void, *mut SaveAs) -> usize;

#[repr(C)]
struct SaveAs {
    name: Text,
    /// Counted: one count is given away.
    client: *const AtomicUsize,
}

/// One of the messages of Discord's message list.
type Message = [usize; 17];

struct Kit {
    new: unsafe extern "C-unwind" fn() -> El,
    id: unsafe extern "C-unwind" fn(El, *const u8, usize) -> El,
    flex: Plain,
    flex_col: Plain,
    min_w_0: Plain,
    full_width: Plain,
    truncate: Plain,
    cursor_pointer: Plain,
    text_style: unsafe extern "C-unwind" fn(El, u16) -> El,
    text_color: unsafe extern "C-unwind" fn(El, u32) -> El,
    /// Moves the text out of the pointer.
    text: unsafe extern "C-unwind" fn(El, *mut SmolStr) -> El,
    child: unsafe extern "C-unwind" fn(El, El) -> El,
    /// Copies a text into a new one of Discord's.
    new_text: unsafe extern "C-unwind" fn(*mut SmolStr, *const u8, usize) -> *mut SmolStr,
    /// Moves the message out of the pointer.
    press: unsafe extern "C-unwind" fn(El, *mut Message) -> El,
    /// The message that opens an address, and what is in it.
    link: [usize; 2],
    alloc: unsafe extern "C-unwind" fn(usize, usize) -> *mut u8,
    session: unsafe extern "C-unwind" fn(*mut c_void, *mut c_void) -> *const c_void,
    client: unsafe extern "C-unwind" fn(*const c_void) -> *const *const AtomicUsize,
    save: Save,
}

static KIT: OnceLock<Kit> = OnceLock::new();
static BUILD: AtomicUsize = AtomicUsize::new(0);
static ATTACHMENTS: AtomicUsize = AtomicUsize::new(0);
static EMBED: AtomicUsize = AtomicUsize::new(0);
static OPEN: AtomicUsize = AtomicUsize::new(0);
static LINES: AtomicUsize = AtomicUsize::new(0);
static SAVED: AtomicUsize = AtomicUsize::new(0);
static OPENED: AtomicUsize = AtomicUsize::new(0);

fn status() -> String {
    let [lines, saved, opened] = [&LINES, &SAVED, &OPENED].map(|n| n.load(Ordering::Relaxed));
    format!("{lines} lines drawn, {saved} pictures given to Save Image, {opened} files opened")
}

fn start(host: &Host) -> Result<(), String> {
    // SAFETY: these are the types of the functions. The hooks stay in.
    unsafe {
        let kit = Kit {
            new: host.call("kit.new")?,
            id: host.call("kit.id")?,
            flex: host.call("kit.flex")?,
            flex_col: host.call("kit.flex_col")?,
            min_w_0: host.call("kit.min_w_0")?,
            full_width: host.call("modal.full_width")?,
            truncate: host.call("lists.truncate")?,
            cursor_pointer: host.call("kit.cursor_pointer")?,
            text_style: host.call("kit.text_style")?,
            text_color: host.call("kit.text_color")?,
            text: host.call("kit.text")?,
            child: host.call("kit.child")?,
            new_text: host.call("history.new_text")?,
            press: host.call("details.press")?,
            link: [host.constant("details.link")? as usize, 1 << 63 | host.constant("details.link_kind")? as usize],
            alloc: host.call("modal.alloc")?,
            session: host.call("media.window_session")?,
            client: host.call("media.menu_client")?,
            save: host.call("details.save")?,
        };
        let _ = KIT.set(kit);
        // First the one that a click needs, then what draws the lines.
        host.hook("details.open", open as Open as usize, &OPEN)?;
        host.hook("details.build", build as Build as usize, &BUILD)?;
        host.hook("details.attachments", attachments as Attachments as usize, &ATTACHMENTS)?;
        host.hook("details.embed", embed as Embed as usize, &EMBED)?;
    }
    Ok(())
}

fn safely<R>(f: impl FnOnce() -> Option<R>) -> Option<R> {
    log::safely("image-details", "a line", f)
}

/// What Discord knew about a file before it became a picture.
#[derive(Clone, PartialEq, Debug)]
struct Known {
    name: String,
    url: String,
    size: u64,
    spoiler: bool,
}

#[derive(Default)]
struct Files {
    of: HashMap<u64, Known>,
    order: VecDeque<u64>,
}

static FILES: Mutex<Option<Files>> = Mutex::new(None);

impl Files {
    fn note(&mut self, id: u64, file: Known) {
        if self.of.insert(id, file).is_none() {
            self.order.push_back(id);
            if self.order.len() > MAX_FILES {
                self.order.pop_front().map(|old| self.of.remove(&old));
            }
        }
    }
}

unsafe fn at<T: Copy>(base: *const u8, offset: usize) -> T {
    (base.add(offset) as *const T).read_unaligned()
}

unsafe fn text<'a>(start: *const u8, len: usize) -> Option<&'a str> {
    if start.is_null() || len > MAX_TEXT {
        return None;
    }
    std::str::from_utf8(std::slice::from_raw_parts(start, len)).ok()
}

unsafe fn counted<'a>(file: *const u8, offset: usize) -> Option<&'a str> {
    let [start, len] = at::<[usize; 2]>(file, offset);
    text(start.checked_add(COUNTS).filter(|_| start != 0)? as *const u8, len)
}

/// Address and number of a list's entries, if there are any.
unsafe fn list(base: *const u8, offset: usize) -> Option<(*const u8, usize)> {
    let [start, count] = at::<[usize; 2]>(base, offset);
    (start != 0 && (1..=MAX_ITEMS).contains(&count)).then_some((start as *const u8, count))
}

unsafe extern "C-unwind" fn build(out: *mut c_void, given: *const Given, a3: usize, a4: usize) -> *mut c_void {
    safely(|| {
        let given = given.as_ref()?;
        if given.files.is_null() || !(1..=MAX_ITEMS).contains(&given.count) {
            return None;
        }
        let mut files = FILES.lock().unwrap_or_else(PoisonError::into_inner);
        let files = files.get_or_insert_default();
        for file in (0..given.count).map(|n| given.files.add(n * FILE)) {
            let (Some(name), Some(url)) = (counted(file, FILE_NAME), counted(file, FILE_URL)) else { continue };
            let (id, size, spoiler) = (at(file, FILE_ID), at(file, FILE_SIZE), at::<u64>(file, FILE_FLAGS) & SPOILER != 0);
            // It is drawn again and again, and stays the same.
            if files.of.get(&id).is_none_or(|k| (k.name.as_str(), k.url.as_str(), k.size, k.spoiler) != (name, url, size, spoiler)) {
                files.note(id, Known { name: name.into(), url: url.into(), size, spoiler });
            }
        }
        Some(())
    });
    let original: Build = std::mem::transmute(BUILD.load(Ordering::Acquire));
    original(out, given, a3, a4)
}

/// One line: what it says, and the address for a click.
#[derive(PartialEq, Debug)]
struct Line {
    text: String,
    url: Option<String>,
}

/// What to say below the picture at `item`.
unsafe fn line(item: *const u8, hidden: bool) -> Option<Line> {
    let [_, start, len] = at::<Text>(item, ITEM_URL);
    let url = text(start as *const u8, len)?;
    let id = (at::<u32>(item, 0) == IS_FILE).then(|| at::<u64>(item, ITEM_ID));
    let known = id.and_then(|id| FILES.lock().unwrap_or_else(PoisonError::into_inner).as_ref()?.of.get(&id).cloned());
    let obscured = hidden || at::<u8>(item, ITEM_OBSCURE) != NOT_OBSCURED;
    let natural = at::<[u32; 3]>(item, ITEM_NATURAL);
    let size = (natural[0] & 1 == 1 && natural[1] > 0 && natural[2] > 0).then_some((natural[1], natural[2]));
    // The name of a hidden picture can tell what is in it.
    let secret = obscured || known.as_ref().is_some_and(|k| k.spoiler);
    let name = (!secret).then(|| known.as_ref().map_or_else(|| name_of(url), |k| Some(clean(&k.name)).filter(|n| !n.is_empty()))).flatten();
    let parts = [
        name.filter(|_| NAME.on()).map(|n| shortened(&n, MAX_NAME)),
        size.filter(|_| DIMENSIONS.on()).map(|(w, h)| format!("{w} × {h}")),
        known.as_ref().filter(|k| k.size > 0 && SIZE.on()).map(|k| bytes(k.size)),
    ];
    let text = parts.into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let address = known.as_ref().map_or(url, |k| k.url.as_str());
    let click = (DOWNLOAD.on() && !obscured && is_discords(address)).then(|| marked(address));
    (!text.is_empty()).then_some(Line { text, url: click })
}

unsafe fn lines(first: *const u8, count: usize, stride: usize, hidden: bool) -> Vec<Line> {
    (0..count).filter_map(|n| line(first.add(n * stride), hidden)).collect()
}

/// `1.5 MB`, as Discord counts it.
fn bytes(size: u64) -> String {
    let units = ["KB", "MB", "GB", "TB"];
    if size < 1024 {
        return format!("{size} B");
    }
    let mut value = size as f64 / 1024.0;
    let mut unit = 0;
    // What would be written as 1024.0 is one of the next.
    while value >= 1023.95 && unit + 1 < units.len() {
        value /= 1024.0;
        unit += 1;
    }
    let number = format!("{value:.1}");
    format!("{} {}", number.strip_suffix(".0").unwrap_or(&number), units[unit])
}

/// Without line breaks, and without signs that turn the direction of writing
/// around, which can make another ending look like the file's own.
fn clean(name: &str) -> String {
    let turns = |c: char| matches!(c, '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}');
    name.chars().filter(|&c| !c.is_control() && !turns(c)).collect::<String>().trim().to_owned()
}

/// At most `most` characters: dots in the middle, so that the ending stays.
fn shortened(name: &str, most: usize) -> String {
    let all: Vec<char> = name.chars().collect();
    if all.len() <= most {
        return name.to_owned();
    }
    let ending = all.iter().rev().position(|&c| c == '.').map_or(0, |n| n + 1);
    // Some of the name in front of the ending, unless that is no ending at all.
    let last = if ending <= 8 { ending + 6 } else { 6 };
    let first = most - 1 - last;
    all[..first].iter().chain(&['…']).chain(&all[all.len() - last..]).collect()
}

/// Host and path of an address, without what follows them.
fn split(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let rest = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
    Some(rest.split_once('/').unwrap_or((rest, "")))
}

/// The host and path that Discord's server for pictures of other websites
/// stands in for: `/external/<key>/[query/]https/<host>/<path>`.
fn behind<'a>(host: &'a str, path: &'a str) -> (&'a str, &'a str) {
    let real = || {
        let inner = path.strip_prefix("external/").filter(|_| host.starts_with("images-ext-"))?;
        let (at, scheme) = ["/https/", "/http/"].iter().filter_map(|s| Some((inner.find(s)?, s.len()))).min()?;
        inner[at + scheme..].split_once('/')
    };
    real().unwrap_or((host, path))
}

fn unescaped(text: &str) -> String {
    let from = text.as_bytes();
    let digit = |n: usize| from.get(n).and_then(|&c| (c as char).to_digit(16));
    let mut out = Vec::with_capacity(from.len());
    let mut n = 0;
    while n < from.len() {
        if let (b'%', Some(high), Some(low)) = (from[n], digit(n + 1), digit(n + 2)) {
            out.push((high * 16 + low) as u8);
            n += 3;
        } else {
            out.push(from[n]);
            n += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Names that many files of a website have.
const GENERIC: [&str; 16] = [
    "giphy", "tenor", "source", "image", "img", "photo", "picture", "original", "default", "hqdefault", "mqdefault", "sddefault", "maxresdefault",
    "video", "download", "unknown",
];

/// What to call the file at an address: its name, or the website if the name
/// says nothing.
fn name_of(url: &str) -> Option<String> {
    let (host, path) = split(url)?;
    let (host, path) = behind(host, path);
    let name = clean(&unescaped(path.rsplit('/').next()?));
    let stem = name.rsplit_once('.').map(|(stem, ending)| (stem, ending.len()));
    let says_something = stem.is_some_and(|(stem, ending)| {
        let number = stem.len() < 6 && stem.bytes().all(|b| b.is_ascii_digit());
        (1..=5).contains(&ending) && !stem.is_empty() && !number && !GENERIC.contains(&stem.to_ascii_lowercase().as_str())
    });
    if says_something {
        return Some(name);
    }
    let site = host.rsplit_once('@').map_or(host, |h| h.1);
    let site = site.strip_prefix("www.").unwrap_or(site);
    (!site.is_empty()).then(|| clean(site))
}

/// Whether the address is on one of Discord's own servers for files.
fn is_discords(url: &str) -> bool {
    let host = url.strip_prefix("https://").and_then(split_host);
    host.is_some_and(|h| {
        let other = h.strip_prefix("images-ext-").and_then(|h| h.strip_suffix(".discordapp.net"));
        matches!(h, "cdn.discordapp.com" | "media.discordapp.net") || other.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn split_host(rest: &str) -> Option<&str> {
    rest.split(['/', '?', '#']).next()
}

/// The name under which a picture is saved, or `None` for another file.
fn picture_name(url: &str) -> Option<String> {
    let (host, path) = split(url)?;
    let path = behind(host, path).1;
    let name = clean(&unescaped(path.rsplit('/').next()?));
    let (stem, ending) = name.rsplit_once('.')?;
    let ending = ending.to_ascii_lowercase();
    if !["png", "jpg", "jpeg", "gif", "webp", "avif", "bmp"].contains(&ending.as_str()) {
        return None;
    }
    // Windows does not take these, and a name is never a folder.
    let stem: String = stem.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).take(MAX_FILE_NAME).collect();
    let stem = stem.trim_matches([' ', '.']);
    let device = stem.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let numbered = |s: &str| device.strip_prefix(s).is_some_and(|n| n.chars().count() == 1 && n.chars().all(|c| c.is_ascii_digit() || "¹²³".contains(c)));
    let taken = ["CON", "PRN", "AUX", "NUL"].contains(&device.as_str()) || numbered("COM") || numbered("LPT");
    let front = if taken || stem.is_empty() { "image" } else { "" };
    Some(format!("{front}{stem}.{ending}"))
}

/// What our addresses of pictures end with. It is another one in each run, so
/// no link in a message can have it.
fn mark() -> &'static str {
    static MARK: OnceLock<String> = OnceLock::new();
    MARK.get_or_init(|| format!("#ruscord-save-{:016x}", RandomState::new().hash_one(0u8)))
}

/// The address for a click, with the mark if it is a picture.
fn marked(url: &str) -> String {
    let url = url.split('#').next().unwrap_or(url);
    format!("{url}{}", picture_name(url).map_or("", |_| mark()))
}

impl Kit {
    /// A copy that Discord can free.
    unsafe fn string(&self, text: &str) -> Option<Text> {
        if text.is_empty() {
            return None;
        }
        let new = (self.alloc)(text.len(), 1);
        if new.is_null() {
            return None;
        }
        new.copy_from_nonoverlapping(text.as_ptr(), text.len());
        Some([text.len(), new as usize, text.len()])
    }

    unsafe fn line(&self, line: &Line, key: &str) -> El {
        let mut said = SmolStr::none();
        (self.new_text)(&mut said, line.text.as_ptr(), line.text.len());
        let new = (self.truncate)((self.min_w_0)((self.new)()));
        let new = (self.text)((self.text_color)((self.text_style)(new, SMALL), GREY), &mut said);
        let Some(address) = line.url.as_deref().and_then(|url| self.string(url)) else { return new };
        let new = (self.cursor_pointer)((self.id)(new, key.as_ptr(), key.len()));
        let mut message: Message = [0; 17];
        message[..2].copy_from_slice(&self.link);
        message[2..5].copy_from_slice(&address);
        (self.press)(new, &mut message)
    }

    unsafe fn column(&self) -> El {
        (self.full_width)((self.flex_col)((self.flex)((self.min_w_0)((self.new)()))))
    }

    /// Puts `lines` below what is in the column `all`.
    unsafe fn below(&self, mut all: El, lines: &[Line], message: u64) -> El {
        for (n, line) in lines.iter().enumerate() {
            let mut hasher = DefaultHasher::new();
            (message, n, &line.url).hash(&mut hasher);
            all = (self.child)(all, self.line(line, &format!("ruscord-details-{:016x}", hasher.finish())));
        }
        LINES.fetch_add(lines.len(), Ordering::Relaxed);
        all
    }
}

unsafe extern "C-unwind" fn attachments(message: u64, drawn: *const u8, env: usize) -> El {
    let original: Attachments = std::mem::transmute(ATTACHMENTS.load(Ordering::Acquire));
    let found = safely(|| {
        let (items, count) = list(drawn.as_ref()?, DRAWN_ITEMS)?;
        let lines = lines(items, count, ITEM, false);
        (!lines.is_empty()).then_some((KIT.get()?, lines))
    });
    let Some((kit, lines)) = found else { return original(message, drawn, env) };
    let add = |to: El| safely(|| Some(kit.below(to, &lines, message))).unwrap_or(to);
    if at::<usize>(drawn, DRAWN_FILES + 8) == 0 {
        let all = original(message, drawn, env);
        return if all.is_null() { all } else { add(all) };
    }
    // The cards of other files come below the pictures: each on their own, so
    // that the lines are between them. Discord only reads this.
    let part = |without: usize| {
        let mut copy = [0usize; DRAWN / 8];
        std::ptr::copy_nonoverlapping(drawn, copy.as_mut_ptr().cast(), DRAWN);
        copy[without / 8 + 1] = 0;
        original(message, copy.as_ptr().cast(), env)
    };
    let (pictures, files) = (part(DRAWN_FILES), part(DRAWN_ITEMS));
    match (pictures.is_null(), files.is_null()) {
        (true, _) => files,
        (_, true) => add(pictures),
        _ => (kit.child)((kit.child)(kit.column(), add(pictures)), files),
    }
}

/// The pictures of what a link shows.
unsafe fn linked(entry: *const u8) -> Option<Vec<Line>> {
    let data = at::<*const u8>(entry.as_ref()?, 8);
    data.as_ref()?;
    match *entry {
        PICTURE => Some(lines(data, 1, ITEM, false)),
        PREVIEW => {
            let hidden = at::<u8>(data, PREVIEW_SPOILER) != NOT_OBSCURED;
            // Several come instead of the one.
            if let Some((first, count)) = list(data, PREVIEW_MANY) {
                return Some(lines(first, count, PREVIEW_ITEM, hidden));
            }
            (at::<u32>(data, 0) != NO_ITEM).then(|| lines(data, 1, ITEM, hidden))
        }
        _ => None,
    }
}

unsafe extern "C-unwind" fn embed(message: usize, entry: *const u8, a3: usize, a4: usize) -> El {
    // Before the original, which may use it up.
    let found = safely(|| Some((KIT.get()?, linked(entry).filter(|l| LINKS.on() && !l.is_empty())?)));
    let original: Embed = std::mem::transmute(EMBED.load(Ordering::Acquire));
    let shown = original(message, entry, a3, a4);
    match found {
        Some((kit, lines)) if !shown.is_null() => {
            let all = (kit.child)(kit.column(), shown);
            safely(|| Some(kit.below(all, &lines, 0))).unwrap_or(all)
        }
        _ => shown,
    }
}

/// Discord opens a file's address, after a click on its card or on our line.
unsafe extern "C-unwind" fn open(url: *mut Text, window: *mut c_void, app: *mut c_void) -> usize {
    let save = safely(|| {
        let [_, start, len] = *url.as_ref()?;
        let address = text(start as *const u8, len)?.strip_suffix(mark())?;
        // From here on it is an address like any other.
        (*url)[2] = address.len();
        let kit = KIT.get()?;
        let name = picture_name(address).filter(|_| is_discords(address))?;
        let client = (kit.client)((kit.session)(window, app)).as_ref()?;
        let count = client.as_ref()?;
        let name = kit.string(&name)?;
        count.fetch_add(1, Ordering::Relaxed);
        Some((kit.save, SaveAs { name, client: *client }))
    });
    if let Some((save, mut to)) = save {
        SAVED.fetch_add(1, Ordering::Relaxed);
        return save(url, window, app, &mut to);
    }
    OPENED.fetch_add(1, Ordering::Relaxed);
    let original: Open = std::mem::transmute(OPEN.load(Ordering::Acquire));
    original(url, window, app)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::heap;
    use std::cell::RefCell;

    /// An element of the fakes. Never freed, as nothing here takes them down.
    #[derive(Default)]
    struct Fake {
        what: &'static str,
        id: String,
        text: String,
        look: (u16, u32),
        cut: bool,
        pointer: bool,
        click: Option<(usize, usize, String)>,
        children: Vec<El>,
    }

    unsafe fn fake<'a>(e: El) -> &'a mut Fake {
        &mut *(e as *mut Fake)
    }
    fn made(what: &'static str) -> El {
        Box::into_raw(Box::new(Fake { what, ..Fake::default() })).cast()
    }
    unsafe fn read(t: &Text) -> String {
        String::from_utf8(std::slice::from_raw_parts(t[1] as *const u8, t[2]).to_vec()).unwrap()
    }

    unsafe extern "C-unwind" fn new() -> El {
        made("new")
    }
    unsafe extern "C-unwind" fn same(e: El) -> El {
        e
    }
    unsafe extern "C-unwind" fn flex_col(e: El) -> El {
        fake(e).what = "column";
        e
    }
    unsafe extern "C-unwind" fn truncate(e: El) -> El {
        fake(e).cut = true;
        e
    }
    unsafe extern "C-unwind" fn pointer(e: El) -> El {
        fake(e).pointer = true;
        e
    }
    unsafe extern "C-unwind" fn id(e: El, start: *const u8, len: usize) -> El {
        fake(e).id = super::text(start, len).unwrap().to_owned();
        e
    }
    unsafe extern "C-unwind" fn text_style(e: El, style: u16) -> El {
        fake(e).look.0 = style;
        e
    }
    unsafe extern "C-unwind" fn text_color(e: El, color: u32) -> El {
        fake(e).look.1 = color;
        e
    }
    unsafe extern "C-unwind" fn text(e: El, said: *mut SmolStr) -> El {
        let [_, start, len] = *(said as *const Text);
        fake(e).text = super::text(start as *const u8, len).unwrap().to_owned();
        e
    }
    unsafe extern "C-unwind" fn child(e: El, c: El) -> El {
        assert!(!c.is_null(), "no element");
        fake(e).children.push(c);
        e
    }
    unsafe extern "C-unwind" fn new_text(out: *mut SmolStr, start: *const u8, len: usize) -> *mut SmolStr {
        let copy = super::text(start, len).unwrap().to_owned().leak();
        *(out as *mut Text) = [0x18, copy.as_ptr() as usize, len];
        out
    }
    unsafe extern "C-unwind" fn press(e: El, message: *mut Message) -> El {
        assert!(!fake(e).id.is_empty(), "a click needs an id");
        let m = message.read();
        let url = [m[2], m[3], m[4]];
        fake(e).click = Some((m[0], m[1], read(&url)));
        heap::drop_string(url.as_ptr().cast());
        e
    }
    unsafe extern "C-unwind" fn alloc(size: usize, align: usize) -> *mut u8 {
        heap::alloc(size, align)
    }

    /// Window, app, address, file name.
    type Took = (usize, usize, String, Option<String>);
    thread_local! {
        static TOOK: RefCell<Vec<Took>> = const { RefCell::new(Vec::new()) };
        static CLIENT: &'static (AtomicUsize, [*const AtomicUsize; 1]) = {
            let client: &'static mut (AtomicUsize, [*const AtomicUsize; 1]) = Box::leak(Box::new((AtomicUsize::new(1), [std::ptr::null()])));
            client.1[0] = &client.0;
            client
        };
    }
    unsafe extern "C-unwind" fn session(window: *mut c_void, app: *mut c_void) -> *const c_void {
        assert_eq!((window as usize, app as usize), (0x11, 0x22));
        0x33 as *const c_void
    }
    unsafe extern "C-unwind" fn client(session: *const c_void) -> *const *const AtomicUsize {
        assert_eq!(session as usize, 0x33);
        CLIENT.with(|c| c.1.as_ptr())
    }
    unsafe extern "C-unwind" fn fake_save(url: *mut Text, window: *mut c_void, app: *mut c_void, to: *mut SaveAs) -> usize {
        TOOK.with_borrow_mut(|t| t.push((window as usize, app as usize, read(&*url), Some(read(&(*to).name)))));
        assert_eq!((*to).client, CLIENT.with(|c| c.1[0]));
        (*(*to).client).fetch_sub(1, Ordering::Relaxed);
        heap::drop_string(url.cast());
        heap::drop_string((&raw const (*to).name).cast());
        1
    }
    unsafe extern "C-unwind" fn fake_open(url: *mut Text, window: *mut c_void, app: *mut c_void) -> usize {
        TOOK.with_borrow_mut(|t| t.push((window as usize, app as usize, read(&*url), None)));
        heap::drop_string(url.cast());
        2
    }
    unsafe extern "C-unwind" fn fake_build(out: *mut c_void, _: *const Given, a3: usize, a4: usize) -> *mut c_void {
        assert_eq!((a3, a4), (3, 4));
        out
    }
    /// As Discord: nothing, or a column with what there is.
    unsafe extern "C-unwind" fn fake_attachments(message: u64, drawn: *const u8, env: usize) -> El {
        assert_eq!((message, env), (77, 9));
        let [pictures, files] = [DRAWN_ITEMS, DRAWN_FILES].map(|o| at::<usize>(drawn, o + 8));
        if pictures + files == 0 {
            return std::ptr::null_mut();
        }
        let all = made("discord");
        if pictures > 0 {
            child(all, made("pictures"));
        }
        if files > 0 {
            child(all, made("files"));
        }
        all
    }
    unsafe extern "C-unwind" fn fake_embed(_: usize, entry: *const u8, a3: usize, a4: usize) -> El {
        assert_eq!((a3, a4), (3, 4));
        if *entry == 9 { std::ptr::null_mut() } else { made("embed") }
    }

    fn arm() {
        let kit = Kit {
            new, id, flex: same, flex_col, min_w_0: same, full_width: same, truncate, cursor_pointer: pointer, text_style, text_color, text, child,
            new_text, press, link: [0xAB, 1 << 63 | 0x36], alloc, session, client, save: fake_save,
        };
        let _ = KIT.set(kit);
        BUILD.store(fake_build as Build as usize, Ordering::Release);
        ATTACHMENTS.store(fake_attachments as Attachments as usize, Ordering::Release);
        EMBED.store(fake_embed as Embed as usize, Ordering::Release);
        OPEN.store(fake_open as Open as usize, Ordering::Release);
    }

    unsafe fn put<T>(block: &mut [u8], offset: usize, value: T) {
        assert!(offset + size_of::<T>() <= block.len());
        (block.as_mut_ptr().add(offset) as *mut T).write_unaligned(value);
    }

    fn counted_text(s: &str) -> [usize; 2] {
        let block = [&[0xEE; COUNTS][..], s.as_bytes()].concat().leak();
        [block.as_ptr() as usize, s.len()]
    }

    unsafe fn file(id: u64, name: &str, url: &str, size: u64, flags: u64) -> Vec<u8> {
        let mut file = vec![0; FILE];
        put(&mut file, FILE_ID, id);
        put(&mut file, FILE_NAME, counted_text(name));
        put(&mut file, FILE_URL, counted_text(url));
        put(&mut file, FILE_SIZE, size);
        put(&mut file, FILE_FLAGS, flags);
        file
    }

    unsafe fn note(files: &[Vec<u8>]) {
        let all = files.concat();
        let given = Given { _before: [0; 2], files: all.as_ptr(), count: files.len() };
        let out = 0x55 as *mut c_void;
        assert_eq!(build(out, &given, 3, 4), out);
    }

    /// A picture, of a file of the message if it has an id.
    unsafe fn item(id: Option<u64>, url: &str, size: Option<(u32, u32)>) -> Vec<u8> {
        let mut item = vec![0; ITEM];
        if let Some(id) = id {
            put(&mut item, 0, IS_FILE);
            put(&mut item, ITEM_ID, id);
        }
        put(&mut item, ITEM_URL, [url.len(), url.to_owned().leak().as_ptr() as usize, url.len()]);
        if let Some((w, h)) = size {
            put(&mut item, ITEM_NATURAL, [1u32, w, h]);
        }
        put(&mut item, ITEM_OBSCURE, NOT_OBSCURED);
        item
    }

    unsafe fn draw(items: &[Vec<u8>], files: usize) -> El {
        let all = items.concat();
        let mut drawn = vec![0; DRAWN];
        put(&mut drawn, DRAWN_ITEMS, [all.as_ptr() as usize, items.len()]);
        put(&mut drawn, DRAWN_FILES, [8, files]);
        attachments(77, drawn.as_ptr(), 9)
    }

    unsafe fn texts(e: El) -> Vec<&'static str> {
        fake(e).children.iter().map(|&c| if fake(c).text.is_empty() { fake(c).what } else { fake(c).text.as_str() }).collect()
    }

    const CAT: &str = "https://cdn.discordapp.com/attachments/1/2/cat.gif?ex=1&is=2&hm=3";

    #[test]
    fn a_picture_gets_a_line_with_what_is_known() {
        arm();
        unsafe {
            note(&[file(1001, "cat.gif", CAT, 2_202_009, 0)]);
            let all = draw(&[item(Some(1001), CAT, Some((498, 280)))], 0);
            assert_eq!(texts(all), ["pictures", "cat.gif · 498 × 280 · 2.1 MB"]);
            let line = fake(fake(all).children[1]);
            assert_eq!((line.look, line.cut, line.pointer), ((SMALL, GREY), true, true));
            assert_eq!(line.click, Some((0xAB, 0x8000_0000_0000_0036, format!("{CAT}{}", mark()))));
        }
        assert_eq!(heap::left(), 0);
    }

    #[test]
    fn several_pictures_get_a_line_each_above_the_other_files() {
        arm();
        unsafe {
            note(&[file(1011, "a.png", CAT, 1024, 0), file(1012, "b.mp4", "https://cdn.discordapp.com/attachments/1/2/b.mp4", 5000, 0)]);
            let items = [item(Some(1011), CAT, Some((1, 2))), item(Some(1012), "x", None)];
            let all = draw(&items, 2);
            assert_eq!(texts(all), ["discord", "discord"]);
            let [pictures, files] = fake(all).children[..] else { panic!() };
            assert_eq!(texts(pictures), ["pictures", "a.png · 1 × 2 · 1 KB", "b.mp4 · 4.9 KB"]);
            assert_eq!(texts(files), ["files"]);
            let [a, b] = [1, 2].map(|n| fake(fake(pictures).children[n]));
            assert_ne!(a.id, b.id);
            assert_eq!(b.click.as_ref().unwrap().2, "https://cdn.discordapp.com/attachments/1/2/b.mp4", "a video is opened, not saved as a picture");
            // The same again: a click needs the same id from one frame to the next.
            let again = draw(&items, 0);
            assert_eq!(fake(fake(again).children[1]).id, a.id);
        }
    }

    #[test]
    fn without_pictures_nothing_changes() {
        arm();
        unsafe {
            assert_eq!(texts(draw(&[], 2)), ["files"]);
            assert!(draw(&[], 0).is_null());
            // Neither name nor size: no empty line.
            assert_eq!(texts(draw(&[item(None, "nonsense", None)], 0)), ["pictures"]);
        }
    }

    #[test]
    fn a_hidden_picture_keeps_its_name() {
        arm();
        unsafe {
            note(&[file(1021, "SPOILER_end.png", CAT, 2048, SPOILER)]);
            assert_eq!(texts(draw(&[item(Some(1021), CAT, Some((3, 4)))], 0)), ["pictures", "3 × 4 · 2 KB"]);
            let mut obscured = item(None, CAT, Some((3, 4)));
            put(&mut obscured, ITEM_OBSCURE, 1u8);
            let all = draw(&[obscured], 0);
            assert_eq!(texts(all), ["pictures", "3 × 4"]);
            assert_eq!(fake(fake(all).children[1]).click, None);
        }
    }

    unsafe fn show(kind: u8, data: &[u8]) -> El {
        let mut entry = vec![0; 16];
        put(&mut entry, 0, kind);
        put(&mut entry, 8, data.as_ptr() as usize);
        embed(5, entry.as_ptr(), 3, 4)
    }

    #[test]
    fn linked_pictures_get_one_too() {
        arm();
        unsafe {
            let tenor = item(None, "https://media.tenor.com/abc/tenor.gif", Some((220, 100)));
            let all = show(PICTURE, &tenor);
            assert_eq!(texts(all), ["embed", "media.tenor.com · 220 × 100"]);
            assert_eq!(fake(fake(all).children[1]).click, None, "not on Discord's server");

            let mut preview = tenor.clone();
            preview.resize(0x990, 0);
            put(&mut preview, PREVIEW_SPOILER, NOT_OBSCURED);
            assert_eq!(texts(show(PREVIEW, &preview)), ["embed", "media.tenor.com · 220 × 100"]);
            let mut many = [item(None, "https://a.org/one.png", None), item(None, "https://a.org/two.png", None)];
            many.iter_mut().for_each(|m| m.resize(PREVIEW_ITEM, 0));
            let many = many.concat();
            put(&mut preview, PREVIEW_MANY, [many.as_ptr() as usize, 2]);
            assert_eq!(texts(show(PREVIEW, &preview)), ["embed", "one.png", "two.png"]);
            put(&mut preview, PREVIEW_MANY, [8usize, 0]);
            put(&mut preview, 0, NO_ITEM);
            // Nothing to say: Discord's own, as it is.
            assert_eq!(fake(show(PREVIEW, &preview)).what, "embed");
            assert_eq!(fake(show(2, &preview)).what, "embed");
            assert!(show(9, &preview).is_null());
        }
    }

    unsafe fn click(url: &str) -> (usize, Took) {
        let mut text = heap::string(url);
        let r = open(&mut text, 0x11 as *mut c_void, 0x22 as *mut c_void);
        (r, TOOK.take().pop().unwrap())
    }

    #[test]
    fn a_click_saves_a_picture_and_opens_the_rest() {
        arm();
        unsafe {
            assert_eq!(click(&marked(CAT)), (1, (0x11, 0x22, CAT.into(), Some("cat.gif".into()))));
            let video = "https://cdn.discordapp.com/attachments/1/2/b.mp4?ex=1";
            assert_eq!(click(&marked(video)), (2, (0x11, 0x22, video.into(), None)));
            // Discord's own cards, and somebody's guess at the mark.
            assert_eq!(click(CAT), (2, (0x11, 0x22, CAT.into(), None)));
            let guess = format!("{CAT}#ruscord-save");
            assert_eq!(click(&guess).1 .2, guess);
            // Never from elsewhere, and Discord does not get our mark.
            assert_eq!(click(&format!("https://a.org/x.png{}", mark())), (2, (0x11, 0x22, "https://a.org/x.png".into(), None)));
        }
        assert_eq!((heap::left(), CLIENT.with(|c| c.0.load(Ordering::Relaxed))), (0, 1));
    }

    #[test]
    fn a_name_comes_from_the_address_or_is_the_website() {
        let name = |url| name_of(url).unwrap();
        assert_eq!(name("https://i.imgur.com/AbC123.png?x=1"), "AbC123.png");
        assert_eq!(name("https://a.org/my%20cat%C3%A9.jpg#top"), "my caté.jpg");
        assert_eq!(name("https://media.giphy.com/media/xyz/giphy.gif"), "media.giphy.com");
        assert_eq!(name("https://i.ytimg.com/vi/xyz/maxresdefault.jpg"), "i.ytimg.com");
        assert_eq!(name("https://www.a.org/"), "a.org");
        assert_eq!(name("https://a.org/photos/12"), "a.org");
        assert_eq!(name("https://a.org/1.png"), "a.org");
        assert_eq!(name("https://images-ext-1.discordapp.net/external/KEY_-x/%3Fw%3D1/https/a.org/b/dog.webp?format=webp"), "dog.webp");
        assert_eq!(name("https://images-ext-1.discordapp.net/external/KEY/https/media.tenor.com/x/tenor.gif"), "media.tenor.com");
        assert_eq!(name_of("nonsense"), None);
        assert_eq!(unescaped("100%"), "100%");
        assert_eq!(unescaped("%é%2"), "%é%2");
    }

    #[test]
    fn long_names_keep_their_ending() {
        assert_eq!(shortened("cat.gif", 48), "cat.gif");
        let long = format!("{}-end.png", "é".repeat(100));
        let short = shortened(&long, 48);
        assert_eq!(short.chars().count(), 48);
        assert!(short.starts_with("éé") && short.ends_with("é-end.png") && short.contains('…'), "{short}");
        assert_eq!(shortened(&"x".repeat(100), 48).chars().count(), 48);
        assert_eq!(shortened(&format!("a.{}", "x".repeat(100)), 48).chars().count(), 48);
        assert_eq!(clean("a\u{202E}gnp.exe\n"), "agnp.exe");
    }

    #[test]
    fn sizes_are_written_short() {
        let all = [0, 1023, 1024, 1536, 1_048_575, 1_048_576, 2_202_009, 5 << 30];
        assert_eq!(all.map(bytes), ["0 B", "1023 B", "1 KB", "1.5 KB", "1 MB", "1 MB", "2.1 MB", "5 GB"]);
    }

    #[test]
    fn only_discords_own_servers_count() {
        for yes in [CAT, "https://media.discordapp.net/attachments/1/2/a.png", "https://images-ext-2.discordapp.net/external/K/https/a.org/b.png"] {
            assert!(is_discords(yes), "{yes}");
        }
        for no in [
            "http://cdn.discordapp.com/a.png", "https://cdn.discordapp.com.a.org/a.png", "https://cdn.discordapp.com@a.org/a.png",
            "https://images-ext-1.a.org/.discordapp.net/a.png", "https://images-ext-x.discordapp.net/a.png", "https://a.org/cdn.discordapp.com/a.png",
        ] {
            assert!(!is_discords(no), "{no}");
        }
    }

    #[test]
    fn a_saved_file_has_a_name_that_windows_takes() {
        let name = |last: &str| picture_name(&format!("https://cdn.discordapp.com/attachments/1/2/{last}"));
        assert_eq!(name("cat.PNG").unwrap(), "cat.png");
        assert_eq!(name("a%3Ab%5C..%5Cc%2Fd.png").unwrap(), "a_b_.._c_d.png");
        assert_eq!(name("..%2F..%2Fx.gif").unwrap(), "_.._x.gif");
        assert_eq!(name(".png").unwrap(), "image.png");
        assert_eq!(name("con.png").unwrap(), "imagecon.png");
        assert_eq!(name("com1.x.png").unwrap(), "imagecom1.x.png");
        assert_eq!(name(&format!("{}.png", "x".repeat(500))).unwrap().len(), MAX_FILE_NAME + 4);
        for other in ["a.exe", "a.svg", "a.mp4", "png", "a.png.exe"] {
            assert_eq!(name(other), None, "{other}");
        }
    }

    #[test]
    fn only_so_many_files_are_remembered() {
        let mut files = Files::default();
        let known = Known { name: "a".into(), url: "b".into(), size: 1, spoiler: false };
        (0..MAX_FILES as u64 + 5).for_each(|id| files.note(id, known.clone()));
        files.note(MAX_FILES as u64, known);
        assert_eq!((files.of.len(), files.order.len()), (MAX_FILES, MAX_FILES));
        assert!(!files.of.contains_key(&4) && files.of.contains_key(&5));
    }
}
