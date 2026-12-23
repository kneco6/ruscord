//! Draws the headings with Discord's own page parts, in the measures of its
//! heading "Direct Messages", and takes the clicks on them. How Discord puts
//! such parts into this list, which is otherwise made of gpui elements, is
//! copied from that heading too.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use super::layout::Heading;
use crate::host::Host;
use crate::settings::draw::{El, SmolStr};
use crate::shared::own_icons;

/// gpui's `AnyElement`: moved, never copied.
#[repr(C, align(8))]
pub struct AnyEl([usize; 4]);

/// gpui's `Div`; the scanner checks the size.
#[repr(C, align(8))]
pub struct Div([u8; 0x88]);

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

/// What gpui keeps about clicks on a `Div`. Only the listeners for a pressed
/// mouse button are used here: Rust's `Vec` of `Box<dyn Fn>`.
#[repr(C)]
struct Interactivity {
    unused: [usize; 0x33],
    pressed: Presses,
}
#[repr(C)]
struct Presses {
    cap: usize,
    ptr: *mut (*const c_void, *const PressVtable),
    len: usize,
}

/// Its data, the event, the phase (0: from the inside out), the hitbox, the
/// window, the app.
pub type OnPress = unsafe extern "C-unwind" fn(*const c_void, *const u8, u8, *const c_void, *mut c_void, *mut c_void);

/// The vtable of a `Box<dyn Fn>` without data: nothing to drop or to free.
#[repr(C)]
pub struct PressVtable {
    drop: usize,
    size: usize,
    align: usize,
    calls: [OnPress; 3],
}

impl PressVtable {
    pub const fn new(call: OnPress) -> PressVtable {
        PressVtable { drop: 0, size: 0, align: 1, calls: [call; 3] }
    }
}

/// Where in such an event the button is, the left and the right one.
const BUTTON: usize = 0x10;
const LEFT: u8 = 2;
const RIGHT: u8 = 3;
/// Behind a hitbox's id: x, y, width and height.
const BOUNDS: usize = 8;
/// At the right of Discord's heading is its +, which has a click of its own.
const PLUS: u8 = 40;

/// What is called for clicks: on the page parts, and on the `Div` around them.
pub struct Listeners {
    pub left: ListenerVtable,
    pub right: PressVtable,
    /// On Discord's own heading.
    pub title: PressVtable,
}

/// Discord's icon of a page part.
#[repr(C)]
struct Icon([u32; 14]);

/// All that draws an icon.
#[derive(Clone, Copy)]
struct Icons {
    /// Rust returns such a pair in rax and rdx.
    path: unsafe fn(u16) -> (*const u8, usize),
    icon: unsafe extern "C-unwind" fn(*mut Icon, *const u8, usize, f32) -> *mut Icon,
    /// Moves the icon out of the pointer.
    child: unsafe extern "C-unwind" fn(El, *mut Icon) -> El,
    open: u16,
    closed: u16,
}

type Plain = unsafe extern "C-unwind" fn(El) -> El;
type OnClick = unsafe extern "C-unwind" fn(El, *const Message, *const MessageVtable) -> El;
type TreeHost =
    unsafe extern "C-unwind" fn(*mut AnyEl, *mut Tree, *const Key, *const Listener, *const ListenerVtable, *mut c_void, *mut c_void) -> *mut AnyEl;

/// Moves the `Div` from the second pointer to the first.
pub type SetDiv = unsafe extern "C-unwind" fn(*mut Div, *mut Div) -> *mut Div;

/// What puts something beside an element of Discord's.
#[derive(Clone, Copy)]
struct Beside {
    flex: SetDiv,
    center: SetDiv,
    width: unsafe extern "C-unwind" fn(El, f32) -> El,
}

/// Moves the `Div` from the second pointer to the first, with a distance.
type Inset = unsafe extern "C-unwind" fn(*mut Div, *mut Div, f32) -> *mut Div;

/// What lays something over an element of Discord's.
#[derive(Clone, Copy)]
struct Over {
    absolute: SetDiv,
    left: Inset,
    right: Inset,
    /// Moves the text out of the pointer. Works only for a part with an id.
    tooltip: unsafe extern "C-unwind" fn(El, *mut SmolStr, usize, usize, usize) -> El,
}

/// All that draws the line.
#[derive(Clone, Copy)]
struct Line {
    full_width: Plain,
    height: unsafe extern "C-unwind" fn(El, f32) -> El,
    background: unsafe extern "C-unwind" fn(El, u32) -> El,
}

impl Line {
    unsafe fn load(host: &Host) -> Result<Line, String> {
        Ok(Line { full_width: host.call("modal.full_width")?, height: host.call("modal.height")?, background: host.call("history.bg")? })
    }
}

/// What `Parts::over` needs in addition.
#[cfg(test)]
pub const OVER: &[&str] = &[
    "read-state.div_flex", "read-state.div_center", "modal.width", "modal.full_width", "kit.flex_none", "kit.min_w_0", "lists.truncate",
    "format-bar.absolute", "format-bar.left", "format-bar.right", "format-bar.tooltip",
];

