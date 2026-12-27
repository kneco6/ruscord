//! GameActivityToggle: a controller before the microphone in the user panel,
//! which turns Discord's own setting "Share my activity" off and on.
//!
//! The first hook sees the whole panel being drawn and reads the setting there,
//! while Discord does not hold its state. The second one puts the button before
//! the microphone's.
//!
//! A click becomes a message to the panel's listener, which would panic at one
//! that is not Discord's. The third hook catches ours before that. Then
//! Discord's own function writes the setting, as its switch in the settings
//! does, and all windows are drawn again.
//!
//! A right click opens a menu for Spotify, see `spotify`. What that needs is
//! not in `needs`: without it there is only the button.

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

mod spotify;

use self::spotify::{PressVtable, Spotify};
use super::options::Opt;
use super::{Origin, Plugin};
use crate::host::Host;
use crate::log;
use crate::settings::draw::{El, SmolStr};
use crate::shared::icon::{Icon, PutIcon};
use crate::shared::menus::{Click, Opener};
use crate::shared::modal::Hover;
use crate::shared::own_icons::{self, CONTROLLER, CONTROLLER_GAP, CONTROLLER_LINE, CONTROLLER_OFF};
use crate::shared::state::{self, Client};
use crate::shared::theme::{color_offset, Theme};
use crate::shared::tree::{self, Carried, OnClick};

pub const GAME_ACTIVITY_TOGGLE: Plugin = Plugin {
    id: ID,
    name: "GameActivityToggle",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/gameActivityToggle", &["Nuckyz", "RuukuLada"]),
    description: "Adds a button next to the mic and deafen button to toggle game activity: whether others can see what you play. It is the same as \"Share my activity\" in Discord's settings.",
    needs: &[
        "activity.panel",
        "activity.mic",
        "activity.message",
        "activity.read",
        "activity.write",
        "activity.plate",
        "activity.checked",
        "kit.new",
        "kit.id",
        "kit.flex",
        "kit.flex_none",
        "kit.px",
        "kit.gap",
        "kit.child",
        "kit.rounded",
        "kit.cursor_pointer",
        "kit.role",
        "kit.attr",
        "history.bg",
        "look.press",
        "format-bar.tooltip",
        "presence.icon",
        "presence.refresh",
        "modal.items_center",
        "modal.justify_center",
        "modal.width",
        "modal.height",
        "modal.absolute",
        // Those of `Hover`.
        "modal.hover_fields",
        "modal.hover_style",
        "modal.hover_tint",
        "modal.hover_set",
        // For `own_icons::files`.
        "own_icons.load",
        "modal.alloc",
        // Those of `shared::state`.
        "channels.workspace",
        "channels.lock",
        "channels.unlock",
        "media.window_session",
        "media.menu_client",
    ],
    notice: None,
    options: &[&OLD_ICON],
    start,
    status: Some(status),
};

const ID: &str = "game-activity-toggle";

static OLD_ICON: Opt = Opt::switch("old-icon", "Old Icon", "Use the old icon style before Discord icon redesign", false);

/// Our button's message.
const CLICKED: u64 = u64::from_le_bytes(*b"activity");

/// Sizes of Discord's own buttons there, in its pixels, and the room between.
const SIDE: u8 = 32;
const ICON: u8 = 20;
const CORNER: u8 = 8;
const GAP: u8 = 8;
/// What Discord has as the background of its muted microphone under the
/// pointer, in every theme.
const RED_POINTED: u32 = 0xD22D_393D;
/// How Discord tells screen readers that a button is a switch.
const ROLE_SWITCH: u8 = 0x19;
/// The microphone's button, not the headphones'.
const MICROPHONE: u8 = 0;
/// No name plate.
const NO_PLATE: u8 = 0xFF;
/// More than the panel's state has.
const MAX_AT: u32 = 0x1000;

/// Draws the panel: its window's session, what to show, the app.
type Panel = unsafe extern "C-unwind" fn(*const c_void, *const c_void, *mut c_void) -> El;
/// Draws a button: which, the panel's state, the theme's colours, what to do.
type Mic = unsafe extern "C-unwind" fn(u8, *const u8, *const u8, *const c_void) -> El;
/// The window, the app, the listener, the message.
type Hears = unsafe extern "C-unwind" fn(*mut c_void, *mut c_void, *const c_void, *const Carried) -> usize;
/// Room for what `Write` gives. It has 0x80 bytes in Discord.
type Written = [u32; 64];
/// What it starts with when all went well.
const FINE: u32 = u32::MAX;
type Plain = unsafe extern "C-unwind" fn(El) -> El;
type Length = unsafe extern "C-unwind" fn(El, f32) -> El;

