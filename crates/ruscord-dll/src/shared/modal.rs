//! A window inside Discord, made by its own dialog code: dimmed background,
//! panel, title with an X; Esc and a click outside close it.
//!
//! ```ignore
//! needs: the entries of modal::NEEDS,
//! // in `start`:
//! modal::init(host)?;
//! // in a menu's action or another click, which know the window and the app:
//! modal::open(click.window, click.app, Window::new("server-info", "Server Info", Size::Large, content));
//!
//! struct Info { name: String }
//! impl Content for Info {
//!     fn draw(&mut self, d: &Draw) -> El {
//!         let more = d.button("More", Kind::Main, [MORE, 0]);
//!         d.column(16.0, vec![d.text(Style::BodyMedium, Color::Default, &self.name), more])
//!     }
//!     fn on(&mut self, event: Event, _: &Place) -> After {
//!         match event {
//!             Event::Click([MORE, _]) => After::Redraw,
//!             _ => After::Nothing,
//!         }
//!     }
//! }
//! ```
//!
//! `draw` runs at every drawing, so it only draws. Read Discord's state before
//! opening, or in `on`: while it draws, Discord may hold the lock. Two things
//! to click in one window need different data, or Discord mixes them up.
//!
//! What other pieces draw, such as text fields and the settings' switches,
//! sends messages of its own. Give the window what understands them with
//! `reading(..)`. Discord's dialogs end the program at a message they do not
//! know. So one that nobody reads is left out here, and a hook in front of all
//! dialogs drops what came another way. All of this is for the UI thread only.
//!
//! What a text field of `field.rs` sends, all through the window's map: each
//! change, however it came about (typing, pasting), and clearing it by its X
//! or Esc. It has places for messages at Enter, focus and its loss, which stay
//! empty, so Enter, Shift+Enter, Tab and leaving it send nothing.

pub mod outside;

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect;

use crate::host::Host;
use crate::log;
pub use crate::settings::draw::El;
use crate::settings::draw::SmolStr;
use crate::settings::message::{Message, VTable};
use crate::shared::icon::{Icon, PutIcon};
use crate::shared::later;

/// What a plugin that uses this lists in its `needs`.
/// Without modal.receive, which `init` hooks and checks: the settings may have
/// done so already, and then a plugin that lists it would not start.
pub const NEEDS: &[&str] = &[
    "modal.host", "modal.drop_host", "modal.new", "modal.open", "modal.close", "modal.entity", "modal.alloc", "modal.picture",
    "modal.add_picture", "modal.items_center", "modal.justify_center", "modal.width", "modal.height", "modal.full_width",
    "kit.padding", "kit.rounded", "modal.map_clicks", "history.bg", "history.new_text", "app.notify", "kit.new", "kit.flex",
    "kit.flex_col", "kit.px", "kit.gap", "kit.text_style", "kit.text_color", "kit.text", "kit.child", "kit.id", "kit.min_w_0",
    "kit.flex_none", "look.press", "kit.cursor_pointer",
];

/// What a window shows, and what it does when used.
pub trait Content {
    /// Gives an element made with `d`. Each drawing uses it up.
    fn draw(&mut self, d: &Draw) -> El;
    fn on(&mut self, event: Event, place: &Place) -> After;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The data that was given to `press`, `button` or `tabs`.
    Click([u64; 2]),
    /// The number of a text field, and all of its new text.
    Text(u8, String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum After {
    Nothing,
    Redraw,
    Close,
}

/// Where something happened, as Discord's functions want it. Discord does not
/// tell a dialog which window it is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub app: *mut c_void,
}

/// How wide the window is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Size {
    /// 400
    Small = 0,
    /// 480
    Medium,
    /// 680
    Large,
    /// 960
    Wide,
}

/// Makes an event of a message from inside the window that is not one of its
/// own clicks. It only borrows the message.
pub type Read = unsafe fn(*const Message, *const VTable) -> Option<Event>;

pub struct Window {
    id: &'static str,
    title: String,
    size: Size,
    read: Option<Read>,
    header: bool,
    /// Whether `Draw::two_columns` is all that it shows.
    columns: bool,
    /// The most it is high; `None` for Discord's own 720.
    height: Option<f32>,
    content: Box<dyn Content>,
}

impl Window {
    /// `id` tells the windows apart.
    pub fn new(id: &'static str, title: impl Into<String>, size: Size, content: impl Content + 'static) -> Window {
        Window { id, title: title.into(), size, read: None, header: true, columns: false, height: None, content: Box::new(content) }
    }

    /// For a content that is `Draw::two_columns`: each of them scrolls, and
    /// not the whole window.
    pub fn with_columns(self) -> Window {
        Window { columns: true, ..self }
    }

    /// At most so high, and never more than 80 % of Discord's window, as it is
    /// when this one opens.
    pub fn at_most(self, height: f32) -> Window {
        Window { height: Some(height), ..self }
    }

    /// Without the title and Discord's X: the content starts at the top and
    /// must draw `Draw::x`. If that gives nothing, Discord's header stays.
    pub fn without_header(self) -> Window {
        Window { header: false, ..self }
    }

    #[cfg(test)]
    pub(crate) fn title(&self) -> &str {
        &self.title
    }

    pub fn reading(self, read: Read) -> Window {
        Window { read: Some(read), ..self }
    }
}

/// Discord's text styles, by their place in its table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Style {
    /// 16 high
    Heading = 0x02,
    /// 20 high
    Title = 0x06,
    /// 24 high
    BigTitle = 0x08,
    /// 12 high
    Tiny = 0x0C,
    TinyMedium = 0x0D,
    /// 14 high
    Small = 0x0F,
    SmallMedium = 0x10,
    SmallBold = 0x11,
    /// 16 high
    Body = 0x12,
    BodyMedium = 0x13,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    Default,
    Strong,
    Muted,
    /// Between the default and the muted one.
    Subtle,
    Link,
    /// Discord's blue, as text and below an open tab.
    Brand,
    Mention,
    /// Behind a mention.
    MentionBack,
    /// Around and between things.
    Line,
    ThickLine,
    Card,
    /// Below something chosen.
    Chosen,
    /// Below what the pointer is on.
    Pointed,
    /// Of an icon that is not important.
    Faint,
    /// Of a scrollbar, the part that moves.
    Thumb,
    Tab,
    OpenTab,
    Good,
    Bad,
    MainButton,
    MainButtonText,
    Button,
    ButtonText,
    /// `0xRRGGBB`
    Own(u32),
}