/// One of the cells over an element: an icon, a text and another icon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    pub before: Option<u16>,
    pub text: String,
    pub after: Option<u16>,
    /// 0xRRGGBB
    pub color: u32,
    /// With a text it gets narrower where there is too little room.
    pub width: u8,
    /// What shows under the mouse, and an id for it.
    pub tip: Option<(String, &'static str)>,
    /// What a click gives as `Carried::category`, and an id for it.
    pub click: Option<(u32, &'static str)>,
}

/// Discord's functions, by address. The optional ones only improve looks.
#[derive(Clone, Copy)]
pub struct Parts {
    new: unsafe extern "C-unwind" fn() -> El,
    flex: Plain,
    flex_col: Plain,
    px: unsafe extern "C-unwind" fn(u8) -> f32,
    gap: unsafe extern "C-unwind" fn(El, f32) -> El,
    text_style: unsafe extern "C-unwind" fn(El, u16) -> El,
    text_color: unsafe extern "C-unwind" fn(El, u32) -> El,
    /// Moves the string out of the pointer.
    text: unsafe extern "C-unwind" fn(El, *mut SmolStr) -> El,
    child: unsafe extern "C-unwind" fn(El, El) -> El,
    id: unsafe extern "C-unwind" fn(El, *const u8, usize) -> El,
    /// Takes over one count of the message.
    on_click: OnClick,
    items_center: Option<Plain>,
    /// One line, with dots at the end if it is too long.
    truncate: Option<Plain>,
    /// The first child at the left edge, the last at the right.
    justify_between: Option<Plain>,
    min_w_0: Option<Plain>,
    flex_none: Option<Plain>,
    cursor_pointer: Option<Plain>,
    /// Half of the left edge of Discord's heading.
    inset: Option<unsafe extern "C-unwind" fn() -> f32>,
    icons: Option<Icons>,
    line: Option<Line>,
    beside: Option<Beside>,
    over: Option<Over>,
    div: unsafe extern "C-unwind" fn(*mut Div, *const Place) -> *mut Div,
    /// Moves the `Div` and the child out of the pointers.
    div_child: unsafe extern "C-unwind" fn(*mut Div, *mut Div, *mut AnyEl) -> *mut Div,
    div_into: unsafe extern "C-unwind" fn(*mut AnyEl, *mut Div) -> *mut AnyEl,
    /// Takes over the element.
    tree: unsafe extern "C-unwind" fn(*mut Tree, El) -> *mut Tree,
    /// Out, the tree (moved), its key, the listener (one count) and its
    /// vtable, the window, the app.
    tree_host: TreeHost,
    interactivity: unsafe extern "C-unwind" fn(*mut Div) -> *mut Interactivity,
    grow: unsafe extern "C-unwind" fn(*mut Presses),
    /// The hitbox and the window.
    hovered: unsafe extern "C-unwind" fn(*const c_void, *mut c_void) -> bool,
    /// Out: x, y and more. The event and the window.
    event_at: unsafe extern "C-unwind" fn(*mut [f32; 6], *const u8, *mut c_void) -> *mut [f32; 6],
}

/// What `load` cannot do without.
#[cfg(test)]
pub const NEEDS: &[&str] = &[
    "kit.new", "kit.flex", "kit.flex_col", "kit.px", "kit.gap", "kit.text_style", "kit.text_color", "kit.text", "kit.child",
    "kit.id", "kit.on_click", "lists.div", "lists.div_child", "lists.div_into", "lists.tree", "lists.tree_host",
    "lists.interactivity", "lists.listener_grow", "lists.hovered", "lists.event_at",
];

impl Icons {
    unsafe fn load(host: &Host) -> Result<Icons, String> {
        let icon = |name| host.constant(name).and_then(|cx| u16::try_from(cx).map_err(|_| format!("{name}: too big")));
        Ok(Icons {
            path: own_icons::discords_path(host)?,
            icon: host.call("lists.icon")?,
            child: host.call("lists.icon_child")?,
            open: icon("icon.ChevronSmallDown")?,
            closed: icon("icon.ChevronSmallRight")?,
        })
    }
}

impl Beside {
    unsafe fn load(host: &Host) -> Result<Beside, String> {
        Ok(Beside { flex: host.call("read-state.div_flex")?, center: host.call("read-state.div_center")?, width: host.call("modal.width")? })
    }
}

impl Over {
    unsafe fn load(host: &Host) -> Result<Over, String> {
        Ok(Over {
            absolute: host.call("format-bar.absolute")?,
            left: host.call("format-bar.left")?,
            right: host.call("format-bar.right")?,
            tooltip: host.call("format-bar.tooltip")?,
        })
    }
}

impl Parts {
    pub fn load(host: &Host) -> Result<Parts, String> {
        // SAFETY: the scanner finds these roles only where the types fit.
        unsafe {
            Ok(Parts {
                new: host.call("kit.new")?,
                flex: host.call("kit.flex")?,
                flex_col: host.call("kit.flex_col")?,
                px: host.call("kit.px")?,
                gap: host.call("kit.gap")?,
                text_style: host.call("kit.text_style")?,
                text_color: host.call("kit.text_color")?,
                text: host.call("kit.text")?,
                child: host.call("kit.child")?,
                id: host.call("kit.id")?,
                on_click: host.call("kit.on_click")?,
                items_center: host.call("lists.items_center").ok(),
                truncate: host.call("lists.truncate").ok(),
                justify_between: host.call("kit.justify_between").ok(),
                min_w_0: host.call("kit.min_w_0").ok(),
                flex_none: host.call("kit.flex_none").ok(),
                cursor_pointer: host.call("kit.cursor_pointer").ok(),
                inset: host.call("lists.inset").ok(),
                icons: Icons::load(host).ok(),
                line: Line::load(host).ok(),
                beside: Beside::load(host).ok(),
                over: Over::load(host).ok(),
                div: host.call("lists.div")?,
                div_child: host.call("lists.div_child")?,
                div_into: host.call("lists.div_into")?,
                tree: host.call("lists.tree")?,
                tree_host: host.call("lists.tree_host")?,
                interactivity: host.call("lists.interactivity")?,
                grow: host.call("lists.listener_grow")?,
                hovered: host.call("lists.hovered")?,
                event_at: host.call("lists.event_at")?,
            })
        }
    }
}

/// Rust's `RcBox` with one data word. Never freed: the first count is ours.
#[repr(C)]
pub struct Message {
    strong: AtomicUsize,
    weak: AtomicUsize,
    /// The category.
    id: u32,
}

impl Message {
    /// The one message for a category, with a count for Discord.
    fn hand_over(id: u32) -> *const Message {
        static ALL: Mutex<Option<HashMap<u32, &'static Message>>> = Mutex::new(None);
        let mut all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
        let new = || &*Box::leak(Box::new(Message { strong: AtomicUsize::new(1), weak: AtomicUsize::new(1), id }));
        let message = *all.get_or_insert_default().entry(id).or_insert_with(new);
        message.strong.fetch_add(1, Ordering::Relaxed);
        message
    }
}

/// The vtable of Rust's `dyn Any`. Its address marks a message as ours.
#[repr(C)]
pub struct MessageVtable {
    drop: usize,
    size: usize,
    align: usize,
    type_id: unsafe extern "C-unwind" fn(*mut u8, *const c_void) -> *mut u8,
}
static MESSAGE: MessageVtable = MessageVtable { drop: 0, size: 8, align: 8, type_id };

/// Any id that is no type of Discord's.
const TYPE_ID: [u8; 16] = *b"\xb4\x02\xd9\x77pin-dms\x9e\x51\xe8\x3c\x06";

unsafe extern "C-unwind" fn type_id(out: *mut u8, _data: *const c_void) -> *mut u8 {
    out.copy_from_nonoverlapping(TYPE_ID.as_ptr(), TYPE_ID.len());
    out
}

/// A message on its way.
#[repr(C)]
pub struct Carried {
    message: *const Message,
    vtable: *const MessageVtable,
}

impl Carried {
    /// # Safety
    ///
    /// If the vtable is `MESSAGE`, the message must be one of ours.
    pub unsafe fn category(&self) -> Option<u32> {
        std::ptr::eq(self.vtable, &MESSAGE).then(|| unsafe { (*self.message).id })
    }
}

/// Called with its data, the message, the window and the app.
pub type OnMessage = unsafe extern "C-unwind" fn(*const c_void, *const Carried, *mut c_void, *mut c_void);

/// Rust's `RcBox` of a closure that keeps one unused word.
#[repr(C)]
pub struct Listener {
    strong: AtomicUsize,
    weak: AtomicUsize,
    unused: usize,
}
static LISTENER: Listener = Listener { strong: AtomicUsize::new(1), weak: AtomicUsize::new(1), unused: 0 };

/// The vtable of Rust's `dyn Fn`: nothing to drop, then `call_once`,
/// `call_mut` and `call`.
#[repr(C)]
pub struct ListenerVtable {
    drop: usize,
    size: usize,
    align: usize,
    calls: [OnMessage; 3],
}

impl ListenerVtable {
    pub const fn new(call: OnMessage) -> ListenerVtable {
        ListenerVtable { drop: 0, size: 8, align: 8, calls: [call; 3] }
    }
}

unsafe extern "C-unwind" fn nothing(_: *const c_void, _: *const Carried, _: *mut c_void, _: *mut c_void) {}
/// For parts without a click.
static QUIET: ListenerVtable = ListenerVtable::new(nothing);

/// A copy of `text` that is never freed, so that Discord can point at it.
/// Each text is kept once.
pub fn keep(text: String) -> &'static str {
    static ALL: Mutex<Option<HashMap<String, &'static str>>> = Mutex::new(None);
    let mut all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
    let all = all.get_or_insert_default();
    if let Some(kept) = all.get(&text) {
        return kept;
    }
    let kept: &'static str = Box::leak(text.clone().into_boxed_str());
    all.insert(text, kept);
    kept
}