struct Parts {
    /// The session of a window, and a session's client.
    session: unsafe extern "C-unwind" fn(*mut c_void, *mut c_void) -> *const c_void,
    client: unsafe extern "C-unwind" fn(*const c_void) -> *const usize,
    /// The settings, and which of them. Only while the state is locked.
    read: unsafe extern "C-unwind" fn(*const u8, u8) -> u8,
    /// Out, the client, which setting, its new value.
    write: unsafe extern "C-unwind" fn(*mut Written, *const usize, u8, u8) -> *mut Written,
    setting: u8,
    /// Where the state has the settings, from what `State::address` gives.
    settings: isize,
    refresh: unsafe extern "C-unwind" fn(*mut c_void),

    /// Out, a plate's colour, whether it is dark.
    plate: unsafe extern "C-unwind" fn(*mut Plate, *const [u32; 3], u8) -> *mut Plate,
    /// Where the panel's state has the plate, and whether it is dark.
    plate_at: usize,
    plate_dark: usize,
    /// Where a theme has these colours.
    normal: usize,
    muted: usize,
    danger: usize,
    pointed: usize,

    new: unsafe extern "C-unwind" fn() -> El,
    id: unsafe extern "C-unwind" fn(El, *const u8, usize) -> El,
    px: unsafe extern "C-unwind" fn(u8) -> f32,
    flex: Plain,
    flex_none: Plain,
    items_center: Plain,
    justify_center: Plain,
    absolute: Plain,
    cursor_pointer: Plain,
    width: Length,
    height: Length,
    gap: Length,
    rounded: Length,
    child: unsafe extern "C-unwind" fn(El, El) -> El,
    background: unsafe extern "C-unwind" fn(El, u32) -> El,
    hover: Hover,
    icon: PutIcon,
    press: OnClick,
    role: unsafe extern "C-unwind" fn(El, u8) -> El,
    checked: unsafe extern "C-unwind" fn(El, u8) -> El,
    attr: unsafe extern "C-unwind" fn(El, *const u8, usize, *const u8, usize) -> El,
    /// Moves the text out of the pointer; the rest is 0.
    tooltip: unsafe extern "C-unwind" fn(El, *mut SmolStr, usize, usize, usize) -> El,
    /// The menu for Spotify, if everything for it was found.
    spotify: Option<(Spotify, Opener)>,
}

/// Discord's colours for buttons on a name plate.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Plate {
    pointed: u32,
    red: u32,
    red_pointed: u32,
    icon: u32,
}

static PARTS: OnceLock<Parts> = OnceLock::new();
static PANEL: AtomicUsize = AtomicUsize::new(0);
static MIC: AtomicUsize = AtomicUsize::new(0);
static MESSAGE: AtomicUsize = AtomicUsize::new(0);
static TOGGLED: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// Whether the activity is shared, while a panel is being drawn.
    static SHARED: Cell<Option<bool>> = const { Cell::new(None) };
}

fn status() -> String {
    format!("toggled {} times", TOGGLED.load(Ordering::Relaxed))
}

fn start(host: &Host) -> Result<(), String> {
    let mut parts = prepare(host)?;
    state::init_windows(host)?;
    own_icons::files(host)?;
    parts.spotify = Spotify::load(host)
        .and_then(|s| Ok((s, Opener::new(host)?)))
        .inspect_err(|e| log::append(&format!("{ID}: no menu for Spotify: {e}")))
        .ok();
    PARTS.set(parts).map_err(|_| "started twice")?;
    // SAFETY: the types are those of the roles, and plugins start before
    // Discord's own code. The hooks stay in. The button comes last: without
    // the others it would do harm.
    unsafe {
        host.hook("activity.message", hears as Hears as usize, &MESSAGE)?;
        host.hook("activity.panel", panel as Panel as usize, &PANEL)?;
        host.hook("activity.mic", mic as Mic as usize, &MIC)?;
    }
    Ok(())
}