const COLORS: [(Color, &str); 23] = [
    (Color::Default, "theme.text_default"),
    (Color::Strong, "theme.text_strong"),
    (Color::Muted, "theme.text_muted"),
    (Color::Link, "theme.text_link"),
    (Color::Line, "theme.border_subtle"),
    (Color::ThickLine, "theme.background_mod_normal"),
    (Color::Card, "theme.card_background"),
    (Color::Chosen, "theme.background_mod_strong"),
    (Color::Tab, "theme.interactive_icon_default"),
    (Color::OpenTab, "theme.interactive_icon_active"),
    (Color::Good, "theme.status_positive"),
    (Color::Bad, "theme.status_danger"),
    (Color::MainButton, "theme.primary_background"),
    (Color::MainButtonText, "theme.primary_text"),
    (Color::Button, "theme.secondary_background"),
    (Color::ButtonText, "theme.secondary_text"),
    (Color::Subtle, "theme.text_subtle"),
    (Color::Brand, "theme.text_brand"),
    (Color::Mention, "theme.mention_foreground"),
    (Color::MentionBack, "theme.mention_background"),
    (Color::Pointed, "theme.background_mod_subtle"),
    (Color::Faint, "theme.interactive_muted"),
    (Color::Thumb, "theme.scrollbar_thin_thumb"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Blue. One in a window.
    Main,
    Other,
}

type Plain = unsafe extern "C-unwind" fn(El) -> El;
type Pixels = unsafe extern "C-unwind" fn(El, f32) -> El;
type Tint = unsafe extern "C-unwind" fn(El, u32) -> El;
/// Discord's layer for dialogs in a window, behind a word that is 1 if there
/// is one.
type Layer = [u64; 0x60 / 8];
/// More than a dialog and a picture need; `init` checks it.
type Dialog = [u64; 0x1000 / 8];
type Picture = [u64; 0x200 / 8];
/// `Rc<dyn ..>`: the counters with the value, and the vtable.
type Shared = (*const c_void, *const c_void);

struct Discord {
    host: unsafe extern "C-unwind" fn(*mut Layer, *mut c_void, *mut c_void) -> *mut Layer,
    drop_host: unsafe extern "C-unwind" fn(*mut u64),
    /// Out, the id, the title, which is moved out, what draws, what gets the
    /// clicks.
    new: unsafe extern "C-unwind" fn(*mut Dialog, *const u8, usize, *mut SmolStr, *const Handler, *const Vtable, *const Handler, *const Vtable) -> *mut Dialog,
    /// Moves the dialog out.
    open: unsafe extern "C-unwind" fn(*const u64, *const u8, usize, *mut Dialog, *mut c_void),
    close: unsafe extern "C-unwind" fn(*const u64, *const u8, usize, u8, *mut c_void),
    /// Rust's own calling convention: the number, 0 for none, in eax and the
    /// version in edx.
    entity: unsafe fn(*const u64, *const u8, usize, *mut c_void) -> (u32, u32),
    notify: unsafe extern "C-unwind" fn(*mut c_void, u32, u32),
    alloc: unsafe extern "C-unwind" fn(usize, usize) -> *mut u8,
    /// Out, the address, the width and the height.
    picture: unsafe extern "C-unwind" fn(*mut Picture, *const u8, usize, f32, f32) -> *mut Picture,
    /// Moves the picture out.
    add_picture: unsafe extern "C-unwind" fn(El, *mut Picture) -> El,
    map_clicks: unsafe extern "C-unwind" fn(*const Shared, El) -> El,
    new_text: unsafe extern "C-unwind" fn(*mut SmolStr, *const u8, usize) -> *mut SmolStr,
    el: unsafe extern "C-unwind" fn() -> El,
    px: unsafe extern "C-unwind" fn(u8) -> f32,
    text_style: unsafe extern "C-unwind" fn(El, u16) -> El,
    text_color: Tint,
    text: unsafe extern "C-unwind" fn(El, *mut SmolStr) -> El,
    child: unsafe extern "C-unwind" fn(El, El) -> El,
    id: unsafe extern "C-unwind" fn(El, *const u8, usize) -> El,
    /// A click, or Enter and Space on it.
    on_click: unsafe extern "C-unwind" fn(El, *const Act, *const c_void) -> El,
    background: Tint,
    flex: Plain,
    flex_col: Plain,
    min_w_0: Plain,
    flex_none: Plain,
    cursor_pointer: Plain,
    items_center: Plain,
    justify_center: Plain,
    full_width: Plain,
    gap: Pixels,
    width: Pixels,
    height: Pixels,
    padding: Pixels,
    rounded: Pixels,
    /// The vtable of a click.
    act: usize,
    /// The id of the only type that a dialog accepts in the end.
    event_id: usize,
    /// Where a dialog has its size.
    size: usize,
    /// Where a picture has the radius of its corners.
    radius: usize,
    /// As in `COLORS`.
    colors: [usize; COLORS.len()],
    bare: Option<Bare>,
    /// Where a dialog has the most it may be high, as an `Option<f32>`.
    max_height: Option<usize>,
    /// Without it, a slider only has marks to click.
    slides: Option<Slides>,
    /// Without it, a window with columns scrolls as a whole.
    scrolls: Option<Scrolls>,
    /// Each of these only makes a window look better.
    hover: Option<Hover>,
    one_line: Option<Plain>,
    border: Option<(Pixels, Tint)>,
    tooltip: Option<Tooltip>,
    icon: Option<PutIcon>,
}

/// The element, which needs an id, the text, which is moved out, and three
/// that are 0.
type Tooltip = unsafe extern "C-unwind" fn(El, *mut SmolStr, usize, usize, usize) -> El;

/// What gives an element another background while the pointer is on it, in the
/// steps of Discord's own, which knows only one colour.
#[derive(Clone, Copy)]
pub struct Hover {
    fields: unsafe extern "C-unwind" fn(*mut El) -> *mut c_void,
    /// Writes a style with nothing in it.
    style: unsafe extern "C-unwind" fn(*mut Look) -> *mut Look,
    /// Out, and the style, which is moved out.
    tint: unsafe extern "C-unwind" fn(*mut Look, *mut Look, u32) -> *mut Look,
    /// As `tint`, for a line below the text.
    underline: Option<unsafe extern "C-unwind" fn(*mut Look, *mut Look) -> *mut Look>,
    /// Moves the style out.
    set: unsafe extern "C-unwind" fn(*mut c_void, *mut Look),
}

/// More than a style needs; `init` checks it.
type Look = [u64; 0x400 / 8];

/// What lets a part of a window scroll instead of all of it.
#[derive(Clone, Copy)]
struct Scrolls {
    /// Where a dialog says how its body is drawn.
    mode: usize,
    /// The element needs an id. Two switches, which are 0 in Discord's own
    /// calendar.
    scroll_y: unsafe extern "C-unwind" fn(El, u8, u8) -> El,
    min_height: Pixels,
    /// Without it, nothing shows how far they are scrolled.
    bars: Option<Bars>,
}

/// What Discord keeps for an area that scrolls, as an `RcBox` of a `RefCell`.
#[derive(Clone, Copy)]
struct Bars {
    /// Gives one count.
    new: unsafe extern "C-unwind" fn() -> *mut u8,
    /// Takes one count.
    track: unsafe extern "C-unwind" fn(El, *mut u8) -> El,
    /// Where it has another such box with only the offset, and where in that
    /// the vertical one is. Below 0 if it is scrolled.
    offset: usize,
    offset_y: usize,
    /// Left, top, width and height of the area, as it was last drawn.
    bounds: usize,
    /// How far it can be scrolled, to the side and down.
    max: usize,
}

/// Between the counters and the value: how often a `RefCell` is borrowed,
/// below 0 if to be changed.
const BORROWED: usize = 0x10;

/// What one area is scrolled with. The count that Discord gave is ours and
/// never given up, so one that nobody else has is used again.
struct Scroll(*mut u8);

impl Scroll {
    unsafe fn new(bars: &Bars) -> Option<Scroll> {
        thread_local!(static ALL: RefCell<Vec<*mut u8>> = const { RefCell::new(Vec::new()) });
        let strong = |at: *mut u8| at.cast::<usize>();
        let at = match ALL.with_borrow(|all| all.iter().find(|at| strong(**at).read() == 1).copied()) {
            Some(free) => free,
            None => {
                let new = (bars.new)();
                if new.is_null() {
                    return None;
                }
                ALL.with_borrow_mut(|all| all.push(new));
                new
            }
        };
        strong(at).write(strong(at).read() + 1);
        let new = Scroll(at);
        new.to_top(bars);
        Some(new)
    }

    /// With one more count, which goes to Discord.
    unsafe fn hand_over(&self) -> *mut u8 {
        let strong = self.0.cast::<usize>();
        strong.write(strong.read() + 1);
        self.0
    }

    unsafe fn borrowed(at: *mut u8) -> isize {
        at.add(BORROWED).cast::<isize>().read()
    }

    /// The box with the offset.
    unsafe fn offset(&self, bars: &Bars) -> *mut u8 {
        self.0.add(bars.offset).cast::<*mut u8>().read()
    }

    /// The height of the area, how far it can be scrolled down, and how far it
    /// is. All 0 if that is not known.
    unsafe fn seen(&self, bars: &Bars) -> [f32; 3] {
        let offset = self.offset(bars);
        if Self::borrowed(self.0) < 0 || Self::borrowed(offset) < 0 {
            return [0.0; 3];
        }
        let at = |of: *mut u8, field: usize| of.add(field).cast::<f32>().read();
        [at(self.0, bars.bounds + 12), at(self.0, bars.max + 4), -at(offset, bars.offset_y)]
    }

    /// For another content, of which nothing is known yet.
    unsafe fn to_top(&self, bars: &Bars) {
        let offset = self.offset(bars);
        if Self::borrowed(self.0) == 0 && Self::borrowed(offset) == 0 {
            offset.add(bars.offset_y).cast::<f32>().write(0.0);
            self.0.add(bars.max).cast::<[f32; 2]>().write([0.0; 2]);
        }
    }
}

impl Drop for Scroll {
    fn drop(&mut self) {
        let strong = self.0.cast::<usize>();
        // SAFETY: the box is never freed, as one count stays.
        unsafe { strong.write(strong.read() - 1) };
    }
}

/// How far the two columns of an open window are scrolled.
struct Scrolled {
    bars: Bars,
    columns: [Scroll; 2],
    /// What the right column belongs to.
    of: Cell<Option<usize>>,
    /// Height and way of each when they were last drawn. Discord only knows
    /// them afterwards, so after a change the window is drawn once more.
    known: Cell<[[f32; 2]; 2]>,
    again: Cell<bool>,
}

impl Scrolled {
    unsafe fn new(bars: Bars) -> Option<Scrolled> {
        let columns = [Scroll::new(&bars)?, Scroll::new(&bars)?];
        Some(Scrolled { bars, columns, of: Cell::new(None), known: Cell::default(), again: Cell::new(false) })
    }

    /// Before the columns are drawn: height, way and offset of each.
    unsafe fn look(&self, of: usize) -> [[f32; 3]; 2] {
        let other = self.of.replace(Some(of)) != Some(of);
        if other {
            self.columns[1].to_top(&self.bars);
        }
        let seen = [0, 1].map(|n| self.columns[n].seen(&self.bars));
        let known = seen.map(|[height, way, _]| [height, way]);
        self.again.set(self.known.replace(known) != known || other);
        seen
    }
}

/// Where the thumb of a scrollbar starts and how high it is, if there is
/// anything to scroll.
fn thumb([height, way, offset]: [f32; 3], least: f32) -> Option<[f32; 2]> {
    if ![height, way, offset].iter().all(|v| v.is_finite()) || height <= least || way < 1.0 {
        return None;
    }
    let long = (height * height / (height + way)).max(least);
    Some([(offset / way).clamp(0.0, 1.0) * (height - long), long])
}

/// A dialog's body without scrolling and without room around it.
const RAW: u8 = 2;

/// For windows without a header.
#[derive(Clone, Copy)]
struct Bare {
    /// Where a dialog has the switch for it.
    no_header: usize,
    icon: PutIcon,
}

/// What makes an element tell where it is dragged to, as in Discord's sliders.
/// The element needs an id.
struct Slides {
    on_drag: Plain,
    on_bounds: Plain,
    /// Sliders do without it.
    on_hover: Option<Plain>,
    /// The vtable of what it says.
    event: usize,
}

static DISCORD: OnceLock<Discord> = OnceLock::new();

/// Only from a plugin's `start`; any number of plugins may call it.
pub fn init(host: &Host) -> Result<(), String> {
    let at = |name: &str| host.constant(name).map(|at| at as usize);
    let mut colors = [0; COLORS.len()];
    for (offset, (_, name)) in colors.iter_mut().zip(COLORS) {
        *offset = at(name)?;
    }
    let (size, view, radius, picture) = (at("modal.size")?, at("modal.view_size")?, at("modal.picture_radius")?, at("modal.picture_size")?);
    if size >= view || view > size_of::<Dialog>() || radius + 4 > picture || picture > size_of::<Picture>() {
        return Err("Discord's dialogs are not as expected".into());
    }
    let bare = || {
        let no_header = at("modal.no_header").ok().filter(|&at| at < size)?;
        at("icon.XLarge").ok()?;
        // SAFETY: the type is that of the function.
        Some(Bare { no_header, icon: unsafe { host.call("presence.icon") }.ok()? })
    };
    let scrolls = || {
        let mode = at("modal.body_mode").ok().filter(|&at| at < size)?;
        // SAFETY: the types are those of the functions.
        let bars = || unsafe {
            Some(Bars {
                new: host.call("modal.new_scroll").ok()?,
                track: host.call("modal.track_scroll").ok()?,
                offset: at("modal.scroll_offset").ok()?,
                offset_y: at("modal.scroll_offset_y").ok()?,
                bounds: at("modal.scroll_bounds").ok()?,
                max: at("modal.scroll_max").ok()?,
            })
        };
        // SAFETY: as above.
        unsafe { Some(Scrolls { mode, scroll_y: host.call("modal.scroll_y").ok()?, min_height: host.call("kit.min_height").ok()?, bars: bars() }) }
    };
    // SAFETY: the types are those of the functions.
    let border = unsafe { host.call("kit.border_width").ok().zip(host.call("look.border_color").ok()) };
    let icons = ["XLarge", "CheckmarkLarge", "Crown", "CircleInformation"].iter().all(|name| at(&format!("icon.{name}")).is_ok());
    // SAFETY: the types are those of the functions.
    let discord = unsafe {
        Discord {
            host: host.call("modal.host")?,
            drop_host: host.call("modal.drop_host")?,
            new: host.call("modal.new")?,
            open: host.call("modal.open")?,
            close: host.call("modal.close")?,
            entity: host.call("modal.entity")?,
            notify: host.call("app.notify")?,
            alloc: host.call("modal.alloc")?,
            picture: host.call("modal.picture")?,
            add_picture: host.call("modal.add_picture")?,
            map_clicks: host.call("modal.map_clicks")?,
            new_text: host.call("history.new_text")?,
            el: host.call("kit.new")?,
            px: host.call("kit.px")?,
            text_style: host.call("kit.text_style")?,
            text_color: host.call("kit.text_color")?,
            text: host.call("kit.text")?,
            child: host.call("kit.child")?,
            id: host.call("kit.id")?,
            on_click: host.call("look.press")?,
            background: host.call("history.bg")?,
            flex: host.call("kit.flex")?,
            flex_col: host.call("kit.flex_col")?,
            min_w_0: host.call("kit.min_w_0")?,
            flex_none: host.call("kit.flex_none")?,
            cursor_pointer: host.call("kit.cursor_pointer")?,
            items_center: host.call("modal.items_center")?,
            justify_center: host.call("modal.justify_center")?,
            full_width: host.call("modal.full_width")?,
            gap: host.call("kit.gap")?,
            width: host.call("modal.width")?,
            height: host.call("modal.height")?,
            padding: host.call("kit.padding")?,
            rounded: host.call("kit.rounded")?,
            act: host.base + at("modal.act")?,
            event_id: host.base + at("modal.event_id")?,
            size,
            radius,
            colors,
            bare: bare(),
            max_height: at("modal.max_height").ok().filter(|&at| at + 8 <= size),
            slides: Slides::of(host).ok(),
            scrolls: scrolls(),
            hover: Hover::load(host).ok(),
            one_line: host.call("lists.truncate").ok(),
            border,
            tooltip: host.call("format-bar.tooltip").ok(),
            icon: host.call("presence.icon").ok().filter(|_| icons),
        }
    };
    let _ = DISCORD.set(discord);
    guard(host)
}

/// The window's view, the message, and two more that only Discord knows.
type Receive = unsafe extern "C-unwind" fn(*mut c_void, *const Shared, *mut c_void, *mut c_void) -> usize;
static RECEIVE: AtomicUsize = AtomicUsize::new(0);

/// Puts `received` in front of Discord's, once.
fn guard(host: &Host) -> Result<(), String> {
    static DONE: Mutex<bool> = Mutex::new(false);
    let mut done = DONE.lock().unwrap_or_else(PoisonError::into_inner);
    if !*done {
        // SAFETY: the type is that of the function, and plugins start before
        // Discord's own code. The hook stays in.
        unsafe { host.hook("modal.receive", received as Receive as usize, &RECEIVE) }?;
        *done = true;
    }
    Ok(())
}

/// Every message on its way to a dialog, ours or Discord's own. It is only
/// borrowed, so one that would end the program can simply be dropped.
///
/// It is also the net below `acted`: a window of ours that was asked to close
/// and is still open afterwards is closed here, without what `acted` was given.
unsafe extern "C-unwind" fn received(view: *mut c_void, message: *const Shared, window: *mut c_void, app: *mut c_void) -> usize {
    let known = DISCORD.get().is_none_or(|d| type_of((*message).1) == *(d.event_id as *const [u8; 16]));
    if !known {
        log::append("modal: a message that would have ended Discord was dropped");
        return 0;
    }
    let ours = safely("a message", || ours(view, app));
    let closes = ours.is_some() && asks_to_close(*message);
    if let Some(handler) = ours {
        handler.heard(closes);
    }
    let original: Receive = std::mem::transmute(RECEIVE.load(Ordering::Acquire));
    let result = original(view, message, window, app);
    if let (Some(handler), Some(d), true) = (ours, DISCORD.get(), closes) {
        if safely("a message", || is_open(d, handler, app)).is_some() {
            log::append("modal: the window did not close by itself, so it is closed from outside");
            shut(d, &handler.inner, 1, app);
        }
    }
    result
}

/// The open window of ours that a message goes to. What Discord calls with it
/// begins with the number and the version of the dialog.
unsafe fn ours(view: *const c_void, app: *mut c_void) -> Option<&'static Handler> {
    let d = DISCORD.get()?;
    let all: Vec<&'static Handler> = WINDOWS.with_borrow(|all| all.iter().filter(|h| h.strong.get() > 1).copied().collect());
    if all.is_empty() {
        return None;
    }
    let to = (view as *const (u32, u32)).read();
    all.into_iter().find(|h| is_open(d, h, app) == Some(to))
}

/// The number and the version of the handler's dialog, if it is open and not
/// about to disappear.
unsafe fn is_open(d: &Discord, handler: &Handler, app: *mut c_void) -> Option<(u32, u32)> {
    let (key, layer) = handler.inner.try_borrow().ok().and_then(|i| Some((i.key, i.layer.as_ref()?.0)))?;
    Some((d.entity)(&layer[1], key.as_ptr(), key.len(), app)).filter(|found| found.0 != 0)
}

/// Whether Discord's message is its own X, Esc or a click outside.
unsafe fn asks_to_close((message, table): Shared) -> bool {
    // The value stands behind the two counters, at its own alignment.
    let align = (table as *const usize).add(2).read();
    let said = (message as *const u8).add(COUNTERS.next_multiple_of(align.max(1)));
    match (said as *const u64).read() {
        CLOSE => true,
        BUTTON => bytes(said.add(8)) == Some(X),
        _ => false,
    }
}

/// Discord's click in a dialog, behind the counters of an `Rc`.
#[repr(C)]
struct Act {
    /// Discord counts without atomics, and only on its UI thread.
    strong: Cell<usize>,
    weak: Cell<usize>,
    said: Said,
}

type Said = [u64; 6];
/// The first word of a click on a button, whose id follows, and of one that
/// closes, whose byte follows.
const BUTTON: u64 = 1 << 63;
const CLOSE: u64 = BUTTON | 3;
/// The id of Discord's own X.
const X: &[u8] = b"close";
const OURS: &str = "ruscord:";
/// A click that does nothing, and the one that brings an event along.
const NOTHING: &str = "ruscord:-";
const BROUGHT: &str = "ruscord:+";

impl Act {
    /// Never freed: Discord's allocator does not know it.
    fn on(id: &str) -> &'static Act {
        let mut said = [0u8; 48];
        said[..8].copy_from_slice(&BUTTON.to_le_bytes());
        // A short text stands in the string itself, after its length.
        assert!(id.len() <= 0x17);
        said[8] = id.len() as u8;
        said[9..9 + id.len()].copy_from_slice(id.as_bytes());
        // SAFETY: plain bytes.
        let said = unsafe { std::mem::transmute::<[u8; 48], Said>(said) };
        Box::leak(Box::new(Act { strong: Cell::new(1), weak: Cell::new(1), said }))
    }

    /// For a Discord function that takes over one count. The first is ours, so
    /// it never gets to 0.
    fn hand_over(&'static self) -> *const Act {
        self.strong.set(self.strong.get() + 1);
        self
    }
}

/// There is one click for each data, however often it is drawn.
#[derive(Clone, Copy)]
struct Known {
    data: [u64; 2],
    id: &'static str,
    act: &'static Act,
}

thread_local! {
    static ONES: [&'static Act; 2] = [Act::on(NOTHING), Act::on(BROUGHT)];
    static CLICKS: RefCell<Vec<Known>> = const { RefCell::new(Vec::new()) };
    static WINDOWS: RefCell<Vec<&'static Handler>> = const { RefCell::new(Vec::new()) };
}

fn click_with(data: [u64; 2]) -> Known {
    CLICKS.with_borrow_mut(|all| {
        if let Some(known) = all.iter().find(|k| k.data == data) {
            return *known;
        }
        let id: &'static str = Box::leak(format!("{OURS}{}", all.len()).into());
        let new = Known { data, id, act: Act::on(id) };
        all.push(new);
        new
    })
}

fn data_of(id: &[u8]) -> Option<[u64; 2]> {
    let number: usize = std::str::from_utf8(id).ok()?.strip_prefix(OURS)?.parse().ok()?;
    CLICKS.with_borrow(|all| all.get(number).map(|k| k.data))
}

/// The bytes of one of Discord's strings.
unsafe fn bytes<'a>(at: *const u8) -> Option<&'a [u8]> {
    let word = |n: usize| (at.add(n * 8) as *const usize).read();
    match *at {
        len @ 0..=0x17 => Some(std::slice::from_raw_parts(at.add(1), len as usize)),
        0x18 if word(1) != 0 => Some(std::slice::from_raw_parts(word(1) as *const u8, word(2))),
        // Behind its two counters.
        0x19 if word(1) != 0 => Some(std::slice::from_raw_parts((word(1) + 16) as *const u8, word(2))),
        _ => None,
    }
}

struct Inner {
    /// Discord's name for the dialog.
    key: &'static str,
    read: Option<Read>,
    content: Box<dyn Content>,
    /// Whether the dialog's body is `RAW`.
    raw: bool,
    scrolled: Option<Scrolled>,
    /// The dialog's number and version, to draw it again.
    view: Option<(u32, u32)>,
    /// On its way from `mapped` to `acted`.
    brought: Option<Event>,
    /// Discord gives a dialog's handler no window, so its own handlers keep the
    /// layer from the opening too. `None` once the window is closed.
    layer: Option<Held>,
    app: *mut c_void,
}

/// A layer that `modal.host` gave, and that is given back when dropped. Only
/// on the UI thread.
struct Held(Layer);

impl Drop for Held {
    fn drop(&mut self) {
        if let Some(d) = DISCORD.get() {
            // SAFETY: there is one, as `held` made it, and nobody else drops it.
            unsafe { (d.drop_host)(&mut self.0[1]) };
        }
    }
}

unsafe fn held(d: &Discord, window: *mut c_void, app: *mut c_void) -> Option<Held> {
    let mut layer: Layer = [0; 0x60 / 8];
    (d.host)(&mut layer, window, app);
    (layer[0] as u32 == 1).then(|| Held(layer))
}

/// What Discord holds for a window, as an `RcBox`.
#[repr(C)]
struct Handler {
    strong: Cell<usize>,
    weak: Cell<usize>,
    inner: RefCell<Inner>,
    /// How many messages the window has got since it was opened.
    heard: Cell<u32>,
}

/// So many messages of a window are logged, as typing sends one for each key.
const LOGGED: u32 = 20;

/// From the counters to the value.
const COUNTERS: usize = 0x10;

impl Handler {
    /// With two counts for Discord. One more is ours and never given up, so
    /// Discord never frees memory its allocator does not know. When only ours
    /// is left, the window is gone and the handler is used again.
    fn holding(inner: Inner) -> &'static Handler {
        let free = WINDOWS.with_borrow(|all| all.iter().find(|h| h.strong.get() == 1 && h.inner.try_borrow_mut().is_ok()).copied());
        let handler = match free {
            Some(free) => {
                drop(free.inner.replace(inner));
                free
            }
            None => {
                let new: &'static Handler = Box::leak(Box::new(Handler { strong: Cell::new(1), weak: Cell::new(1), inner: RefCell::new(inner), heard: Cell::new(0) }));
                WINDOWS.with_borrow_mut(|all| all.push(new));
                new
            }
        };
        handler.strong.set(3);
        handler.heard.set(0);
        handler
    }

    fn heard(&self, closes: bool) {
        self.heard.set(self.heard.get().saturating_add(1));
        if closes || self.heard.get() <= LOGGED {
            let key = self.inner.try_borrow().map_or("?", |i| i.key);
            log::append(&format!("modal: {key}: message {}{}", self.heard.get(), if closes { ", to close" } else { "" }));
        }
    }
}