/// The text style of Discord's own heading: 14 on 18, medium.
const STYLE: u16 = 0x10;
/// The arrow, as in the original on dark; readable on light too.
const GREY: u32 = 0x9898_9EFF;
/// The thin line above the first heading. Mostly transparent, so it fits any
/// theme.
const LINE: u32 = 0x9797_9F1F;
/// The heading is as high as Discord's rows: a line of 18 and this above and
/// below.
const SPACE: u8 = 11;
const ARROW: u8 = 16;
/// An icon that stands alone, as in the original.
const ICON: u8 = 20;

/// One heading's texts and ids.
struct Shown {
    category: u32,
    key: &'static str,
    id: &'static str,
    name: &'static str,
    color: u32,
    collapsed: bool,
}

/// What to draw for some headings. May panic only before Discord's code is
/// called.
#[derive(Default)]
pub struct Headings {
    all: Vec<Shown>,
    /// They are the first ones in the list, with a line above.
    line: bool,
}

impl Headings {
    pub fn first(headings: &[Heading]) -> Headings {
        Headings { line: !headings.is_empty(), ..Headings::of(headings) }
    }

    pub fn of(headings: &[Heading]) -> Headings {
        let shown = |h: &Heading| Shown {
            category: h.id,
            key: keep(format!("ruscord-dms-{}", h.id)),
            id: keep(format!("ruscord-dms-title-{}", h.id)),
            name: keep(h.name.clone()),
            color: h.color << 8 | 0xFF,
            collapsed: h.collapsed,
        };
        Headings { all: headings.iter().map(shown).collect(), line: false }
    }
}

unsafe fn with(part: Option<Plain>, e: El) -> El {
    match part {
        Some(f) => f(e),
        None => e,
    }
}

impl Parts {
    unsafe fn row(&self, gap: f32) -> El {
        (self.gap)((self.flex)((self.new)()), gap)
    }

    /// Points down if the category is open, right if not.
    unsafe fn arrow(&self, collapsed: bool) -> El {
        let Some(i) = self.icons else {
            let part = with(self.flex_none, (self.new)());
            let arrow = if collapsed { "▸" } else { "▾" };
            return (self.text)((self.text_color)((self.text_style)(part, STYLE), GREY), &mut SmolStr::new(arrow));
        };
        self.icon(&i, if collapsed { i.closed } else { i.open }, ARROW)
    }

    unsafe fn icon(&self, i: &Icons, number: u16, size: u8) -> El {
        let part = with(self.flex_none, (self.new)());
        let (path, len) = (i.path)(number);
        let mut icon = MaybeUninit::<Icon>::uninit();
        (i.icon)(icon.as_mut_ptr(), path, len, (self.px)(size));
        // The colour, and that there is one.
        (*icon.as_mut_ptr()).0[2] = 1;
        (*icon.as_mut_ptr()).0[3] = GREY;
        (i.child)(part, icon.as_mut_ptr())
    }

    /// The name at the left and the arrow at the right edge, as in the
    /// original. The space around is made of gaps to empty parts, because no
    /// part that sets a margin is known. All of it can be clicked.
    unsafe fn heading(&self, h: &Shown) -> El {
        let name = (self.text_color)((self.text_style)((self.new)(), STYLE), h.color);
        let name = with(self.min_w_0, with(self.truncate, (self.text)(name, &mut SmolStr::new(h.name))));
        let edge = self.inset.map_or((self.px)(16), |half| half() * 2.0);
        let pair = |gap, first, second| (self.child)((self.child)(with(self.items_center, self.row(gap)), first), second);
        let line = match self.justify_between {
            Some(between) => {
                let left = with(self.min_w_0, pair(edge, (self.new)(), name));
                let right = with(self.flex_none, pair(edge, self.arrow(h.collapsed), (self.new)()));
                let line = between(with(self.items_center, self.row((self.px)(4))));
                (self.child)((self.child)(line, left), right)
            }
            // Without it the arrow stands behind the name.
            None => {
                let title = with(self.min_w_0, pair((self.px)(4), name, self.arrow(h.collapsed)));
                [(self.new)(), title, (self.new)()].into_iter().fold(self.row(edge), |line, part| (self.child)(line, part))
            }
        };
        let all = (self.gap)((self.flex_col)((self.flex)((self.new)())), (self.px)(SPACE));
        let all = with(self.cursor_pointer, (self.id)(all, h.id.as_ptr(), h.id.len()));
        let all = (self.on_click)(all, Message::hand_over(h.category), &MESSAGE);
        [(self.new)(), line, (self.new)()].into_iter().fold(all, |all, part| (self.child)(all, part))
    }

