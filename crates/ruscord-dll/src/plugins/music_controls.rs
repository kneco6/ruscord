//! MusicControls: Vencord's Spotify player for every music player that Windows
//! knows, above a call and the user panel at the bottom left.
//!
//! `players` asks Windows on a thread of its own what plays, `windows` has the
//! questions. Here the panel is drawn, on Discord's UI thread, which only ever
//! reads what the thread has found.
//!
//! Discord hands over the parts of its panel in a row of eleven places, most of
//! them empty. Ours goes into the first one, and what is there moves down.

mod players;
mod view;
mod windows;

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::SetTimer;

use super::options::Opt;
use super::{Origin, Plugin};
use crate::host::Host;
use crate::log;
use crate::shared::modal::{self, outside};
use crate::shared::panel_part::{self, Part, NO_PART};
use crate::shared::theme::{color_offset, Theme};
use crate::shared::tree::{AnyEl, Carried, Listen, Trees};
use crate::shared::{later, own_icons};
use view::View;

pub const MUSIC_CONTROLS: Plugin = Plugin {
    id: "music-controls",
    name: "MusicControls",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/spotifyControls", &["V (Vendicated)", "afn", "KraXen72", "Av32000", "nin0dev"]),
    description: "Adds a music player above your user panel, with the cover, a bar to seek, and buttons. Works with YouTube Music, Spotify and other players on your PC that show up in Windows' own media controls. A button is only there if the player allows it.",
    needs: &[
        "player.draw",
        "player.parts",
        "panel.part",
        "rail.theme",
        // Those of `tree`.
        "kit.on_click",
        "lists.div",
        "lists.div_child",
        "lists.div_into",
        "lists.tree",
        "lists.tree_host",
        // For `own_icons::files`, and to draw them.
        "own_icons.load",
        "presence.icon",
        // As in modal::NEEDS.
        "modal.host",
        "modal.drop_host",
        "modal.new",
        "modal.open",
        "modal.close",
        "modal.entity",
        "modal.alloc",
        "modal.picture",
        "modal.add_picture",
        "modal.items_center",
        "modal.justify_center",
        "modal.width",
        "modal.height",
        "modal.full_width",
        "kit.padding",
        "kit.rounded",
        "modal.map_clicks",
        "history.bg",
        "history.new_text",
        "app.notify",
        "kit.new",
        "kit.flex",
        "kit.flex_col",
        "kit.px",
        "kit.gap",
        "kit.text_style",
        "kit.text_color",
        "kit.text",
        "kit.child",
        "kit.id",
        "kit.min_w_0",
        "kit.flex_none",
        "look.press",
        "kit.cursor_pointer",
    ],
    notice: None,
    options: &[&HOVER_CONTROLS, &RESTARTS, &BROWSERS],
    start,
    status: None,
};

static HOVER_CONTROLS: Opt = Opt::switch("hover-controls", "Show Controls on Hover", "Show the buttons only while the pointer is on the player.", false);
static RESTARTS: Opt = Opt::switch(
    "previous-button-restarts-track",
    "Previous Button Restarts the Song",
    "The previous button starts the song again if it has played for more than 3 seconds.",
    true,
);
static BROWSERS: Opt = Opt::switch("also-show-browsers", "Also Show Browsers", "Also show what plays in a browser, such as a video on YouTube.", false);

/// Out, the view, the window, and its context.
type DrawPanel = unsafe extern "C-unwind" fn(*mut c_void, *mut c_void, *mut c_void, *const Context) -> *mut c_void;
/// Makes a list of the parts that are there: out, and the parts, moved.
type Collect = unsafe extern "C-unwind" fn(*mut c_void, *mut Parts) -> *mut c_void;
type Notify = later::Notify;

/// The scanner checks what of these the two functions read.
#[repr(C)]
struct Context {
    app: *mut c_void,
    view: [u32; 2],
}

const PLACES: usize = 11;

#[repr(C)]
struct Parts {
    any: usize,
    first: usize,
    end: usize,
    parts: [Part; PLACES],
}

/// Discord's theme behind two words that are not needed here.
#[repr(C)]
struct Themed {
    other: [usize; 2],
    theme: Theme,
}

struct Discord {
    trees: Trees,
    theme: unsafe extern "C-unwind" fn(*mut c_void) -> *const Themed,
    notify: Notify,
    /// Where the theme has the colour of an icon below the pointer.
    pointed: usize,
}

static DISCORD: OnceLock<Discord> = OnceLock::new();
static DRAW_PANEL: AtomicUsize = AtomicUsize::new(0);
static COLLECT: AtomicUsize = AtomicUsize::new(0);

/// Where Discord is drawing the panel, or did last.
#[derive(Clone, Copy)]
struct Panel {
    window: *mut c_void,
    app: *mut c_void,
    view: [u32; 2],
}

thread_local! {
    /// Only while the panel is drawn.
    static DRAWING: Cell<Option<Panel>> = const { Cell::new(None) };
    static LAST: Cell<Option<Panel>> = const { Cell::new(None) };
    static TIMER: Cell<usize> = const { Cell::new(0) };
    static VIEW: RefCell<View> = RefCell::new(View::default());
}

/// How often it is checked whether there is anything new to draw, in
/// milliseconds. It costs next to nothing.
const EVERY: u32 = 100;
const NAME: &str = "ruscord-music";