/// Looks everything up, and changes nothing.
fn prepare(host: &Host) -> Result<Parts, String> {
    let color = |name: &str| color_offset(name, host.constant(name)?);
    let at = |name: &str| host.constant(name).and_then(|v| if v < MAX_AT { Ok(v as usize) } else { Err(format!("{name} is not in the panel's state: {v:#x}")) });
    let setting = host.constant("activity.setting")?;
    let settings = host.constant("activity.settings")? as isize - host.constant("channels.state")? as isize;
    // SAFETY: the scanner finds these roles only where the types fit.
    unsafe {
        Ok(Parts {
            session: host.call("media.window_session")?,
            client: host.call("media.menu_client")?,
            read: host.call("activity.read")?,
            write: host.call("activity.write")?,
            setting: u8::try_from(setting).map_err(|_| format!("activity.setting is no setting: {setting:#x}"))?,
            settings,
            refresh: host.call("presence.refresh")?,
            plate: host.call("activity.plate")?,
            plate_at: at("activity.plate_at")?,
            plate_dark: at("activity.plate_dark")?,
            normal: color("theme.icon_subtle")?,
            muted: color("theme.background_voice_muted")?,
            danger: color("theme.status_danger")?,
            pointed: color("theme.interactive_background_selected")?,
            new: host.call("kit.new")?,
            id: host.call("kit.id")?,
            px: host.call("kit.px")?,
            flex: host.call("kit.flex")?,
            flex_none: host.call("kit.flex_none")?,
            items_center: host.call("modal.items_center")?,
            justify_center: host.call("modal.justify_center")?,
            absolute: host.call("modal.absolute")?,
            cursor_pointer: host.call("kit.cursor_pointer")?,
            width: host.call("modal.width")?,
            height: host.call("modal.height")?,
            gap: host.call("kit.gap")?,
            rounded: host.call("kit.rounded")?,
            child: host.call("kit.child")?,
            background: host.call("history.bg")?,
            hover: Hover::load(host)?,
            icon: host.call("presence.icon")?,
            press: host.call("look.press")?,
            role: host.call("kit.role")?,
            checked: host.call("activity.checked")?,
            attr: host.call("kit.attr")?,
            tooltip: host.call("format-bar.tooltip")?,
            spotify: None,
        })
    }
}

/// Forgets the setting when the panel is drawn, also after a panic.
struct Drawn;

impl Drop for Drawn {
    fn drop(&mut self) {
        SHARED.set(None);
    }
}

unsafe extern "C-unwind" fn panel(session: *const c_void, props: *const c_void, app: *mut c_void) -> El {
    let original: Panel = std::mem::transmute(PANEL.load(Ordering::Acquire));
    let _drawn = Drawn;
    if let Some(parts) = PARTS.get().filter(|_| !session.is_null()) {
        SHARED.set(parts.shared((parts.client)(session)));
    }
    original(session, props, app)
}

unsafe extern "C-unwind" fn mic(which: u8, model: *const u8, colors: *const u8, handlers: *const c_void) -> El {
    let original: Mic = std::mem::transmute(MIC.load(Ordering::Acquire));
    let theirs = original(which, model, colors, handlers);
    let (Some(parts), Some(shared), MICROPHONE) = (PARTS.get(), SHARED.get(), which) else { return theirs };
    let Some(look) = parts.look(shared, model, colors) else { return theirs };
    let row = (parts.flex_none)((parts.items_center)((parts.flex)((parts.new)())));
    let row = (parts.child)((parts.gap)(row, (parts.px)(GAP)), parts.button(shared, &look));
    (parts.child)(row, theirs)
}

/// Gets every message from inside the panel, and maybe from elsewhere.
unsafe extern "C-unwind" fn hears(window: *mut c_void, app: *mut c_void, listener: *const c_void, message: *const Carried) -> usize {
    if let Some(parts) = PARTS.get().filter(|_| !message.is_null() && (*message).word() == Some(CLICKED)) {
        parts.toggle(window, app);
        return 0;
    }
    let original: Hears = std::mem::transmute(MESSAGE.load(Ordering::Acquire));
    original(window, app, listener, message)
}

static RIGHT_CLICK: PressVtable = PressVtable::new(right_clicked);

/// Gets the right clicks on the button.
unsafe extern "C-unwind" fn right_clicked(_: *const c_void, event: *const u8, window: *mut c_void, app: *mut c_void) {
    let Some((spotify, opener)) = PARTS.get().and_then(|p| p.spotify.as_ref()) else { return };
    spotify.offer(event, window, app, spotify_chosen, |workspace, at, items| opener.open(app, workspace, at, "Game Activity", items));
}