    /// As Discord's own above "Direct Messages": 8 below the row before, 12
    /// from both edges, 1 high.
    unsafe fn line(&self, l: Line) -> El {
        let bar = (l.background)((l.height)((l.full_width)((self.new)()), (self.px)(1)), LINE);
        let bar = [(self.new)(), bar, (self.new)()].into_iter().fold(self.row((self.px)(12)), |row, part| (self.child)(row, part));
        let all = (self.gap)((self.flex_col)((self.flex)((self.new)())), (self.px)(8));
        (self.child)((self.child)(all, (self.new)()), bar)
    }

    unsafe fn div(&self) -> MaybeUninit<Div> {
        let mut div = MaybeUninit::uninit();
        (self.div)(div.as_mut_ptr(), &PLACE);
        div
    }

    unsafe fn add(&self, mut div: MaybeUninit<Div>, child: AnyEl) -> MaybeUninit<Div> {
        let (mut with, mut child) = (MaybeUninit::uninit(), MaybeUninit::new(child));
        (self.div_child)(with.as_mut_ptr(), div.as_mut_ptr(), child.as_mut_ptr());
        with
    }

    unsafe fn done(&self, mut div: MaybeUninit<Div>) -> AnyEl {
        let mut out = MaybeUninit::uninit();
        (self.div_into)(out.as_mut_ptr(), div.as_mut_ptr());
        out.assume_init()
    }

    /// A page part as a gpui element. `key` is unique in the list.
    unsafe fn host(&self, part: El, key: &'static str, clicked: &'static ListenerVtable, window: *mut c_void, app: *mut c_void) -> AnyEl {
        let mut tree = MaybeUninit::<Tree>::uninit();
        (self.tree)(tree.as_mut_ptr(), part);
        let key = Key { tag: KEY_NAME, pad: [0; 7], name: SmolStr::new(key) };
        let mut shown = MaybeUninit::uninit();
        LISTENER.strong.fetch_add(1, Ordering::Relaxed);
        (self.tree_host)(shown.as_mut_ptr(), tree.as_mut_ptr(), &key, &LISTENER, clicked, window, app);
        shown.assume_init()
    }

    /// Whether `behind` can do something.
    pub fn has_beside(&self) -> bool {
        self.beside.is_some()
    }

    /// Whether `over` can do something.
    pub fn has_over(&self) -> bool {
        self.beside.is_some() && self.over.is_some()
    }

    unsafe fn cell(&self, b: &Beside, o: &Over, cell: &Cell) -> El {
        let line = with(self.items_center, self.row((self.px)(4)));
        let alone = cell.text.is_empty();
        let mut line = with(if alone { self.flex_none } else { self.min_w_0 }, (b.width)(line, (self.px)(cell.width)));
        let icon = |number: Option<u16>, size| Some(self.icon(self.icons.as_ref()?, number?, size));
        if let Some(icon) = icon(cell.before, if alone { ICON } else { ARROW }) {
            line = (self.child)(line, icon);
        }
        if !alone {
            let text = (self.text_color)((self.text_style)((self.new)(), STYLE), cell.color << 8 | 0xFF);
            let text = (self.text)(text, &mut SmolStr::new(keep(cell.text.clone())));
            line = (self.child)(line, with(self.min_w_0, with(self.truncate, text)));
        }
        if let Some(icon) = icon(cell.after, ARROW) {
            line = (self.child)(line, icon);
        }
        if let Some((tip, id)) = &cell.tip {
            line = (self.id)(line, id.as_ptr(), id.len());
            line = (o.tooltip)(line, &mut SmolStr::new(keep(tip.clone())), 0, 0, 0);
        }
        match cell.click {
            Some((click, id)) => (self.on_click)(with(self.cursor_pointer, (self.id)(line, id.as_ptr(), id.len())), Message::hand_over(click), &MESSAGE),
            None => line,
        }
    }