fn start(host: &Host) -> Result<(), String> {
    const POINTED: &str = "theme.interactive_icon_hover";
    const PLAIN: &str = "theme.interactive_icon_active";
    modal::init(host)?;
    own_icons::files(host)?;
    later::init(host);
    let pointed = host.constant(POINTED).or_else(|_| host.constant(PLAIN))?;
    // SAFETY: the types are those of the roles, and plugins start before
    // Discord's own code. The hooks stay in.
    unsafe {
        let discord = Discord {
            trees: Trees::load(host)?,
            theme: host.call("rail.theme")?,
            notify: host.call("app.notify")?,
            pointed: color_offset(POINTED, pointed)?,
        };
        DISCORD.set(discord).map_err(|_| "started twice")?;
        panel_part::init(host)?;
        host.hook("player.parts", collect as Collect as usize, &COLLECT)?;
        host.hook("player.draw", draw_panel as DrawPanel as usize, &DRAW_PANEL)?;
    }
    players::watch(windows::Windows::new, || BROWSERS.on())
}

unsafe extern "C-unwind" fn draw_panel(out: *mut c_void, view: *mut c_void, window: *mut c_void, context: *const Context) -> *mut c_void {
    /// Discord may panic through us.
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            DRAWING.set(None);
        }
    }
    let panel = Panel { window, app: (*context).app, view: (*context).view };
    LAST.set(Some(panel));
    DRAWING.set(Some(panel));
    let _done = Done;
    if TIMER.get() == 0 {
        // SAFETY: `time` fits. Without a timer the player only changes when
        // Discord draws the panel for another reason.
        TIMER.set(SetTimer(std::ptr::null_mut(), 0, EVERY, Some(time)));
    }
    let original: DrawPanel = std::mem::transmute(DRAW_PANEL.load(Ordering::Acquire));
    original(out, view, window, context)
}

unsafe extern "C-unwind" fn collect(out: *mut c_void, parts: *mut Parts) -> *mut c_void {
    if let (Some(panel), Some(discord)) = (DRAWING.get(), DISCORD.get()) {
        add(&mut *parts, || {
            let el = log::safely("MusicControls", "drawing the player", || draw(discord, &panel))?;
            // Outside of our own code: Discord may panic here.
            Some(discord.trees.alone(el, NAME, &LISTEN, panel.window, panel.app))
        });
    }
    let original: Collect = std::mem::transmute(COLLECT.load(Ordering::Acquire));
    original(out, parts)
}

/// Puts ours above all others. If there is no room, nothing is made.
unsafe fn add(all: &mut Parts, make: impl FnOnce() -> Option<AnyEl>) {
    if (all.any, all.first, all.end) != (1, 0, PLACES) {
        return;
    }
    let Some(free) = all.parts.iter().position(|part| part.0[0] == NO_PART) else { return };
    let Some(element) = make() else { return };
    let mut element = MaybeUninit::new(element);
    let mut ours = MaybeUninit::<Part>::uninit();
    panel_part::make(ours.as_mut_ptr(), NAME.as_ptr(), NAME.len(), element.as_mut_ptr().cast());
    // CollapsibleUI may have left it out, and has dropped it then.
    if ours.assume_init_ref().0[0] != NO_PART {
        let first = all.parts.as_mut_ptr();
        std::ptr::copy(first, first.add(1), free);
        first.write(ours.assume_init());
    }
}

unsafe fn draw(discord: &Discord, panel: &Panel) -> Option<modal::El> {
    let shown = players::shown()?;
    let colors = (discord.theme)(panel.app).as_ref()?.theme.colors()?;
    let pointed = colors.add(discord.pointed).cast::<u32>().read();
    let wants = view::Wants { hover_controls: HOVER_CONTROLS.on() };
    VIEW.with(|view| outside::draw(colors, |d| view.borrow_mut().draw(d, &shown, pointed, wants, Instant::now())))
}

static LISTEN: Listen = Listen::new(listen);

/// Something in the player was clicked, or the pointer moved there.
unsafe extern "C-unwind" fn listen(_: *const c_void, message: *const Carried, _: *mut c_void, app: *mut c_void) {
    let changed = log::safely("MusicControls", "a click", || {
        let data = outside::heard((*message).parts())?;
        let shown = players::shown()?;
        let done = VIEW.with(|view| view.borrow_mut().on(data, &shown, RESTARTS.on(), Instant::now()));
        if let Some(command) = done.send {
            players::send(&shown.key, command);
        }
        Some(done.redraw)
    });
    if changed == Some(true) {
        redraw(app);
    }
}

unsafe fn redraw(app: *mut c_void) {
    if let (Some(discord), Some(panel)) = (DISCORD.get(), LAST.get().filter(|panel| panel.app == app)) {
        // Only this view, not the whole window.
        (discord.notify)(app, panel.view[0], panel.view[1]);
    }
}

/// Windows calls this from a message loop, so on the UI thread. That may be in
/// the middle of an update of Discord's (see `later`): then it looks the next
/// time.
unsafe extern "system" fn time(_: HWND, _: u32, _: usize, _: u32) {
    let Some(panel) = LAST.get().filter(|panel| !later::busy(panel.app)) else { return };
    let changed = log::safely("MusicControls", "looking for news", || {
        let shown = players::shown();
        let done = VIEW.with(|view| Some(view.try_borrow_mut().ok()?.look(shown.as_deref(), players::changes(), Instant::now())))?;
        if let (Some(command), Some(shown)) = (done.send, &shown) {
            players::send(&shown.key, command);
        }
        Some(done.redraw)
    });
    if changed == Some(true) {
        redraw(panel.app);
    }
}

#[cfg(test)]
mod tests;