fn spotify_chosen(click: &Click) {
    let Some((spotify, _)) = PARTS.get().and_then(|p| p.spotify.as_ref()) else { return };
    // SAFETY: Discord handles the click on the entry right now.
    let began = unsafe { spotify.choose(click.data[0] != 0, click.window, click.app) };
    log::append(&format!("{ID}: Spotify {}", if began { "was turned" } else { "stays as it is" }));
}

/// The colours of the button; 0 for no background.
struct Look {
    icon: u32,
    danger: u32,
    background: u32,
    pointed: u32,
}

impl Parts {
    /// Whether the activity is shared. Discord must not hold its state now.
    unsafe fn shared(&self, client: *const usize) -> Option<bool> {
        let client = Client::of_handle(client)?;
        state::read(client, |s| unsafe { (self.read)(s.address().offset(self.settings), self.setting) } != 0)
    }

    unsafe fn toggle(&self, window: *mut c_void, app: *mut c_void) {
        let session = (self.session)(window, app);
        if session.is_null() {
            return;
        }
        let client = (self.client)(session);
        let Some(shared) = self.shared(client) else { return log::append(&format!("{ID}: can't read the setting")) };
        let mut written: Written = [0; 64];
        (self.write)(&mut written, client, self.setting, !shared as u8);
        if written[0] == FINE {
            TOGGLED.fetch_add(1, Ordering::Relaxed);
        } else {
            // What is in an error stays there: nobody knows how to drop it.
            log::append(&format!("{ID}: Discord could not change the setting"));
        }
        (self.refresh)(app);
    }

    /// As the microphone's button when it is on or muted, but what is red in
    /// the drawing has the colour of the original.
    unsafe fn look(&self, shared: bool, model: *const u8, colors: *const u8) -> Option<Look> {
        let theme = Theme::new(0, colors as usize);
        let danger = theme.color(self.danger)?;
        let plate = (!model.is_null() && *model.add(self.plate_at) != NO_PLATE).then(|| {
            let color: [u32; 3] = model.add(self.plate_at).cast::<[u32; 3]>().read_unaligned();
            let mut plate = Plate::default();
            (self.plate)(&mut plate, &color, *model.add(self.plate_dark));
            plate
        });
        Some(match (plate, shared) {
            (Some(p), true) => Look { icon: p.icon, danger, background: 0, pointed: p.pointed },
            (Some(p), false) => Look { icon: p.icon, danger, background: p.red, pointed: p.red_pointed },
            (None, true) => Look { icon: theme.color(self.normal)?, danger, background: 0, pointed: theme.color(self.pointed)? },
            (None, false) => Look { icon: theme.color(self.normal)?, danger, background: theme.color(self.muted)?, pointed: RED_POINTED },
        })
    }