    /// Discord's element as it is, and over it the cells in the middle of its
    /// height, that far away from its left and its right edge.
    ///
    /// # Safety
    ///
    /// As for `stack`.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn over(
        &self,
        element: AnyEl,
        cells: &[Cell],
        [left, right]: [u8; 2],
        key: &'static str,
        clicked: &'static ListenerVtable,
        window: *mut c_void,
        app: *mut c_void,
    ) -> AnyEl {
        let (Some(b), Some(o)) = (&self.beside, &self.over) else { return element };
        let full = self.line.map(|l| l.full_width);
        let row = cells.iter().fold(with(full, self.row(0.0)), |row, cell| (self.child)(row, self.cell(b, o, cell)));
        let row = self.host(row, key, clicked, window, app);
        let (mut div, mut place) = (self.div(), MaybeUninit::uninit());
        (o.absolute)(place.as_mut_ptr(), div.as_mut_ptr());
        for (set, by) in [(o.left, left), (o.right, right)] {
            let mut moved = MaybeUninit::uninit();
            set(moved.as_mut_ptr(), place.as_mut_ptr(), (self.px)(by));
            place = moved;
        }
        let over = self.done(self.add(place, row));
        let (mut line, mut flex, mut center) = (self.div(), MaybeUninit::uninit(), MaybeUninit::uninit());
        (b.flex)(flex.as_mut_ptr(), line.as_mut_ptr());
        (b.center)(center.as_mut_ptr(), flex.as_mut_ptr());
        let line = self.done(self.add(self.add(center, element), over));
        // A line alone would only be as wide as what is in it.
        self.done(self.add(self.div(), line))
    }

    /// A name of Discord's, and right behind it a part without clicks. With too
    /// little room only the name gets narrower, if `narrow` allows that.
    ///
    /// # Safety
    ///
    /// As for `stack`, and only if `has_beside`. `narrow` moves the `Div` from
    /// the second pointer to the first.
    pub unsafe fn behind(&self, name: AnyEl, narrow: SetDiv, part: El, key: &'static str, window: *mut c_void, app: *mut c_void) -> AnyEl {
        let Some(b) = &self.beside else { return name };
        let (mut left, mut narrowed) = (self.div(), MaybeUninit::uninit());
        narrow(narrowed.as_mut_ptr(), left.as_mut_ptr());
        let left = self.done(self.add(narrowed, name));
        let (mut line, mut flex, mut center) = (self.div(), MaybeUninit::uninit(), MaybeUninit::uninit());
        (b.flex)(flex.as_mut_ptr(), line.as_mut_ptr());
        (b.center)(center.as_mut_ptr(), flex.as_mut_ptr());
        self.done(self.add(self.add(center, left), self.host(part, key, &QUIET, window, app)))
    }

    /// Moves the `Div` out of `div`, and returns it with a part without clicks
    /// as its last child.
    ///
    /// # Safety
    ///
    /// As for `stack`.
    pub unsafe fn with_last(&self, div: *mut Div, part: El, key: &'static str, window: *mut c_void, app: *mut c_void) -> Div {
        let part = self.host(part, key, &QUIET, window, app);
        self.add(MaybeUninit::new(div.read()), part).assume_init()
    }

    /// The same with a cell that has no click. Only if `has_over`.
    ///
    /// # Safety
    ///
    /// As for `stack`.
    pub unsafe fn with_last_cell(&self, div: *mut Div, cell: &Cell, key: &'static str, window: *mut c_void, app: *mut c_void) -> Div {
        let (Some(b), Some(o)) = (&self.beside, &self.over) else { return div.read() };
        self.with_last(div, self.cell(b, o, cell), key, window, app)
    }

    unsafe fn listen(&self, div: *mut Div, category: u32, right: &'static PressVtable) {
        let presses = &raw mut (*(self.interactivity)(div)).pressed;
        if (*presses).len == (*presses).cap {
            (self.grow)(presses);
        }
        // The category itself in place of a pointer to it: with a size of 0
        // it is never read or freed. 0 would mean that there is none.
        let data = (category as usize + 1) as *const c_void;
        (*presses).ptr.add((*presses).len).write((data, right));
        (*presses).len += 1;
    }

    /// The headings, and `below` them Discord's own rows.
    ///
    /// # Safety
    ///
    /// All parts must be what their types say, and this must run where
    /// Discord builds the row, with its window and app.
    pub unsafe fn stack(
        &self,
        headings: &Headings,
        below: impl IntoIterator<Item = AnyEl>,
        listeners: &'static Listeners,
        window: *mut c_void,
        app: *mut c_void,
    ) -> AnyEl {
        let mut all = self.div();
        if let Some(line) = self.line.filter(|_| headings.line) {
            all = self.add(all, self.host(self.line(line), "ruscord-dms-line", &listeners.left, window, app));
        }
        for h in &headings.all {
            let shown = self.host(self.heading(h), h.key, &listeners.left, window, app);
            // Around each its own, which knows what was clicked.
            let mut div = self.div();
            self.listen(div.as_mut_ptr(), h.category, &listeners.right);
            all = self.add(all, self.done(self.add(div, shown)));
        }
        for row in below {
            all = self.add(all, row);
        }
        self.done(all)
    }

    /// Discord's own heading, with a listener around it.
    ///
    /// # Safety
    ///
    /// As for `stack`.
    pub unsafe fn pressable(&self, row: AnyEl, listener: &'static PressVtable) -> AnyEl {
        let mut div = self.div();
        self.listen(div.as_mut_ptr(), 0, listener);
        self.done(self.add(div, row))
    }

    /// Whether the left button was pressed on Discord's heading, but not on its
    /// +. If the hitbox is not as known, the mouse is not in it, and this is
    /// never true.
    ///
    /// # Safety
    ///
    /// Only with what Discord calls a `Listeners::title` with.
    pub unsafe fn left_press(&self, event: *const u8, phase: u8, hitbox: *const c_void, window: *mut c_void) -> bool {
        if phase != 0 || event.add(BUTTON).read() != LEFT || !(self.hovered)(hitbox, window) {
            return false;
        }
        let mut at = [0.0; 6];
        (self.event_at)(&mut at, event, window);
        let [x, y, width, height] = hitbox.byte_add(BOUNDS).cast::<[f32; 4]>().read_unaligned();
        let inside = (x..x + width).contains(&at[0]) && (y..y + height).contains(&at[1]);
        inside && at[0] < x + width - (self.px)(PLUS)
    }

    /// The category and the place of a right click, if it is one on this
    /// heading.
    ///
    /// # Safety
    ///
    /// Only with what Discord calls a `Listeners::right` with.
    pub unsafe fn right_click(&self, data: *const c_void, event: *const u8, phase: u8, hitbox: *const c_void, window: *mut c_void) -> Option<(u32, [f32; 2])> {
        if phase != 0 || event.add(BUTTON).read() != RIGHT || !(self.hovered)(hitbox, window) {
            return None;
        }
        let mut at = [0.0; 6];
        (self.event_at)(&mut at, event, window);
        Some((u32::try_from((data as usize).checked_sub(1)?).ok()?, [at[0], at[1]]))
    }
}

#[cfg(test)]
pub mod testing {
    //! Fakes of Discord's functions. An element is a leaked `String` that
    //! says what is in it.

    use super::*;
    use std::cell::RefCell;

    thread_local! {
        /// The messages of what was drawn, in order.
        static DRAWN: RefCell<Vec<Carried>> = const { RefCell::new(Vec::new()) };
        static PRESSES: RefCell<Vec<*const Interactivity>> = const { RefCell::new(Vec::new()) };
    }

    /// What was drawn since the last time that can be clicked.
    pub fn drawn() -> Vec<Carried> {
        DRAWN.take()
    }

