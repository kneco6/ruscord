//! The toolbar above the message box, for BetterFormattingRedux: an arrow at
//! the right end, and next to it one button for each format.
//!
//! It is made of Discord's own page parts and put into the message box right
//! after Discord drew that. All of this runs on Discord's UI thread.
//!
//! What Discord gets is either moved to it whole or never freed: our texts are
//! `'static`, and the first count of every message and of the listener is ours.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use super::better_formatting::{clicked, Format, Style, CLOSE_ON_SEND};
use super::options::Opt;
use super::split_large_messages::{get, on_box, read, Context, GetEntity, Handle, Update};
use crate::host::Host;
use crate::log;
use crate::settings::draw::{El, SmolStr};

/// What `start` cannot do without.
#[cfg(test)]
pub const NEEDS: &[&str] = &[
    "composer.entity", "composer.update", "app.notify", "format-bar.draw", "format-bar.notice", "format-bar.absolute",
    "format-bar.top", "format-bar.right", "format-bar.width", "format-bar.height", "format-bar.justify_center",
    "lists.items_center", "history.bg", "presence.icon", "kit.new", "kit.id", "kit.flex", "kit.px", "kit.gap", "kit.text_style",
    "kit.text_color", "kit.text", "kit.child", "kit.on_click", "lists.div", "lists.div_child", "lists.div_into", "lists.tree",
    "lists.tree_host",
];