    unsafe fn button(&self, shared: bool, look: &Look) -> El {
        const NAME: &str = "ruscord-game-activity";
        const LABEL: &str = "aria-label";
        let tip = if shared { "Disable Game Activity" } else { "Enable Game Activity" };
        let square = |el: El, side: u8| (self.height)((self.width)(el, (self.px)(side)), (self.px)(side));
        let centered = |el: El| (self.justify_center)((self.items_center)((self.flex)(el)));
        let draws = |el: El, file: own_icons::File, color: u32| (self.icon)(el, &mut Icon::new(file.0, color, (self.px)(ICON)));

        let el = centered((self.flex_none)((self.id)((self.new)(), NAME.as_ptr(), NAME.len())));
        let el = (self.rounded)(square(el, SIDE), (self.px)(CORNER));
        let el = (self.attr)((self.role)(el, ROLE_SWITCH), LABEL.as_ptr(), LABEL.len(), tip.as_ptr(), tip.len());
        // As in the original, it is "on" while nothing is shared.
        let el = (self.checked)(el, !shared as u8);
        let el = if look.background == 0 { el } else { (self.background)(el, look.background) };
        let el = self.hover.on((self.cursor_pointer)(el), look.pointed);
        let el = match (shared, OLD_ICON.on()) {
            (true, _) => draws(el, CONTROLLER, look.icon),
            (false, false) => draws(el, CONTROLLER_OFF, look.danger),
            (false, true) => {
                let line = square((self.absolute)((self.new)()), ICON);
                (self.child)(draws(el, CONTROLLER_GAP, look.icon), draws(line, CONTROLLER_LINE, look.danger))
            }
        };
        let el = (self.tooltip)(el, &mut SmolStr::new(tip), 0, 0, 0);
        let el = tree::sends(self.press, el, CLICKED);
        match &self.spotify {
            Some((spotify, _)) => spotify.listens(el, &RIGHT_CLICK),
            None => el,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use crate::shared::state::testing as fakes;
    use crate::shared::tree::testing::{clicked, el, on_click, take, LEFT};
    use std::cell::RefCell;
    use std::collections::BTreeSet;

    const APP: *mut c_void = 0x88 as *mut c_void;
    const PROPS: *const c_void = 0x99 as *const c_void;
    /// Where the fake state has the settings, and which is ours.
    const SETTINGS: usize = 0x90;
    const SETTING: u8 = 0x16;
    /// The first word is the plate's, the last has the byte whether it is dark.
    const PLATE_AT: usize = 8;
    const DARK_AT: usize = 0x15;

    static COLORS: [u32; 6] = [0, 0x11, 0x22, 0x33, 0x44, 0];

    thread_local! {
        static ON: Cell<bool> = const { Cell::new(true) };
        static WRITES: Cell<bool> = const { Cell::new(true) };
        static DID: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        static MODEL: Cell<*const u8> = const { Cell::new(std::ptr::null()) };
        static BREAKS: Cell<bool> = const { Cell::new(false) };
    }

    fn did(s: String) {
        DID.with_borrow_mut(|d| d.push(s));
    }
    unsafe fn more(e: El, what: &str) -> El {
        el(take(e) + what + " ")
    }

    macro_rules! plain {
        ($($name:ident)*) => { $(unsafe extern "C-unwind" fn $name(e: El) -> El { more(e, stringify!($name)) })* };
    }
    macro_rules! length {
        ($($name:ident)*) => { $(unsafe extern "C-unwind" fn $name(e: El, v: f32) -> El { more(e, &format!("{}={v}", stringify!($name))) })* };
    }
    plain!(flex flex_none items_center justify_center absolute cursor_pointer);
    length!(width height gap rounded);

    unsafe extern "C-unwind" fn new() -> El {
        el(String::new())
    }
    /// Discord's zoom is 200% here.
    unsafe extern "C-unwind" fn px(v: u8) -> f32 {
        v as f32 * 2.0
    }
    unsafe fn text(at: *const u8, len: usize) -> &'static str {
        std::str::from_utf8(std::slice::from_raw_parts(at, len)).unwrap()
    }
    unsafe extern "C-unwind" fn id(e: El, at: *const u8, len: usize) -> El {
        more(e, &format!("#{}", text(at, len)))
    }
    unsafe extern "C-unwind" fn child(e: El, c: El) -> El {
        let c = take(c);
        more(e, &format!("[{}]", c.trim_end()))
    }
    unsafe extern "C-unwind" fn background(e: El, color: u32) -> El {
        more(e, &format!("bg={color:X}"))
    }
    unsafe extern "C-unwind" fn role(e: El, v: u8) -> El {
        more(e, &format!("role={v:X}"))
    }
    unsafe extern "C-unwind" fn checked(e: El, v: u8) -> El {
        more(e, &format!("checked={v}"))
    }
    unsafe extern "C-unwind" fn attr(e: El, name: *const u8, len: usize, value: *const u8, value_len: usize) -> El {
        more(e, &format!("{}={}", text(name, len), text(value, value_len)))
    }
    unsafe fn said(s: *const SmolStr) -> &'static str {
        let words = &*s.cast::<[usize; 3]>();
        text(words[1] as *const u8, words[2])
    }
    unsafe extern "C-unwind" fn tooltip(e: El, tip: *mut SmolStr, a: usize, b: usize, c: usize) -> El {
        assert_eq!([a, b, c], [0; 3]);
        more(e, &format!("tip={}", said(tip)))
    }
    unsafe extern "C-unwind" fn icon(e: El, icon: *mut Icon) -> El {
        let words = icon.cast::<u32>();
        let (color, size) = (words.add(3).read(), words.add(10).cast::<f32>().read());
        more(e, &format!("{}:{size}:{color:X}", said(words.add(4).cast())))
    }