    /// Presses a button on each heading drawn since the last time.
    pub unsafe fn press(button: u8, phase: u8, window: usize, app: usize) {
        for i in PRESSES.take() {
            let list = &(*i).pressed;
            assert_eq!((list.len, list.cap), (1, 4));
            let (data, vtable) = *list.ptr;
            assert_eq!(((*vtable).drop, (*vtable).size, (*vtable).align), (0, 0, 1));
            let mut event = [0u8; 0x40];
            event[BUTTON] = button;
            let call: OnPress = std::mem::transmute(*((vtable as usize + 0x28) as *const usize));
            call(data, event.as_ptr(), phase, (&raw const HITBOX).cast(), window as *mut c_void, app as *mut c_void);
        }
    }

    unsafe extern "C-unwind" fn interactivity(_: *mut Div) -> *mut Interactivity {
        let new = Box::into_raw(Box::new(Interactivity { unused: [0; 0x33], pressed: Presses { cap: 0, ptr: 8 as *mut _, len: 0 } }));
        PRESSES.with_borrow_mut(|p| p.push(new));
        new
    }
    unsafe extern "C-unwind" fn grow(list: *mut Presses) {
        assert_eq!((*list).len, 0);
        (*list).ptr = Vec::with_capacity(4).leak().as_mut_ptr();
        (*list).cap = 4;
    }
    #[repr(C)]
    struct Hitbox(u64, [f32; 4]);
    static HITBOX: Hitbox = Hitbox(0x44, [0.0, 0.0, 200.0, 40.0]);
    thread_local!(pub static MOUSE: std::cell::Cell<[f32; 2]> = const { std::cell::Cell::new([5.5, 6.5]) });

    unsafe extern "C-unwind" fn hovered(hitbox: *const c_void, window: *mut c_void) -> bool {
        assert_eq!((hitbox, window as usize), ((&raw const HITBOX).cast(), WINDOW));
        true
    }
    unsafe extern "C-unwind" fn event_at(out: *mut [f32; 6], _: *const u8, window: *mut c_void) -> *mut [f32; 6] {
        assert_eq!(window as usize, WINDOW);
        let [x, y] = MOUSE.get();
        out.write([x, y, 0.0, 0.0, 0.0, 0.0]);
        out
    }

    unsafe fn path(cx: u16) -> (*const u8, usize) {
        let path: &str = ["", "down", "right", "up", "clock"][cx as usize];
        (path.as_ptr(), path.len())
    }
    unsafe extern "C-unwind" fn icon(out: *mut Icon, path: *const u8, len: usize, size: f32) -> *mut Icon {
        let path_now = std::slice::from_raw_parts(path, len);
        assert_eq!(size, if path_now == b"clock" { 20.0 } else { 16.0 });
        out.write_bytes(0, 1);
        out.byte_add(0x10).cast::<(*const u8, usize)>().write_unaligned((path, len));
        out
    }
    unsafe extern "C-unwind" fn icon_child(e: El, icon: *mut Icon) -> El {
        let (path, len) = icon.byte_add(0x10).cast::<(*const u8, usize)>().read_unaligned();
        let path = std::str::from_utf8(std::slice::from_raw_parts(path, len)).unwrap();
        assert_eq!(((*icon).0[2], (*icon).0[3]), (1, GREY));
        el(format!("{}({path})", take(e)))
    }
    unsafe extern "C-unwind" fn inset() -> f32 {
        6.0
    }

    pub fn el(s: String) -> El {
        Box::into_raw(Box::new(s)).cast()
    }
    pub unsafe fn take(e: El) -> String {
        *Box::from_raw(e.cast::<String>())
    }

    pub fn any(s: &str) -> AnyEl {
        AnyEl([el(s.into()) as usize, 1, 2, 3])
    }
    pub unsafe fn said(e: AnyEl) -> String {
        assert_eq!(e.0[1..], [1, 2, 3], "moved whole");
        take(e.0[0] as El)
    }