/// Of a `dyn Fn`.
#[repr(C)]
struct Vtable {
    drop: usize,
    size: usize,
    align: usize,
    /// By value and by unique reference; Discord only has shared ones.
    unused: [usize; 2],
    call: *const (),
}

// SAFETY: it never changes.
unsafe impl Sync for Vtable {}

const fn vtable(call: *const ()) -> Vtable {
    Vtable { drop: 0, size: 8, align: 8, unused: [0; 2], call }
}

static DRAWS: Vtable = vtable(drawn as *const ());
static ACTS: Vtable = vtable(acted as *const ());
static MAPS: Vtable = vtable(mapped as *const ());

/// Runs our own code; a bug in it must not reach Discord.
fn safely<R>(what: &str, f: impl FnOnce() -> Option<R>) -> Option<R> {
    log::safely("modal", what, f)
}

/// Opens the window. False if Discord has no place for it there.
///
/// # Safety
///
/// Only on Discord's UI thread, with the window and the app that it gave for
/// this click, and while nothing of its state is locked.
pub unsafe fn open(window: *mut c_void, app: *mut c_void, new: Window) -> bool {
    let Some(d) = DISCORD.get() else { return false };
    let key = key_of(new.id);
    // Without a layer the window could not be closed either.
    let Some(layer) = held(d, window, app) else {
        log::append(&format!("modal: {key}: no place for it here"));
        return false;
    };
    let words = layer.0;
    let scrolls = d.scrolls.filter(|_| new.columns);
    let scrolled = scrolls.and_then(|s| Scrolled::new(s.bars?));
    let bars = scrolled.is_some();
    let raw = scrolls.is_some();
    let handler = Handler::holding(Inner { key, read: new.read, content: new.content, raw, scrolled, view: None, brought: None, layer: Some(layer), app });
    let mut title = d.string(&new.title);
    let mut dialog = MaybeUninit::<Dialog>::uninit();
    let at = dialog.as_mut_ptr();
    (d.new)(at, key.as_ptr(), key.len(), &mut title, handler, &DRAWS, handler, &ACTS);
    (at as *mut u8).add(d.size).write(new.size as u8);
    if let Some(bare) = d.bare.filter(|_| !new.header) {
        (at as *mut u8).add(bare.no_header).write(1);
    }
    if let (Some(field), Some(height)) = (d.max_height, new.height) {
        let height = room_for(height, app_height().map(|h| h * 100.0 / (d.px)(100)));
        (at as *mut u8).add(field).cast::<(u32, f32)>().write((1, height));
    }
    if let Some(scrolls) = scrolls {
        (at as *mut u8).add(scrolls.mode).write(RAW);
    }
    (d.open)(&words[1], key.as_ptr(), key.len(), at, app);
    if bars {
        // Not while it is drawn, as Discord is changing its dialogs then.
        let view = is_open(d, handler, app);
        if let Ok(mut inner) = handler.inner.try_borrow_mut() {
            inner.view = view;
        }
    }
    log::append(&format!("modal: {key}: opened"));
    true
}

/// `wanted`, or less if Discord's window is `app` high.
fn room_for(wanted: f32, app: Option<f32>) -> f32 {
    const PART: f32 = 0.8;
    app.filter(|h| *h > 0.0).map_or(wanted, |h| wanted.min(h * PART))
}

/// How high the inside of the window is that has the person's attention, on
/// this thread, in Windows' own pixels at 100 %.
fn app_height() -> Option<f32> {
    // SAFETY: they only ask, and Windows checks the window.
    unsafe {
        let window = GetActiveWindow();
        let (mut inside, dpi) = (RECT { left: 0, top: 0, right: 0, bottom: 0 }, GetDpiForWindow(window));
        (dpi != 0 && GetClientRect(window, &mut inside) != 0).then(|| (inside.bottom - inside.top) as f32 * 96.0 / dpi as f32)
    }
}

/// Draws an open window again; false if there is none with this id.
///
/// # Safety
///
/// As for `open`.
pub unsafe fn redraw(window: *mut c_void, app: *mut c_void, id: &str) -> bool {
    let Some(d) = DISCORD.get() else { return false };
    let Some((number, version)) = find(d, window, app, key_of(id)) else { return false };
    (d.notify)(app, number, version);
    true
}

/// The number and the version of the dialog in this window of Discord.
unsafe fn find(d: &Discord, window: *mut c_void, app: *mut c_void, key: &str) -> Option<(u32, u32)> {
    let layer = held(d, window, app)?;
    Some((d.entity)(&layer.0[1], key.as_ptr(), key.len(), app)).filter(|found| found.0 != 0)
}

/// One leaked text for each id.
fn key_of(id: &str) -> &'static str {
    thread_local!(static ALL: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) });
    let key = format!("ruscord-{id}");
    ALL.with_borrow_mut(|all| {
        if let Some(known) = all.iter().find(|k| **k == key) {
            return *known;
        }
        let new: &'static str = Box::leak(key.into());
        all.push(new);
        new
    })
}

/// Discord's `Vec` of elements.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct List {
    cap: usize,
    ptr: *mut El,
    len: usize,
}

const EMPTY: List = List { cap: 0, ptr: 8 as *mut El, len: 0 };

/// What the window shows, and what stands at its lower edge.
unsafe extern "C-unwind" fn drawn(out: *mut [List; 2], inner: *const RefCell<Inner>, theme: *const u8, _: *const c_void) -> *mut [List; 2] {
    let mut content = EMPTY;
    if let Some(d) = DISCORD.get() {
        let made = safely("drawing", || {
            let mut inner = (*inner).try_borrow_mut().ok()?;
            let Inner { content, raw, scrolled, view, app, .. } = &mut *inner;
            let el = content.draw(&Draw { discord: d, theme, raw: *raw, scrolled: scrolled.as_ref() });
            if let (Some((number, version)), true) = (*view, scrolled.as_ref().is_some_and(|s| s.again.take())) {
                later::notify_after(later::SOON, d.notify, *app, [number, version]);
            }
            Some((el, *raw))
        });
        if let Some((el, raw)) = made.filter(|(el, _)| !el.is_null()) {
            let mut root = (d.flex_col)((d.flex)((d.el)()));
            if let Some(scrolls) = d.scrolls.filter(|_| raw) {
                root = (scrolls.min_height)(root, 0.0);
            }
            let root = (d.child)(root, el);
            let handler = (inner as *const u8).sub(COUNTERS);
            let root = (d.map_clicks)(&(handler.cast(), (&raw const MAPS).cast()), root);
            let ptr = (d.alloc)(size_of::<El>(), align_of::<El>()) as *mut El;
            if !ptr.is_null() {
                ptr.write(root);
                content = List { cap: 1, ptr, len: 1 };
            }
        }
    }
    out.write([content, EMPTY]);
    out
}

/// Every message from inside the window comes through here, before Discord's
/// dialog, which ends the program at one that is not a click. As in Discord's
/// own, a pair comes back in rax and rdx, by Rust's own calling convention.
unsafe fn mapped(inner: *const RefCell<Inner>, message: *const Shared) -> Shared {
    let (said, table) = *message;
    let act = DISCORD.get().map_or(0, |d| d.act) as *const c_void;
    if same_type(table, act) {
        let strong = said as *mut usize;
        strong.write(strong.read() + 1);
        return (said, table);
    }
    let brought = safely("reading a message", || {
        let mut inner = (*inner).try_borrow_mut().ok()?;
        inner.brought = Some((inner.read?)(said.cast(), table.cast())?);
        Some(())
    });
    if brought.is_none() {
        log::append("modal: a message that nobody knows was left out");
    }
    (ONES.with(|ones| ones[usize::from(brought.is_some())]).hand_over().cast(), act)
}

/// Whether two vtables of `dyn Any` are for the same type.
unsafe fn same_type(a: *const c_void, b: *const c_void) -> bool {
    a == b || type_of(a) == type_of(b)
}

unsafe fn type_of(table: *const c_void) -> [u8; 16] {
    type TypeId = unsafe extern "C-unwind" fn(*mut u8, *const c_void) -> *mut u8;
    let mut id = [0u8; 16];
    // It does not look at the value.
    (*(table as *const TypeId).add(3))(id.as_mut_ptr(), std::ptr::dangling());
    id
}

/// What was clicked. Discord gives the app here, but no window.
unsafe extern "C-unwind" fn acted(inner: *const RefCell<Inner>, said: *const Said, app: *mut c_void) {
    let Some(d) = DISCORD.get() else { return };
    // Discord has one app. With another one, our idea of the parameters is wrong.
    let known = (*inner).try_borrow().map_or(app, |i| i.app);
    if app != known {
        log::append("modal: a click came with another app than the window was opened with");
    }
    let app = known;
    let value = (said as *const u8).add(8);
    let (after, flag) = match (*said)[0] {
        CLOSE => (After::Close, *value),
        BUTTON => match bytes(value) {
            Some(X) => (After::Close, 1),
            Some(id) => {
                let done = safely("a click", || {
                    let mut inner = (*inner).try_borrow_mut().ok()?;
                    let brought = inner.brought.take();
                    let event = if id == BROUGHT.as_bytes() { brought? } else { Event::Click(data_of(id)?) };
                    Some(inner.content.on(event, &Place { app }))
                });
                (done.unwrap_or(After::Nothing), 1)
            }
            None => return,
        },
        _ => return,
    };
    finish(d, inner, after, flag, app);
}

/// Tells an open window something that did not come from inside it, such as a
/// key. False if this window of Discord has none with the id.
///
/// # Safety
///
/// As for `open`.
pub unsafe fn send(window: *mut c_void, app: *mut c_void, id: &str, event: Event) -> bool {
    let Some(d) = DISCORD.get() else { return false };
    let key = key_of(id);
    let fits = |h: &&&Handler| h.strong.get() > 1 && h.inner.try_borrow().is_ok_and(|i| i.key == key && i.layer.is_some());
    let open: Vec<&'static Handler> = WINDOWS.with_borrow(|all| all.iter().filter(fits).copied().collect());
    // With one in each of two windows it is not known which is which.
    let [handler] = open[..] else { return false };
    if find(d, window, app, key).is_none() {
        return false;
    }
    let after = safely("a key", || Some(handler.inner.try_borrow_mut().ok()?.content.on(event, &Place { app })));
    finish(d, &handler.inner, after.unwrap_or(After::Nothing), 1, app);
    true
}

unsafe fn finish(d: &Discord, inner: *const RefCell<Inner>, after: After, flag: u8, app: *mut c_void) {
    match after {
        After::Nothing => {}
        After::Redraw => {
            let Some((key, layer)) = (*inner).try_borrow().ok().and_then(|i| Some((i.key, i.layer.as_ref()?.0))) else { return };
            let (number, version) = (d.entity)(&layer[1], key.as_ptr(), key.len(), app);
            if number != 0 {
                (d.notify)(app, number, version);
            }
        }
        After::Close => shut(d, inner, flag, app),
    }
}

/// Closes the window, and says in the log whether that worked. Discord may give
/// up its counts of the handler here; ours keeps it.
unsafe fn shut(d: &Discord, inner: *const RefCell<Inner>, flag: u8, app: *mut c_void) {
    let Ok(Some((key, layer))) = (*inner).try_borrow().map(|i| Some((i.key, i.layer.as_ref()?.0))) else {
        log::append("modal: asked to close a window that is closed or in use");
        return;
    };
    log::append(&format!("modal: {key}: close asked"));
    (d.close)(&layer[1], key.as_ptr(), key.len(), flag, app);
    if (d.entity)(&layer[1], key.as_ptr(), key.len(), app).0 != 0 {
        log::append(&format!("modal: {key}: still open"));
        return;
    }
    log::append(&format!("modal: {key}: closed"));
    // Given back outside the borrow.
    let layer = (*inner).try_borrow_mut().ok().and_then(|mut i| i.layer.take());
    drop(layer);
}

impl Slides {
    unsafe fn of(host: &Host) -> Result<Slides, String> {
        Ok(Slides {
            on_drag: host.call("slider.on_drag")?,
            on_bounds: host.call("slider.on_bounds")?,
            on_hover: host.call("slider.on_hover").ok(),
            event: host.base + host.constant("slider.event")? as usize,
        })
    }
}

/// What a slider's element says, behind the counters of an `Rc`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Slid {
    counters: [usize; 2],
    what: u8,
    /// In a drag, `DOWN` or `MOVED` and the pointer's position. Else, if it
    /// is `PLACED`, left, top, width and height. Both in the same units.
    place: [u32; 4],
}

const DRAGGED: u8 = 0;
const PLACED: u8 = 1;
const DOWN: u32 = 0;
const MOVED: u32 = 1;

/// One slider, as an `RcBox`. It is never freed: Discord counts from the one
/// that is ours.
#[repr(C)]
struct Slide {
    strong: Cell<usize>,
    weak: Cell<usize>,
    inner: RefCell<Sliding>,
}

struct Sliding {
    /// What a click on each mark gives. The first tells the sliders apart.
    marks: Vec<[u64; 2]>,
    now: usize,
    /// Left and width, as Discord tells only when they change.
    across: Option<(f32, f32)>,
}

impl Slide {
    /// The one with these marks. It is made anew at each drawing, also in the
    /// middle of a drag.
    fn at(marks: Vec<[u64; 2]>, now: usize) -> &'static Slide {
        thread_local!(static ALL: RefCell<Vec<&'static Slide>> = const { RefCell::new(Vec::new()) });
        ALL.with_borrow_mut(|all| {
            if let Some(known) = all.iter().find(|s| s.inner.borrow().marks.first() == marks.first()) {
                let mut inner = known.inner.borrow_mut();
                (inner.marks, inner.now) = (marks, now);
                return *known;
            }
            let inner = RefCell::new(Sliding { marks, now, across: None });
            let new: &'static Slide = Box::leak(Box::new(Slide { strong: Cell::new(1), weak: Cell::new(1), inner }));
            all.push(new);
            new
        })
    }
}