    // As Discord's: a style, a changed one, and then its place in the element.
    unsafe extern "C-unwind" fn hover_fields(e: *mut El) -> *mut c_void {
        e.cast()
    }
    unsafe extern "C-unwind" fn hover_style(out: *mut u32) -> *mut u32 {
        out.write(0);
        out
    }
    unsafe extern "C-unwind" fn hover_tint(out: *mut u32, from: *mut u32, color: u32) -> *mut u32 {
        assert_eq!(from.read(), 0);
        out.write(color);
        out
    }
    unsafe extern "C-unwind" fn hover_set(fields: *mut c_void, style: *mut u32) {
        let e = fields.cast::<El>();
        e.write(more(e.read(), &format!("hover={:X}", style.read())));
    }

    unsafe extern "C-unwind" fn session(window: *mut c_void, app: *mut c_void) -> *const c_void {
        assert_eq!(app, APP);
        window
    }
    unsafe extern "C-unwind" fn client(session: *const c_void) -> *const usize {
        session.wrapping_byte_add(0x18).cast()
    }
    unsafe extern "C-unwind" fn read(settings: *const u8, which: u8) -> u8 {
        assert_eq!(which, SETTING);
        assert_eq!(fakes::CALLS.with_borrow(|c| c.last().copied()), Some("lock"), "only while it is locked");
        // The state's word there, which is always the same.
        assert_eq!(settings.cast::<u64>().read(), 0, "{settings:?}");
        ON.get() as u8
    }
    unsafe extern "C-unwind" fn write(out: *mut Written, client: *const usize, which: u8, value: u8) -> *mut Written {
        assert_eq!(fakes::CALLS.with_borrow(|c| c.last().copied()), Some("unlock"), "it locks the state itself");
        assert_eq!((client as usize, which), (window() as usize + 0x18, SETTING));
        did(format!("write {value}"));
        if WRITES.get() {
            ON.set(value != 0);
        }
        (*out)[0] = if WRITES.get() { FINE } else { 3 };
        out
    }
    unsafe extern "C-unwind" fn refresh(app: *mut c_void) {
        assert_eq!(app, APP);
        did("refresh".into());
    }
    unsafe extern "C-unwind" fn plate(out: *mut Plate, color: *const [u32; 3], dark: u8) -> *mut Plate {
        assert_eq!((*color, dark), ([1, 2, 3], 1));
        out.write(Plate { pointed: 0xA0, red: 0xA1, red_pointed: 0xA2, icon: 0xA3 });
        out
    }

    /// Discord's panel with both buttons.
    unsafe extern "C-unwind" fn real_panel(session: *const c_void, props: *const c_void, app: *mut c_void) -> El {
        assert_eq!((session, props, app), (window().cast_const(), PROPS, APP));
        if BREAKS.get() {
            panic!("Discord's");
        }
        let hooked: Mic = std::mem::transmute(MIC_AT.load(Ordering::Relaxed));
        let [first, second] = [0, 1].map(|n| hooked(n, MODEL.get(), COLORS.as_ptr().cast(), PROPS));
        child(child(new(), first), second)
    }
    unsafe extern "C-unwind" fn real_mic(which: u8, model: *const u8, colors: *const u8, handlers: *const c_void) -> El {
        assert_eq!((model, colors, handlers), (MODEL.get(), COLORS.as_ptr().cast(), PROPS));
        el(["mic", "headphones"][which as usize].into())
    }
    unsafe extern "C-unwind" fn real_hears(window: *mut c_void, app: *mut c_void, listener: *const c_void, _: *const Carried) -> usize {
        did(format!("theirs {} {}", window as usize, app as usize));
        listener as usize
    }
    unsafe extern "C-unwind" fn unused() {
        unreachable!()
    }

    static MIC_AT: AtomicUsize = AtomicUsize::new(0);

    thread_local!(static WINDOW: Cell<*mut c_void> = const { Cell::new(std::ptr::null_mut()) });
    /// Also its session, as in the fakes of `state`.
    fn window() -> *mut c_void {
        WINDOW.get()
    }

    /// `mov rax,to; nop; jmp rax`
    fn jump(to: usize) -> Vec<u8> {
        [&[0x48, 0xB8][..], &to.to_le_bytes(), &[0x0F, 0x1F, 0x40, 0, 0xFF, 0xE0]].concat()
    }

    const PLAIN: &str = "#ruscord-game-activity flex_none flex items_center justify_center width=64 height=64 rounded=16 role=19";

