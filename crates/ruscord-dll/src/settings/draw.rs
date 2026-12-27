//! Drawing a page with Discord's own page parts.
//!
//! Every part takes over the element it is given and returns the one to go
//! on with. Nothing here may be called off Discord's UI thread.

use std::ffi::c_void;

use super::entry::{NO_ICON, STATIC_TEXT};
use super::list::on_off;
use super::message::{Action, Filter, List, Message, VTable, VTABLE};
use super::model::Block;
use crate::plugins::tags;
use crate::shared::field::{self, Field};
use crate::shared::icon::{Icon, PutIcon};

/// A Discord UI element.
pub type El = *mut c_void;

/// Discord's 24-byte string, in the form that points at text which is never
/// freed: Discord neither copies nor drops it.
#[repr(C)]
pub struct SmolStr {
    tag: u8,
    pad: [u8; 7],
    ptr: *const u8,
    len: usize,
}

impl SmolStr {
    pub fn new(s: &'static str) -> Self {
        SmolStr { tag: STATIC_TEXT, pad: [0; 7], ptr: s.as_ptr(), len: s.len() }
    }

    /// Where Discord allows for no text at all.
    pub fn none() -> Self {
        SmolStr { tag: 0xFF, pad: [0; 7], ptr: std::ptr::null(), len: 0 }
    }
}

/// What Discord's switch row takes besides its state. Left out are an element
/// or address of 0, and an icon of `NO_ICON`.
#[repr(C)]
pub struct SwitchOpts {
    spoken_label: SmolStr,
    spoken_description: SmolStr,
    after_label: El,
    description: El,
    /// A text whose use is not known; always left out.
    other_text: [usize; 2],
    icon: u16,
    pad: [u8; 6],
}

impl SwitchOpts {
    fn new(description: El) -> Self {
        SwitchOpts {
            spoken_label: SmolStr::none(),
            spoken_description: SmolStr::none(),
            after_label: std::ptr::null_mut(),
            description,
            other_text: [0; 2],
            icon: NO_ICON,
            pad: [0; 6],
        }
    }
}

type Plain = unsafe extern "C-unwind" fn(El) -> El;
type Pixels = unsafe extern "C-unwind" fn(El, f32) -> El;
type Paint = unsafe extern "C-unwind" fn(El, u32) -> El;
/// Takes over one count of the message.
type OnClick = unsafe extern "C-unwind" fn(El, *const Message, *const VTable) -> El;
/// The switch's id, its label, the options, 1 if it is on, 1 if it is
/// disabled, the message, the theme. Moves the texts and the options out of
/// the pointers, and takes over one count of the message.
pub type SwitchRow =
    unsafe extern "C-unwind" fn(*mut SmolStr, *mut SmolStr, *mut SwitchOpts, u8, u8, *const Message, *const VTable, *const u8) -> El;

/// Discord's page parts, by address. The optional ones only improve looks.
#[derive(Clone, Copy)]
pub struct Kit {
    pub new: unsafe extern "C-unwind" fn() -> El,
    pub flex: Plain,
    pub flex_col: Plain,
    pub px: unsafe extern "C-unwind" fn(u8) -> f32,
    pub gap: Pixels,
    pub text_style: unsafe extern "C-unwind" fn(El, u16) -> El,
    pub text_color: Paint,
    /// Moves the string out of the pointer.
    pub text: unsafe extern "C-unwind" fn(El, *mut SmolStr) -> El,
    pub child: unsafe extern "C-unwind" fn(El, El) -> El,
    pub id: Option<unsafe extern "C-unwind" fn(El, *const u8, usize) -> El>,
    pub role: Option<unsafe extern "C-unwind" fn(El, u8) -> El>,
    pub attr: Option<unsafe extern "C-unwind" fn(El, *const u8, usize, *const u8, usize) -> El>,
    pub items_start: Option<Plain>,
    pub justify_between: Option<Plain>,
    pub min_w_0: Option<Plain>,
    pub flex_none: Option<Plain>,
    /// Only while our hook takes the messages: a click with a message that
    /// Discord does not know crashes it.
    pub switch_row: Option<SwitchRow>,
    /// Only as for `switch_row`.
    pub on_click: Option<OnClick>,
    /// The same, and also for the keyboard. Only as for `switch_row`.
    pub press: Option<OnClick>,
    pub cursor_pointer: Option<Plain>,
    /// Only as for `switch_row`.
    pub field: Option<field::Parts>,
    pub boxes: Option<Boxes>,
    /// Without it, the open list of filters pushes the page down.
    pub floats: Option<Floats>,
    /// Without it, a word opens the window of a plugin.
    pub icons: Option<Icons>,
    /// Without it, cards show whole descriptions and differ in height.
    pub cut: Option<Cut>,
    /// Keeps a text on one line and ends what is too long with dots.
    pub one_line: Option<Plain>,
    /// From 0 to 1.
    pub opacity: Option<Pixels>,
    /// Without it, a link and the main button look like any other.
    pub accents: Option<Accents>,
}

/// Colours for what stands out. As in `BoxColors`.
#[derive(Clone, Copy)]
pub struct Accents {
    pub link: u32,
    pub main: u32,
    pub main_text: u32,
}

impl Accents {
    pub fn map(self, f: impl Fn(u32) -> u32) -> Accents {
        Accents { link: f(self.link), main: f(self.main), main_text: f(self.main_text) }
    }
}

/// Cuts a text after some lines.
#[derive(Clone, Copy)]
pub struct Cut {
    pub lines: unsafe extern "C-unwind" fn(El, usize) -> El,
    /// Ends the last line with dots if there would be more.
    pub dots: Plain,
    pub min_height: Pixels,
}

/// What puts a list over the page.
#[derive(Clone, Copy)]
pub struct Floats {
    /// Takes no room, and starts where its parent does. With a background, it
    /// also keeps clicks and the pointer from what is below.
    pub absolute: Plain,
    pub full_width: Plain,
    pub min_height: Pixels,
    /// The one Discord has for what floats. As in `BoxColors`.
    pub background: u32,
}

#[derive(Clone, Copy)]
pub struct Icons {
    pub put: PutIcon,
    pub items_center: Plain,
    /// Says what an icon is for.
    pub tooltip: Option<Tooltip>,
}

/// Takes the text over; the last three are 0 for a text. The element has an id.
pub type Tooltip = unsafe extern "C-unwind" fn(El, *mut SmolStr, usize, usize, usize) -> El;

/// What cards are made of, all or nothing.
#[derive(Clone, Copy)]
pub struct Boxes {
    /// Takes an equal share of the row.
    pub flex_1: Plain,
    pub min_w_0: Plain,
    pub padding: Pixels,
    pub rounded: Pixels,
    pub border_width: Pixels,
    pub border_color: Paint,
    pub bg: Paint,
    pub colors: BoxColors,
}

/// Colours of the current theme, or at first where a theme has them.
#[derive(Clone, Copy)]
pub struct BoxColors {
    pub text: u32,
    pub card: u32,
    pub border: u32,
    pub warning: u32,
    pub warning_border: u32,
    pub secondary: u32,
    pub secondary_text: u32,
}

impl BoxColors {
    pub fn map(self, f: impl Fn(u32) -> u32) -> BoxColors {
        BoxColors {
            text: f(self.text),
            card: f(self.card),
            border: f(self.border),
            warning: f(self.warning),
            warning_border: f(self.warning_border),
            secondary: f(self.secondary),
            secondary_text: f(self.secondary_text),
        }
    }
}

/// Text colours of the current theme, `0xRRGGBBAA`, or at first where a theme
/// has them.
#[derive(Clone, Copy)]
pub struct Colors {
    pub strong: u32,
    pub muted: u32,
}