impl Sliding {
    /// The data of a mark, if the pointer has come to another one.
    fn hears(&mut self, event: &Slid) -> Option<[u64; 2]> {
        let [first, x, width, _] = event.place.map(f32::from_bits);
        match (event.what, event.place[0]) {
            (PLACED, _) => self.across = (first.is_finite() && width.is_finite() && width > 0.0).then_some((first, width)),
            (DRAGGED, DOWN | MOVED) if x.is_finite() => {
                let (left, width) = self.across?;
                // Each mark is in the middle of its part. Below 0 it is the first.
                let mark = ((x - left) / width * self.marks.len() as f32) as usize;
                let mark = mark.min(self.marks.len().checked_sub(1)?);
                if mark != std::mem::replace(&mut self.now, mark) {
                    return Some(self.marks[mark]);
                }
            }
            _ => {}
        }
        None
    }
}

static SLIDES: Vtable = vtable(slid as *const ());

/// Makes a click on a mark of what a slider says, as `mapped` does later with
/// the messages of the whole window.
unsafe fn slid(inner: *const RefCell<Sliding>, message: *const Shared) -> Shared {
    let (said, table) = *message;
    let d = DISCORD.get();
    let event = d.and_then(|d| d.slides.as_ref()).map_or(0, |s| s.event) as *const c_void;
    if !same_type(table, event) {
        // Nothing else is inside. Whoever comes next knows what to do with it.
        let strong = said as *mut usize;
        strong.write(strong.read() + 1);
        return (said, table);
    }
    let click = safely("a slider", || Some(click_with((*inner).try_borrow_mut().ok()?.hears(&*(said as *const Slid))?).act));
    let act = click.unwrap_or_else(|| ONES.with(|ones| ones[0]));
    (act.hand_over().cast(), d.map_or(0, |d| d.act) as *const c_void)
}

impl Hover {
    /// What it needs besides the constant `modal.hover_size`.
    pub const NEEDS: &[&str] = &["modal.hover_fields", "modal.hover_style", "modal.hover_tint", "modal.hover_set"];

    pub fn load(host: &Host) -> Result<Hover, String> {
        if host.constant("modal.hover_size")? as usize > size_of::<Look>() {
            return Err("modal.hover_size is more than there is room for".into());
        }
        // SAFETY: the types are those of the functions.
        unsafe {
            Ok(Hover {
                fields: host.call("modal.hover_fields")?,
                style: host.call("modal.hover_style")?,
                tint: host.call("modal.hover_tint")?,
                underline: host.call("modal.hover_underline").ok(),
                set: host.call("modal.hover_set")?,
            })
        }
    }

    /// Gives `el` this background while the pointer is on it.
    ///
    /// # Safety
    ///
    /// `el` must be a page part that nobody else has.
    pub unsafe fn on(&self, el: El, color: u32) -> El {
        self.with(el, |out, empty| (self.tint)(out, empty, color))
    }

    unsafe fn underlined(&self, el: El) -> El {
        match self.underline {
            Some(underline) => self.with(el, |out, empty| underline(out, empty)),
            None => el,
        }
    }

    unsafe fn with(&self, mut el: El, change: impl FnOnce(*mut Look, *mut Look) -> *mut Look) -> El {
        let mut empty = MaybeUninit::<Look>::uninit();
        let mut changed = MaybeUninit::<Look>::uninit();
        let fields = (self.fields)(&mut el);
        (self.style)(empty.as_mut_ptr());
        change(changed.as_mut_ptr(), empty.as_mut_ptr());
        (self.set)(fields, changed.as_mut_ptr());
        el
    }
}

impl Discord {
    /// Copied, as Discord may keep it longer than we do.
    unsafe fn string(&self, text: &str) -> SmolStr {
        let mut out = MaybeUninit::uninit();
        (self.new_text)(out.as_mut_ptr(), text.as_ptr(), text.len());
        out.assume_init()
    }
}

/// Makes elements in Discord's looks. Each belongs in exactly one other, or is
/// what `Content::draw` returns. Lengths are Discord's pixels before its zoom.
pub struct Draw<'a> {
    discord: &'a Discord,
    theme: *const u8,
    /// Whether the window leaves the scrolling and the room around to this.
    raw: bool,
    /// In such a window, if it can have scrollbars.
    scrolled: Option<&'a Scrolled>,
}

/// What `Draw::two_columns` shows.
pub struct Columns {
    /// Of the left one.
    pub width: f32,
    pub left: El,
    pub right: El,
    /// What the right one belongs to: with another number it starts at its top.
    pub of: usize,
}

// SAFETY, for all below: a `Draw` exists only while Discord draws, and gives
// each of its functions what its type says.
impl Draw<'_> {
    /// For what draws by itself, like the text field.
    pub fn theme(&self) -> *const u8 {
        self.theme
    }

    fn px(&self, length: f32) -> f32 {
        unsafe { (self.discord.px)(100) * length / 100.0 }
    }

    /// `0xRRGGBBAA`
    pub fn color(&self, color: Color) -> u32 {
        if let Color::Own(rgb) = color {
            return rgb << 8 | 0xFF;
        }
        let n = COLORS.iter().position(|(c, _)| *c == color).unwrap_or(0);
        unsafe { (self.theme.add(self.discord.colors[n]) as *const u32).read_unaligned() }
    }

    fn stack(&self) -> El {
        let d = self.discord;
        unsafe { (d.flex_col)((d.flex)((d.el)())) }
    }

    fn holding(&self, el: El, inside: Vec<El>) -> El {
        inside.into_iter().fold(el, |el, child| unsafe { (self.discord.child)(el, child) })
    }

    pub fn text(&self, style: Style, color: Color, text: &str) -> El {
        let d = self.discord;
        // Long words break instead of making the window wider.
        unsafe {
            let el = (d.text_color)((d.text_style)((d.min_w_0)((d.el)()), style as u16), self.color(color));
            (d.text)(el, &mut d.string(text))
        }
    }

    /// Side by side, centred on one line.
    pub fn row(&self, gap: f32, inside: Vec<El>) -> El {
        let d = self.discord;
        self.holding(unsafe { (d.gap)((d.items_center)((d.min_w_0)((d.flex)((d.el)()))), self.px(gap)) }, inside)
    }

    /// One below the other.
    pub fn column(&self, gap: f32, inside: Vec<El>) -> El {
        let d = self.discord;
        self.holding(unsafe { (d.gap)((d.min_w_0)(self.stack()), self.px(gap)) }, inside)
    }

    /// Side by side from the top, all equally wide.
    pub fn columns(&self, gap: f32, inside: Vec<El>) -> El {
        let d = self.discord;
        let row = unsafe { (d.gap)((d.full_width)((d.flex)((d.el)())), self.px(gap)) };
        self.holding(row, inside.into_iter().map(|child| self.filling(child)).collect())
    }

    /// Wants the whole width, and gives way to what stands beside it.
    fn filling(&self, inside: El) -> El {
        let d = self.discord;
        unsafe { (d.child)((d.min_w_0)((d.full_width)(self.stack())), inside) }
    }

    /// `left` with a fixed width, and `right` with the rest.
    pub fn beside(&self, gap: f32, width: f32, left: El, right: El) -> El {
        let d = self.discord;
        unsafe {
            let left = (d.child)((d.flex_none)((d.width)(self.stack(), self.px(width))), left);
            let row = (d.gap)((d.full_width)((d.flex)((d.el)())), self.px(gap));
            self.holding(row, vec![left, self.filling(right)])
        }
    }

    /// As `beside`, with a line between the two that is as high as the higher.
    pub fn split(&self, gap: f32, width: f32, left: El, right: El) -> El {
        const LINE: f32 = 2.0;
        let d = self.discord;
        unsafe {
            // Nothing centres the row, so all in it are equally high.
            let line = (d.background)((d.flex_none)((d.width)((d.el)(), self.px(LINE))), self.color(Color::ThickLine));
            let row = (d.gap)((d.full_width)((d.flex)((d.el)())), self.px(gap));
            self.holding(row, vec![self.wide(width, left), line, self.filling(right)])
        }
    }

    /// All of a window `with_columns`: what stands above, and below it two
    /// columns with a line between them that is as high as the window.
    pub fn two_columns(&self, above: Vec<El>, columns: Option<Columns>) -> El {
        const LINE: f32 = 2.0;
        /// Left of the line, a scrollbar has just this room.
        const GAP: f32 = 8.0;
        /// Around the body, as Discord has it.
        const SIDE: f32 = 24.0;
        const EDGE: f32 = 16.0;
        /// The room that Discord's thin scrollbars have. It is taken from what
        /// is empty anyway.
        const BAR: f32 = 8.0;
        let d = self.discord;
        let Some(s) = d.scrolls.filter(|_| self.raw) else {
            let columns = columns.map(|c| self.split(GAP, c.width, c.left, c.right));
            return self.column(EDGE, above.into_iter().chain(columns).collect());
        };
        // An element gives way below its content's height only if told so, and
        // each one from the window down to what scrolls has to.
        let low = |el| unsafe { (s.min_height)(el, 0.0) };
        let mut parts = vec![self.space(EDGE)];
        for el in above {
            parts.extend([unsafe { (d.flex_none)(self.inset(SIDE, el)) }, self.space(EDGE)]);
        }
        if let Some(c) = columns {
            let seen = self.scrolled.map(|s| unsafe { s.look(c.of) });
            let area = |id: &str, n: usize, inside| unsafe {
                let id = key_of(id);
                let el = low((d.min_w_0)((d.id)(self.stack(), id.as_ptr(), id.len())));
                let mut el = (s.scroll_y)(el, 0, 0);
                if let Some(s) = self.scrolled {
                    el = (s.bars.track)(el, s.columns[n].hand_over());
                }
                (d.child)(el, (d.flex_none)(inside))
            };
            let room = |width| unsafe { (d.flex_none)((d.width)((d.el)(), self.px(width))) };
            let bar = |n: usize| {
                let Some([top, long]) = seen.and_then(|s| thumb(s[n], self.px(40.0))) else { return room(BAR) };
                unsafe {
                    let above = (d.flex_none)((d.height)((d.el)(), top));
                    let el = (d.height)((d.width)((d.flex_none)((d.el)()), self.px(BAR / 2.0)), long);
                    let thumb = (d.background)((d.rounded)(el, self.px(BAR / 4.0)), self.color(Color::Thumb));
                    let el = low((d.flex_none)((d.width)(self.stack(), self.px(BAR))));
                    self.holding((d.items_center)(el), vec![above, thumb])
                }
            };
            unsafe {
                let left = (d.flex_none)((d.width)(area("left", 0, c.left), self.px(c.width)));
                let right = (d.full_width)(area(&format!("right-{}", c.of), 1, c.right));
                let line = (d.background)(room(LINE), self.color(Color::ThickLine));
                let row = low((d.full_width)((d.flex)((d.el)())));
                parts.push(self.holding(row, vec![room(SIDE), left, bar(0), line, room(GAP), right, bar(1), room(SIDE - BAR)]));
            }
            parts.push(self.space(EDGE));
        }
        self.holding(low(unsafe { (d.min_w_0)(self.stack()) }), parts)
    }

    /// `inside` with room at its left and right.
    pub fn inset(&self, side: f32, inside: El) -> El {
        let d = self.discord;
        let room = || unsafe { (d.flex_none)((d.width)((d.el)(), self.px(side))) };
        let row = unsafe { (d.full_width)((d.flex)((d.el)())) };
        self.holding(row, vec![room(), self.filling(inside), room()])
    }

    /// Exactly so wide, even if there is less room.
    pub fn wide(&self, width: f32, inside: El) -> El {
        let d = self.discord;
        unsafe { (d.child)((d.flex_none)((d.width)(self.stack(), self.px(width))), inside) }
    }

    /// `left` with the rest of the width, and `right` in the upper corner.
    pub fn corner(&self, width: f32, left: El, right: El) -> El {
        let d = self.discord;
        let row = unsafe { (d.full_width)((d.flex)((d.el)())) };
        self.holding(row, vec![self.filling(left), self.wide(width, right)])
    }

    /// The X of a window without a header, 24 wide and high: closes it. `None`
    /// if Discord draws its own.
    pub fn x(&self) -> Option<El> {
        thread_local!(static CLOSES: &'static Act = Act::on("close"));
        const SIDE: f32 = 24.0;
        let d = self.discord;
        let icon = d.bare?.icon;
        const ID: &str = "ruscord-x";
        unsafe {
            let el = (d.justify_center)((d.items_center)((d.flex)((d.flex_none)((d.id)((d.el)(), ID.as_ptr(), ID.len())))));
            let el = (d.cursor_pointer)((d.height)((d.width)(el, self.px(SIDE)), self.px(SIDE)));
            let el = icon(el, &mut Icon::new("icons/XLarge.svg", self.color(Color::Tab), self.px(22.0)));
            let el = match d.hover {
                Some(hover) => hover.on((d.rounded)(el, self.px(5.0)), self.color(Color::Pointed)),
                None => el,
            };
            let el = (d.on_click)(el, CLOSES.with(|act| act.hand_over()), d.act as *const c_void);
            Some(self.about("about-x", "Close", el))
        }
    }

    /// Somebody's name as Discord shows a mention.
    pub fn mention(&self, text: &str) -> El {
        let d = self.discord;
        let room = || unsafe { (d.flex_none)((d.width)((d.el)(), self.px(2.0))) };
        // Lower than its line, as in Discord's text.
        let el = unsafe { (d.height)((d.items_center)((d.min_w_0)((d.flex)((d.el)()))), self.px(16.0)) };
        let el = unsafe { (d.background)((d.rounded)(el, self.px(3.0)), self.color(Color::MentionBack)) };
        self.holding(el, vec![room(), self.text(Style::BodyMedium, Color::Mention, text), room()])
    }

    /// `right` with a fixed width, and `left` with the rest.
    pub fn aside(&self, gap: f32, width: f32, left: El, right: El) -> El {
        let d = self.discord;
        unsafe {
            let right = (d.child)((d.flex_none)((d.width)(self.stack(), self.px(width))), right);
            let row = (d.gap)((d.full_width)((d.items_center)((d.flex)((d.el)()))), self.px(gap));
            self.holding(row, vec![self.filling(left), right])
        }
    }

    /// `inside` with room around it, on a background if one is given.
    pub fn card(&self, background: Option<Color>, padding: f32, corners: f32, inside: El) -> El {
        let d = self.discord;
        unsafe {
            let mut el = (d.rounded)((d.padding)((d.min_w_0)(self.stack()), self.px(padding)), self.px(corners));
            if let Some(color) = background {
                el = (d.background)(el, self.color(color));
            }
            (d.child)(el, inside)
        }
    }

    /// A field of one colour, with `inside` in its middle.
    pub fn tile(&self, color: Color, width: f32, height: f32, corners: f32, inside: Option<El>) -> El {
        let d = self.discord;
        unsafe {
            let el = (d.justify_center)((d.items_center)((d.flex)((d.flex_none)((d.el)()))));
            let el = (d.rounded)((d.height)((d.width)(el, self.px(width)), self.px(height)), self.px(corners));
            self.holding((d.background)(el, self.color(color)), inside.into_iter().collect())
        }
    }

    /// Across the whole width.
    pub fn line(&self, height: f32, color: Color) -> El {
        let d = self.discord;
        unsafe { (d.background)((d.flex_none)((d.height)((d.full_width)((d.el)()), self.px(height))), self.color(color)) }
    }

    /// Nothing, but so high.
    pub fn space(&self, height: f32) -> El {
        let d = self.discord;
        unsafe { (d.flex_none)((d.height)((d.el)(), self.px(height))) }
    }

    /// Discord loads and keeps it, as any other picture. It fills its space,
    /// and what does not fit is cut off.
    ///
    /// `None` if the address is not on Discord's own server for pictures.
    pub fn picture(&self, url: &str, width: f32, height: f32, corners: f32) -> Option<El> {
        const FROM: &str = "https://cdn.discordapp.com/";
        url.starts_with(FROM).then(|| self.any_picture(url, width, height, corners))
    }

    /// The caller has checked the address.
    fn any_picture(&self, url: &str, width: f32, height: f32, corners: f32) -> El {
        let d = self.discord;
        let mut picture = MaybeUninit::<Picture>::uninit();
        unsafe {
            let at = picture.as_mut_ptr();
            (d.picture)(at, url.as_ptr(), url.len(), self.px(width), self.px(height));
            ((at as *mut u8).add(d.radius) as *mut f32).write(self.px(corners));
            (d.add_picture)((d.flex_none)((d.el)()), at)
        }
    }

    /// Makes `inside` something to click; `Content::on` then gets `data`.
    pub fn press(&self, inside: El, data: [u64; 2]) -> El {
        let d = self.discord;
        let click = click_with(data);
        unsafe {
            let el = (d.cursor_pointer)((d.min_w_0)((d.id)(self.stack(), click.id.as_ptr(), click.id.len())));
            (d.on_click)((d.child)(el, inside), click.act.hand_over(), d.act as *const c_void)
        }
    }

    /// The same for a text, underlined while the pointer is on it.
    pub fn link(&self, inside: El, data: [u64; 2]) -> El {
        let d = self.discord;
        let click = click_with(data);
        unsafe {
            let el = (d.cursor_pointer)((d.min_w_0)((d.id)(self.stack(), click.id.as_ptr(), click.id.len())));
            let el = d.hover.as_ref().map_or(el, |hover| hover.underlined(el));
            (d.on_click)((d.child)(el, inside), click.act.hand_over(), d.act as *const c_void)
        }
    }

    /// As `text`, but on one line, with dots at the end if it is too long.
    pub fn one_line(&self, style: Style, color: Color, text: &str) -> El {
        let el = self.text(style, color, text);
        self.discord.one_line.map_or(el, |one_line| unsafe { one_line(el) })
    }

    /// One of a list to choose from, which shows whether the pointer is on it.
    pub fn choice(&self, inside: El, chosen: bool, data: [u64; 2]) -> El {
        let d = self.discord;
        let click = click_with(data);
        unsafe {
            let el = (d.cursor_pointer)((d.min_w_0)((d.id)(self.stack(), click.id.as_ptr(), click.id.len())));
            let el = (d.rounded)((d.padding)(el, self.px(8.0)), self.px(5.0));
            let el = match (chosen, d.hover) {
                (true, _) => (d.background)(el, self.color(Color::Chosen)),
                (false, Some(hover)) => hover.on(el, self.color(Color::Pointed)),
                (false, None) => el,
            };
            (d.on_click)((d.child)(el, inside), click.act.hand_over(), d.act as *const c_void)
        }
    }

    /// One of the icons that `init` asks for, by the name of its file. `None`
    /// if they are not known.
    pub fn icon(&self, file: &'static str, color: Color, size: f32) -> Option<El> {
        let put = self.discord.icon?;
        let d = self.discord;
        Some(unsafe { put((d.flex_none)((d.el)()), &mut Icon::new(file, self.color(color), self.px(size))) })
    }

    /// `inside` with an explanation while the pointer is on it. `id` is for
    /// this one only.
    pub fn about(&self, id: &str, text: &str, inside: El) -> El {
        let d = self.discord;
        let Some(tooltip) = d.tooltip else { return inside };
        let id = key_of(id);
        unsafe {
            let el = (d.flex_none)((d.id)(self.stack(), id.as_ptr(), id.len()));
            tooltip((d.child)(el, inside), &mut d.string(text), 0, 0, 0)
        }
    }

    /// A square with a thin line around it and `inside` in its middle.
    pub fn framed(&self, side: f32, corners: f32, inside: El) -> El {
        let d = self.discord;
        let Some((width, color)) = d.border else {
            return self.tile(Color::ThickLine, side, side, corners, Some(inside));
        };
        unsafe {
            let el = (d.justify_center)((d.items_center)((d.flex)((d.flex_none)((d.el)()))));
            let el = (d.rounded)((d.height)((d.width)(el, self.px(side)), self.px(side)), self.px(corners));
            (d.child)(color(width(el, self.px(1.0)), self.color(Color::Chosen)), inside)
        }
    }

    /// In the middle of the whole width.
    pub fn centred(&self, inside: El) -> El {
        let d = self.discord;
        unsafe { (d.child)((d.justify_center)((d.full_width)((d.flex)((d.el)()))), inside) }
    }

    /// As wide as its text only in a `row`.
    pub fn button(&self, text: &str, kind: Kind, data: [u64; 2]) -> El {
        let (background, ink) = match kind {
            Kind::Main => (Color::MainButton, Color::MainButtonText),
            Kind::Other => (Color::Button, Color::ButtonText),
        };
        let label = self.text(Style::SmallMedium, ink, text);
        unsafe { (self.discord.flex_none)(self.press(self.card(Some(background), 8.0, 8.0, label), data)) }
    }

    /// A track with a knob at the mark that is `chosen`, and the marks under
    /// it. A click on a mark, or on the track at it, gives its `data`, and so
    /// does each mark that the pointer comes to while it is dragged, also
    /// outside of the slider. If what is set is only near that mark, and not
    /// `exact`, a click on it counts, too.
    pub fn slider(&self, marks: &[String], chosen: usize, exact: bool, data: impl Fn(usize) -> [u64; 2]) -> El {
        let d = self.discord;
        // With many marks, only some have room for their text.
        let every = marks.len().div_ceil(13);
        let mark = |(n, text): (usize, &String)| {
            let side = |there: bool, filled: bool| {
                self.filling(match there {
                    true => self.line(8.0, if filled { Color::MainButton } else { Color::ThickLine }),
                    false => self.space(8.0),
                })
            };
            let mut track = vec![side(n > 0, n <= chosen)];
            track.extend((n == chosen).then(|| self.tile(Color::Own(0xFFFFFF), 10.0, 24.0, 4.0, None)));
            track.push(side(n + 1 < marks.len(), n < chosen));
            let color = if n == chosen { Color::Strong } else { Color::Muted };
            let text = (n % every == 0).then(|| self.text(Style::Small, color, text));
            let (track, text) = unsafe {
                let row = (d.height)((d.items_center)((d.full_width)((d.flex)((d.el)()))), self.px(24.0));
                let below = (d.height)((d.justify_center)((d.full_width)((d.flex)((d.el)()))), self.px(18.0));
                (self.holding(row, track), self.holding(below, text.into_iter().collect()))
            };
            self.column(4.0, vec![track, text])
        };
        let cells = marks.iter().enumerate().map(mark);
        let Some(slides) = &d.slides else {
            return self.columns(0.0, cells.enumerate().map(|(n, cell)| self.press(cell, data(n))).collect());
        };
        // Something to click inside would keep the button from the slider.
        let row = self.columns(0.0, cells.collect());
        let all: Vec<_> = (0..marks.len()).map(data).collect();
        let Some(id) = all.first().map(|first| click_with(*first).id) else { return row };
        let slide = Slide::at(all, if exact { chosen } else { usize::MAX });
        unsafe {
            let row = (d.cursor_pointer)((d.id)(row, id.as_ptr(), id.len()));
            (d.map_clicks)(&((slide as *const Slide).cast(), (&raw const SLIDES).cast()), (slides.on_drag)((slides.on_bounds)(row)))
        }
    }

    /// Names in a row with a line below, the open one underlined. `data` gives
    /// what `Content::on` gets for each.
    pub fn tabs(&self, names: &[&str], open: usize, data: impl Fn(usize) -> [u64; 2]) -> El {
        let tab = |(n, name): (usize, &&str)| {
            let color = if n == open { Color::OpenTab } else { Color::Tab };
            let below = if n == open { self.line(2.0, Color::OpenTab) } else { self.space(2.0) };
            self.press(self.column(10.0, vec![self.text(Style::BodyMedium, color, name), below]), data(n))
        };
        let row = self.row(40.0, names.iter().enumerate().map(tab).collect());
        self.column(0.0, vec![row, self.line(1.0, Color::Line)])
    }
}