    pub unsafe extern "C-unwind" fn new() -> El {
        el(String::new())
    }
    pub unsafe extern "C-unwind" fn same(e: El) -> El {
        e
    }
    unsafe extern "C-unwind" fn between(e: El) -> El {
        el(format!("{}between ", take(e)))
    }
    pub unsafe extern "C-unwind" fn px(v: u8) -> f32 {
        v.into()
    }
    pub unsafe extern "C-unwind" fn gap(e: El, gap: f32) -> El {
        el(format!("{}{gap}:", take(e)))
    }
    unsafe extern "C-unwind" fn text_style(e: El, style: u16) -> El {
        assert_eq!(style, 0x10);
        e
    }
    unsafe extern "C-unwind" fn text_color(e: El, color: u32) -> El {
        el(format!("{}{color:08X} ", take(e)))
    }
    unsafe extern "C-unwind" fn text(e: El, t: *mut SmolStr) -> El {
        let words = &*(t as *const [usize; 3]);
        assert_eq!(words[0] as u8, 0x18, "a text that is never freed");
        let t = std::str::from_utf8(std::slice::from_raw_parts(words[1] as *const u8, words[2])).unwrap();
        el(format!("{}{t}", take(e)))
    }
    pub unsafe extern "C-unwind" fn child(e: El, c: El) -> El {
        el(format!("{}[{}]", take(e), take(c)))
    }
    pub unsafe extern "C-unwind" fn id(e: El, p: *const u8, n: usize) -> El {
        el(format!("{}#{} ", take(e), std::str::from_utf8(std::slice::from_raw_parts(p, n)).unwrap()))
    }
    unsafe extern "C-unwind" fn on_click(e: El, message: *const Message, vtable: *const MessageVtable) -> El {
        assert!((*message).strong.fetch_sub(1, Ordering::Relaxed) >= 2, "one count is Discord's, which it gives back");
        DRAWN.with_borrow_mut(|d| d.push(Carried { message, vtable }));
        e
    }
    unsafe extern "C-unwind" fn flex_div(out: *mut Div, div: *mut Div) -> *mut Div {
        out.cast::<String>().write(format!("{}flex ", div.cast::<String>().read()));
        out
    }
    unsafe extern "C-unwind" fn center_div(out: *mut Div, div: *mut Div) -> *mut Div {
        out.cast::<String>().write(format!("{}center ", div.cast::<String>().read()));
        out
    }
    unsafe extern "C-unwind" fn absolute_div(out: *mut Div, div: *mut Div) -> *mut Div {
        out.cast::<String>().write(format!("{}absolute ", div.cast::<String>().read()));
        out
    }
    unsafe extern "C-unwind" fn left_div(out: *mut Div, div: *mut Div, by: f32) -> *mut Div {
        out.cast::<String>().write(format!("{}left={by} ", div.cast::<String>().read()));
        out
    }
    unsafe extern "C-unwind" fn right_div(out: *mut Div, div: *mut Div, by: f32) -> *mut Div {
        out.cast::<String>().write(format!("{}right={by} ", div.cast::<String>().read()));
        out
    }
    unsafe extern "C-unwind" fn tooltip(e: El, t: *mut SmolStr, a: usize, b: usize, c: usize) -> El {
        assert_eq!([a, b, c], [0; 3]);
        let e = take(e);
        assert!(e.contains('#'), "Discord shows tooltips only for what has an id");
        text(el(format!("{e}tip=")), t)
    }
    unsafe extern "C-unwind" fn hand(e: El) -> El {
        el(format!("{}hand ", take(e)))
    }
    unsafe extern "C-unwind" fn full(e: El) -> El {
        el(format!("{}full ", take(e)))
    }
    unsafe extern "C-unwind" fn height(e: El, h: f32) -> El {
        el(format!("{}h{h} ", take(e)))
    }
    unsafe extern "C-unwind" fn background(e: El, color: u32) -> El {
        el(format!("{}bg={color:08X}", take(e)))
    }
    unsafe extern "C-unwind" fn width(e: El, w: f32) -> El {
        el(format!("{}w{w} ", take(e)))
    }
    unsafe extern "C-unwind" fn div(out: *mut Div, place: *const Place) -> *mut Div {
        assert_eq!((*place).file, "ruscord");
        out.cast::<String>().write(String::new());
        out
    }
    unsafe extern "C-unwind" fn div_child(out: *mut Div, div: *mut Div, child: *mut AnyEl) -> *mut Div {
        let before = div.cast::<String>().read();
        out.cast::<String>().write(format!("{before}<{}>", said(child.read())));
        out
    }
    unsafe extern "C-unwind" fn div_into(out: *mut AnyEl, div: *mut Div) -> *mut AnyEl {
        out.write(any(&div.cast::<String>().read()));
        out
    }
    unsafe extern "C-unwind" fn tree(out: *mut Tree, e: El) -> *mut Tree {
        out.cast::<El>().write(e);
        out
    }
    unsafe extern "C-unwind" fn tree_host(
        out: *mut AnyEl,
        tree: *mut Tree,
        key: *const Key,
        listener: *const Listener,
        vtable: *const ListenerVtable,
        window: *mut c_void,
        app: *mut c_void,
    ) -> *mut AnyEl {
        assert_eq!((window as usize, app as usize), (WINDOW, APP));
        assert_eq!(((*vtable).drop, (*vtable).size, (*vtable).align), (0, 8, 8));
        assert!((*listener).strong.fetch_sub(1, Ordering::Relaxed) >= 2, "Discord must never free it");
        let words = &*(key as *const [usize; 4]);
        assert_eq!((words[0], words[1] as u8), (2, 0x18));
        let key = std::str::from_utf8(std::slice::from_raw_parts(words[2] as *const u8, words[3])).unwrap();
        out.write(any(&format!("{key}: {}", take(tree.cast::<El>().read()))));
        out
    }

    unsafe extern "C-unwind" fn host_anywhere(
        out: *mut AnyEl,
        tree: *mut Tree,
        key: *const Key,
        listener: *const Listener,
        vtable: *const ListenerVtable,
        _: *mut c_void,
        _: *mut c_void,
    ) -> *mut AnyEl {
        tree_host(out, tree, key, listener, vtable, WINDOW as *mut c_void, APP as *mut c_void)
    }
    /// `PARTS` for a test whose window and app are others.
    pub const PARTS_ANYWHERE: Parts = Parts { tree_host: host_anywhere, ..PARTS };

    pub const WINDOW: usize = 0x77;
    pub const APP: usize = 0x88;

    pub const PARTS: Parts = Parts {
        new,
        flex: same,
        flex_col: same,
        px,
        gap,
        text_style,
        text_color,
        text,
        child,
        id,
        on_click,
        items_center: Some(same),
        truncate: Some(same),
        justify_between: Some(between),
        min_w_0: Some(same),
        flex_none: Some(same),
        cursor_pointer: Some(hand),
        inset: Some(inset),
        icons: Some(Icons { path, icon, child: icon_child, open: 1, closed: 2 }),
        line: Some(Line { full_width: full, height, background }),
        beside: Some(Beside { flex: flex_div, center: center_div, width }),
        over: Some(Over { absolute: absolute_div, left: left_div, right: right_div, tooltip }),
        div,
        div_child,
        div_into,
        tree,
        tree_host,
        interactivity,
        grow,
        hovered,
        event_at,
    };
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    unsafe extern "C-unwind" fn left(_: *const c_void, _: *const Carried, _: *mut c_void, _: *mut c_void) {}
    unsafe extern "C-unwind" fn right(data: *const c_void, event: *const u8, phase: u8, hitbox: *const c_void, window: *mut c_void, _: *mut c_void) {
        RIGHT_CLICKS.with_borrow_mut(|r| r.push(PARTS.right_click(data, event, phase, hitbox, window)));
    }
    unsafe extern "C-unwind" fn title(_: *const c_void, _: *const u8, _: u8, _: *const c_void, _: *mut c_void, _: *mut c_void) {}
    static LISTEN: Listeners = Listeners { left: ListenerVtable::new(left), right: PressVtable::new(right), title: PressVtable::new(title) };
    thread_local!(static RIGHT_CLICKS: std::cell::RefCell<Vec<Option<(u32, [f32; 2])>>> = const { std::cell::RefCell::new(Vec::new()) });

    fn draw(parts: &Parts, headings: &[Heading], below: Vec<AnyEl>) -> String {
        unsafe { said(parts.stack(&Headings::of(headings), below, &LISTEN, WINDOW as *mut c_void, APP as *mut c_void)) }
    }

    fn category(id: u32, collapsed: bool) -> Heading {
        Heading { id, name: "Old friends".into(), color: 0x9B59B6, collapsed }
    }