    #[test]
    fn a_controller_before_the_microphone_turns_the_setting() {
        fakes::init_fakes();
        let fakes: [(&str, *const ()); 38] = [
            ("activity.panel", real_panel as *const ()),
            ("activity.mic", real_mic as *const ()),
            ("activity.message", real_hears as *const ()),
            ("activity.read", read as *const ()),
            ("activity.write", write as *const ()),
            ("activity.plate", plate as *const ()),
            ("activity.checked", checked as *const ()),
            ("kit.new", new as *const ()),
            ("kit.id", id as *const ()),
            ("kit.flex", flex as *const ()),
            ("kit.flex_none", flex_none as *const ()),
            ("kit.px", px as *const ()),
            ("kit.gap", gap as *const ()),
            ("kit.child", child as *const ()),
            ("kit.rounded", rounded as *const ()),
            ("kit.cursor_pointer", cursor_pointer as *const ()),
            ("kit.role", role as *const ()),
            ("kit.attr", attr as *const ()),
            ("history.bg", background as *const ()),
            ("look.press", on_click as *const ()),
            ("format-bar.tooltip", tooltip as *const ()),
            ("presence.icon", icon as *const ()),
            ("presence.refresh", refresh as *const ()),
            ("modal.items_center", items_center as *const ()),
            ("modal.justify_center", justify_center as *const ()),
            ("modal.width", width as *const ()),
            ("modal.height", height as *const ()),
            ("modal.absolute", absolute as *const ()),
            ("modal.hover_fields", hover_fields as *const ()),
            ("modal.hover_style", hover_style as *const ()),
            ("modal.hover_tint", hover_tint as *const ()),
            ("modal.hover_set", hover_set as *const ()),
            // Not in a test: `own_icons` has its own.
            ("own_icons.load", unused as *const ()),
            ("modal.alloc", unused as *const ()),
            ("channels.workspace", unused as *const ()),
            ("channels.lock", unused as *const ()),
            ("media.window_session", session as *const ()),
            ("media.menu_client", client as *const ()),
        ];
        let roles: BTreeSet<_> = fakes.iter().map(|(role, _)| *role).chain(["channels.unlock"]).collect();
        assert_eq!(roles, GAME_ACTIVITY_TOGGLE.needs.iter().copied().collect());
        assert!(state::NEEDS.iter().chain(state::CLICK).chain(Hover::NEEDS).all(|role| roles.contains(role)));

        let code = fakes.map(|(role, at)| (role, jump(at as usize)));
        let functions: Vec<_> = code.iter().map(|(role, code)| (*role, &code[..])).collect();
        let (mut report, base) = image(&functions);
        let find = |role: &str| unsafe { Host { report: &report, base }.call::<usize>(role) }.unwrap();
        let [at_panel, at_mic, at_message] = ["activity.panel", "activity.mic", "activity.message"].map(find);
        MIC_AT.store(at_mic, Ordering::Relaxed);
        let (drawing, hearing): (Panel, Hears) = unsafe { (std::mem::transmute(at_panel), std::mem::transmute(at_message)) };

        // A number is missing, or can't be one: it does not start.
        let whole = || unsafe { *(base as *const [u8; 38 * 32]) };
        let before = whole();
        let state = fakes::constants().find(|c| c.0 == "channels.state").unwrap();
        let numbers = [
            ("activity.setting", SETTING as u32, Some(0x100)),
            ("activity.settings", state.1 + SETTINGS as u32, None),
            ("activity.plate_at", PLATE_AT as u32, Some(MAX_AT)),
            ("activity.plate_dark", DARK_AT as u32, Some(MAX_AT)),
            ("theme.icon_subtle", 4, Some(5)),
            ("theme.background_voice_muted", 8, Some(5)),
            ("theme.status_danger", 12, Some(5)),
            ("theme.interactive_background_selected", 16, Some(5)),
            ("modal.hover_size", 0x100, Some(0x1000)),
        ];
        report.constants.extend([state]);
        report.constants.extend(numbers.map(|(name, n, _)| (name.to_string(), n)));
        for (name, n, odd) in numbers {
            report.constants.remove(name);
            assert!(start(&Host { report: &report, base }).unwrap_err().contains(name));
            if let Some(odd) = odd {
                report.constants.insert(name.to_string(), odd);
                assert!(start(&Host { report: &report, base }).unwrap_err().contains(name));
            }
            report.constants.insert(name.to_string(), n);
        }
        assert_eq!(whole(), before, "nothing is changed");

        let host = Host { report: &report, base };
        assert!(PARTS.set(prepare(&host).unwrap()).is_ok());
        unsafe {
            host.hook("activity.message", hears as Hears as usize, &MESSAGE).unwrap();
            host.hook("activity.panel", panel as Panel as usize, &PANEL).unwrap();
            host.hook("activity.mic", mic as Mic as usize, &MIC).unwrap();
        }

        // The settings are where the fake state has a zero.
        let context = fakes::context(Some(fakes::ME), &[]);
        WINDOW.set(unsafe { *(context as *const *mut c_void) });
        let settings = unsafe { state::read(Client::of_handle(client(window())).unwrap(), |s| s.address() as usize) }.unwrap() + SETTINGS;
        unsafe { (settings as *mut u64).write(0) };
        let no_plate = [7u32, 7, 0xFF, 7, 7, 7, 7, 7];
        MODEL.set(no_plate.as_ptr().cast());
        let draw = || {
            let shown = unsafe { take(drawing(window(), PROPS, APP)) };
            assert_eq!((LEFT.get(), SHARED.get()), (0, None), "each element has one owner, and nothing is left behind");
            shown
        };
        let around = |button: &str| format!("[flex items_center flex_none gap=16 [{button}] [mic]] [headphones] ");

        let on = format!("{PLAIN} aria-label=Disable Game Activity checked=0 cursor_pointer hover=44 icons/ruscord-controller.svg:40:11 tip=Disable Game Activity");
        assert_eq!(draw(), around(&on));

        // A click: written, and then everything is drawn again.
        let click = || {
            let message = clicked();
            assert_eq!(unsafe { hearing(window(), APP, PROPS, &message) }, 0);
            DID.take()
        };
        assert_eq!(click(), ["write 0", "refresh"]);
        let off = format!("{PLAIN} aria-label=Enable Game Activity checked=1 bg=22 cursor_pointer hover=D22D393D icons/ruscord-controller-off.svg:40:33 tip=Enable Game Activity");
        assert_eq!(draw(), around(&off));
        assert_eq!(click(), ["write 1", "refresh"]);
        assert_eq!(draw(), around(&on));

        // Discord can't write it: it stays as it is.
        WRITES.set(false);
        assert_eq!(click(), ["write 0", "refresh"]);
        assert_eq!(draw(), around(&on));
        clicked();
        assert_eq!(status(), "toggled 2 times");

        // Changed in the settings.
        ON.set(false);
        assert_eq!(draw(), around(&off));

        // The old style is two drawings.
        assert!(OLD_ICON.set_json(&true.into()));
        let old = off.replace(
            "icons/ruscord-controller-off.svg:40:33",
            "icons/ruscord-controller-gap.svg:40:11 [absolute width=40 height=40 icons/ruscord-controller-line.svg:40:33]",
        );
        assert_eq!(draw(), around(&old));
        assert!(OLD_ICON.set_json(&false.into()));

        // On a name plate.
        let plated: [u32; 8] = [7, 7, 1, 2, 3, 0x0100, 7, 7];
        MODEL.set(plated.as_ptr().cast());
        assert_eq!(draw(), around(&off.replace("bg=22", "bg=A1").replace("hover=D22D393D", "hover=A2")));
        ON.set(true);
        assert_eq!(draw(), around(&on.replace("hover=44", "hover=A0").replace(":40:11", ":40:A3")));

        // Discord's own messages go on to Discord, and its panics too.
        static OTHER: [usize; 4] = [0; 4];
        let other = [0usize, OTHER.as_ptr() as usize];
        assert_eq!(unsafe { hearing(5 as *mut c_void, APP, PROPS, other.as_ptr().cast()) }, PROPS as usize);
        assert_eq!(DID.take(), ["theirs 5 136"]);
        // A microphone outside of the panel stays as it is.
        let alone: Mic = unsafe { std::mem::transmute(at_mic) };
        assert_eq!(unsafe { take(alone(0, MODEL.get(), COLORS.as_ptr().cast(), PROPS)) }, "mic");
        BREAKS.set(true);
        assert!(std::panic::catch_unwind(|| unsafe { drawing(window(), PROPS, APP) }).is_err());
        assert_eq!(SHARED.get(), None);
    }
}