impl Draw<'_> {
    /// Smaller tabs, the open one underlined in blue on the line below all.
    pub fn tab_bar(&self, names: &[&str], open: usize, data: impl Fn(usize) -> [u64; 2]) -> El {
        const APART: f32 = 64.0;
        /// Of a line of the small style, and from there to the underline.
        const TEXT: f32 = 18.0;
        const BELOW: f32 = 12.0;
        let d = self.discord;
        let rest = || self.column(0.0, vec![self.space(TEXT + BELOW + 1.0), self.line(1.0, Color::Line)]);
        let mut all = Vec::new();
        for (n, name) in names.iter().enumerate() {
            if n > 0 {
                all.push(self.wide(APART, rest()));
            }
            let (color, below) = match n == open {
                true => (Color::OpenTab, vec![self.line(2.0, Color::Brand)]),
                false => (Color::Tab, vec![self.space(1.0), self.line(1.0, Color::Line)]),
            };
            let parts = [self.text(Style::SmallBold, color, name), self.space(BELOW)].into_iter().chain(below).collect();
            all.push(unsafe { (d.flex_none)(self.press(self.column(0.0, parts), data(n))) });
        }
        all.push(self.filling(rest()));
        self.holding(unsafe { (d.full_width)((d.flex)((d.el)())) }, all)
    }
}