/// A page's texts, kept for the life of the process so Discord can point at
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    Heading(&'static str),
    Row(&'static str, &'static str),
    Text(&'static str),
    /// The card at the top, and whether Discord can be restarted there.
    Notice { warns: bool, title: &'static str, text: &'static str, restart: bool },
    /// A heading, the text below it, and rows of buttons beside both.
    Top { title: &'static str, text: &'static str, buttons: &'static [[Button; 2]] },
    /// What is listed: the search field, if there is one, and the lists.
    Bar { search: bool, lists: Option<Lists> },
    /// A plugin's card, and what the person must know about the plugin now.
    /// Cards that follow each other stand in two columns.
    Card(Switch, Option<Note>),
    Link(&'static str, Action),
    /// The card about updates; `news` is for the link to what is new.
    Update { title: &'static str, text: &'static str, news: bool, button: Option<Button> },
}

/// What can be chosen from, and what is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lists {
    pub filter: Filter,
    /// Those of all plugins; without any there is no list of them.
    pub tags: &'static [Tag],
    pub tag: Option<&'static str>,
    pub open: Option<List>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Tag {
    pub name: &'static str,
    /// Unique on the page.
    pub id: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Button {
    pub text: &'static str,
    /// The file of its icon.
    pub icon: Option<&'static str>,
    pub action: Action,
    /// Unique on the page.
    pub id: &'static str,
    /// What the person most likely wants.
    pub main: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Note {
    pub text: &'static str,
    /// Turns the plugin off for good, if it only waits.
    pub off: Option<Door>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Switch {
    pub action: Action,
    /// Unique on the page.
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub on: bool,
    pub enabled: bool,
    /// What tells about the plugin.
    pub info: Option<Door>,
    /// Only if there is something to set.
    pub settings: Option<Door>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Door {
    pub action: Action,
    /// Unique on the page.
    pub id: &'static str,
}

impl Switch {
    /// With the name and the file of the icon.
    fn doors(&self) -> impl Iterator<Item = (Door, &'static str, &'static str)> {
        let settings = self.settings.map(|d| (d, "Settings", "icons/Settings.svg"));
        settings.into_iter().chain(self.info.map(|d| (d, "Information", "icons/CircleInformation.svg")))
    }
}

/// Leaks the texts. Call once per page, not per render.
pub fn keep(page: Vec<Block>) -> Vec<Shown> {
    let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    page.into_iter()
        .map(|b| match b {
            Block::Heading(t) => Shown::Heading(leak(t)),
            Block::Row { label, value } => Shown::Row(leak(label), leak(value)),
            Block::Text(t) => Shown::Text(leak(t)),
            Block::Link { text, action } => Shown::Link(leak(text), action),
        })
        .collect()
}

/// Discord's row with a switch. Without `description` the text is only read
/// aloud, and so is the name if it is not `named`: they stand elsewhere.
///
/// # Safety
///
/// As for `draw`. The message must be understood where the element goes.
pub(super) unsafe fn switch(row: SwitchRow, s: &Switch, description: Option<El>, named: bool, theme: *const u8) -> El {
    let mut opts = SwitchOpts::new(description.unwrap_or(std::ptr::null_mut()));
    if description.is_none() && !s.description.is_empty() {
        opts.spoken_description = SmolStr::new(s.description);
    }
    if !named {
        opts.spoken_label = SmolStr::new(s.name);
    }
    let (mut id, mut name) = (SmolStr::new(s.id), SmolStr::new(if named { s.name } else { "" }));
    let message = Message::of(s.action).hand_over();
    row(&mut id, &mut name, &mut opts, s.on as u8, !s.enabled as u8, message, &VTABLE, theme)
}

// Discord's text styles, as its own settings pages use them.
const HEADING: u16 = 0x07;
const SMALL: u16 = 0x0F;
const BODY: u16 = 0x12;
const BODY_MEDIUM: u16 = 0x13;
const ROLE_HEADING: u8 = 0x25;

/// Three lines of `SMALL`, as every card's description has.
const DESCRIPTION: (usize, u8) = (3, 54);
/// How visible a card is whose plugin cannot be used.
const DIMMED: f32 = 0.6;

/// With the id of the element, unique on the page.
const FILTERS: [(Filter, &str, &str); 3] =
    [(Filter::All, "Show All", "ruscord-show-all"), (Filter::On, "Show Enabled", "ruscord-show-on"), (Filter::Off, "Show Disabled", "ruscord-show-off")];

/// An open list with more entries than this has them closer together.
const FEW: usize = 6;

/// Of an entry in an open list: its padding, and with it the height.
fn entry_size(entries: usize) -> (u8, u8) {
    let padding = if entries > FEW { 4 } else { 8 };
    (padding, 20 + 2 * padding)
}

/// The search field on the Plugins page.
pub const SEARCH: u8 = 0;

/// Builds the element for one page; `search` is what its search field says. It must be used or given to Discord to
/// free; a new one is needed for every render.
///
/// # Safety
///
/// The parts must be the functions their types say, `theme` the one Discord
/// draws with now, and this must run on Discord's UI thread.
pub unsafe fn draw(kit: &Kit, page: &[Shown], search: &str, colors: Colors, theme: *const u8) -> El {
    let plain = |part: Option<Plain>, e: El| match part {
        Some(f) => unsafe { f(e) },
        None => e,
    };
    let write = |e: El, style: u16, color: u32, s: &'static str| unsafe {
        let e = (kit.text_color)((kit.text_style)(e, style), color);
        (kit.text)(e, &mut SmolStr::new(s))
    };
    let side_by_side = |label: &'static str, value: &'static str| unsafe {
        let mut row = (kit.flex)((kit.new)());
        row = plain(kit.justify_between, plain(kit.items_start, row));
        row = (kit.gap)(row, (kit.px)(16));
        let l = write(plain(kit.flex_none, (kit.new)()), BODY_MEDIUM, colors.strong, label);
        row = (kit.child)(row, l);
        let v = write(plain(kit.min_w_0, (kit.new)()), BODY, colors.muted, value);
        (kit.child)(row, v)
    };
    let heading = |t: &'static str, style: u16, level: &'static str| {
        let mut h = (kit.new)();
        if let Some(role) = kit.role {
            h = role(h, ROLE_HEADING);
            if let Some(attr) = kit.attr {
                const LEVEL: &str = "aria-level";
                h = attr(h, LEVEL.as_ptr(), LEVEL.len(), level.as_ptr(), level.len());
            }
        }
        write(h, style, colors.strong, t)
    };
    let column = |e: El, gap: u8| (kit.gap)((kit.flex_col)((kit.flex)(e)), (kit.px)(gap));
    let row = |gap: u8| (kit.gap)((kit.flex)((kit.new)()), (kit.px)(gap));
    let boxed = |b: &Boxes, e: El, padding: u8, bg: u32, border: u32| {
        let e = (b.rounded)((b.padding)(e, (kit.px)(padding)), (kit.px)(8));
        (b.bg)((b.border_color)((b.border_width)(e, (kit.px)(1)), border), bg)
    };
    // One that nobody can click is not there. `chosen` is for one of several.
    let button_with = |t: &'static str, own_id: Option<&'static str>, action: Action, chosen: Option<bool>| {
        let on_click = kit.press.or(kit.on_click)?;
        let mut e = (kit.new)();
        if let Some(id) = kit.id {
            // Unique on the page, or Discord mixes up the clicks.
            let name = own_id.unwrap_or("ruscord-link");
            e = id(e, name.as_ptr(), name.len());
        }
        e = write(e, BODY_MEDIUM, if chosen == Some(false) { colors.muted } else { colors.strong }, t);
        Some(on_click(plain(kit.cursor_pointer, e), Message::of(action).hand_over(), &VTABLE))
    };
    // Discord's own select is a view that needs a place in one of its screens.
    // This is the field, and the list if it is open.
    let dropdown = |b: &Boxes, id: &'static str, name: &'static str, which: List, open: bool, entries: &[(&'static str, &'static str, Action, bool)]| {
        let on_click = kit.press.or(kit.on_click)?;
        let new = |id: &str| kit.id.map_or_else(|| (kit.new)(), |set| set((kit.new)(), id.as_ptr(), id.len()));
        let press = |e: El, action: Action| on_click(plain(kit.cursor_pointer, e), Message::of(action).hand_over(), &VTABLE);
        // With the text of 20 and the border, 40 high.
        let field = (kit.gap)((kit.flex)(new(id)), (kit.px)(8));
        let field = boxed(b, field, 9, b.colors.card, b.colors.border);
        let name = write(plain(kit.one_line, (b.min_w_0)((b.flex_1)((kit.new)()))), BODY, b.colors.text, name);
        let arrow = write(plain(kit.flex_none, (kit.new)()), BODY, colors.muted, if open { "\u{25B4}" } else { "\u{25BE}" });
        let field = press((kit.child)((kit.child)(field, name), arrow), Action::Choose(which));
        if !open {
            return Some((field, None));
        }
        let list = boxed(b, column((kit.new)(), 0), 4, kit.floats.map_or(b.colors.card, |f| f.background), b.colors.border);
        let (padding, _) = entry_size(entries.len());
        let list = entries.iter().fold(list, |list, &(name, id, action, chosen)| {
            let mut e = (b.rounded)((b.padding)(new(id), (kit.px)(padding)), (kit.px)(4));
            let mut color = b.colors.text;
            if chosen {
                e = (b.bg)(e, b.colors.secondary);
                color = b.colors.secondary_text;
            }
            (kit.child)(list, press(write(e, BODY, color, name), action))
        });
        Some((field, Some(list)))
    };
    let button = |t: &'static str, action: Action, chosen: Option<bool>| button_with(t, None, action, chosen);
    let words = |s: &Switch| -> Option<El> {
        let words: Vec<El> = s.doors().filter_map(|(d, name, _)| button_with(name, Some(d.id), d.action, None)).collect();
        (!words.is_empty()).then(|| words.into_iter().fold(row(16), |e, word| (kit.child)(e, word)))
    };
    let door = |icons: &Icons, (d, name, file): (Door, &'static str, &'static str)| {
        let (Some(press), Some(id)) = (kit.press.or(kit.on_click), kit.id) else { return None };
        let mut e = plain(kit.flex_none, id((kit.new)(), d.id.as_ptr(), d.id.len()));
        if let Some(attr) = kit.attr {
            const LABEL: &str = "aria-label";
            e = attr(e, LABEL.as_ptr(), LABEL.len(), name.as_ptr(), name.len());
        }
        e = (icons.put)(e, &mut Icon::new(file, colors.muted, (kit.px)(24)));
        if let Some(tooltip) = icons.tooltip {
            e = tooltip(e, &mut SmolStr::new(name), 0, 0, 0);
        }
        Some(press(plain(kit.cursor_pointer, e), Message::of(d.action).hand_over(), &VTABLE))
    };
    let boxed_button = |name: &'static str, icon: Option<&'static str>, d: Door, main: bool| {
        let Some(b) = &kit.boxes else { return button_with(name, Some(d.id), d.action, None) };
        let (press, id) = (kit.press.or(kit.on_click)?, kit.id?);
        let accent = kit.accents.filter(|_| main).map(|a| (a.main, a.main_text));
        let (bg, color) = accent.unwrap_or((b.colors.secondary, b.colors.secondary_text));
        let e = plain(kit.flex_none, id((kit.new)(), d.id.as_ptr(), d.id.len()));
        let e = (b.bg)((b.rounded)((b.padding)(e, (kit.px)(8)), (kit.px)(8)), bg);
        let e = match kit.icons.as_ref().zip(icon) {
            Some((icons, file)) => {
                let e = (icons.items_center)((kit.gap)((kit.flex)(e), (kit.px)(6)));
                let icon = (icons.put)(plain(kit.flex_none, (kit.new)()), &mut Icon::new(file, color, (kit.px)(20)));
                (kit.child)((kit.child)(e, icon), write((kit.new)(), BODY_MEDIUM, color, name))
            }
            None => write(e, BODY_MEDIUM, color, name),
        };
        Some(press(plain(kit.cursor_pointer, e), Message::of(d.action).hand_over(), &VTABLE))
    };
    // Blue, as Discord's own that lead to the browser.
    let link = |t: &'static str, own_id: &'static str, action: Action| {
        let press = kit.press.or(kit.on_click)?;
        let mut e = (kit.new)();
        if let Some(id) = kit.id {
            e = id(e, own_id.as_ptr(), own_id.len());
        }
        let e = write(e, BODY_MEDIUM, kit.accents.map_or(colors.strong, |a| a.link), t);
        Some(press(plain(kit.cursor_pointer, e), Message::of(action).hand_over(), &VTABLE))
    };
    let off_button = |note: Note| note.off.and_then(|d| boxed_button("Keep it off", None, d, false));
    let card = |b: &Boxes, switch_row: SwitchRow, s: &Switch, notice: Option<Note>| {
        let e = (b.min_w_0)((b.flex_1)(column((kit.new)(), 8)));
        let mut e = boxed(b, e, 12, b.colors.card, b.colors.border);
        if let Some(opacity) = kit.opacity.filter(|_| !s.enabled) {
            e = opacity(e, DIMMED);
        }
        let icons = kit.icons.as_ref().map(|icons| (icons, s.doors().filter_map(|d| door(icons, d)).collect::<Vec<El>>())).filter(|(_, all)| !all.is_empty());
        let words = if icons.is_none() { words(s) } else { None };
        let top = match icons {
            // The icons stand before the switch, so the name is ours.
            Some((icons, all)) => {
                let name = plain(kit.one_line, (b.min_w_0)((b.flex_1)((kit.new)())));
                let name = write(name, BODY_MEDIUM, colors.strong, s.name);
                let switch = (kit.child)(plain(kit.flex_none, (kit.new)()), switch(switch_row, s, None, false, theme));
                let top = (icons.items_center)(row(8));
                std::iter::once(name).chain(all).chain([switch]).fold(top, |top, e| (kit.child)(top, e))
            }
            None => switch(switch_row, s, None, true, theme),
        };
        e = (kit.child)(e, top);
        let mut description = (kit.new)();
        // What no window repeats must be read whole.
        if let Some(cut) = kit.cut.as_ref().filter(|_| s.doors().next().is_some()) {
            let (lines, height) = DESCRIPTION;
            description = (cut.min_height)((cut.dots)((cut.lines)(description, lines)), (kit.px)(height));
        }
        e = (kit.child)(e, write(description, SMALL, b.colors.text, s.description));
        let notice = notice.map(|note| {
            let new = |e| boxed(b, e, 8, b.colors.warning, b.colors.warning_border);
            let text = |e| write(e, SMALL, b.colors.text, note.text);
            if note.off.is_none() {
                return text(new((kit.new)()));
            }
            let e = (kit.child)(new(column((kit.new)(), 8)), text((kit.new)()));
            match off_button(note) {
                Some(button) => (kit.child)(e, (kit.child)(row(0), button)),
                None => e,
            }
        });
        [notice, words].into_iter().flatten().fold(e, |e, below| (kit.child)(e, below))
    };
    let mut root = (kit.new)();
    if let Some(id) = kit.id {
        const ID: &str = "ruscord-page";
        root = id(root, ID.as_ptr(), ID.len());
    }
    root = column(root, 8);
    // The page down to the open list, and the list. Then `root` is what is
    // below, and the list its last part: that is drawn over the others.
    let mut over = None;
    let mut left = page;
    while let [block, rest @ ..] = left {
        left = rest;
        let part = match *block {
            Shown::Heading(t) => heading(t, HEADING, "2"),
            Shown::Top { title, text, buttons } => {
                let mut left = column((kit.new)(), 4);
                if let Some(b) = &kit.boxes {
                    // Takes what the buttons leave, so they stand at the right.
                    left = (b.min_w_0)((b.flex_1)(left));
                }
                let left = (kit.child)(left, heading(title, HEADING, "2"));
                let left = (kit.child)(left, write((kit.new)(), BODY, colors.muted, text));
                let rows: Vec<El> = buttons.iter().filter_map(|two| {
                    let two: Vec<El> = two.iter().filter_map(|b| boxed_button(b.text, b.icon, Door { action: b.action, id: b.id }, b.main)).collect();
                    (!two.is_empty()).then(|| two.into_iter().fold(row(8), |row, e| (kit.child)(row, e)))
                }).collect();
                if rows.is_empty() {
                    left
                } else {
                    let right = rows.into_iter().fold(column(plain(kit.flex_none, (kit.new)()), 8), |all, row| (kit.child)(all, row));
                    let top = plain(kit.justify_between, plain(kit.items_start, row(16)));
                    (kit.child)((kit.child)(top, left), right)
                }
            }
            Shown::Text(t) => write((kit.new)(), BODY, colors.muted, t),
            Shown::Row(label, value) => side_by_side(label, value),
            Shown::Notice { warns, title, text, restart } => {
                let mut e = column((kit.new)(), 8);
                let mut color = colors.muted;
                if let Some(b) = &kit.boxes {
                    let c = &b.colors;
                    let (bg, border) = if warns { (c.warning, c.warning_border) } else { (c.card, c.border) };
                    e = boxed(b, e, 16, bg, border);
                    color = c.text;
                }
                e = (kit.child)(e, write((kit.new)(), BODY_MEDIUM, colors.strong, title));
                e = (kit.child)(e, write((kit.new)(), SMALL, color, text));
                match restart.then(|| boxed_button("Restart", None, Door { action: Action::Restart, id: "ruscord-restart" }, false)).flatten() {
                    // In a row, or it would be as wide as the card.
                    Some(button) => (kit.child)(e, (kit.child)(row(0), button)),
                    None => e,
                }
            }
            Shown::Bar { search: has_search, lists } => {
                let field = Field { number: SEARCH, id: "ruscord-plugin-search", text: search, hint: "Search for a plugin" };
                let search = kit.field.as_ref().filter(|_| has_search).and_then(|f| field::draw(f, &field, theme));
                let Some(b) = &kit.boxes else {
                    let words = lists.map(|l| FILTERS.map(|(filter, t, id)| button_with(t, Some(id), Action::Show(filter), Some(filter == l.filter))));
                    let words: Vec<El> = words.into_iter().flatten().flatten().collect();
                    let words = (!words.is_empty()).then(|| words.into_iter().fold(row(8), |row, e| (kit.child)(row, e)));
                    root = [search, words].into_iter().flatten().fold(root, |root, e| (kit.child)(root, e));
                    continue;
                };
                // Equal parts of a row, each as high as what is in it.
                let part = |e: Option<El>| {
                    let part = (b.min_w_0)((b.flex_1)(column((kit.new)(), 0)));
                    e.map_or(part, |e| (kit.child)(part, e))
                };
                let mut fields = Vec::new();
                let mut below = Vec::new();
                let mut height = 0.0;
                if let Some(l) = lists {
                    let mut add = |id, name, which, entries: &[(&'static str, &'static str, Action, bool)]| {
                        let Some((field, list)) = dropdown(b, id, name, which, l.open == Some(which), entries) else { return };
                        if list.is_some() {
                            let (_, one) = entry_size(entries.len());
                            height = (kit.px)(one) * entries.len() as f32 + (kit.px)(2 * 4 + 2);
                        }
                        fields.push(field);
                        below.push(list);
                    };
                    let filters = FILTERS.map(|(filter, name, id)| (name, id, Action::Show(filter), filter == l.filter));
                    let name = FILTERS.iter().find(|f| f.0 == l.filter).map_or("", |f| f.1);
                    add("ruscord-filter", name, List::Filters, &filters);
                    if !l.tags.is_empty() {
                        let all = ("All Tags", "ruscord-tag-all", Action::Tag(0), l.tag.is_none());
                        let tags: Vec<_> = std::iter::once(all).chain(l.tags.iter().map(|t| (t.name, t.id, Action::Tag(tags::number(t.name)), l.tag == Some(t.name)))).collect();
                        add("ruscord-tags", l.tag.unwrap_or("Filter by Tags"), List::Tags, &tags);
                    }
                }
                // The search stands over the left cards, the lists over the right ones.
                let halves = |left: Option<Option<El>>, right: Vec<Option<El>>| {
                    let mut all = row(16);
                    if let Some(left) = left {
                        all = (kit.child)(all, part(left));
                    }
                    if right.is_empty() {
                        return all;
                    }
                    let right = right.into_iter().fold((b.min_w_0)((b.flex_1)(row(8))), |row, e| (kit.child)(row, part(e)));
                    (kit.child)(all, right)
                };
                if search.is_none() && fields.is_empty() {
                    continue;
                }
                let left = search.map(|_| None);
                let bar = halves(search.map(Some), fields.into_iter().map(Some).collect());
                if below.iter().all(Option::is_none) {
                    root = (kit.child)(root, bar);
                    continue;
                }
                let list = halves(left, below);
                root = match &kit.floats {
                    Some(f) if over.is_none() => {
                        over = Some(((kit.child)(root, bar), (f.full_width)((f.absolute)(list))));
                        // The page is no shorter than the list.
                        (f.min_height)(column((kit.new)(), 8), height)
                    }
                    _ => (kit.child)(root, (kit.child)((kit.child)(column((kit.new)(), 4), bar), list)),
                };
                continue;
            }
            Shown::Card(s, notice) => match (kit.switch_row, &kit.boxes) {
                (Some(switch_row), Some(b)) => {
                    let mut cards = vec![(s, notice)];
                    while let [Shown::Card(s, notice), rest @ ..] = left {
                        cards.push((*s, *notice));
                        left = rest;
                    }
                    cards.chunks(2).fold(column((kit.new)(), 16), |grid, two| {
                        let mut pair = two.iter().fold(row(16), |pair, (s, notice)| (kit.child)(pair, card(b, switch_row, s, *notice)));
                        if two.len() == 1 {
                            // Or the last one would take the whole width.
                            pair = (kit.child)(pair, (b.min_w_0)((b.flex_1)((kit.new)())));
                        }
                        (kit.child)(grid, pair)
                    })
                }
                (Some(switch_row), None) => {
                    let row = switch(switch_row, &s, Some(write((kit.new)(), BODY, colors.muted, s.description)), true, theme);
                    let text = notice.map(|note| write((kit.new)(), BODY, colors.strong, note.text));
                    let below: Vec<El> = [text, notice.and_then(off_button), words(&s)].into_iter().flatten().collect();
                    match below.is_empty() {
                        false => below.into_iter().fold((kit.child)(column((kit.new)(), 8), row), |e, below| (kit.child)(e, below)),
                        true => row,
                    }
                }
                (None, _) => side_by_side(s.name, on_off(s.on)),
            },
            Shown::Update { title, text, news, button } => {
                let mut e = column((kit.new)(), 8);
                let mut color = colors.muted;
                if let Some(b) = &kit.boxes {
                    e = boxed(b, e, 16, b.colors.card, b.colors.border);
                    color = b.colors.text;
                }
                e = (kit.child)(e, write((kit.new)(), BODY_MEDIUM, colors.strong, title));
                e = (kit.child)(e, write((kit.new)(), BODY, color, text));
                let news = news.then(|| link("See what's new", "ruscord-whats-new", Action::WhatsNew)).flatten();
                let button = button.and_then(|b| boxed_button(b.text, b.icon, Door { action: b.action, id: b.id }, b.main));
                // In rows, or they would be as wide as the card.
                [news, button].into_iter().flatten().fold(e, |e, part| (kit.child)(e, (kit.child)(row(0), part)))
            }
            Shown::Link(t, action) => {
                let Some(link) = button(t, action, None) else { continue };
                link
            }
        };
        root = (kit.child)(root, part);
    }
    match over {
        Some((above, list)) => (kit.child)(above, (kit.child)(root, list)),
        None => root,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::message::Carried;
    use crate::shared::heap;
    use std::cell::RefCell;

    thread_local!(static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) });

    fn log(s: String) {
        LOG.with(|l| l.borrow_mut().push(s));
    }

    /// Fake parts: elements are numbered, and each call returns the element
    /// under a new number, as Discord's may move it.
    fn next(what: String) -> El {
        log(what);
        LOG.with(|l| l.borrow().len()) as El
    }

    macro_rules! plain {
        ($($name:ident)*) => { $(unsafe extern "C-unwind" fn $name(e: El) -> El {
            next(format!(concat!(stringify!($name), " {}"), e as usize))
        })* };
    }
    plain!(flex flex_col items_start justify_between min_w_0 flex_none cursor_pointer);

    unsafe extern "C-unwind" fn new() -> El {
        next("new".into())
    }
    unsafe extern "C-unwind" fn px(v: u8) -> f32 {
        v as f32 * 2.0
    }
    unsafe extern "C-unwind" fn gap(e: El, v: f32) -> El {
        next(format!("gap {} {v}", e as usize))
    }
    unsafe extern "C-unwind" fn text_style(e: El, v: u16) -> El {
        next(format!("style {} {v:#x}", e as usize))
    }
    unsafe extern "C-unwind" fn text_color(e: El, v: u32) -> El {
        next(format!("color {} {v:#x}", e as usize))
    }
    unsafe extern "C-unwind" fn text(e: El, t: *mut SmolStr) -> El {
        let t = &*t;
        assert_eq!((t.tag, t.pad), (0x18, [0; 7]));
        let s = std::str::from_utf8(std::slice::from_raw_parts(t.ptr, t.len)).unwrap();
        heap::drop_smol(&raw const (*t).tag);
        next(format!("text {} {s:?}", e as usize))
    }
    unsafe extern "C-unwind" fn child(e: El, c: El) -> El {
        next(format!("child {} <- {}", e as usize, c as usize))
    }
    unsafe extern "C-unwind" fn id(e: El, p: *const u8, n: usize) -> El {
        let s = std::str::from_utf8(std::slice::from_raw_parts(p, n)).unwrap();
        next(format!("id {} {s}", e as usize))
    }
    unsafe extern "C-unwind" fn role(e: El, r: u8) -> El {
        next(format!("role {} {r:#x}", e as usize))
    }
    unsafe extern "C-unwind" fn attr(e: El, k: *const u8, kn: usize, v: *const u8, vn: usize) -> El {
        let s = |p, n| std::str::from_utf8(std::slice::from_raw_parts(p, n)).unwrap();
        next(format!("attr {} {}={}", e as usize, s(k, kn), s(v, vn)))
    }

    macro_rules! measured {
        ($($name:ident)*) => { $(unsafe extern "C-unwind" fn $name(e: El, v: f32) -> El {
            next(format!(concat!(stringify!($name), " {} {}"), e as usize, v))
        })* };
    }
    measured!(padding rounded border_width min_height opacity);
    unsafe extern "C-unwind" fn lines(e: El, n: usize) -> El {
        next(format!("lines {} {n}", e as usize))
    }
    macro_rules! painted {
        ($($name:ident)*) => { $(unsafe extern "C-unwind" fn $name(e: El, v: u32) -> El {
            next(format!(concat!(stringify!($name), " {} {}"), e as usize, v))
        })* };
    }
    painted!(border_color bg);
    plain!(flex_1 items_center one_line dots absolute full_width);
    unsafe extern "C-unwind" fn icon(e: El, i: *mut Icon) -> El {
        let bytes = &*(i as *const [u8; 0x38]);
        let word = |at: usize| usize::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let file = std::str::from_utf8(std::slice::from_raw_parts(word(0x18) as *const u8, word(0x20))).unwrap();
        heap::drop_smol(bytes[0x10..].as_ptr());
        next(format!("icon {} {file} {:#x} {}", e as usize, word(8) >> 32, f32::from_bits(word(0x28) as u32)))
    }

    unsafe extern "C-unwind" fn tooltip(e: El, t: *mut SmolStr, a: usize, b: usize, c: usize) -> El {
        assert_eq!([a, b, c], [0; 3]);
        let s = std::str::from_utf8(std::slice::from_raw_parts((*t).ptr, (*t).len)).unwrap();
        heap::drop_smol(t.cast());
        next(format!("tooltip {} {s}", e as usize))
    }

    macro_rules! clickable {
        ($($name:ident)*) => { $(unsafe extern "C-unwind" fn $name(e: El, m: *const Message, v: *const VTable) -> El {
            assert!(std::ptr::eq(v, &VTABLE));
            let action = Carried { message: m, vtable: v }.action().unwrap();
            heap::drop_rc(m.cast(), (&raw const *v).cast());
            next(format!(concat!(stringify!($name), " {} {:?}"), e as usize, action))
        })* };
    }
    clickable!(on_click press);
    unsafe extern "C-unwind" fn switch_row(id: *mut SmolStr, label: *mut SmolStr, opts: *mut SwitchOpts, checked: u8, disabled: u8, m: *const Message, v: *const VTable, theme: *const u8) -> El {
        let s = |t: *mut SmolStr| std::str::from_utf8(std::slice::from_raw_parts((*t).ptr, (*t).len)).unwrap();
        let bytes = std::slice::from_raw_parts(opts as *const u8, 0x58);
        assert_eq!(bytes[0x50..0x52], [0xFF, 0xFF], "no icon");
        let label = if bytes[0] == 0xFF { s(label).to_string() } else { format!("{:?}({})", s(label), s(&raw mut (*opts).spoken_label)) };
        let spoken = if bytes[0x18] == 0xFF { String::new() } else { format!(" spoken={:?}", s(&raw mut (*opts).spoken_description)) };
        assert!(bytes[0x30..0x38].iter().chain(&bytes[0x40..0x50]).all(|&b| b == 0));
        let description = usize::from_le_bytes(bytes[0x38..0x40].try_into().unwrap());
        assert_eq!(theme as usize, 0x77);
        assert!(std::ptr::eq(v, &VTABLE));
        let action = Carried { message: m, vtable: v }.action().unwrap();
        let line = format!("switch {} {label} <- {description} on={checked} disabled={disabled} {action:?}{spoken}", s(id));
        for text in [id, &raw mut (*opts).spoken_label, &raw mut (*opts).spoken_description] {
            heap::drop_smol(text.cast());
        }
        heap::drop_rc(m.cast(), (&raw const *v).cast());
        next(line)
    }

    #[test]
    fn the_card_about_updates() {
        let button = Button { text: "Update", icon: None, action: Action::Update, id: "ruscord-update", main: true };
        let card = |news, button| [Shown::Update { title: "New", text: "Do you?", news, button }];
        let line = outline(&modern(), &card(true, Some(button))).remove(0);
        let part = |text: &str| line.find(text).unwrap_or_else(|| panic!("{text}: {line}"));
        // From top to bottom, the link in blue and the button in the main colour.
        let order = ["text \"New\"", "text \"Do you?\"", "color 0xa", "text \"See what's new\"", "press WhatsNew", "bg 11", "color 0xc", "text \"Update\"", "press Update"].map(part);
        assert!(order.is_sorted(), "{order:?} {line}");
        let other = outline(&modern(), &card(false, Some(Button { main: false, ..button }))).remove(0);
        assert!(other.contains("bg 8") && !other.contains("bg 11") && !other.contains("WhatsNew"), "{other}");
        assert!(!outline(&modern(), &card(false, None)).remove(0).contains("press"));
        // Without colours, cards or clicks it is plainer.
        assert!(outline(&Kit { accents: None, ..modern() }, &card(true, Some(button)))[0].contains("press WhatsNew"));
        assert!(outline(&full(), &card(true, Some(button)))[0].contains("on_click Update"));
        let none = outline(&Kit { on_click: None, press: None, ..modern() }, &card(true, Some(button))).remove(0);
        assert!(none.contains("Do you?") && !none.contains("See what"), "{none}");
    }

    #[test]
    fn switch_options_match_discords_layout() {
        use std::mem::offset_of;
        assert_eq!((offset_of!(SwitchOpts, spoken_label), offset_of!(SwitchOpts, spoken_description)), (0, 0x18));
        assert_eq!((offset_of!(SwitchOpts, after_label), offset_of!(SwitchOpts, description)), (0x30, 0x38));
        assert_eq!((offset_of!(SwitchOpts, other_text), offset_of!(SwitchOpts, icon)), (0x40, 0x50));
        assert_eq!((size_of::<SwitchOpts>(), align_of::<SwitchOpts>()), (0x58, 8));
        assert_eq!(size_of::<SmolStr>(), 0x18);
    }

    const COLORS: Colors = Colors { strong: 0xFFFFFFFF, muted: 0x808080FF };

    fn full() -> Kit {
        Kit {
            new,
            flex,
            flex_col,
            px,
            gap,
            text_style,
            text_color,
            text,
            child,
            id: Some(id),
            role: Some(role),
            attr: Some(attr),
            items_start: Some(items_start),
            justify_between: Some(justify_between),
            min_w_0: Some(min_w_0),
            flex_none: Some(flex_none),
            switch_row: Some(switch_row),
            on_click: Some(on_click),
            press: None,
            cursor_pointer: Some(cursor_pointer),
            field: Some(field::tests::parts()),
            boxes: None,
            floats: None,
            icons: None,
            cut: None,
            one_line: None,
            opacity: None,
            accents: None,
        }
    }

    /// With cards, and with buttons for the keyboard.
    fn modern() -> Kit {
        let colors =
            BoxColors { text: 1, card: 2, border: 3, warning: 4, warning_border: 5, secondary: 8, secondary_text: 9 };
        let boxes = Boxes { flex_1, min_w_0, padding, rounded, border_width, border_color, bg, colors };
        let cut = Some(Cut { lines, dots, min_height });
        let floats = Some(Floats { absolute, full_width, min_height, background: 7 });
        Kit { floats, press: Some(press), boxes: Some(boxes), icons: Some(Icons { put: icon, items_center, tooltip: Some(tooltip) }), cut, one_line: Some(one_line), opacity: Some(opacity), accents: Some(Accents { link: 10, main: 11, main_text: 12 }), ..full() }
    }

    /// What was drawn, as one line for each part of the page: the calls that
    /// made it, without the numbers of the elements.
    fn outline(kit: &Kit, page: &[Shown]) -> Vec<String> {
        let (_, calls) = drawn(kit, page);
        let words = |c: &String| {
            let mut words: Vec<&str> = c.split(' ').collect();
            if words.len() > 1 && words[1].parse::<usize>().is_ok() {
                words.remove(1);
            }
            words.join(" ")
        };
        let mut parts = vec![String::new()];
        for (n, c) in calls.iter().enumerate().skip(5) {
            if c.starts_with(&format!("child {} <- ", root_before(&calls, n))) {
                parts.push(String::new());
                continue;
            }
            let part = parts.last_mut().unwrap();
            part.push_str(if part.is_empty() { "" } else { ", " });
            part.push_str(&words(c));
        }
        assert_eq!(parts.pop().unwrap(), "", "everything is on the page");
        parts
    }

    /// The number the page itself had before call `n`.
    fn root_before(calls: &[String], n: usize) -> usize {
        let mut root = 5;
        for (at, c) in calls.iter().enumerate().take(n).skip(5) {
            if c.starts_with(&format!("child {root} <- ")) {
                root = at + 1;
            }
        }
        root
    }

    fn drawn(kit: &Kit, page: &[Shown]) -> (El, Vec<String>) {
        LOG.with(|l| l.borrow_mut().clear());
        let el = unsafe { draw(kit, page, "typed", COLORS, 0x77 as *const u8) };
        (el, LOG.with(|l| l.borrow().clone()))
    }

    #[test]
    fn heading_and_text_go_into_a_column() {
        let (el, calls) = drawn(&full(), &[Shown::Heading("Themes"), Shown::Text("No themes yet.")]);
        assert_eq!(
            calls,
            [
                "new", "id 1 ruscord-page", "flex 2", "flex_col 3", "gap 4 16",
                "new", "role 6 0x25", "attr 7 aria-level=2", "style 8 0x7", "color 9 0xffffffff", "text 10 \"Themes\"",
                "child 5 <- 11",
                "new", "style 13 0x12", "color 14 0x808080ff", "text 15 \"No themes yet.\"",
                "child 12 <- 16",
            ]
        );
        assert_eq!(el as usize, calls.len(), "the last element returned is the page");
    }

    #[test]
    fn row_puts_label_and_value_side_by_side() {
        let (_, calls) = drawn(&full(), &[Shown::Row("Discord", "2.0.1")]);
        assert_eq!(
            calls[5..],
            [
                "new", "flex 6", "items_start 7", "justify_between 8", "gap 9 32",
                "new", "flex_none 11", "style 12 0x13", "color 13 0xffffffff", "text 14 \"Discord\"",
                "child 10 <- 15",
                "new", "min_w_0 17", "style 18 0x12", "color 19 0x808080ff", "text 20 \"2.0.1\"",
                "child 16 <- 21",
                "child 5 <- 22",
            ]
        );
    }

    #[test]
    fn page_without_optional_parts_still_shows_all_text() {
        let kit = Kit { id: None, role: None, attr: None, items_start: None, justify_between: None, min_w_0: None, flex_none: None, switch_row: None, on_click: None, cursor_pointer: None, field: None, ..full() };
        let (_, calls) = drawn(&kit, &[Shown::Heading("About"), Shown::Row("Log", r"C:\Zoë")]);
        let texts: Vec<_> = calls.iter().filter_map(|c| c.strip_prefix("text ")?.split_once(' ').map(|t| t.1)).collect();
        assert_eq!(texts, [r#""About""#, r#""Log""#, r#""C:\\Zoë""#]);
        assert!(!calls.iter().any(|c| c.starts_with("role") || c.starts_with("items")));
    }

    const SWITCH: Switch = Switch { action: Action::Toggle(2), id: "ruscord-switch-x", name: "X", description: "Does x.", on: true, enabled: true, info: None, settings: None };
    const TELLS: Note = Note { text: "Tells x.", off: None };

    #[test]
    fn switch_row_gets_the_plugin_state() {
        let (_, calls) = drawn(&full(), &[Shown::Card(SWITCH, None), Shown::Card(Switch { on: false, enabled: false, ..SWITCH }, None)]);
        assert_eq!(
            calls[5..],
            [
                "new", "style 6 0x12", "color 7 0x808080ff", "text 8 \"Does x.\"",
                "switch ruscord-switch-x X <- 9 on=1 disabled=0 Toggle(2)", "child 5 <- 10",
                "new", "style 12 0x12", "color 13 0x808080ff", "text 14 \"Does x.\"",
                "switch ruscord-switch-x X <- 15 on=0 disabled=1 Toggle(2)", "child 11 <- 16",
            ]
        );
    }

    #[test]
    fn switch_without_discords_row_is_text() {
        let (_, calls) = drawn(&Kit { switch_row: None, ..full() }, &[Shown::Card(SWITCH, None)]);
        let texts: Vec<_> = calls.iter().filter(|c| c.starts_with("text ")).collect();
        assert!(texts[0].ends_with("\"X\"") && texts[1].ends_with("\"On\""), "{texts:?}");
    }

    #[test]
    fn link_is_clickable_text() {
        let link = [Shown::Link("Open log folder", Action::OpenLogFolder)];
        let (_, calls) = drawn(&full(), &link);
        assert_eq!(
            calls[5..],
            ["new", "id 6 ruscord-link", "style 7 0x13", "color 8 0xffffffff", "text 9 \"Open log folder\"", "cursor_pointer 10", "on_click 11 OpenLogFolder", "child 5 <- 12"]
        );
        let (_, calls) = drawn(&Kit { on_click: None, ..full() }, &link);
        assert_eq!(calls.len(), 5, "a link nobody can click is left out");
    }

    #[test]
    fn without_cards_a_notice_stands_below_the_switch() {
        let (_, calls) = drawn(&full(), &[Shown::Card(SWITCH, Some(TELLS))]);
        assert_eq!(
            calls[10..],
            [
                "new", "style 11 0x12", "color 12 0xffffffff", "text 13 \"Tells x.\"",
                "new", "flex 15", "flex_col 16", "gap 17 16", "child 18 <- 10", "child 19 <- 14", "child 5 <- 20",
            ]
        );
    }

    const CARD: &str = "flex_1, min_w_0, padding 24, rounded 16, border_width 2, border_color 3, bg 2";

    fn count(line: &str, what: &str) -> usize {
        line.split(", ").filter(|c| *c == what).count()
    }

    #[test]
    fn a_card_has_name_and_switch_above_the_description() {
        let page = outline(&modern(), &[Shown::Card(SWITCH, Some(TELLS))]);
        assert_eq!(page.len(), 1);
        let switch = r#"switch ruscord-switch-x X <- 0 on=1 disabled=0 Toggle(2) spoken="Does x.""#;
        let text = r#"new, style 0xf, color 0x1, text "Does x.""#;
        let at = |part: &str| page[0].find(part).unwrap_or_else(|| panic!("{part} is not in {}", page[0]));
        let notice = r#"new, padding 16, rounded 16, border_width 2, border_color 5, bg 4, style 0xf, color 0x1, text "Tells x.""#;
        assert!(at(CARD) < at(switch) && at(switch) < at(text) && at(text) < at(notice), "{page:?}");
        assert!(!page[0].contains("press"), "nothing to answer");
    }

    #[test]
    fn a_paused_plugin_can_be_kept_off_from_its_card() {
        let page = [Shown::Card(SWITCH, Some(Note { text: "Paused.", off: Some(Door { action: Action::KeepOff(2), id: "ruscord-off-x" }) }))];
        let line = outline(&modern(), &page).remove(0);
        let text = r#"text "Paused.""#;
        let button = r#"new, id ruscord-off-x, flex_none, padding 16, rounded 16, bg 8, style 0x13, color 0x9, text "Keep it off", cursor_pointer, press KeepOff(2)"#;
        assert!(line.contains("border_color 5, bg 4") && line.contains(text) && line.find(button) > line.find(text), "{line}");
        let line = outline(&full(), &page).remove(0);
        assert!(line.contains(text) && line.contains(r#"id ruscord-off-x, style 0x13, color 0xffffffff, text "Keep it off", cursor_pointer, on_click KeepOff(2)"#), "{line}");
        for kit in [modern(), full()] {
            let line = outline(&Kit { on_click: None, press: None, ..kit }, &page).remove(0);
            assert!(line.contains(text) && !line.contains("Keep it off"), "nobody can click it: {line}");
        }
    }

    const WITH_WINDOW: Switch = Switch { info: Some(Door { action: Action::Info(2), id: "ruscord-info-x" }), settings: Some(Door { action: Action::Window(2), id: "ruscord-window-x" }), ..SWITCH };

    #[test]
    fn a_card_has_its_icons_before_the_switch() {
        const GEAR: &str = "new, id ruscord-window-x, flex_none, attr aria-label=Settings, icon icons/Settings.svg 0x808080ff 48, tooltip Settings, cursor_pointer, press Window(2)";
        const INFO: &str = "new, id ruscord-info-x, flex_none, attr aria-label=Information, icon icons/CircleInformation.svg 0x808080ff 48, tooltip Information, cursor_pointer, press Info(2)";
        let line = &outline(&modern(), &[Shown::Card(WITH_WINDOW, None)])[0];
        let top = [
            r#"new, flex_1, min_w_0, one_line, style 0x13, color 0xffffffff, text "X""#,
            r#"switch ruscord-switch-x ""(X) <- 0 on=1 disabled=0 Toggle(2) spoken="Does x.""#,
            r#"new, lines 3, dots, min_height 108, style 0xf, color 0x1, text "Does x.""#,
            GEAR,
            INFO,
        ];
        assert!(top.iter().all(|part| line.matches(part).count() == 1), "{line}");

        // Name, gear, information and switch go into the top in this order, each
        // on its own: a click on an icon is none on the switch.
        let order = |s: Switch, whats: &[&str]| {
            let (_, calls) = drawn(&modern(), &[Shown::Card(s, None)]);
            let at = |what: &str| calls.iter().position(|c| c.starts_with(what)).unwrap() + 1;
            let into = |child: usize| calls.iter().position(|c| c.ends_with(&format!(" <- {child}")) && c.starts_with("child ")).unwrap() + 1;
            let name = into(at("text "));
            for (n, what) in whats.iter().enumerate() {
                let el = if *what == "switch " { into(at(what)) } else { calls.iter().position(|c| c.starts_with("press ") && c.ends_with(what)).unwrap() + 1 };
                assert_eq!(into(el), name + 1 + n, "{what}");
            }
        };
        order(WITH_WINDOW, &["Window(2)", "Info(2)", "switch "]);

        // Without options there is no gear, and no gap for one.
        let plain = Switch { settings: None, ..WITH_WINDOW };
        order(plain, &["Info(2)", "switch "]);
        let line = &outline(&modern(), &[Shown::Card(plain, None)])[0];
        assert!(line.contains(INFO) && !line.contains("Settings"), "{line}");

        let bare = Kit { icons: modern().icons.map(|i| Icons { tooltip: None, ..i }), ..modern() };
        let line = &outline(&bare, &[Shown::Card(WITH_WINDOW, None)])[0];
        assert!(line.contains("press Info(2)") && !line.contains("tooltip"), "{line}");
    }

    #[test]
    fn without_icons_words_open_the_windows() {
        for kit in [Kit { icons: None, ..modern() }, full()] {
            let line = &outline(&kit, &[Shown::Card(WITH_WINDOW, None)])[0];
            for (id, name, action) in [("window", "Settings", "Window(2)"), ("info", "Information", "Info(2)")] {
                assert!(line.contains(&format!("id ruscord-{id}-x")) && line.contains(&format!(r#"text "{name}", cursor_pointer"#)) && line.contains(action), "{line}");
            }
            assert!(line.contains("switch ruscord-switch-x X <-"), "{line}");
        }
        for kit in [modern(), full()] {
            let line = &outline(&Kit { press: None, on_click: None, ..kit }, &[Shown::Card(WITH_WINDOW, None)])[0];
            assert!(!line.contains("(2)") || !line.contains("press"), "{line}");
            assert!(!line.contains("Info(2)") && !line.contains("icon ") && line.contains("switch ruscord-switch-x X <-"), "{line}");
        }
    }

    #[test]
    fn a_description_is_whole_where_nothing_else_tells_it() {
        let whole = |kit: &Kit, s, asks| {
            let line = &outline(kit, &[Shown::Card(s, asks)])[0];
            !line.contains("lines") && !line.contains("dots") && !line.contains("min_height") && line.contains(r#"new, style 0xf, color 0x1, text "Does x.""#)
        };
        assert!(!whole(&modern(), WITH_WINDOW, None));
        assert!(!whole(&modern(), WITH_WINDOW, Some(TELLS)), "that is a text of its own");
        assert!(whole(&modern(), SWITCH, None), "there is no window");
        assert!(whole(&Kit { cut: None, ..modern() }, WITH_WINDOW, None));
        let line = &outline(&Kit { one_line: None, ..modern() }, &[Shown::Card(WITH_WINDOW, None)])[0];
        assert!(line.contains(r#"flex_1, min_w_0, style 0x13, color 0xffffffff, text "X""#), "{line}");
    }

    #[test]
    fn a_card_that_cannot_be_used_is_dimmed() {
        let gone = Switch { enabled: false, ..WITH_WINDOW };
        let line = |kit: &Kit, s| outline(kit, &[Shown::Card(s, None)]).remove(0);
        assert!(line(&modern(), gone).contains("bg 2, opacity 0.6, "));
        assert!(!line(&modern(), WITH_WINDOW).contains("opacity"));
        assert!(!line(&Kit { opacity: None, ..modern() }, gone).contains("opacity"));
    }

    #[test]
    fn cards_stand_in_two_columns() {
        for (cards, rows, fillers) in [(1, 1, 1), (2, 1, 0), (3, 2, 1), (4, 2, 0), (25, 13, 1)] {
            let mut page = vec![Shown::Card(SWITCH, None); cards];
            page.push(Shown::Text("after"));
            let parts = outline(&modern(), &page);
            assert_eq!(parts.len(), 2, "one grid, and the text");
            // Each card is a column too, and so is the grid.
            assert_eq!(count(&parts[0], "flex_col"), cards + 1, "{cards} cards");
            assert_eq!(count(&parts[0], "gap 32"), 1 + rows, "{cards} cards");
            assert_eq!(count(&parts[0], "flex_1"), cards + fillers, "{cards} cards");
        }
    }

    #[test]
    fn a_pair_of_cards_is_one_row() {
        let (_, calls) = drawn(&modern(), &vec![Shown::Card(SWITCH, None); 2]);
        // Grid, row, first card in the row, second card in the row, row in
        // the grid, grid on the page.
        let links: Vec<_> = calls.iter().filter(|c| c.starts_with("child ")).rev().take(3).collect();
        let ends = |c: &str| c.split(" <- ").map(|n| n.rsplit(' ').next().unwrap().parse::<usize>().unwrap()).collect::<Vec<_>>();
        let (page, grid, row) = (ends(links[0]), ends(links[1]), ends(links[2]));
        assert_eq!(page[0], 5);
        assert!(calls[page[1] - 1].starts_with("child ") && calls[grid[1] - 1].starts_with("child ") && calls[row[1] - 1].starts_with("child "));
    }

    #[test]
    fn the_notice_is_a_card_and_warns_in_its_colours() {
        let notice = |warns| Shown::Notice { warns, title: "T", text: "Text", restart: false };
        let texts = r#"new, style 0x13, color 0xffffffff, text "T", child <-"#;
        let page = outline(&modern(), &[notice(false), notice(true)]);
        assert!(page[0].starts_with("new, flex, flex_col, gap 16, padding 32, rounded 16, border_width 2, border_color 3, bg 2, new") && page[0].contains(texts), "{page:?}");
        assert!(page[1].contains("border_color 5, bg 4") && page[1].contains(r#"style 0xf, color 0x1, text "Text""#), "{page:?}");
        let page = outline(&full(), &[notice(true)]);
        assert!(page[0].contains(texts) && page[0].contains(r#"color 0x808080ff, text "Text""#), "{page:?}");
    }

    #[test]
    fn discord_is_restarted_from_the_notice() {
        let notice = |restart| [Shown::Notice { warns: true, title: "T", text: "Text", restart }];
        let line = outline(&modern(), &notice(true)).remove(0);
        let button = r#"new, id ruscord-restart, flex_none, padding 16, rounded 16, bg 8, style 0x13, color 0x9, text "Restart", cursor_pointer, press Restart"#;
        assert!(line.contains("border_color 5, bg 4") && line.find(button) > line.find(r#"text "Text""#), "{line}");
        assert!(!outline(&modern(), &notice(false))[0].contains("Restart"));
        let line = outline(&full(), &notice(true)).remove(0);
        assert!(line.contains(r#"id ruscord-restart, style 0x13, color 0xffffffff, text "Restart", cursor_pointer, on_click Restart"#), "{line}");
        for kit in [modern(), full()] {
            let line = outline(&Kit { on_click: None, press: None, ..kit }, &notice(true)).remove(0);
            assert!(!line.contains("Restart") && line.contains("Text"), "nobody can click it: {line}");
        }
    }

    const TAGS: [Tag; 2] = [Tag { name: "Chat", id: "ruscord-tag-Chat" }, Tag { name: "Voice", id: "ruscord-tag-Voice" }];

    fn bar(tag: Option<&'static str>, open: Option<List>) -> Shown {
        Shown::Bar { search: true, lists: Some(Lists { filter: Filter::On, tags: &TAGS, tag, open }) }
    }

    #[test]
    fn the_lists_are_dropdowns() {
        const FIELD: &str = "new, id ruscord-filter, flex, gap 16, padding 18, rounded 16, border_width 2, border_color 3, bg 2, new, flex_1, min_w_0, one_line, style 0x12, color 0x1, text \"Show Enabled\"";
        const TAG_FIELD: &str = "new, id ruscord-tags, flex, gap 16, padding 18, rounded 16, border_width 2, border_color 3, bg 2, new, flex_1, min_w_0, one_line, style 0x12, color 0x1, text ";
        let closed = &outline(&modern(), &[bar(None, None)])[0];
        assert!(closed.contains(FIELD) && closed.contains(&format!("{TAG_FIELD}\"Filter by Tags\"")), "{closed}");
        assert_eq!((closed.matches("text \"\u{25BE}\"").count(), closed.matches("cursor_pointer, press Choose").count()), (2, 2), "{closed}");
        assert!(outline(&modern(), &[bar(Some("Chat"), None)])[0].contains(&format!("{TAG_FIELD}\"Chat\"")));

        let open = &outline(&Kit { floats: None, ..modern() }, &[bar(None, Some(List::Filters))])[0];
        assert!(open.contains(FIELD) && open.matches("text \"\u{25B4}\"").count() == 1, "{open}");
        let choice = |id: &str, chosen: bool, text: &str, does: &str| {
            let (bg, color) = if chosen { ("bg 8, ", 9) } else { ("", 1) };
            format!("new, id ruscord-show-{id}, padding 16, rounded 8, {bg}style 0x12, color {color:#x}, text {text:?}, cursor_pointer, press Show({does})")
        };
        let at = [choice("all", false, "Show All", "All"), choice("on", true, "Show Enabled", "On"), choice("off", false, "Show Disabled", "Off")]
            .map(|c| open.find(&c).unwrap_or_else(|| panic!("no {c} in {open}")));
        assert!(at[0] < at[1] && at[1] < at[2]);
        assert!(!open.contains("ruscord-tag-"), "{open}");

        let open = &outline(&Kit { floats: None, ..modern() }, &[bar(Some("Voice"), Some(List::Tags))])[0];
        let voice = format!("bg 8, style 0x12, color 0x9, text \"Voice\", cursor_pointer, press Tag({})", tags::number("Voice"));
        assert!(open.contains(&voice) && open.contains("text \"All Tags\", cursor_pointer, press Tag(0)") && !open.contains("ruscord-show-"), "{open}");

        for kit in [modern(), full()] {
            assert!(outline(&Kit { on_click: None, press: None, field: None, ..kit }, &[bar(None, Some(List::Tags))]).is_empty(), "nobody can click it");
        }
    }

    #[test]
    fn a_long_list_stands_closer_together() {
        assert_eq!((entry_size(3), entry_size(6), entry_size(7)), ((8, 36), (8, 36), (4, 28)));
        let many: &'static [Tag] = (0..14).map(|n| Tag { name: format!("T{n}").leak(), id: format!("ruscord-tag-T{n}").leak() }).collect::<Vec<_>>().leak();
        let page = [Shown::Bar { search: true, lists: Some(Lists { filter: Filter::All, tags: many, tag: None, open: Some(List::Tags) }) }];
        // 15 entries of 28, and the border and padding of the list; twice, as
        // the fake counts.
        let below = &outline(&modern(), &page)[1];
        assert!(below.contains(&format!("min_height {}", 2 * (15 * 28 + 10))), "{below}");
    }

    #[test]
    fn the_top_has_its_buttons_at_the_right() {
        const TWO: [[Button; 2]; 1] = [[
            Button { text: "Folder", icon: Some("icons/Folder.svg"), action: Action::OpenPluginsFolder, id: "ruscord-folder", main: false },
            Button { text: "Reload", icon: None, action: Action::Reload, id: "ruscord-reload", main: false },
        ]];
        let top = |buttons| [Shown::Top { title: "Plugins", text: "2 of 3 are on.", buttons }];
        let line = outline(&modern(), &top(&TWO)).remove(0);
        for part in [
            r#"text "Plugins""#,
            r#"color 0x808080ff, text "2 of 3 are on.""#,
            r#"text "Folder""#,
            "icon icons/Folder.svg 0x9 40",
            "press OpenPluginsFolder",
            r#"new, id ruscord-reload, flex_none, padding 16, rounded 16, bg 8, style 0x13, color 0x9, text "Reload", cursor_pointer, press Reload"#,
        ] {
            assert_eq!(line.matches(part).count(), 1, "{part}: {line}");
        }
        assert!(!outline(&modern(), &top(&[])).remove(0).contains("press"));
        let line = outline(&Kit { icons: None, ..modern() }, &top(&TWO)).remove(0);
        assert!(line.contains(r#"color 0x9, text "Folder", cursor_pointer"#) && !line.contains("icon "), "{line}");
        let line = outline(&full(), &top(&TWO)).remove(0);
        assert!(line.contains("on_click Reload") && line.contains("2 of 3 are on."), "{line}");
        for kit in [modern(), full()] {
            let line = outline(&Kit { on_click: None, press: None, ..kit }, &top(&TWO)).remove(0);
            assert!(line.contains("2 of 3 are on.") && !line.contains("Reload"), "{line}");
        }
    }

    #[test]
    fn the_open_list_floats_over_what_is_below() {
        let page = |open: bool| [Shown::Text("above"), bar(None, open.then_some(List::Filters)), Shown::Text("below"), Shown::Row("a", "b")];
        let parts = outline(&modern(), &page(true));
        assert_eq!(parts.len(), 3, "{parts:#?}");
        assert!(parts[0].contains("\"above\"") && parts[1].contains("id ruscord-filter"), "{parts:#?}");
        // The list, in a row like that of the fields, so that it is below its own.
        assert!(parts[1].contains("bg 7") && parts[2].contains("absolute, full_width, new, flex, flex_col, gap 16, min_height 236, "), "{parts:#?}");
        assert!(["\"below\"", "\"a\"", "\"b\""].iter().all(|t| parts[2].contains(t)), "{parts:#?}");
        // The last on the page, so it is over the rest.
        let (_, calls) = drawn(&modern(), &page(true));
        let list = calls.iter().position(|c| c.starts_with("full_width")).unwrap() + 1;
        assert!(calls[calls.len() - 2].ends_with(&format!(" <- {list}")), "{calls:#?}");
        assert_eq!(outline(&modern(), &page(false)).len(), 4);
    }

    #[test]
    fn without_cards_the_filters_are_words() {
        let line = &outline(&full(), &[Shown::Bar { search: false, lists: Some(Lists { filter: Filter::On, tags: &TAGS, tag: None, open: None }) }])[0];
        assert!(line.contains(r#"color 0xffffffff, text "Show Enabled", cursor_pointer, on_click Show(On)"#) && line.contains(r#"id ruscord-show-all, style 0x13, color 0x808080ff, text "Show All""#), "{line}");
    }

    #[test]
    fn the_search_field_says_what_was_typed() {
        field::tests::LOG.take();
        let (_, calls) = drawn(&full(), &[Shown::Bar { search: true, lists: None }]);
        assert_eq!(calls[5..], ["child 5 <- 9"], "9 is what the fake field returns");
        assert_eq!(field::tests::LOG.take(), [r#"new ruscord-plugin-search "typed""#, "build in 0x77"]);
        assert!(outline(&Kit { field: None, ..full() }, &[Shown::Bar { search: true, lists: None }]).is_empty());
        assert!(outline(&full(), &[Shown::Bar { search: false, lists: None }]).is_empty());
    }

    /// The fakes give back what the page hands over, as Discord does when the
    /// next page takes its place.
    #[test]
    fn discord_can_let_go_of_the_page_again_and_again() {
        let door = |action| Some(Door { action, id: "ruscord-window-x" });
        let card = |n| Shown::Card(Switch { action: Action::Toggle(n), settings: door(Action::Window(n)), info: door(Action::Info(n)), ..SWITCH }, Some(Note { text: "Tells x.", off: Some(Door { action: Action::KeepOff(n), id: "ruscord-off-x" }) }));
        let page = [
            Shown::Top { title: "Plugins", text: "Text", buttons: &[[Button { text: "Reload", icon: Some("icons/Refresh.svg"), action: Action::Reload, id: "ruscord-reload", main: false }; 2]] },
            Shown::Notice { warns: true, title: "T", text: "Text", restart: true }, bar(None, Some(List::Tags)), bar(Some("Chat"), None), card(901), card(902), card(903), Shown::Row("a", "b"), Shown::Link("Log", Action::OpenLogFolder),
        ];
        // Of messages that no other test has.
        let ours = || [901, 902, 903].map(|n| [Action::Toggle(n), Action::Window(n), Action::Info(n), Action::KeepOff(n)].map(|a| Message::of(a).count()));
        for kit in [modern(), Kit { icons: None, floats: None, ..modern() }, full()] {
            for search in ["", "typed", "a text that is too long for the string itself", ""] {
                unsafe { draw(&kit, &page, search, COLORS, 0x77 as *const u8) };
                assert_eq!(ours(), [[1; 4]; 3], "only our own count is left");
            }
        }
        field::tests::gone();
        assert_eq!(heap::left(), 0);
    }

    #[test]
    fn heading_level_needs_the_heading_role() {
        let (_, calls) = drawn(&Kit { role: None, ..full() }, &[Shown::Heading("About")]);
        assert!(!calls.iter().any(|c| c.starts_with("attr")), "{calls:?}");
    }
}