    #[test]
    fn layouts_are_those_of_discords_types() {
        use std::mem::offset_of;
        assert_eq!((size_of::<AnyEl>(), size_of::<Div>(), size_of::<Tree>(), size_of::<Key>()), (0x20, 0x88, 0x100, 0x20));
        assert_eq!((offset_of!(Key, name), offset_of!(Place, line), size_of::<Place>()), (8, 0x10, 0x18));
        assert_eq!((offset_of!(Message, id), offset_of!(MessageVtable, type_id)), (0x10, 0x18));
        assert_eq!((offset_of!(ListenerVtable, calls), size_of::<ListenerVtable>()), (0x18, 0x30));
        assert_eq!((offset_of!(Carried, message), offset_of!(Carried, vtable)), (0, 8));
        assert_eq!((size_of::<Icon>(), offset_of!(PressVtable, calls)), (0x38, 0x18));
        assert_eq!((offset_of!(Interactivity, pressed), offset_of!(Presses, ptr), offset_of!(Presses, len)), (0x198, 8, 0x10));
    }

    /// 11 above and below a line of 18, 12 to the left, the arrow at the right
    /// edge. All of it is one part with the click, also between name and arrow.
    #[test]
    fn a_heading_looks_like_discords_and_stands_above_the_row() {
        assert_eq!(
            draw(&PARTS, &[category(7, false)], vec![any("row")]),
            "<<ruscord-dms-7: 11:#ruscord-dms-title-7 hand [][4:between [12:[][9B59B6FF Old friends]][12:[(down)][]]][]>><row>"
        );
        let clicks: Vec<_> = drawn().iter().map(|m| unsafe { m.category() }).collect();
        assert_eq!(clicks, [Some(7)]);
    }

    /// Once, above the first of the list, and not part of what is clicked.
    #[test]
    fn a_line_is_above_the_first_heading() {
        let shown = |h: Headings, parts: Parts| unsafe { said(parts.stack(&h, vec![any("row")], &LISTEN, WINDOW as *mut c_void, APP as *mut c_void)) };
        let two = [category(1, false), category(2, false)];
        let without = shown(Headings::of(&two), PARTS);
        assert_eq!(shown(Headings::first(&two), PARTS), format!("<ruscord-dms-line: 8:[][12:[][full h1 bg=97979F1F][]]>{without}"));
        assert_eq!(shown(Headings::first(&two), Parts { line: None, ..PARTS }), without);
        assert_eq!(shown(Headings::first(&[]), PARTS), "<row>");
    }

    #[test]
    fn several_can_stand_above_each_other() {
        let shown = draw(&PARTS, &[category(1, true), category(2, false)], vec![any("title"), any("row")]);
        assert!(shown.starts_with("<<ruscord-dms-1: ") && shown.contains("(right)") && shown.contains(">><<ruscord-dms-2: "), "{shown}");
        assert!(shown.ends_with(">><title><row>"), "{shown}");
        assert_eq!(draw(&PARTS, &[], vec![]), "", "nothing, but no picture either");
    }

    #[test]
    fn looks_can_be_missing() {
        let parts = Parts { items_center: None, truncate: None, justify_between: None, min_w_0: None, flex_none: None, cursor_pointer: None, inset: None, icons: None, ..PARTS };
        assert!(draw(&parts, &[category(3, false)], vec![]).contains("[16:[][4:[9B59B6FF Old friends][98989EFF ▾]][]]"));
        assert!(draw(&parts, &[category(3, true)], vec![]).contains('▸'));
        assert_eq!(drawn().len(), 2);
    }

    /// Discord's element keeps all of its width. A text gives way, an icon
    /// does not.
    #[test]
    fn cells_lie_over_the_element() {
        unsafe extern "C-unwind" fn shrinks(e: El) -> El {
            el(format!("{}shrinks ", take(e)))
        }
        unsafe extern "C-unwind" fn stays(e: El) -> El {
            el(format!("{}stays ", take(e)))
        }
        let parts = Parts { min_w_0: Some(shrinks), flex_none: Some(stays), icons: None, ..PARTS };
        let cell = |text: &str, tip| Cell { before: None, text: text.into(), after: None, color: 1, width: 20, tip, click: None };
        let [window, app] = [WINDOW, APP].map(|at| at as *mut c_void);
        let show = |parts: &Parts, cell| unsafe { said(parts.over(any("row"), &[cell], [9, 5], "key", &LISTEN.left, window, app)) };
        assert_eq!(
            show(&parts, cell("a", None)),
            "<flex center <row><absolute left=9 right=5 <key: 0:full [4:w20 shrinks [000001FF ashrinks ]]>>>"
        );
        assert_eq!(show(&Parts { over: None, ..parts }, cell("a", None)), "row");
        let mut div = MaybeUninit::<Div>::uninit();
        unsafe {
            div.as_mut_ptr().cast::<String>().write("div ".into());
            let mut div = parts.with_last_cell(div.as_mut_ptr(), &cell("", Some(("b".into(), "id"))), "key", window, app);
            assert_eq!((&raw mut div).cast::<String>().read(), "div <key: 4:w20 stays #id tip=b>");
        }
    }

    #[test]
    fn a_right_click_tells_the_category_and_the_place() {
        let press = |button, phase| {
            draw(&PARTS, &[category(0, false), category(u32::MAX, true)], vec![]);
            unsafe { testing::press(button, phase, WINDOW, APP) };
            RIGHT_CLICKS.take()
        };
        assert_eq!(press(3, 0), [Some((0, [5.5, 6.5])), Some((u32::MAX, [5.5, 6.5]))]);
        assert_eq!(press(0, 0), [None, None], "the left button");
        assert_eq!(press(3, 1), [None, None], "on the way in");
    }

    #[test]
    fn only_our_own_messages_are_read() {
        static OTHER: MessageVtable = MessageVtable { drop: 0, size: 0, align: 1, type_id };
        assert_eq!(unsafe { Carried { message: 8 as *const Message, vtable: &OTHER }.category() }, None);
        for id in [0, 3, u32::MAX] {
            let carried = Carried { message: Message::hand_over(id), vtable: &MESSAGE };
            assert_eq!(unsafe { carried.category() }, Some(id));
            assert_eq!(carried.message, Message::hand_over(id), "one message for each");
        }
    }

    #[test]
    fn texts_are_kept_once() {
        assert!(std::ptr::eq(keep("a text".into()), keep("a text".into())));
    }
}