/// What stands on a button.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Face {
    /// One of Discord's icons, by its name.
    Icon(&'static str),
    Text(&'static str),
}

pub struct Button {
    id: &'static str,
    pub name: &'static str,
    face: Face,
    pub format: Format,
    /// Whether the person wants to see it.
    pub shown: &'static Opt,
}

macro_rules! buttons {
    ($($opt:ident $key:literal $name:literal $on:literal $face:expr, $format:expr;)*) => {
        $(pub static $opt: Opt = Opt::switch($key, $name, "", $on);)*
        /// In the order of the toolbar.
        pub static BUTTONS: &[Button] = &[
            $(Button { id: concat!("ruscord-format-", $key), name: $name, face: $face, format: $format, shown: &$opt },)*
        ];
    };
}

use Face::{Icon, Text};
use Format::{Letters, Marks};
buttons! {
    BOLD "bold" "Bold" true Icon("Bold"), Marks("**");
    ITALIC "italic" "Italic" true Icon("Italic"), Marks("*");
    UNDERLINE "underline" "Underline" true Icon("Underline"), Marks("__");
    STRIKETHROUGH "strikethrough" "Strikethrough" true Icon("Strikethrough"), Marks("~~");
    SPOILER "spoiler" "Spoiler" true Icon("Spoiler"), Marks("||");
    CODE "code" "Code" true Icon("AngleBrackets"), Marks("`");
    CODEBLOCK "codeblock" "Codeblock" true Text("{ }"), Marks("```");
    SUPERSCRIPT "superscript" "Superscript" true Text("Aᴬ"), Letters(Style::Superscript);
    SMALLCAPS "smallcaps" "Smallcaps" true Text("Aʙ"), Letters(Style::SmallCaps);
    FULL_WIDTH "full-width" "Full Width" true Text("Ａ"), Letters(Style::FullWidth);
    UPSIDEDOWN "upsidedown" "Upsidedown" true Text("∀"), Letters(Style::UpsideDown);
    VARIED_CAPS "varied-caps" "Varied Caps" true Text("aA"), Letters(Style::VariedCaps);
    LEET "leet" "Leet" false Text("L3"), Letters(Style::Leet);
    THICC "extra-thicc" "Extra Thicc" false Text("卂"), Letters(Style::Thicc);
    FIRST_CAPS "first-caps" "First Caps" false Text("Aa"), Letters(Style::FirstCaps);
    UPPERCASE "uppercase" "Uppercase" false Text("AA"), Letters(Style::Upper);
    LOWERCASE "lowercase" "Lowercase" false Text("aa"), Letters(Style::Lower);
}

/// The arrow, closed and open.
const ARROWS: [&str; 2] = ["ArrowSmallUp", "ArrowSmallRight"];
const ARROW_ID: &str = "ruscord-format-arrow";
/// In a message, instead of a button's number.
const ARROW: usize = 0xFF;

const BACKGROUND: u32 = 0x4245_49FF;
const WHITE: u32 = 0xFFFF_FFFF;
/// Closed, the arrow should not catch the eye. Grey is there on dark and on
/// light.
const FAINT: u32 = 0x8A8E_9680;
const GREY: u32 = 0x8A8E_96FF;
/// Discord's text style for small half-bold text.
const SMALL: u16 = 0x0E;

/// In pixels, before Discord's zoom.
const ARROW_SIZE: u8 = 30;
const ARROW_ICON: u8 = 20;
const BAR_HEIGHT: u8 = 27;
const BUTTON_WIDTH: u8 = 26;
const BUTTON_ICON: u8 = 16;
const CORNERS: u8 = 3;
const FROM_RIGHT: u8 = 16;

/// gpui's `AnyElement`: moved, never copied.
#[repr(C, align(8))]
struct AnyEl([usize; 4]);

/// gpui's `Div`; the scanner checks the size.
#[repr(C, align(8))]
struct Div([u8; 0x88]);

/// A page part made ready for the tree host.
#[repr(C, align(8))]
struct Tree([u8; 0x100]);

/// Tells the host which tree of the last frame this one follows.
#[repr(C)]
struct Key {
    tag: u8,
    pad: [u8; 7],
    name: SmolStr,
}
const KEY_NAME: u8 = 2;

/// Rust's `Location`; it only says where an element was made.
#[repr(C)]
struct Place {
    file: &'static str,
    line: u32,
    column: u32,
}
static PLACE: Place = Place { file: "ruscord", line: 1, column: 1 };

/// What Discord draws an icon from; the same as in `platform_indicators`.
#[repr(C)]
struct IconPart {
    /// Not used: the width is the size.
    width: [u32; 2],
    has_color: u32,
    color: u32,
    file: SmolStr,
    size: f32,
    turned: f32,
    look: u16,
    pad: [u8; 6],
}
const _: () = assert!(size_of::<IconPart>() == 0x38);

/// Rust's `RcBox` with one data word. Never freed: the first count is ours.
#[repr(C)]
struct Message {
    strong: AtomicUsize,
    weak: AtomicUsize,
    word: usize,
}

impl Message {
    /// The one message for `word`, with a count for Discord.
    fn hand_over(word: usize) -> *const Message {
        static ALL: Mutex<Option<HashMap<usize, &'static Message>>> = Mutex::new(None);
        let mut all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
        let new = || &*Box::leak(Box::new(Message { strong: AtomicUsize::new(1), weak: AtomicUsize::new(1), word }));
        let message = *all.get_or_insert_default().entry(word).or_insert_with(new);
        message.strong.fetch_add(1, Ordering::Relaxed);
        message
    }
}

/// The vtable of Rust's `dyn Any`. Its address marks a message as ours.
#[repr(C)]
struct MessageVtable {
    drop: usize,
    size: usize,
    align: usize,
    type_id: unsafe extern "C-unwind" fn(*mut u8, *const c_void) -> *mut u8,
}
static MESSAGE: MessageVtable = MessageVtable { drop: 0, size: 8, align: 8, type_id };

/// Any id that is no type of Discord's.
const TYPE_ID: [u8; 16] = *b"\xc1\x5a\xe7\x02format-bar\x91\x3d";

unsafe extern "C-unwind" fn type_id(out: *mut u8, _data: *const c_void) -> *mut u8 {
    out.copy_from_nonoverlapping(TYPE_ID.as_ptr(), TYPE_ID.len());
    out
}

/// A message on its way.
#[repr(C)]
struct Carried {
    message: *const Message,
    vtable: *const MessageVtable,
}

impl Carried {
    /// # Safety
    ///
    /// If the vtable is `MESSAGE`, the message must be one of ours.
    unsafe fn word(&self) -> Option<usize> {
        std::ptr::eq(self.vtable, &MESSAGE).then(|| unsafe { (*self.message).word })
    }
}

/// Called with its data, the message, the window and the app.
type OnMessage = unsafe extern "C-unwind" fn(*const c_void, *const Carried, *mut u8, *mut u8);

/// Rust's `RcBox` of a closure that keeps one unused word.
#[repr(C)]
struct Listener {
    strong: AtomicUsize,
    weak: AtomicUsize,
    unused: usize,
}
static LISTENER: Listener = Listener { strong: AtomicUsize::new(1), weak: AtomicUsize::new(1), unused: 0 };

/// The vtable of Rust's `dyn Fn`: nothing to drop, then `call_once`,
/// `call_mut` and `call`.
#[repr(C)]
struct ListenerVtable {
    drop: usize,
    size: usize,
    align: usize,
    calls: [OnMessage; 3],
}
static LISTEN: ListenerVtable = ListenerVtable { drop: 0, size: 8, align: 8, calls: [on_message; 3] };

type Plain = unsafe extern "C-unwind" fn(El) -> El;
type Pixels = unsafe extern "C-unwind" fn(El, f32) -> El;
type Colored = unsafe extern "C-unwind" fn(El, u32) -> El;
/// The text is moved out of its pointer.
type Tooltip = unsafe extern "C-unwind" fn(El, *mut SmolStr, u8, u64, u32) -> El;
/// Moves the `Div` from the second pointer to the first.
type Inset = unsafe extern "C-unwind" fn(*mut Div, *mut Div, f32) -> *mut Div;
type TreeHost =
    unsafe extern "C-unwind" fn(*mut AnyEl, *mut Tree, *const Key, *const Listener, *const ListenerVtable, *mut u8, *mut u8) -> *mut AnyEl;
/// Draws the message box: out, the pane, two more, the window, the context.
type Draw = unsafe extern "C-unwind" fn(usize, *mut u8, usize, usize, *mut u8, *const Context) -> usize;
/// Puts the notice into the box's outermost element: out, element, notice.
type Notice = unsafe extern "C-unwind" fn(*mut Div, *mut Div, usize) -> *mut Div;

/// Discord's functions, and where its structs have what we need.
#[derive(Clone, Copy)]
struct Parts {
    new: unsafe extern "C-unwind" fn() -> El,
    id: unsafe extern "C-unwind" fn(El, *const u8, usize) -> El,
    flex: Plain,
    px: unsafe extern "C-unwind" fn(u8) -> f32,
    gap: Pixels,
    width: Pixels,
    height: Pixels,
    items_center: Plain,
    justify_center: Plain,
    background: Colored,
    text_style: unsafe extern "C-unwind" fn(El, u16) -> El,
    text_color: Colored,
    /// Moves the string out of the pointer.
    text: unsafe extern "C-unwind" fn(El, *mut SmolStr) -> El,
    child: unsafe extern "C-unwind" fn(El, El) -> El,
    /// Takes over one count of the message.
    on_click: unsafe extern "C-unwind" fn(El, *const Message, *const MessageVtable) -> El,
    /// Moves the icon out of the pointer.
    icon: unsafe extern "C-unwind" fn(El, *mut IconPart) -> El,
    /// These only improve looks.
    rounded: Option<Pixels>,
    hover: Option<Plain>,
    tooltip: Option<Tooltip>,
    cursor_pointer: Option<Plain>,
    flex_none: Option<Plain>,
    div: unsafe extern "C-unwind" fn(*mut Div, *const Place) -> *mut Div,
    absolute: unsafe extern "C-unwind" fn(*mut Div, *mut Div) -> *mut Div,
    top: Inset,
    right: Inset,
    /// Moves the `Div` and the child out of the pointers.
    div_child: unsafe extern "C-unwind" fn(*mut Div, *mut Div, *mut AnyEl) -> *mut Div,
    div_into: unsafe extern "C-unwind" fn(*mut AnyEl, *mut Div) -> *mut AnyEl,
    /// Takes over the element.
    tree: unsafe extern "C-unwind" fn(*mut Tree, El) -> *mut Tree,
    /// Out, the tree (moved), its key, the listener (one count) and its
    /// vtable, the window, the app.
    tree_host: TreeHost,

    entity: GetEntity,
    update: Update,
    notify: unsafe extern "C-unwind" fn(*mut u8, u32, u32),
    /// In the app; in the chat pane; in the box.
    entities: usize,
    text_box: usize,
    typed: usize,
}

static PARTS: Mutex<Option<Parts>> = Mutex::new(None);
static DRAW: AtomicUsize = AtomicUsize::new(0);
static NOTICE: AtomicUsize = AtomicUsize::new(0);

fn parts() -> Option<Parts> {
    *PARTS.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn start(host: &Host) -> Result<(), String> {
    let parts = load(host)?;
    // SAFETY: plugins start before Discord's own code, and the hooks have the
    // types of their functions. Until `PARTS` is set they only pass calls on.
    unsafe {
        host.hook("format-bar.draw", draw as Draw as usize, &DRAW)?;
        host.hook("format-bar.notice", notice as Notice as usize, &NOTICE)?;
    }
    *PARTS.lock().unwrap_or_else(PoisonError::into_inner) = Some(parts);
    Ok(())
}

fn load(host: &Host) -> Result<Parts, String> {
    let offset = |name: &str| {
        let at = host.constant(name)? as usize;
        if at < 0x1_0000 && at % 8 == 0 { Ok(at) } else { Err(format!("{name} makes no sense: {at:#x}")) }
    };
    // The scanner only has an icon if Discord has its file.
    let of_buttons = BUTTONS.iter().filter_map(|b| if let Face::Icon(name) = b.face { Some(name) } else { None });
    for name in of_buttons.chain(ARROWS) {
        host.constant(&format!("icon.{name}"))?;
    }
    // SAFETY: the scanner finds these roles only where the types fit.
    unsafe {
        Ok(Parts {
            new: host.call("kit.new")?,
            id: host.call("kit.id")?,
            flex: host.call("kit.flex")?,
            px: host.call("kit.px")?,
            gap: host.call("kit.gap")?,
            width: host.call("format-bar.width")?,
            height: host.call("format-bar.height")?,
            items_center: host.call("lists.items_center")?,
            justify_center: host.call("format-bar.justify_center")?,
            background: host.call("history.bg")?,
            text_style: host.call("kit.text_style")?,
            text_color: host.call("kit.text_color")?,
            text: host.call("kit.text")?,
            child: host.call("kit.child")?,
            on_click: host.call("kit.on_click")?,
            icon: host.call("presence.icon")?,
            rounded: host.call("kit.rounded").ok(),
            hover: host.call("format-bar.hover").ok(),
            tooltip: host.call("format-bar.tooltip").ok(),
            cursor_pointer: host.call("kit.cursor_pointer").ok(),
            flex_none: host.call("kit.flex_none").ok(),
            div: host.call("lists.div")?,
            absolute: host.call("format-bar.absolute")?,
            top: host.call("format-bar.top")?,
            right: host.call("format-bar.right")?,
            div_child: host.call("lists.div_child")?,
            div_into: host.call("lists.div_into")?,
            tree: host.call("lists.tree")?,
            tree_host: host.call("lists.tree_host")?,
            entity: host.call("composer.entity")?,
            update: host.call("composer.update")?,
            notify: host.call("app.notify")?,
            entities: offset("composer.entities")?,
            text_box: offset("composer.box")?,
            typed: offset("composer.text")?,
        })
    }
}

/// How many chats can have a toolbar at once: windows, and threads at their
/// side. One more takes the place of the one that was drawn the longest ago.
const CHATS: usize = 16;

/// A chat that was drawn.
#[derive(Clone, Copy)]
struct Chat {
    /// The pane's entity, and where it was.
    id: u64,
    pane: *mut u8,
    open: bool,
    /// Whether something was in its box.
    had_text: bool,
    /// The number of the drawing.
    drawn: u64,
}

thread_local! {
    /// The pane, the window and the context of the box that is being drawn.
    static DRAWING: Cell<Option<(*mut u8, *mut u8, *const Context)>> = const { Cell::new(None) };
    static ALL: RefCell<Vec<Chat>> = const { RefCell::new(Vec::new()) };
    static COUNT: Cell<u64> = const { Cell::new(0) };
}

/// The place of the chat with this pane, and whether its toolbar is open.
fn chat(id: u64, pane: *mut u8, has_text: bool) -> (usize, bool) {
    let now = COUNT.get() + 1;
    COUNT.set(now);
    ALL.with_borrow_mut(|all| {
        let new = Chat { id, pane, open: false, had_text: has_text, drawn: now };
        let at = match all.iter().position(|c| (c.id, c.pane) == (id, pane)) {
            Some(at) => at,
            None if all.len() < CHATS => {
                all.push(new);
                all.len() - 1
            }
            None => {
                let oldest = (0..CHATS).min_by_key(|&n| all[n].drawn).unwrap_or(0);
                all[oldest] = new;
                oldest
            }
        };
        let chat = &mut all[at];
        if chat.had_text && !has_text && CLOSE_ON_SEND.on() {
            chat.open = false;
        }
        chat.had_text = has_text;
        chat.drawn = now;
        (at, chat.open)
    })
}

/// The names of the trees, one for each place.
fn key(place: usize) -> &'static str {
    static KEYS: OnceLock<[&'static str; CHATS]> = OnceLock::new();
    KEYS.get_or_init(|| std::array::from_fn(|n| &*Box::leak(format!("ruscord-format-bar-{n}").into_boxed_str())))[place]
}

/// Discord's file for an icon, kept once.
fn file(icon: &'static str) -> &'static str {
    static ALL: Mutex<Option<HashMap<&'static str, &'static str>>> = Mutex::new(None);
    let mut all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
    all.get_or_insert_default().entry(icon).or_insert_with(|| Box::leak(format!("icons/{icon}.svg").into_boxed_str()))
}

/// Runs our own code. A panic must not reach Discord.
fn guarded<T>(f: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(f)).inspect_err(|_| log::append("plugin better-formatting: the toolbar panicked")).ok()
}

unsafe extern "C-unwind" fn draw(out: usize, pane: *mut u8, a3: usize, a4: usize, window: *mut u8, cx: *const Context) -> usize {
    let original: Draw = std::mem::transmute(DRAW.load(Ordering::Acquire));
    let before = DRAWING.replace((!pane.is_null() && !cx.is_null()).then_some((pane, window, cx)));
    let result = original(out, pane, a3, a4, window, cx);
    DRAWING.set(before);
    result
}

unsafe extern "C-unwind" fn notice(out: *mut Div, div: *mut Div, notice: usize) -> *mut Div {
    let original: Notice = std::mem::transmute(NOTICE.load(Ordering::Acquire));
    let result = original(out, div, notice);
    if let (Some(parts), Some((pane, window, cx))) = (parts(), DRAWING.take()) {
        let (app, id) = ((*cx).app, (*cx).this.id);
        let state = get(parts.entity, parts.entities, app, &read::<Handle>(pane, parts.text_box));
        let has_text = !state.is_null() && read::<usize>(state, parts.typed + 8) != 0;
        if let Some(ready) = guarded(|| Ready::new(id, pane, has_text)) {
            let mut bar = parts.placed(&ready, window, app);
            let mut with = MaybeUninit::<Div>::uninit();
            (parts.div_child)(with.as_mut_ptr(), out, bar.as_mut_ptr());
            out.copy_from_nonoverlapping(with.as_ptr(), 1);
        }
    }
    result
}

/// What to draw. All that can go wrong on our side is done here, before the
/// first of Discord's parts is made.
struct Ready {
    key: &'static str,
    open: bool,
    /// Each with one count of its message.
    buttons: Vec<(&'static Button, Drawn, *const Message)>,
    arrow: (&'static str, *const Message),
}

/// A face, with an icon's file.
enum Drawn {
    Icon(&'static str),
    Text(&'static str),
}

impl Ready {
    fn new(id: u64, pane: *mut u8, has_text: bool) -> Ready {
        let (place, open) = chat(id, pane, has_text);
        let message = |button: usize| Message::hand_over(place << 8 | button);
        let shown = BUTTONS.iter().enumerate().filter(|(_, b)| open && b.shown.on());
        let buttons = shown.map(|(n, b)| {
            let face = match b.face {
                Face::Icon(name) => Drawn::Icon(file(name)),
                Face::Text(text) => Drawn::Text(text),
            };
            (b, face, message(n))
        });
        Ready { key: key(place), open, buttons: buttons.collect(), arrow: (file(ARROWS[open as usize]), message(ARROW)) }
    }
}

impl Parts {
    /// The toolbar, right above the element it is put into.
    unsafe fn placed(&self, ready: &Ready, window: *mut u8, app: *mut u8) -> MaybeUninit<AnyEl> {
        let mut tree = MaybeUninit::<Tree>::uninit();
        (self.tree)(tree.as_mut_ptr(), self.bar(ready));
        let key = Key { tag: KEY_NAME, pad: [0; 7], name: SmolStr::new(ready.key) };
        let mut shown = MaybeUninit::<AnyEl>::uninit();
        LISTENER.strong.fetch_add(1, Ordering::Relaxed);
        (self.tree_host)(shown.as_mut_ptr(), tree.as_mut_ptr(), &key, &LISTENER, &LISTEN, window, app);

        let [mut a, mut b] = [const { MaybeUninit::<Div>::uninit() }; 2];
        (self.div)(a.as_mut_ptr(), &PLACE);
        (self.absolute)(b.as_mut_ptr(), a.as_mut_ptr());
        (self.top)(a.as_mut_ptr(), b.as_mut_ptr(), -(self.px)(ARROW_SIZE));
        (self.right)(b.as_mut_ptr(), a.as_mut_ptr(), (self.px)(FROM_RIGHT));
        (self.div_child)(a.as_mut_ptr(), b.as_mut_ptr(), shown.as_mut_ptr());
        let mut out = MaybeUninit::<AnyEl>::uninit();
        (self.div_into)(out.as_mut_ptr(), a.as_mut_ptr());
        out
    }

    unsafe fn bar(&self, ready: &Ready) -> El {
        let mut all = (self.gap)((self.items_center)((self.flex)((self.new)())), (self.px)(4));
        if !ready.buttons.is_empty() {
            let mut bar = (self.height)((self.items_center)((self.flex)((self.new)())), (self.px)(BAR_HEIGHT));
            bar = (self.background)(looks(self.round(bar), self.flex_none), BACKGROUND);
            for (button, face, message) in &ready.buttons {
                let mut e = self.clickable(button.id, button.name, [BUTTON_WIDTH, BAR_HEIGHT], *message);
                e = match *face {
                    Drawn::Icon(file) => self.with_icon(e, file, BUTTON_ICON, WHITE),
                    Drawn::Text(text) => {
                        let written = (self.text_color)((self.text_style)((self.new)(), SMALL), WHITE);
                        (self.child)(e, (self.text)(written, &mut SmolStr::new(text)))
                    }
                };
                bar = (self.child)(bar, e);
            }
            all = (self.child)(all, bar);
        }
        let (file, message) = ready.arrow;
        let arrow = self.clickable(ARROW_ID, "Formatting", [ARROW_SIZE; 2], message);
        (self.child)(all, self.with_icon(arrow, file, ARROW_ICON, if ready.open { GREY } else { FAINT }))
    }

    /// An empty button. Takes over one count of the message.
    unsafe fn clickable(&self, id: &'static str, name: &'static str, [width, height]: [u8; 2], message: *const Message) -> El {
        let mut e = (self.id)((self.new)(), id.as_ptr(), id.len());
        e = (self.justify_center)((self.items_center)((self.flex)(e)));
        e = self.round((self.height)((self.width)(e, (self.px)(width)), (self.px)(height)));
        for part in [self.flex_none, self.cursor_pointer, self.hover] {
            e = looks(e, part);
        }
        if let Some(tooltip) = self.tooltip {
            e = tooltip(e, &mut SmolStr::new(name), 0, 0, 0);
        }
        (self.on_click)(e, message, &MESSAGE)
    }

    unsafe fn with_icon(&self, e: El, file: &'static str, size: u8, color: u32) -> El {
        let size = (self.px)(size);
        let mut icon = IconPart { width: [0; 2], has_color: 1, color, file: SmolStr::new(file), size, turned: 0.0, look: 0x200, pad: [0; 6] };
        (self.icon)(e, &mut icon)
    }

    unsafe fn round(&self, e: El) -> El {
        match self.rounded {
            Some(f) => f(e, (self.px)(CORNERS)),
            None => e,
        }
    }
}

unsafe fn looks(e: El, part: Option<Plain>) -> El {
    match part {
        Some(f) => f(e),
        None => e,
    }
}

/// The person clicked the arrow or a button. Discord draws nothing now, and
/// neither the chat nor its box is in use.
unsafe extern "C-unwind" fn on_message(_data: *const c_void, carried: *const Carried, _window: *mut u8, app: *mut u8) {
    guarded(|| {
        let (Some(parts), Some(word)) = (parts(), (*carried).word()) else { return };
        let (place, button) = (word >> 8, word & 0xFF);
        let Some(chat) = ALL.with_borrow(|all| all.get(place).copied()) else { return };
        let [low, high] = [chat.id as u32, (chat.id >> 32) as u32];
        let pane = (parts.entity)(app.add(parts.entities), low, high);
        if pane.is_null() || pane != chat.pane {
            return log::append("plugin better-formatting: the chat of a click is gone");
        }
        if button == ARROW {
            ALL.with_borrow_mut(|all| all[place].open ^= true);
            (parts.notify)(app, low, high);
        } else if let Some(button) = BUTTONS.get(button) {
            let mut format = |state: *mut u8, cx: &Context| unsafe { clicked(state.cast(), (cx as *const Context).cast_mut().cast(), button.format) };
            on_box(parts.update, app, &read(pane, parts.text_box), &mut format);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use std::sync::MutexGuard;

    // An element is a leaked `String` that says what is in it.
    fn el(s: String) -> El {
        Box::into_raw(Box::new(s)).cast()
    }
    unsafe fn take(e: El) -> String {
        *Box::from_raw(e.cast::<String>())
    }
    unsafe fn with(e: El, what: &str) -> El {
        el(format!("{}{what} ", take(e)))
    }

    macro_rules! plain {
        ($($name:ident)*) => { $(unsafe extern "C-unwind" fn $name(e: El) -> El { with(e, stringify!($name)) })* };
    }
    plain!(flex items_center justify_center hover cursor_pointer flex_none);
    macro_rules! pixels {
        ($($name:ident)*) => { $(unsafe extern "C-unwind" fn $name(e: El, v: f32) -> El { with(e, &format!(concat!(stringify!($name), "={}"), v)) })* };
    }
    pixels!(gap width height rounded);

    unsafe extern "C-unwind" fn new() -> El {
        el(String::new())
    }
    unsafe extern "C-unwind" fn id(e: El, p: *const u8, n: usize) -> El {
        with(e, &format!("#{}", std::str::from_utf8(std::slice::from_raw_parts(p, n)).unwrap()))
    }
    unsafe extern "C-unwind" fn px(v: u8) -> f32 {
        v as f32 * 2.0
    }
    unsafe extern "C-unwind" fn background(e: El, color: u32) -> El {
        with(e, &format!("bg={color:08X}"))
    }
    unsafe extern "C-unwind" fn text_style(e: El, style: u16) -> El {
        assert!(style <= 0x25);
        e
    }
    unsafe extern "C-unwind" fn text_color(e: El, _: u32) -> El {
        e
    }
    unsafe fn said(t: *const SmolStr) -> &'static str {
        let words = &*(t as *const [usize; 3]);
        assert_eq!(words[0], 0x18, "a text that is never freed");
        std::str::from_utf8(std::slice::from_raw_parts(words[1] as *const u8, words[2])).unwrap()
    }
    unsafe extern "C-unwind" fn text(e: El, t: *mut SmolStr) -> El {
        with(e, &format!("\"{}\"", said(t)))
    }
    unsafe extern "C-unwind" fn child(e: El, c: El) -> El {
        el(format!("{}[{}] ", take(e), take(c).trim_end()))
    }
    unsafe extern "C-unwind" fn tooltip(e: El, t: *mut SmolStr, a: u8, b: u64, c: u32) -> El {
        assert_eq!((a, b, c), (0, 0, 0));
        with(e, &format!("tip={}", said(t)))
    }
    unsafe extern "C-unwind" fn icon(e: El, i: *mut IconPart) -> El {
        assert_eq!(((*i).has_color, (*i).look, (*i).turned), (1, 0x200, 0.0));
        with(e, &format!("{}:{}:{:08X}", said(&(*i).file), (*i).size, (*i).color))
    }
    unsafe extern "C-unwind" fn on_click(e: El, message: *const Message, vtable: *const MessageVtable) -> El {
        DREW.with_borrow_mut(|d| d.push(Carried { message, vtable }));
        e
    }

    unsafe extern "C-unwind" fn div(out: *mut Div, place: *const Place) -> *mut Div {
        assert_eq!((*place).file, "ruscord");
        out.cast::<String>().write("div ".into());
        out
    }
    /// Moves the text on, and leaves the first place without one.
    unsafe fn moved(out: *mut Div, from: *mut Div, what: &str) -> *mut Div {
        let s = from.cast::<String>().read();
        from.write_bytes(0xDD, 1);
        out.cast::<String>().write(s + what);
        out
    }
    unsafe extern "C-unwind" fn absolute(out: *mut Div, from: *mut Div) -> *mut Div {
        moved(out, from, "absolute ")
    }
    unsafe extern "C-unwind" fn top(out: *mut Div, from: *mut Div, v: f32) -> *mut Div {
        moved(out, from, &format!("top={v} "))
    }
    unsafe extern "C-unwind" fn right(out: *mut Div, from: *mut Div, v: f32) -> *mut Div {
        moved(out, from, &format!("right={v} "))
    }
    unsafe extern "C-unwind" fn div_child(out: *mut Div, from: *mut Div, child: *mut AnyEl) -> *mut Div {
        let child = child.read();
        assert_eq!(child.0[1..], [1, 2, 3], "moved whole");
        moved(out, from, &format!("<{}>", take(child.0[0] as El)))
    }
    unsafe extern "C-unwind" fn div_into(out: *mut AnyEl, from: *mut Div) -> *mut AnyEl {
        out.write(AnyEl([el(from.cast::<String>().read()) as usize, 1, 2, 3]));
        out
    }
    unsafe extern "C-unwind" fn tree(out: *mut Tree, e: El) -> *mut Tree {
        out.cast::<El>().write(e);
        out
    }
    unsafe extern "C-unwind" fn tree_host(out: *mut AnyEl, tree: *mut Tree, key: *const Key, listener: *const Listener, vtable: *const ListenerVtable, window: *mut u8, app: *mut u8) -> *mut AnyEl {
        assert_eq!((window as usize, (*key).tag), (WINDOW, KEY_NAME));
        assert_eq!(app, APP.get());
        assert_eq!(((*vtable).drop, (*vtable).size, (*vtable).align), (0, 8, 8));
        assert!((*listener).strong.fetch_sub(1, Ordering::Relaxed) >= 2, "Discord must never free it");
        out.write(AnyEl([el(format!("{}: {}", said(&(*key).name), take(tree.cast::<El>().read()).trim_end())) as usize, 1, 2, 3]));
        out
    }

    unsafe extern "C-unwind" fn entity(entities: *mut u8, low: u32, high: u32) -> *mut u8 {
        assert_eq!(entities as usize, APP.get() as usize + ENTITIES);
        let found = LIVE.with_borrow(|l| l.iter().find(|e| e.0 == (low, high)).map(|e| e.1));
        found.unwrap_or(std::ptr::null_mut())
    }
    unsafe extern "C-unwind" fn update(app: *mut u8, handle: *const Handle, _name: *const u8, _len: usize, _data: *mut c_void, vtable: *const super::super::split_large_messages::Closure) {
        assert_eq!(app, APP.get());
        assert!(!vtable.is_null());
        DID.with_borrow_mut(|d| d.push(format!("update {:x}", (*handle).id)));
    }
    unsafe extern "C-unwind" fn notify(app: *mut u8, low: u32, high: u32) {
        assert_eq!(app, APP.get());
        DID.with_borrow_mut(|d| d.push(format!("notify {low}.{high}")));
    }

    const WINDOW: usize = 0x77;
    const ENTITIES: usize = 0x10;

    type Live = ((u32, u32), *mut u8);
    thread_local! {
        static APP: Cell<*mut u8> = const { Cell::new(0x1000 as *mut u8) };
        static LIVE: RefCell<Vec<Live>> = const { RefCell::new(Vec::new()) };
        static DREW: RefCell<Vec<Carried>> = const { RefCell::new(Vec::new()) };
        static DID: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    const FAKES: Parts = Parts {
        new, id, flex, px, gap, width, height, items_center, justify_center, background, text_style, text_color, text, child, on_click, icon,
        rounded: Some(rounded), hover: Some(hover), tooltip: Some(tooltip), cursor_pointer: Some(cursor_pointer), flex_none: Some(flex_none),
        div, absolute, top, right, div_child, div_into, tree, tree_host, entity, update, notify,
        entities: ENTITIES, text_box: 8, typed: 0,
    };

    /// Discord's drawing of the box, in which the notice is put in.
    unsafe extern "C-unwind" fn real_draw(out: usize, pane: *mut u8, a3: usize, a4: usize, window: *mut u8, cx: *const Context) -> usize {
        assert_eq!((a3, a4, window as usize, (*cx).app), (3, 4, WINDOW, APP.get()));
        assert!(!pane.is_null());
        let mut from = MaybeUninit::<Div>::uninit();
        from.as_mut_ptr().cast::<String>().write("box ".into());
        notice(out as *mut Div, from.as_mut_ptr(), 9) as usize
    }
    unsafe extern "C-unwind" fn real_notice(out: *mut Div, from: *mut Div, notice: usize) -> *mut Div {
        assert_eq!(notice, 9);
        moved(out, from, "noticed ")
    }

    /// A chat with a box; `id` is that of the pane, the box has the next.
    struct World {
        pane: Box<[u64; 5]>,
        state: Box<[usize; 2]>,
        cx: Box<Context>,
    }

    impl World {
        fn new(id: u64) -> World {
            let handle = |id| Handle { id, counts: std::ptr::null(), kind: [0; 2] };
            let mut world = World { pane: Box::new([0, id + 1, 0, 0, 0]), state: Box::new([0; 2]), cx: Box::new(Context { app: APP.get(), this: handle(id) }) };
            let half = |id: u64| (id as u32, (id >> 32) as u32);
            let (pane, state) = (world.pane.as_mut_ptr().cast(), world.state.as_mut_ptr().cast());
            LIVE.with_borrow_mut(|l| l.extend([(half(id), pane), (half(id + 1), state)]));
            world
        }

        fn draw(&mut self) -> String {
            let mut out = MaybeUninit::<Div>::uninit();
            unsafe {
                draw(out.as_mut_ptr() as usize, self.pane.as_mut_ptr().cast(), 3, 4, WINDOW as *mut u8, &*self.cx);
                out.as_ptr().cast::<String>().read()
            }
        }
    }

    fn click(n: usize) {
        let carried = DREW.with_borrow(|d| Carried { message: d[n].message, vtable: d[n].vtable });
        DREW.take();
        unsafe { on_message(std::ptr::null(), &carried, WINDOW as *mut u8, APP.get()) };
    }

    /// One test at a time, for the counts.
    fn discord() -> MutexGuard<'static, ()> {
        static ONE: Mutex<()> = Mutex::new(());
        let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        DRAW.store(real_draw as Draw as usize, Ordering::Release);
        NOTICE.store(real_notice as Notice as usize, Ordering::Release);
        *PARTS.lock().unwrap() = Some(FAKES);
        one
    }

    #[test]
    fn layouts_are_those_of_discords_types() {
        use std::mem::offset_of;
        assert_eq!((size_of::<AnyEl>(), size_of::<Div>(), size_of::<Tree>(), size_of::<Key>()), (0x20, 0x88, 0x100, 0x20));
        assert_eq!((offset_of!(Key, name), offset_of!(Place, line), size_of::<Place>()), (8, 0x10, 0x18));
        assert_eq!((offset_of!(IconPart, color), offset_of!(IconPart, file), offset_of!(IconPart, size), offset_of!(IconPart, look)), (0xC, 0x10, 0x28, 0x30));
        assert_eq!((offset_of!(Message, word), offset_of!(MessageVtable, type_id), offset_of!(ListenerVtable, calls)), (0x10, 0x18, 0x18));
    }

    #[test]
    fn closed_there_is_only_a_faint_arrow_above_the_box() {
        let _one = discord();
        assert_eq!(
            World::new(1 << 32 | 5).draw(),
            "box noticed <div absolute top=-60 right=32 <ruscord-format-bar-0: flex items_center gap=8 [#ruscord-format-arrow flex items_center \
             justify_center width=60 height=60 rounded=6 flex_none cursor_pointer hover tip=Formatting icons/ArrowSmallUp.svg:40:8A8E9680]>>"
        );
        assert_eq!(DREW.take().len(), 1);
    }

    #[test]
    fn a_click_on_the_arrow_opens_the_bar_and_closes_it() {
        let _one = discord();
        let mut world = World::new(1 << 32 | 5);
        world.draw();
        click(0);
        assert_eq!(DID.take(), ["notify 5.1"]);
        let open = world.draw();
        let shown: Vec<_> = BUTTONS.iter().filter(|b| b.shown.on()).collect();
        assert_eq!(shown.len(), 12);
        let mut rest = &open[open.find("bg=424549FF").unwrap()..];
        for b in shown {
            rest = &rest[rest.find(&format!("#{} ", b.id)).unwrap_or_else(|| panic!("{} in {open}", b.id))..];
        }
        assert!(open.contains("height=54") && open.contains("tip=Varied Caps [\"aA\"]") && open.contains("icons/Bold.svg:32:FFFFFFFF"), "{open}");
        assert!(open.contains("icons/ArrowSmallRight.svg"), "{open}");
        assert_eq!(DREW.with_borrow(|d| d.len()), 13);
        click(12);
        assert!(!world.draw().contains("bg="));
        DREW.take();
    }

    #[test]
    fn a_format_goes_to_the_box_of_its_own_chat() {
        let _one = discord();
        let (mut first, mut second) = (World::new(1 << 32 | 5), World::new(1 << 32 | 8));
        first.draw();
        click(0);
        second.draw();
        DREW.take();
        DID.take();
        first.draw();
        click(0);
        assert_eq!(DID.take(), ["update 100000006"]);
        assert!(!second.draw().contains("bg="), "the other one stays closed");
        // The chat is gone, or something else is there.
        for live in [vec![], vec![((5, 1), 0x500 as *mut u8)]] {
            first.draw();
            DREW.with_borrow_mut(|d| d.drain(..d.len() - 13).for_each(drop));
            let before = LIVE.replace(live);
            click(0);
            LIVE.set(before);
            assert!(DID.take().is_empty());
        }
    }

    #[test]
    fn it_closes_when_the_message_is_sent() {
        let _one = discord();
        let mut world = World::new(1 << 32 | 5);
        world.draw();
        click(0);
        assert!(world.draw().contains("bg="), "it opens over an empty box");
        world.state[1] = 7;
        assert!(world.draw().contains("bg="));
        world.state[1] = 0;
        assert!(!world.draw().contains("bg="));
        DREW.take();
        DID.take();
    }

    #[test]
    fn discord_can_free_what_it_got_but_never_ours() {
        let _one = discord();
        let mut world = World::new(1 << 32 | 5);
        world.draw();
        let count = |c: &Carried| unsafe { (*c.message).strong.load(Ordering::Relaxed) };
        let before = DREW.with_borrow(|d| count(&d[0]));
        for _ in 0..100 {
            world.draw();
        }
        let drew = DREW.take();
        assert_eq!(count(&drew[0]), before + 100, "one count for each drawing");
        assert!(drew.iter().all(|c| c.message == drew[0].message && std::ptr::eq(c.vtable, &MESSAGE)));
        for c in &drew {
            unsafe { (*c.message).strong.fetch_sub(1, Ordering::Relaxed) };
        }
        assert!(count(&drew[0]) >= 1, "ours is left");
        assert_eq!((MESSAGE.drop, LISTENER.strong.load(Ordering::Relaxed)), (0, 1));
    }

    #[test]
    fn other_messages_are_not_read() {
        let _one = discord();
        static OTHER: MessageVtable = MessageVtable { drop: 0, size: 0, align: 1, type_id };
        let carried = Carried { message: 8 as *const Message, vtable: &OTHER };
        unsafe { on_message(std::ptr::null(), &carried, WINDOW as *mut u8, APP.get()) };
        assert!(DID.take().is_empty());
    }

    #[test]
    fn a_box_drawn_elsewhere_stays_as_it_is() {
        let _one = discord();
        let (mut out, mut from) = (MaybeUninit::<Div>::uninit(), MaybeUninit::<Div>::uninit());
        unsafe {
            from.as_mut_ptr().cast::<String>().write("box ".into());
            notice(out.as_mut_ptr(), from.as_mut_ptr(), 9);
            assert_eq!(out.as_ptr().cast::<String>().read(), "box noticed ");
        }
    }

    #[test]
    fn many_chats_take_turns() {
        let _one = discord();
        let mut worlds: Vec<World> = (0..CHATS as u64 + 1).map(|n| World::new(n * 2 + 1)).collect();
        let last = worlds.iter_mut().map(World::draw).last().unwrap();
        assert!(last.contains("ruscord-format-bar-0:"), "{last}");
        assert!(worlds[1].draw().contains("ruscord-format-bar-1:"));
        DREW.take();
    }

    #[test]
    fn start_needs_every_place() {
        for lost in NEEDS {
            let functions: Vec<(&str, &[u8])> = NEEDS.iter().filter(|n| *n != lost).map(|n| (*n, &[][..])).collect();
            let (mut report, base) = image(&functions);
            report.constants.extend(["composer.entities", "composer.box", "composer.text"].map(|n| (n.to_string(), 8)));
            let icons = BUTTONS.iter().filter_map(|b| if let Face::Icon(name) = b.face { Some(name) } else { None });
            report.constants.extend(icons.chain(ARROWS).map(|n| (format!("icon.{n}"), 8)));
            let error = load(&Host { report: &report, base }).err();
            assert!(error.as_ref().is_some_and(|e| e.contains(lost)) || lost.starts_with("format-bar.draw") || lost.starts_with("format-bar.notice"), "{lost}: {error:?}");
        }
    }
}