/// For the tests of what plugins put in a window.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    pub use super::tests::{shown, shown_raw, Drawing};

    pub fn drawing(f: impl FnOnce(&Draw) -> El) -> Drawing {
        super::tests::drawing(f)
    }

    pub fn click(content: &mut impl Content, data: [u64; 2]) -> After {
        content.on(Event::Click(data), &Place { app: std::ptr::null_mut() })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::host::testing;
    use std::mem::offset_of;

    thread_local! {
        /// Each element as the text of what made it, and what Discord did.
        static ELEMENTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        static DIALOG: Cell<Option<Open>> = const { Cell::new(None) };
        static NO_LAYER: Cell<bool> = const { Cell::new(false) };
        /// Whether the window has been closed, and whether closing does nothing.
        static CLOSED: Cell<bool> = const { Cell::new(false) };
        static STUCK: Cell<bool> = const { Cell::new(false) };
        /// What Discord's dialog passes a message on to.
        static GOES_TO: Cell<Option<Open>> = const { Cell::new(None) };
        static EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
        static SLIDER: Cell<*const Slide> = const { Cell::new(std::ptr::null()) };
    }

    #[derive(Clone, Copy)]
    struct Open {
        draws: (*const Handler, *const Vtable),
        acts: (*const Handler, *const Vtable),
    }

    fn log(what: String) {
        LOG.with_borrow_mut(|l| l.push(what));
    }
    fn logged() -> Vec<String> {
        LOG.take()
    }
    fn make(what: String) -> El {
        ELEMENTS.with_borrow_mut(|e| {
            e.push(what);
            e.len() as El
        })
    }
    /// An element that some other piece made.
    pub(crate) fn made(what: String) -> El {
        make(what)
    }
    /// Discord takes an element over, so none may be used twice.
    pub(crate) fn take(el: El) -> String {
        ELEMENTS.with_borrow_mut(|e| {
            let s = std::mem::replace(&mut e[el as usize - 1], "used".into());
            assert_ne!(s, "used");
            s
        })
    }

    unsafe fn str_at<'a>(p: *const u8, n: usize) -> &'a str {
        std::str::from_utf8(std::slice::from_raw_parts(p, n)).unwrap()
    }

    macro_rules! plain {
        ($($name:ident)*) => { $(unsafe extern "C-unwind" fn $name(e: El) -> El {
            make(format!("{} {}", take(e), stringify!($name)))
        })* };
    }
    macro_rules! with {
        ($($name:ident $t:ty, $f:literal;)*) => { $(unsafe extern "C-unwind" fn $name(e: El, v: $t) -> El {
            make(format!(concat!("{} ", stringify!($name), "=", $f), take(e), v))
        })* };
    }
    plain!(dots flex col min0 fixed pointer center middle full drag bounds hover);
    with!(line f32, "{}"; line_ink u32, "{:x}"; low f32, "{}"; gap f32, "{}"; w f32, "{}"; h f32, "{}"; pad f32, "{}"; round f32, "{}"; ink u32, "{:x}"; bg u32, "{:x}"; style u16, "{:x}";);

    unsafe extern "C-unwind" fn tooltip(e: El, t: *mut SmolStr, a: usize, b: usize, c: usize) -> El {
        let e = take(e);
        assert!(e.contains(" #") && (a, b, c) == (0, 0, 0), "Discord shows them only for what has an id");
        let text = bytes(t.cast()).unwrap();
        make(format!("{e} about:{}", str_at(text.as_ptr(), text.len())))
    }
    unsafe extern "C-unwind" fn fields(e: *mut El) -> *mut c_void {
        assert!(ELEMENTS.with_borrow(|all| all[*e as usize - 1].contains(" #")), "a hover needs an id");
        e.cast()
    }
    unsafe extern "C-unwind" fn no_style(out: *mut Look) -> *mut Look {
        (*out)[0] = 0x51;
        out
    }
    unsafe extern "C-unwind" fn tint(out: *mut Look, style: *mut Look, color: u32) -> *mut Look {
        assert_eq!(std::mem::replace(&mut (*style)[0], 0), 0x51);
        (*out)[0] = 0x5100_0000 | u64::from(color);
        out
    }
    unsafe extern "C-unwind" fn underline(out: *mut Look, style: *mut Look) -> *mut Look {
        assert_eq!(std::mem::replace(&mut (*style)[0], 0), 0x51);
        (*out)[0] = 0x5200_0000;
        out
    }
    unsafe extern "C-unwind" fn set_hover(fields: *mut c_void, style: *mut Look) {
        let el = fields.cast::<El>();
        *el = match std::mem::replace(&mut (*style)[0], 0) {
            0x5200_0000 => make(format!("{} hover=line", take(*el))),
            tinted => make(format!("{} hover={:x}", take(*el), tinted & 0xFF_FFFF)),
        };
    }
    unsafe extern "C-unwind" fn scroll_y(e: El, a: u8, b: u8) -> El {
        let e = take(e);
        // Discord keeps how far it is by the element's id.
        assert!(e.contains(" #") && (a, b) == (0, 0));
        make(format!("{e} scroll"))
    }
    /// As Discord's, with other places.
    const BARS: Bars = Bars { new: new_scroll, track, offset: 0x18, offset_y: 0x1C, bounds: 0x20, max: 0x30 };
    unsafe extern "C-unwind" fn new_scroll() -> *mut u8 {
        let offset = Box::leak(Box::new([1usize, 1, 0, 0]));
        let mut all = Box::new([1usize, 1, 0, 0, 0, 0, 0]);
        all[0x18 / 8] = offset.as_mut_ptr() as usize;
        Box::leak(all).as_mut_ptr().cast()
    }
    unsafe extern "C-unwind" fn track(e: El, scroll: *mut u8) -> El {
        let strong = scroll.cast::<usize>();
        assert!(strong.read() >= 3, "ours, the window's and the element's");
        // The element is gone soon.
        strong.write(strong.read() - 1);
        make(format!("{} track", take(e)))
    }
    /// As if the area was drawn with this height and way, and then scrolled.
    fn was_drawn(scroll: &Scroll, [height, way, offset]: [f32; 3]) {
        let write = |at: *mut u8, field: usize, v: f32| unsafe { at.add(field).cast::<f32>().write(v) };
        write(scroll.0, BARS.bounds + 12, height);
        write(scroll.0, BARS.max + 4, way);
        write(unsafe { scroll.offset(&BARS) }, BARS.offset_y, -offset);
    }
    unsafe extern "C-unwind" fn el() -> El {
        make("el".into())
    }
    unsafe extern "C-unwind" fn px(v: u8) -> f32 {
        v as f32 * 2.0
    }
    unsafe extern "C-unwind" fn new_text(out: *mut SmolStr, p: *const u8, n: usize) -> *mut SmolStr {
        out.write(SmolStr::new(Box::leak(str_at(p, n).into())));
        out
    }
    unsafe extern "C-unwind" fn text(e: El, t: *mut SmolStr) -> El {
        make(format!("{} {:?}", take(e), str_at(bytes(t.cast()).unwrap().as_ptr(), bytes(t.cast()).unwrap().len())))
    }
    unsafe extern "C-unwind" fn child(e: El, c: El) -> El {
        make(format!("{} [{}]", take(e), take(c)))
    }
    unsafe extern "C-unwind" fn id(e: El, p: *const u8, n: usize) -> El {
        make(format!("{} #{}", take(e), str_at(p, n)))
    }
    unsafe extern "C-unwind" fn on_click(e: El, act: *const Act, table: *const c_void) -> El {
        assert_eq!(table, (&raw const ACT).cast());
        let act = &*act;
        assert!(act.strong.get() > 1);
        // Given back when the element goes.
        act.strong.set(act.strong.get() - 1);
        make(format!("{} click:{}", take(e), str_at((&raw const act.said as *const u8).add(9), 9).trim_end_matches('\0')))
    }
    unsafe extern "C-unwind" fn map_clicks(map: *const Shared, e: El) -> El {
        let (handler, table) = *map;
        // Discord counts it.
        let strong = &*(handler as *const Cell<usize>);
        assert!(strong.get() > 0);
        strong.set(strong.get() + 1);
        if table == (&raw const SLIDES).cast() {
            SLIDER.set(handler.cast());
            return make(format!("{} slides", take(e)));
        }
        if let Some(name) = outside::name_of(map) {
            return make(format!("{} watch:{name}", take(e)));
        }
        assert_eq!(table, (&raw const MAPS).cast());
        make(format!("{} map", take(e)))
    }
    unsafe extern "C-unwind" fn picture(out: *mut Picture, p: *const u8, n: usize, w: f32, h: f32) -> *mut Picture {
        (out as *mut u8).write_bytes(0, PICTURE);
        let url: &'static str = Box::leak(str_at(p, n).into());
        (out as *mut (&str, f32, f32)).write((url, w, h));
        out
    }
    unsafe extern "C-unwind" fn add_picture(e: El, p: *mut Picture) -> El {
        let (url, w, h) = (p as *const (&str, f32, f32)).read();
        make(format!("{} <{url} {w}x{h} r{}>", take(e), ((p as *const u8).add(RADIUS) as *const f32).read()))
    }

    /// Discord keeps the file's name, so it must be one that never goes away.
    unsafe extern "C-unwind" fn put_icon(e: El, icon: *mut Icon) -> El {
        let words = icon as *const [u32; 14];
        let file = (icon as *const u8).add(0x10);
        assert_eq!(*file, 0x18, "a static text");
        let name = std::str::from_utf8(bytes(file).unwrap()).unwrap();
        make(format!("{} icon:{name} {:x} {}", take(e), (*words)[3], f32::from_bits((*words)[10])))
    }

    const SIZE: usize = 0x30;
    const NO_HEADER: usize = 0x28;
    const MODE: usize = 0x20;
    const MOST: usize = 0x18;
    const RADIUS: usize = 0x20;
    const PICTURE: usize = 0x28;

    unsafe extern "C-unwind" fn host(out: *mut Layer, window: *mut c_void, app: *mut c_void) -> *mut Layer {
        // Discord reads at a fixed place behind what it takes for a window. In
        // the app there is a 0, which means no layer.
        let found = window == WINDOW && app == APP && !NO_LAYER.get();
        (*out)[0] = !u64::from(u32::MAX) | u64::from(found);
        (*out)[1] = 0x55;
        if found {
            log("host".into());
        }
        out
    }
    unsafe extern "C-unwind" fn drop_host(host: *mut u64) {
        assert_eq!(*host, 0x55);
        log("drop".into());
    }
    unsafe extern "C-unwind" fn new(out: *mut Dialog, p: *const u8, n: usize, title: *mut SmolStr, a: *const Handler, av: *const Vtable, b: *const Handler, bv: *const Vtable) -> *mut Dialog {
        let title = bytes(title.cast()).unwrap();
        log(format!("new {} {:?}", str_at(p, n), str_at(title.as_ptr(), title.len())));
        DIALOG.set(Some(Open { draws: (a, av), acts: (b, bv) }));
        (*out)[SIZE / 8] = 0;
        (*out)[NO_HEADER / 8] = 0;
        (*out)[MODE / 8] = 0;
        (*out)[MOST / 8] = 0;
        out
    }
    unsafe extern "C-unwind" fn open_it(host: *const u64, p: *const u8, n: usize, dialog: *mut Dialog, app: *mut c_void) {
        assert_eq!((*host, app as usize), (0x55, 8));
        CLOSED.set(false);
        let bare = if (*dialog)[NO_HEADER / 8] == 1 { " bare" } else { "" };
        let raw = if (*dialog)[MODE / 8] == 2 { " raw" } else { "" };
        let most = match (*dialog)[MOST / 8] {
            0 => String::new(),
            v => format!(" most={}:{}", v as u32, f32::from_bits((v >> 32) as u32)),
        };
        log(format!("open {} size={}{bare}{raw}{most}", str_at(p, n), (*dialog)[SIZE / 8]));
    }
    unsafe extern "C-unwind" fn close(host: *const u64, p: *const u8, n: usize, flag: u8, app: *mut c_void) {
        assert_eq!((*host, app as usize), (0x55, 8));
        log(format!("close {} {flag}", str_at(p, n)));
        CLOSED.set(!STUCK.get());
    }
    unsafe fn entity(host: *const u64, p: *const u8, n: usize, app: *mut c_void) -> (u32, u32) {
        assert_eq!((*host, app as usize), (0x55, 8));
        log(format!("find {}", str_at(p, n)));
        (if str_at(p, n) == "ruscord-closed" || CLOSED.get() { 0 } else { 3 }, 4)
    }
    unsafe extern "C-unwind" fn notify(app: *mut c_void, number: u32, version: u32) {
        assert_eq!(app as usize, 8);
        log(format!("redraw {number} {version}"));
    }
    unsafe extern "C-unwind" fn alloc(size: usize, align: usize) -> *mut u8 {
        std::alloc::alloc(std::alloc::Layout::from_size_align(size, align).unwrap())
    }

    /// Vtables of `dyn Any`: two of a click, as each part of Discord has its
    /// own, and one of something else.
    #[repr(C)]
    struct AnyTable(usize, usize, usize, unsafe extern "C-unwind" fn(*mut u8, *const c_void) -> *mut u8);
    unsafe extern "C-unwind" fn act_id(out: *mut u8, _: *const c_void) -> *mut u8 {
        out.write_bytes(1, 16);
        out
    }
    unsafe extern "C-unwind" fn other_id(out: *mut u8, _: *const c_void) -> *mut u8 {
        out.write_bytes(2, 16);
        out
    }
    static ACT: AnyTable = AnyTable(0, 0x30, 8, act_id);
    static ACT_TOO: AnyTable = AnyTable(1, 0x30, 8, act_id);
    static OTHER: AnyTable = AnyTable(0, 0x20, 8, other_id);
    unsafe extern "C-unwind" fn slid_id(out: *mut u8, _: *const c_void) -> *mut u8 {
        out.write_bytes(4, 16);
        out
    }
    /// Two parts of Discord have the same event, each with its own vtable.
    static SLID: AnyTable = AnyTable(0, 0x14, 4, slid_id);
    static SLID_TOO: AnyTable = AnyTable(1, 0x14, 4, slid_id);
    /// What an element tells about the pointer, and the vtable for it.
    pub(crate) fn message(what: u8, flag: u8, place: [u32; 4]) -> impl Sized {
        let mut said = Slid { counters: [1, 1], what, place };
        // SAFETY: the byte behind `what` is only there to fill the room.
        unsafe { (&raw mut said.what).add(1).write(flag) };
        said
    }
    pub(crate) fn message_table() -> *const c_void {
        (&raw const SLID_TOO).cast()
    }
    static EVENT_ID: [u8; 16] = [3; 16];
    unsafe extern "C-unwind" fn event_id(out: *mut u8, _: *const c_void) -> *mut u8 {
        out.write_bytes(3, 16);
        out
    }
    static EVENT: AnyTable = AnyTable(0, 0x30, 8, event_id);

    /// As Discord's, which ends the program at anything else.
    unsafe extern "C-unwind" fn receive(view: *mut c_void, message: *const Shared, window: *mut c_void, app: *mut c_void) -> usize {
        assert_eq!((*message).1, (&raw const EVENT).cast());
        assert_eq!((window as usize, app as usize), (7, 8));
        log(format!("received by {}", *(view as *const u32)));
        if let Some(o) = GOES_TO.get() {
            act_on(&o, &*((*message).0 as *const u8).add(0x10).cast());
        }
        9
    }

    fn start() {
        DISCORD.get_or_init(discord);
    }
    fn discord() -> Discord {
        Discord {
            host, drop_host, new, open: open_it, close, entity, notify, alloc, picture, add_picture, map_clicks, new_text, el, px,
            text_style: style, text_color: ink, text, child, id, on_click, background: bg, flex, flex_col: col, min_w_0: min0,
            flex_none: fixed, cursor_pointer: pointer, items_center: center, justify_center: middle, full_width: full, gap, width: w,
            bare: Some(Bare { no_header: NO_HEADER, icon: put_icon }), max_height: Some(MOST), height: h, padding: pad, rounded: round, act: &raw const ACT as usize, event_id: EVENT_ID.as_ptr() as usize, size: SIZE, radius: RADIUS,
            colors: std::array::from_fn(|n| n * 4),
            slides: Some(Slides { on_drag: drag, on_bounds: bounds, on_hover: Some(hover), event: &raw const SLID as usize }),
            scrolls: Some(Scrolls { mode: MODE, scroll_y, min_height: low, bars: Some(BARS) }),
            hover: Some(Hover { fields, style: no_style, tint, underline: Some(underline), set: set_hover }),
            one_line: Some(dots),
            border: Some((line, line_ink)),
            tooltip: Some(tooltip),
            icon: Some(put_icon),
        }
    }

    /// Each colour has its own number.
    fn theme() -> *const u8 {
        static THEME: [u32; COLORS.len()] = {
            let mut t = [0; COLORS.len()];
            let mut n = 0;
            while n < t.len() {
                t[n] = 0xC0 + n as u32;
                n += 1;
            }
            t
        };
        THEME.as_ptr().cast()
    }

    /// What was drawn, as the calls that made it, with the content of each
    /// element in brackets.
    pub fn shown(f: impl FnOnce(&Draw) -> El) -> String {
        start();
        take(f(&Draw { discord: DISCORD.get().unwrap(), theme: theme(), raw: false, scrolled: None }))
    }

    /// The same in a window `with_columns`.
    pub fn shown_raw(f: impl FnOnce(&Draw) -> El) -> String {
        start();
        take(f(&Draw { discord: DISCORD.get().unwrap(), theme: theme(), raw: true, scrolled: None }))
    }

    /// What is in a drawing, from top to bottom.
    pub struct Drawing {
        pub texts: Vec<String>,
        pub pictures: Vec<String>,
    }

    pub fn drawing(f: impl FnOnce(&Draw) -> El) -> Drawing {
        let all = shown(f);
        // No text in these tests has quotes in it.
        let texts = all.split('"').skip(1).step_by(2).map(Into::into).collect();
        let pictures = all.split('<').skip(1).filter_map(|p| Some(p.split_once(' ')?.0.into())).collect();
        Drawing { texts, pictures }
    }

    struct Test(After);
    impl Content for Test {
        fn draw(&mut self, d: &Draw) -> El {
            if self.0 == After::Close {
                panic!("a bug");
            }
            d.press(d.text(Style::Body, Color::Default, "Hi"), [5, 6])
        }
        fn on(&mut self, event: Event, _: &Place) -> After {
            EVENTS.with_borrow_mut(|e| e.push(event));
            self.0
        }
    }

    const WINDOW: *mut c_void = 7 as _;
    const APP: *mut c_void = 8 as _;

    fn opened(after: After, read: Option<Read>) -> Open {
        start();
        let window = Window::new("test", "A window", Size::Large, Test(after));
        assert!(unsafe { open(WINDOW, APP, Window { read, ..window }) });
        DIALOG.take().unwrap()
    }

    unsafe fn draw_it(o: &Open) -> [List; 2] {
        let call: unsafe extern "C-unwind" fn(*mut [List; 2], usize, *const u8, *const c_void) -> *mut [List; 2] = std::mem::transmute((*o.draws.1).call);
        let mut out = MaybeUninit::uninit();
        call(out.as_mut_ptr(), o.draws.0 as usize + 0x10, theme(), std::ptr::null());
        out.assume_init()
    }
    unsafe fn act_on(o: &Open, said: &Said) {
        let call: unsafe extern "C-unwind" fn(usize, *const Said, *mut c_void) = std::mem::transmute((*o.acts.1).call);
        // These three, and no window.
        call(o.acts.0 as usize + 0x10, said, APP);
    }
    unsafe fn map_it(o: &Open, message: Shared) -> Shared {
        let call: unsafe fn(usize, *const Shared) -> Shared = std::mem::transmute(MAPS.call);
        call(o.draws.0 as usize + 0x10, &message)
    }
    fn gone(o: &Open) {
        unsafe { (*o.draws.0).strong.set(1) };
    }

    #[test]
    fn layouts_are_those_of_discord() {
        assert_eq!((offset_of!(Handler, weak), offset_of!(Handler, inner)), (8, COUNTERS));
        assert!(align_of::<RefCell<Inner>>() <= 16);
        assert_eq!((offset_of!(Act, weak), offset_of!(Act, said), size_of::<Act>()), (8, 0x10, 0x40));
        assert_eq!((offset_of!(Vtable, size), offset_of!(Vtable, align), offset_of!(Vtable, call)), (8, 0x10, 0x28));
        assert_eq!(size_of::<[List; 2]>(), 0x30);
        assert_eq!((offset_of!(Slid, what), offset_of!(Slid, place)), (0x10, 0x14));
        assert_eq!((offset_of!(Slide, strong), offset_of!(Slide, inner)), (0, COUNTERS));
        assert!(align_of::<RefCell<Sliding>>() <= 16);
    }

    /// Discord's code returns the number in eax and the version in edx.
    #[test]
    fn a_pair_comes_back_in_two_registers() {
        // mov eax,3; mov edx,4
        let (report, base) = testing::image(&[("f", &[0xB8, 3, 0, 0, 0, 0xBA, 4, 0, 0, 0])]);
        let host = Host { report: &report, base };
        let f: unsafe fn(*const u64, *const u8, usize, *mut c_void) -> (u32, u32) = unsafe { host.call("f").unwrap() };
        assert_eq!(unsafe { f(std::ptr::null(), std::ptr::null(), 0, std::ptr::null_mut()) }, (3, 4));
        let (report, base) = testing::image(&[("g", &[0x48, 0x89, 0xC8, 0x90])]); // mov rax,rcx
        let host = Host { report: &report, base };
        let g: unsafe fn(usize, usize) -> (usize, usize) = unsafe { host.call("g").unwrap() };
        assert_eq!(unsafe { g(1, 2) }, (1, 2), "rcx to rax, rdx stays");
    }

    #[test]
    fn opens_in_the_window_of_the_click() {
        let o = opened(After::Nothing, None);
        assert_eq!(logged(), ["host", "new ruscord-test \"A window\"", "open ruscord-test size=2"]);
        assert_eq!(unsafe { (*o.draws.0).strong.get() }, 3, "two for Discord, one for us");
        gone(&o);
        NO_LAYER.set(true);
        assert!(!unsafe { open(WINDOW, APP, Window::new("test", "", Size::Small, Test(After::Nothing))) });
        NO_LAYER.set(false);
        assert_eq!(logged(), [""; 0]);
    }

    #[test]
    fn a_window_without_a_header_has_an_x_of_its_own() {
        start();
        let window = Window::new("test", "A window", Size::Large, Test(After::Nothing)).without_header();
        assert!(unsafe { open(WINDOW, APP, window) });
        let o = DIALOG.take().unwrap();
        assert_eq!(logged(), ["host", "new ruscord-test \"A window\"", "open ruscord-test size=2 bare"]);
        let x = shown(|d| d.x().unwrap());
        let el = "el #ruscord-x fixed flex center middle w=48 h=48 pointer icon:icons/XLarge.svg c8 44";
        assert_eq!(x, format!("el flex col #ruscord-about-x fixed [{el} round=10 hover=d4 click:close] about:Close"));
        // Without the two it still closes.
        let plain = Discord { hover: None, tooltip: None, ..discord() };
        let d = Draw { discord: &plain, theme: theme(), raw: false, scrolled: None };
        assert_eq!(take(d.x().unwrap()), format!("{el} click:close"));
        unsafe { act_on(&o, &Act::on("close").said) };
        assert_eq!(logged(), ["close ruscord-test 1", "find ruscord-test", "drop"]);
        gone(&o);
    }

    #[test]
    fn a_closed_window_makes_room_for_the_next() {
        let one = opened(After::Nothing, None);
        let other = opened(After::Nothing, None);
        assert_ne!(one.draws.0, other.draws.0);
        gone(&one);
        assert_eq!(opened(After::Nothing, None).draws.0, one.draws.0);
    }

    #[test]
    fn draws_what_the_content_makes() {
        let o = opened(After::Nothing, None);
        let id = click_with([5, 6]).id;
        let [content, footer] = unsafe { draw_it(&o) };
        assert_eq!((content.cap, content.len, footer.cap, footer.len, footer.ptr as usize), (1, 1, 0, 0, 8));
        assert_eq!(
            take(unsafe { *content.ptr }),
            format!("el flex col [el flex col #{id} min0 pointer [el min0 style=12 ink=c0 \"Hi\"] click:{id}] map")
        );
    }

    #[test]
    fn a_bug_leaves_the_window_empty() {
        let o = opened(After::Close, None);
        let [content, _] = unsafe { draw_it(&o) };
        assert_eq!((content.cap, content.len, content.ptr as usize), (0, 0, 8));
    }

    #[test]
    fn a_click_reaches_the_content_with_its_data() {
        for (after, then) in [
            (After::Nothing, &[][..]),
            (After::Redraw, &["find ruscord-test", "redraw 3 4"]),
            (After::Close, &["close ruscord-test 1", "find ruscord-test", "drop"]),
        ] {
            let o = opened(after, None);
            logged();
            unsafe { act_on(&o, &click_with([5, 6]).act.said) };
            assert_eq!(EVENTS.take(), [Event::Click([5, 6])]);
            assert_eq!(logged(), then);
        }
    }

    #[test]
    fn an_open_window_can_be_told_something() {
        let o = opened(After::Close, None);
        logged();
        let tell = |id| unsafe { send(WINDOW, APP, id, Event::Click([2, 0])) };
        assert!(!tell("other"));
        assert_eq!(logged(), [""; 0]);
        assert!(tell("test"));
        assert_eq!(EVENTS.take(), [Event::Click([2, 0])]);
        assert_eq!(logged(), ["host", "find ruscord-test", "drop", "close ruscord-test 1", "find ruscord-test", "drop"]);
        gone(&o);
        assert!(!tell("test"), "it is closed");
        assert_eq!(logged(), [""; 0]);
    }

    #[test]
    fn an_open_window_can_be_drawn_again() {
        start();
        assert!(unsafe { redraw(WINDOW, APP, "test") });
        assert_eq!(logged(), ["host", "find ruscord-test", "drop", "redraw 3 4"]);
        assert!(!unsafe { redraw(WINDOW, APP, "closed") });
        assert_eq!(logged(), ["host", "find ruscord-closed", "drop"]);
    }

    #[test]
    fn closes_as_discord_does() {
        let o = opened(After::Nothing, None);
        logged();
        unsafe {
            act_on(&o, &[BUTTON | 1, 0, 0, 0, 0, 0]);
            act_on(&o, &Act::on("other").said);
            act_on(&o, &Act::on("ruscord:9999").said);
        }
        assert_eq!(logged(), [""; 0]);
        unsafe { act_on(&o, &[CLOSE, 0, 0, 0, 0, 0]) };
        assert_eq!(logged(), ["close ruscord-test 0", "find ruscord-test", "drop"]);
        // Again while it fades out.
        unsafe { act_on(&o, &Act::on("close").said) };
        assert_eq!(logged(), [""; 0]);
        let o = opened(After::Nothing, None);
        logged();
        unsafe { act_on(&o, &Act::on("close").said) };
        assert_eq!(logged(), ["close ruscord-test 1", "find ruscord-test", "drop"]);
        assert_eq!(EVENTS.take(), []);
    }

    /// Any of the messages that Discord sends for its X, Esc and a click
    /// outside, all the way from the hook.
    fn sent(o: Option<&Open>, said: &'static Act) -> Vec<String> {
        RECEIVE.store(receive as Receive as usize, Ordering::Release);
        GOES_TO.set(o.copied());
        logged();
        let to: [u32; 2] = [3, 4];
        let message: Shared = ((said as *const Act).cast(), (&raw const EVENT).cast());
        assert_eq!(unsafe { received(to.as_ptr() as _, &message, WINDOW, APP) }, 9);
        GOES_TO.set(None);
        logged()
    }

    fn close_event() -> &'static Act {
        Box::leak(Box::new(Act { strong: Cell::new(1), weak: Cell::new(1), said: [CLOSE, 0, 0, 0, 0, 0] }))
    }

    #[test]
    fn a_message_closes_the_window_once() {
        for said in [close_event(), Act::on("close")] {
            let o = opened(After::Nothing, None);
            let flag = u8::from(said.said[0] == BUTTON);
            assert_eq!(sent(Some(&o), said), ["find ruscord-test", "received by 3", &format!("close ruscord-test {flag}"), "find ruscord-test", "drop"]);
            gone(&o);
        }
    }

    /// The first is replaced while Discord may still hold it.
    #[test]
    fn a_window_opened_twice_closes_and_draws_again() {
        for said in [close_event(), Act::on("close")] {
            let first = opened(After::Redraw, None);
            let second = opened(After::Redraw, None);
            logged();
            unsafe { act_on(&second, &click_with([5, 6]).act.said) };
            assert_eq!(logged(), ["find ruscord-test", "redraw 3 4"]);
            gone(&first);
            assert_eq!(sent(Some(&second), said)[2..], [format!("close ruscord-test {}", u8::from(said.said[0] == BUTTON)), "find ruscord-test".into(), "drop".into()]);
            gone(&second);
        }
        assert_eq!(EVENTS.take().len(), 2);
    }

    /// Whatever goes wrong on the way to `acted`.
    #[test]
    fn a_window_that_did_not_close_is_closed_from_outside() {
        for said in [close_event(), Act::on("close")] {
            let o = opened(After::Nothing, None);
            assert_eq!(sent(None, said), ["find ruscord-test", "received by 3", "find ruscord-test", "close ruscord-test 1", "find ruscord-test", "drop"]);
            gone(&o);
        }
        let o = opened(After::Nothing, None);
        assert_eq!(sent(None, Act::on("other")), ["find ruscord-test", "received by 3"], "nobody asked");
        STUCK.set(true);
        sent(Some(&o), close_event());
        STUCK.set(false);
        assert_eq!(sent(Some(&o), close_event()).last().unwrap(), "drop", "the next try can still close it");
        gone(&o);
    }

    #[test]
    fn discords_own_dialogs_are_left_alone() {
        assert_eq!(sent(None, close_event()), ["received by 3"]);
        let o = opened(After::Nothing, None);
        CLOSED.set(true);
        assert_eq!(sent(None, close_event()), ["find ruscord-test", "received by 3"]);
        gone(&o);
    }

    #[test]
    fn clicks_pass_and_are_counted() {
        let o = opened(After::Nothing, None);
        let act = Act::on("x");
        for table in [&ACT, &ACT_TOO] {
            let message: Shared = ((act as *const Act).cast(), (table as *const AnyTable).cast());
            assert_eq!(unsafe { map_it(&o, message) }, message);
        }
        assert_eq!(act.strong.get(), 3);
    }

    #[test]
    fn other_messages_become_events_or_nothing() {
        unsafe fn read(m: *const Message, v: *const VTable) -> Option<Event> {
            assert_eq!(v as usize, &raw const OTHER as usize);
            (m as usize == 1).then(|| Event::Text(2, "abc".into()))
        }
        let o = opened(After::Nothing, Some(read));
        let other = (&raw const OTHER).cast();
        for (message, events) in [(1, vec![Event::Text(2, "abc".into())]), (2, vec![])] {
            let (said, table) = unsafe { map_it(&o, (message as *const c_void, other)) };
            assert_eq!(table, (&raw const ACT).cast(), "Discord's dialog only knows clicks");
            unsafe { act_on(&o, &(*(said as *const Act)).said) };
            assert_eq!(EVENTS.take(), events);
        }
        let deaf = opened(After::Nothing, None);
        let (said, _) = unsafe { map_it(&deaf, (1 as *const c_void, other)) };
        unsafe { act_on(&deaf, &(*(said as *const Act)).said) };
        assert_eq!(EVENTS.take(), []);
    }

    #[test]
    fn a_message_that_goes_past_the_map_is_dropped() {
        start();
        logged();
        RECEIVE.store(receive as Receive as usize, Ordering::Release);
        let send = |said: usize, table: &'static AnyTable| unsafe {
            let message: Shared = (said as *const c_void, (table as *const AnyTable).cast());
            received([6u32, 0].as_ptr() as _, &message, WINDOW, APP)
        };
        assert_eq!(send(1, &EVENT), 9);
        assert_eq!(logged(), ["received by 6"]);
        // A click that nothing translated, and something unknown.
        assert_eq!((send(2, &ACT), send(3, &OTHER)), (0, 0));
        assert_eq!(logged(), [""; 0]);
        assert_eq!(EVENTS.take(), []);
    }

    /// What a text field sends in each case is at the top of this file. Its
    /// message is Discord's settings one, which a dialog does not know.
    #[test]
    fn a_text_field_can_be_used_in_a_window() {
        /// Two counts, and the text in place of the message.
        type Counted = ([usize; 2], &'static str);
        const FOREIGN: &str = "another field of Discord's";
        unsafe fn read(m: *const Message, _: *const VTable) -> Option<Event> {
            let (_, text) = *(m as *const Counted);
            (text != FOREIGN).then(|| Event::Text(5, text.into()))
        }
        let o = opened(After::Nothing, Some(read));
        let other = (&raw const OTHER).cast();
        for text in ["typed", "a long text that was pasted", "", FOREIGN] {
            let message: Counted = ([1, 1], text);
            unsafe {
                let (said, table) = map_it(&o, ((&raw const message).cast(), other));
                assert_eq!(table, (&raw const ACT).cast(), "{text}");
                act_on(&o, &(*(said as *const Act)).said);
            }
            let events = if text == FOREIGN { vec![] } else { vec![Event::Text(5, text.into())] };
            assert_eq!(EVENTS.take(), events, "{text}");
        }
        // Its last message can come after the window has closed.
        gone(&o);
        let late: Counted = ([1, 1], "late");
        let (_, table) = unsafe { map_it(&o, ((&raw const late).cast(), other)) };
        assert_eq!(table, (&raw const ACT).cast());
    }

    #[test]
    fn the_same_data_gives_the_same_click() {
        let (a, b, c) = (click_with([1, 2]), click_with([1, 3]), click_with([1, 2]));
        assert!(std::ptr::eq(a.act, c.act) && a.id == c.id && a.id != b.id);
        assert_eq!(data_of(b.id.as_bytes()), Some([1, 3]));
        assert_eq!([&b"ruscord:"[..], b"ruscord:-", b"close"].map(data_of), [None; 3]);
    }

    #[test]
    fn rows_and_columns() {
        let t = |d: &Draw, s: &str| d.text(Style::Small, Color::Muted, s);
        let text = |s: &str| format!("el min0 style=f ink=c2 {s:?}");
        assert_eq!(shown(|d| d.row(8.0, vec![t(d, "a"), t(d, "b")])), format!("el flex min0 center gap=16 [{}] [{}]", text("a"), text("b")));
        assert_eq!(shown(|d| d.column(4.0, vec![t(d, "a")])), format!("el flex col min0 gap=8 [{}]", text("a")));
        assert_eq!(
            shown(|d| d.columns(16.0, vec![t(d, "a"), t(d, "b")])),
            format!("el flex full gap=32 [el flex col full min0 [{}]] [el flex col full min0 [{}]]", text("a"), text("b"))
        );
        assert_eq!(
            shown(|d| d.beside(8.0, 200.0, t(d, "a"), t(d, "b"))),
            format!("el flex full gap=16 [el flex col w=400 fixed [{}]] [el flex col full min0 [{}]]", text("a"), text("b"))
        );
        assert_eq!(
            shown(|d| d.aside(8.0, 22.0, t(d, "a"), t(d, "b"))),
            format!("el flex center full gap=16 [el flex col full min0 [{}]] [el flex col w=44 fixed [{}]]", text("a"), text("b"))
        );
    }

    #[test]
    fn parts() {
        assert_eq!(shown(|d| d.line(1.0, Color::Line)), "el full h=2 fixed bg=c4");
        assert_eq!(shown(|d| d.tile(Color::Own(0x123456), 24.0, 12.0, 6.0, None)), "el fixed flex center middle w=48 h=24 round=12 bg=123456ff");
        assert_eq!(shown(|d| d.card(None, 8.0, 5.0, d.space(1.0))), "el flex col min0 pad=16 round=10 [el h=2 fixed]");
        let id = click_with([9, 9]).id;
        assert_eq!(
            shown(|d| d.button("Save", Kind::Main, [9, 9])),
            format!("el flex col #{id} min0 pointer [el flex col min0 pad=16 round=16 bg=cc [el min0 style=10 ink=cd \"Save\"]] click:{id} fixed")
        );
    }

    #[test]
    fn the_smaller_bar_has_one_line_with_the_blue_on_it() {
        let s = shown(|d| d.tab_bar(&["One", "Two"], 0, |n| [71, n as u64]));
        assert_eq!((s.matches("h=4 fixed bg=d1").count(), s.matches("style=11 ink=c9 \"One\"").count(), s.matches("style=11 ink=c8 \"Two\"").count()), (1, 1, 1), "{s}");
        // Below the gap, the other name and what is left.
        assert_eq!((s.matches("h=2 fixed bg=c4").count(), s.matches("w=128 fixed").count()), (3, 1), "{s}");
        assert!(s.contains(click_with([71, 0]).id) && s.contains(click_with([71, 1]).id));
    }

    #[test]
    fn a_line_between_two_columns_is_as_high_as_they_are() {
        let text = |n: &str| format!("el min0 style=f ink=c2 \"{n}\"");
        assert_eq!(
            shown(|d| d.split(8.0, 200.0, d.text(Style::Small, Color::Muted, "a"), d.text(Style::Small, Color::Muted, "b"))),
            format!("el flex full gap=16 [el flex col w=400 fixed [{}]] [el w=4 fixed bg=c5] [el flex col full min0 [{}]]", text("a"), text("b")),
            "neither a height nor a middle"
        );
    }

    #[test]
    fn a_choice_shows_where_the_pointer_is() {
        let id = click_with([8, 1]).id;
        let look = |chosen| shown(|d| d.choice(d.space(1.0), chosen, [8, 1]));
        assert_eq!(look(true), format!("el flex col #{id} min0 pointer pad=16 round=10 bg=c7 [el h=2 fixed] click:{id}"));
        assert_eq!(look(false), format!("el flex col #{id} min0 pointer pad=16 round=10 hover=d4 [el h=2 fixed] click:{id}"));
    }

    #[test]
    fn small_parts_of_a_list() {
        assert_eq!(shown(|d| d.framed(24.0, 4.0, d.space(1.0))), "el fixed flex center middle w=48 h=48 round=8 line=2 line_ink=c7 [el h=2 fixed]");
        assert_eq!(shown(|d| d.about("x", "Why", d.space(1.0))), "el flex col #ruscord-x fixed [el h=2 fixed] about:Why");
        assert_eq!(shown(|d| d.one_line(Style::Body, Color::Default, "a")), "el min0 style=12 ink=c0 \"a\" dots");
        assert_eq!(shown(|d| d.icon("icons/Crown.svg", Color::Faint, 18.0).unwrap()), "el fixed icon:icons/Crown.svg d5 36");
        // Where Discord has none of it.
        start();
        let old = Discord { hover: None, one_line: None, border: None, tooltip: None, icon: None, ..discord() };
        let d = Draw { discord: &old, theme: theme(), raw: false, scrolled: None };
        let plain = [d.framed(24.0, 4.0, d.space(1.0)), d.about("x", "Why", d.space(1.0)), d.choice(d.space(1.0), false, [8, 1])].map(take);
        assert!(plain[0].contains("bg=c5") && plain[1] == "el h=2 fixed" && !plain[2].contains("hover"), "{plain:?}");
        assert!(d.icon("icons/Crown.svg", Color::Faint, 18.0).is_none());
    }

    #[test]
    fn two_columns_scroll_beside_a_line_that_stands_still() {
        let t = |d: &Draw, s: &str| d.text(Style::Small, Color::Muted, s);
        let text = |s: &str| format!("[el min0 style=f ink=c2 \"{s}\"");
        let columns = |d: &Draw| Some(Columns { width: 200.0, left: t(d, "a"), right: t(d, "b"), of: 3 });
        assert_eq!(
            shown_raw(|d| d.two_columns(vec![], columns(d))),
            format!(
                "el flex col min0 low=0 [el h=32 fixed] [el flex full low=0 [el w=48 fixed] \
                 [el flex col #ruscord-left min0 low=0 scroll {} fixed] w=400 fixed] [el w=16 fixed] [el w=4 fixed bg=c5] [el w=16 fixed] \
                 [el flex col #ruscord-right-3 min0 low=0 scroll {} fixed] full] [el w=16 fixed] [el w=32 fixed]] [el h=32 fixed]",
                text("a"),
                text("b")
            )
        );
        let s = shown_raw(|d| d.two_columns(vec![t(d, "note")], None));
        assert!(s.starts_with("el flex col min0 low=0 [el h=32 fixed] [el flex full [el w=48 fixed]") && s.ends_with("fixed] [el h=32 fixed]"), "{s}");
        // Where the window scrolls as a whole.
        assert_eq!(
            shown(|d| d.two_columns(vec![t(d, "note")], columns(d))),
            format!("el flex col min0 gap=32 {}] [{}]", text("note"), shown(|d| d.split(8.0, 200.0, t(d, "a"), t(d, "b"))))
        );
    }

    #[test]
    fn a_window_can_be_higher_than_discords() {
        assert_eq!([None, Some(0.0), Some(2000.0), Some(950.0), Some(500.0)].map(|h| room_for(760.0, h)), [760.0, 760.0, 760.0, 760.0, 400.0]);
        start();
        assert!(unsafe { open(WINDOW, APP, Window::new("test", "A window", Size::Large, Test(After::Nothing)).at_most(760.0)) });
        // The test has no window that could be too small.
        assert_eq!(logged().last().unwrap(), "open ruscord-test size=2 most=1:760");
        gone(&DIALOG.take().unwrap());
    }

    #[test]
    fn a_thumb_is_as_long_as_the_part_that_is_seen() {
        assert_eq!(thumb([400.0, 400.0, 0.0], 40.0), Some([0.0, 200.0]));
        assert_eq!(thumb([400.0, 400.0, 200.0], 40.0), Some([100.0, 200.0]));
        // Not shorter than Discord's, and never outside.
        assert_eq!(thumb([400.0, 39600.0, 99999.0], 40.0), Some([360.0, 40.0]));
        for nothing in [[400.0, 0.0, 0.0], [0.0; 3], [30.0, 10.0, 0.0], [f32::NAN, 1.0, 1.0]] {
            assert_eq!(thumb(nothing, 40.0), None);
        }
    }

    #[test]
    fn scrollbars_follow_what_discord_knows() {
        start();
        let scrolled = unsafe { Scrolled::new(BARS) }.unwrap();
        let shown = |of| {
            let d = Draw { discord: DISCORD.get().unwrap(), theme: theme(), raw: true, scrolled: Some(&scrolled) };
            let t = |s: &str| d.text(Style::Small, Color::Muted, s);
            let s = take(d.two_columns(vec![], Some(Columns { width: 200.0, left: t("a"), right: t("b"), of })));
            (s.matches("bg=d6").count(), scrolled.again.take(), s)
        };
        let (bars, again, s) = shown(3);
        assert!((bars, again) == (0, true) && s.matches("scroll track").count() == 2, "{s}");
        was_drawn(&scrolled.columns[0], [200.0, 0.0, 0.0]);
        was_drawn(&scrolled.columns[1], [400.0, 400.0, 100.0]);
        let (bars, again, s) = shown(3);
        assert!((bars, again) == (1, true), "{s}");
        assert!(s.contains("[el flex col w=16 fixed low=0 center [el h=50 fixed] [el fixed w=8 h=200 round=4 bg=d6]] [el w=32 fixed]"), "{s}");
        // Scrolling alone is drawn by Discord.
        was_drawn(&scrolled.columns[1], [400.0, 400.0, 200.0]);
        assert_eq!((shown(3).0, shown(3).1), (1, false));
        // Another content starts at its top.
        assert_eq!((shown(4).0, unsafe { scrolled.columns[1].seen(&BARS) }), (0, [400.0, 0.0, 0.0]));
        // What Discord is changing is left alone.
        was_drawn(&scrolled.columns[1], [400.0, 400.0, 200.0]);
        unsafe { scrolled.columns[1].0.add(BORROWED).cast::<isize>().write(-1) };
        assert_eq!(shown(4).0, 0);
        unsafe { scrolled.columns[1].0.add(BORROWED).cast::<isize>().write(0) };
        let both = [0, 1].map(|n: usize| scrolled.columns[n].0);
        drop(scrolled);
        let again = unsafe { Scrolled::new(BARS) }.unwrap();
        assert!(both.contains(&again.columns[0].0) && both.contains(&again.columns[1].0) && again.columns[0].0 != again.columns[1].0);
    }

    #[test]
    fn a_window_with_columns_leaves_the_scrolling_to_them() {
        start();
        assert!(unsafe { open(WINDOW, APP, Window::new("test", "A window", Size::Large, Test(After::Nothing)).with_columns()) });
        let o = DIALOG.take().unwrap();
        assert_eq!(logged()[2..], ["open ruscord-test size=2 raw", "find ruscord-test"]);
        let [content, _] = unsafe { draw_it(&o) };
        assert!(take(unsafe { *content.ptr }).starts_with("el flex col low=0 ["));
        gone(&o);
    }

    #[test]
    fn room_corners_and_mentions() {
        let t = |d: &Draw| d.text(Style::Small, Color::Muted, "a");
        let text = "el min0 style=f ink=c2 \"a\"";
        assert_eq!(shown(|d| d.inset(12.0, t(d))), format!("el flex full [el w=24 fixed] [el flex col full min0 [{text}]] [el w=24 fixed]"));
        assert_eq!(shown(|d| d.corner(24.0, t(d), t(d))), format!("el flex full [el flex col full min0 [{text}]] [el flex col w=48 fixed [{text}]]"));
        assert_eq!(
            shown(|d| d.mention("@a")),
            "el flex min0 center h=32 round=6 bg=d3 [el w=4 fixed] [el min0 style=13 ink=d2 \"@a\"] [el w=4 fixed]"
        );
    }

    #[test]
    fn a_link_is_underlined_below_the_pointer() {
        let all = shown(|d| d.link(d.text(Style::Body, Color::Default, "Hi"), [5, 6]));
        assert!(all.contains("hover=line") && all.contains("click:") && all.contains("\"Hi\""), "{all}");
    }

    #[test]
    fn only_the_open_tab_is_underlined() {
        let s = shown(|d| d.tabs(&["One", "Two"], 1, |n| [70, n as u64]));
        assert_eq!((s.matches("bg=c9").count(), s.matches("ink=c9 \"Two\"").count(), s.matches("ink=c8 \"One\"").count()), (1, 1, 1), "{s}");
        assert!(s.ends_with("[el full h=2 fixed bg=c4]") && s.contains(click_with([70, 0]).id) && s.contains(click_with([70, 1]).id));
    }

    #[test]
    fn a_slider_is_filled_up_to_its_knob() {
        // In a build where nothing tells of a drag.
        let discord = Discord { slides: None, ..discord() };
        let shown = |f: &dyn Fn(&Draw) -> El| take(f(&Draw { discord: &discord, theme: theme(), raw: false, scrolled: None }));
        let marks = ["1", "2", "3", "4"].map(String::from);
        let s = shown(&|d| d.slider(&marks, 2, true, |n| [71, n as u64]));
        let cells: Vec<_> = s.split("click:").collect();
        assert_eq!(cells.len(), 5, "each mark can be clicked: {s}");
        // Of the track left and right of each mark: filled, not filled, none.
        let pieces = |cell: &str| [cell.matches("bg=cc").count(), cell.matches("bg=c5").count(), cell.matches("[el h=16 fixed]").count()];
        assert_eq!([0, 1, 2, 3].map(|n| pieces(cells[n])), [[1, 0, 1], [2, 0, 0], [1, 1, 0], [0, 1, 1]], "{s}");
        assert_eq!([0, 1, 2, 3].map(|n| cells[n].contains("bg=ffffffff")), [false, false, true, false], "the knob");
        assert!((0..4).all(|n| cells[n].contains(&format!("{:?}", marks[n])) && cells[n].contains(click_with([71, n as u64]).id)));

        let many: Vec<String> = (0..20).map(|n| format!("m{n}")).collect();
        let s = shown(&|d| d.slider(&many, 0, true, |n| [72, n as u64]));
        assert_eq!((s.matches("click:").count(), s.matches("\"m").count()), (20, 10), "every second has a text");
    }

    #[test]
    fn a_slider_can_be_dragged() {
        let o = opened(After::Nothing, None);
        let marks = ["1", "2", "3", "4"].map(String::from);
        let draw = |chosen: usize| shown(|d| d.slider(&marks, chosen, true, |n| [73, n as u64]));
        let id = click_with([73, 0]).id;
        let s = draw(1);
        assert!(s.starts_with("el flex full gap=0 [") && s.ends_with(&format!("] #{id} pointer bounds drag slides")), "{s}");
        assert!(!s.contains("click:"), "a click inside would take the button: {s}");
        let slide = SLIDER.get();
        // Through the slider and the window, as Discord does.
        let say = |what: u8, place: [u32; 4], table: &'static AnyTable| unsafe {
            let said = Slid { counters: [1, 1], what, place };
            let call: unsafe fn(usize, *const Shared) -> Shared = std::mem::transmute(SLIDES.call);
            let click = call(slide as usize + COUNTERS, &((&raw const said).cast(), (table as *const AnyTable).cast()));
            assert_eq!((click.1, said.counters), ((&raw const ACT).cast(), [1, 1]), "it only borrows");
            let (act, table) = map_it(&o, click);
            assert_eq!((act, table), click);
            act_on(&o, &(*(act as *const Act)).said);
            EVENTS.take()
        };
        let drag = |phase: u32, x: f32| say(DRAGGED, [phase, x.to_bits(), 5f32.to_bits(), 0], &SLID);
        let bounds = |left: f32, width: f32| say(PLACED, [left, 7.0, width, 40.0].map(f32::to_bits), &SLID_TOO);
        let mark = |n: u64| vec![Event::Click([73, n])];

        assert_eq!(drag(DOWN, 350.0), [], "not before it is known where the slider is");
        assert_eq!(bounds(100.0, 400.0), []);
        assert_eq!(drag(DOWN, 250.0), [], "it is there already");
        assert_eq!(drag(MOVED, 299.0), []);
        assert_eq!(drag(MOVED, 301.0), mark(2));
        assert_eq!(drag(MOVED, 399.0), [], "each mark once");
        draw(2);
        assert_eq!(SLIDER.get(), slide, "a drawing does not end the drag");
        assert_eq!(drag(MOVED, 9000.0), mark(3));
        assert_eq!(drag(MOVED, -50.0), mark(0));
        assert_eq!([2, 3, 77].map(|end| drag(end, 350.0)), [[], [], []], "the end is where the last move was");
        assert_eq!(drag(DOWN, 350.0), mark(2), "a click");
        for x in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(drag(MOVED, x), []);
        }
        assert_eq!(say(4, [1, 0, 0, 0], &SLID), [], "the pointer is above it");
        bounds(0.0, 0.0);
        assert_eq!(drag(DOWN, 1.0), [], "nothing to divide by");
        bounds(1000.0, 400.0);
        assert_eq!(drag(DOWN, 1001.0), mark(0), "it has moved");
        assert!(unsafe { (*slide).strong.get() } >= 1);

        shown(|d| d.slider(&marks[..2], 0, true, |n| [74, n as u64]));
        assert_ne!(SLIDER.get(), slide, "each slider has its own");
        assert_eq!(shown(|d| d.slider(&[], 0, true, |n| [75, n as u64])), "el flex full gap=0");
    }

    #[test]
    fn a_slider_lets_other_messages_pass() {
        shown(|d| d.slider(&["1".into()], 0, true, |n| [76, n as u64]));
        let act = Act::on("x");
        let message: Shared = ((act as *const Act).cast(), (&raw const ACT).cast());
        let call: unsafe fn(usize, *const Shared) -> Shared = unsafe { std::mem::transmute(SLIDES.call) };
        assert_eq!(unsafe { call(SLIDER.get() as usize + COUNTERS, &message) }, message);
        assert_eq!(act.strong.get(), 2);
    }

    #[test]
    fn pictures_come_only_from_discord() {
        let url = "https://cdn.discordapp.com/icons/1/a.png?size=96";
        assert_eq!(shown(|d| d.picture(url, 48.0, 40.0, 24.0).unwrap()), format!("el fixed <{url} 96x80 r48>"));
        start();
        let d = Draw { discord: DISCORD.get().unwrap(), theme: theme(), raw: false, scrolled: None };
        for other in ["https://example.com/a.png", "https://cdn.discordapp.com.example.com/a.png", "http://cdn.discordapp.com/a.png"] {
            assert_eq!(d.picture(other, 1.0, 1.0, 0.0), None);
        }
    }
}
