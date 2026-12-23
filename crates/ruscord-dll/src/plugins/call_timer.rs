//! CallTimer: how long you have been in the call, on a line of its own below
//! the channel's name in the panel at the bottom left.
//!
//! Discord collects the panel's texts in one function, and there this gets the
//! seconds. Another function then draws the panel. It makes the column with
//! the status and the channel first and the buttons beside it last, so when it
//! draws a button the column has all its lines and gets one more. Everything
//! here runs on Discord's UI thread while it draws.

use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use super::{Origin, Plugin};
use crate::host::Host;
use crate::settings::draw::El;
use crate::shared::theme::{color_offset, Theme};

pub const CALL_TIMER: Plugin = Plugin {
    id: "call-timer",
    name: "CallTimer",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/callTimer", &["V (Vendicated)"]),
    description: "Shows how long you have been in a call, below the channel's name at the bottom left. Starts at zero again when you switch channels or restart Discord.",
    needs: &[
        "voice.row",
        "voice.panel",
        "voice.timer",
        "voice.window_active",
        "voice.reduced_motion",
        "voice.lines",
        "voice.button",
        "voice.digits",
        "kit.new",
        "kit.text_style",
        "kit.text_color",
        "kit.text",
        "kit.child",
    ],
    notice: None,
    options: &[],
    start,
    status: None,
};

/// Where the texts go, two pointers, the channel, two flags, a pointer, a name
/// and its length, the window, the app. Returns the first.
type Row = unsafe extern "C-unwind" fn(usize, usize, usize, u64, usize, usize, usize, usize, usize, usize, usize) -> usize;
type Panel = unsafe extern "C-unwind" fn(usize, usize, usize, usize, usize, usize) -> usize;
type Asks = unsafe extern "C-unwind" fn(usize) -> u8;
/// Sets a style of the column with the panel's lines, before it has any.
type Lines = unsafe extern "C-unwind" fn(El) -> El;
/// Draws one of the panel's buttons: what it is, and the theme.
type Button = unsafe extern "C-unwind" fn(usize, *const Theme) -> El;
/// Discord's seconds since a moment; draws the panel again when they change.
///
/// Takes the scope in rcx, a key in rdx, the moment in r8, "slow" in r9, then
/// the window and the app, and returns in rax and rdx. Of Rust's calling
/// conventions only this one returns two registers. Its third to sixth
/// parameters are in rdx, rcx, r8 and r9, and the next four stand for the 32
/// bytes that a Windows function may write to.
type Timer = unsafe extern "sysv64-unwind" fn(usize, usize, *mut Key, usize, u64, usize, usize, usize, usize, usize, usize, usize) -> Seconds;

#[repr(C)]
struct Seconds {
    /// Lowest bit 0: none.
    some: usize,
    seconds: u64,
}

/// Discord's string, in the two forms that own nothing: up to 23 bytes in
/// place after their number, or a pointer and a length to text that is never
/// freed. Discord may copy and drop it as often as it likes.
#[repr(C, align(8))]
struct Text([u8; 24]);

const IN_PLACE: usize = 23;
const STATIC: u8 = 24;

impl Text {
    fn fixed(s: &'static str) -> Text {
        let mut bytes = [0; 24];
        bytes[0] = STATIC;
        bytes[8..16].copy_from_slice(&(s.as_ptr() as usize).to_le_bytes());
        bytes[16..].copy_from_slice(&s.len().to_le_bytes());
        Text(bytes)
    }

    /// `None` if it is too long.
    fn short(s: &str) -> Option<Text> {
        let mut bytes = [0; 24];
        bytes[0] = u8::try_from(s.len()).ok().filter(|&n| n as usize <= IN_PLACE)?;
        bytes[1..=s.len()].copy_from_slice(s.as_bytes());
        Some(Text(bytes))
    }
}

/// How Discord names something it keeps from one drawing to the next.
#[repr(C)]
struct Key {
    /// 2: a name.
    kind: usize,
    name: Text,
    _unused: usize,
}

struct Parts {
    /// Where in the texts the state is.
    state: usize,
    timer: Timer,
    window_active: Asks,
    reduced_motion: Asks,
    /// Where a theme has the time's colour.
    color: usize,
    new: unsafe extern "C-unwind" fn() -> El,
    text_style: unsafe extern "C-unwind" fn(El, u16) -> El,
    text_color: unsafe extern "C-unwind" fn(El, u32) -> El,
    /// Makes all digits equally wide.
    digits: unsafe extern "C-unwind" fn(El) -> El,
    /// Moves the text out of the pointer.
    text: unsafe extern "C-unwind" fn(El, *mut Text) -> El,
    child: unsafe extern "C-unwind" fn(El, El) -> El,
}

/// Discord's text style with 16 pixels, normal weight.
const BODY: u16 = 0x12;
/// The panel's state while the call works. The others are short.
const CONNECTED: u8 = 0;

static PARTS: OnceLock<Parts> = OnceLock::new();
static ROW: AtomicUsize = AtomicUsize::new(0);
static PANEL: AtomicUsize = AtomicUsize::new(0);
static LINES: AtomicUsize = AtomicUsize::new(0);
static BUTTON: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// The channel, and when the call was first seen there, in ms since 1970.
    static CALL: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
    /// The texts were collected since the panel's drawing began.
    static SEEN: Cell<bool> = const { Cell::new(false) };
    /// Seconds to show in the panel that is drawn next.
    static TIME: Cell<Option<u64>> = const { Cell::new(None) };
    /// That panel's column, while Discord builds it. An element stays at its
    /// address when it is put into another one.
    static COLUMN: Cell<Option<El>> = const { Cell::new(None) };
}

fn start(host: &Host) -> Result<(), String> {
    // The whole struct is 0x7F0 bytes.
    let state = host.constant("voice.row_state")?;
    if state >= 0x7F0 {
        return Err(format!("voice.row_state is not in the row: {state:#x}"));
    }
    const COLOR: &str = "theme.text_voice_connected";
    let color = color_offset(COLOR, host.constant(COLOR)?)?;
    // SAFETY: the types fit, and plugins start before Discord's own code.
    unsafe {
        let parts = Parts {
            state: state as usize,
            timer: host.call("voice.timer")?,
            window_active: host.call("voice.window_active")?,
            reduced_motion: host.call("voice.reduced_motion")?,
            color,
            new: host.call("kit.new")?,
            text_style: host.call("kit.text_style")?,
            text_color: host.call("kit.text_color")?,
            digits: host.call("voice.digits")?,
            text: host.call("kit.text")?,
            child: host.call("kit.child")?,
        };
        PARTS.set(parts).map_err(|_| "started twice")?;
        // Without the last one, the others change nothing.
        host.hook("voice.panel", panel as Panel as usize, &PANEL)?;
        host.hook("voice.lines", lines as Lines as usize, &LINES)?;
        host.hook("voice.button", button as Button as usize, &BUTTON)?;
        host.hook("voice.row", row as Row as usize, &ROW)?;
    }
    Ok(())
}

/// Draws what is around the voice panel, and the panel while there is a call.
/// If the texts are not needed, the call is over.
unsafe extern "C-unwind" fn panel(out: usize, a2: usize, a3: usize, a4: usize, window: usize, app: usize) -> usize {
    let original: Panel = std::mem::transmute(PANEL.load(Ordering::Acquire));
    SEEN.set(false);
    let result = original(out, a2, a3, a4, window, app);
    if !SEEN.get() {
        CALL.set(None);
    }
    result
}

/// Some callers leave parts of the flags unset, so all are passed on as they are.
#[allow(clippy::too_many_arguments)]
unsafe extern "C-unwind" fn row(
    out: usize,
    a2: usize,
    scope: usize,
    channel: u64,
    a5: usize,
    a6: usize,
    a7: usize,
    a8: usize,
    a9: usize,
    window: usize,
    app: usize,
) -> usize {
    let original: Row = std::mem::transmute(ROW.load(Ordering::Acquire));
    let texts = original(out, a2, scope, channel, a5, a6, a7, a8, a9, window, app);
    SEEN.set(true);
    COLUMN.set(None);
    TIME.set(None);
    if let Some(parts) = PARTS.get() {
        TIME.set(seconds(parts, texts, channel, scope, window, app));
    }
    texts
}

/// How long the call has been going on, if it works. Discord's own functions
/// may panic, so they are called outside of `ours`.
unsafe fn seconds(parts: &Parts, texts: usize, channel: u64, scope: usize, window: usize, app: usize) -> Option<u64> {
    let connected = *((texts + parts.state) as *const u8) == CONNECTED;
    let start = ours(|| began(channel, connected, now()))?;
    let slow = (parts.window_active)(window) == 0 || (parts.reduced_motion)(app) != 0;
    let mut key = Key { kind: 2, name: Text::fixed("ruscord-call-timer"), _unused: 0 };
    let time = (parts.timer)(0, 0, &mut key, scope, start, slow as usize, 0, 0, 0, 0, window, app);
    (time.some & 1 != 0).then_some(time.seconds)
}

unsafe extern "C-unwind" fn lines(el: El) -> El {
    let original: Lines = std::mem::transmute(LINES.load(Ordering::Acquire));
    let el = original(el);
    // Others use this too, but the panel's column is always the last one
    // before its buttons.
    COLUMN.set(TIME.get().map(|_| el));
    el
}

/// The column is still being built: Discord has put it into the box around it,
/// but that is finished only after the buttons.
unsafe extern "C-unwind" fn button(what: usize, theme: *const Theme) -> El {
    let original: Button = std::mem::transmute(BUTTON.load(Ordering::Acquire));
    // The second button finds nothing left to do.
    if let (Some(seconds), Some(column), Some(parts)) = (TIME.take(), COLUMN.take(), PARTS.get()) {
        add_line(parts, column, seconds, theme);
    }
    original(what, theme)
}

unsafe fn add_line(parts: &Parts, column: El, seconds: u64, theme: *const Theme) {
    let Some(mut text) = ours(|| Text::short(&time(seconds))) else { return };
    let Some(color) = theme.as_ref().and_then(|t| t.color(parts.color)) else { return };
    let line = (parts.digits)((parts.text_color)((parts.text_style)((parts.new)(), BODY), color));
    // Gives back the same column: nobody else has it.
    (parts.child)(column, (parts.text)(line, &mut text));
}

/// Runs our own code; a bug in it must not reach Discord.
fn ours<R>(f: impl FnOnce() -> Option<R>) -> Option<R> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(None)
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// When the call in `channel` began, or `None` if there is no time to show. A
/// connection that is lost for a while keeps its time.
fn began(channel: u64, connected: bool, now: u64) -> Option<u64> {
    let known = CALL.get().filter(|c| c.0 == channel).map(|c| c.1);
    let began = known.or(connected.then_some(now));
    CALL.set(began.map(|at| (channel, at)));
    began.filter(|_| connected)
}

/// `12:34`, from one hour on `01:12:34`, from one day on `1d 02:12:34`.
fn time(seconds: u64) -> String {
    let (d, h, m, s) = (seconds / 86400, seconds / 3600 % 24, seconds / 60 % 60, seconds % 60);
    match (d, h) {
        (0, 0) => format!("{m:02}:{s:02}"),
        (0, _) => format!("{h:02}:{m:02}:{s:02}"),
        _ => format!("{d}d {h:02}:{m:02}:{s:02}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use std::cell::RefCell;
    use std::collections::BTreeSet;

    const STATE: usize = 0x186;

    thread_local! {
        /// What the fake functions were asked for.
        static ASKED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        static SECONDS: Cell<Option<u64>> = const { Cell::new(Some(65)) };
        static ACTIVE: Cell<bool> = const { Cell::new(true) };
        static REDUCED: Cell<bool> = const { Cell::new(false) };
    }

    fn asked(s: String) {
        ASKED.with_borrow_mut(|a| a.push(s));
    }

    unsafe extern "sysv64-unwind" fn timer(_: usize, _: usize, key: *mut Key, scope: usize, _start: u64, slow: usize, _: usize, _: usize, _: usize, _: usize, window: usize, app: usize) -> Seconds {
        let key = &*key;
        asked(format!("{} {} {scope} slow {slow} {window} {app}", key.kind as u8, said(&key.name)));
        // As Discord does it: only the lowest byte says if there is a time.
        SECONDS.get().map_or(Seconds { some: 0, seconds: 99 }, |seconds| Seconds { some: 1, seconds })
    }

    unsafe extern "C-unwind" fn window_active(window: usize) -> u8 {
        assert_eq!(window, 7);
        ACTIVE.get() as u8
    }

    unsafe extern "C-unwind" fn reduced_motion(app: usize) -> u8 {
        assert_eq!(app, 8);
        REDUCED.get() as u8
    }

    fn said(text: &Text) -> String {
        let word = |at: usize| usize::from_le_bytes(text.0[at..at + 8].try_into().unwrap());
        let bytes = match text.0[0] {
            STATIC => unsafe { std::slice::from_raw_parts(word(8) as *const u8, word(16)) },
            len => &text.0[1..=len as usize],
        };
        std::str::from_utf8(bytes).unwrap().to_string()
    }

    /// What our fakes make instead of Discord's elements.
    #[derive(Debug, Default, PartialEq)]
    struct Node {
        said: String,
        children: Vec<Node>,
    }

    impl Drop for Node {
        fn drop(&mut self) {
            LEFT.set(LEFT.get() - 1);
        }
    }

    thread_local!(static LEFT: Cell<i32> = const { Cell::new(0) });

    /// Elements keep their address, as Discord's do.
    fn node(said: &str) -> El {
        LEFT.set(LEFT.get() + 1);
        Box::into_raw(Box::new(Node { said: said.into(), children: Vec::new() })) as El
    }

    unsafe fn add(el: El, s: String) -> El {
        (*(el as *mut Node)).said += &s;
        el
    }

    unsafe extern "C-unwind" fn new() -> El {
        node("")
    }

    unsafe extern "C-unwind" fn text_style(el: El, style: u16) -> El {
        add(el, format!("style {style:#x}, "))
    }

    unsafe extern "C-unwind" fn text_color(el: El, color: u32) -> El {
        add(el, format!("{color:#x}, "))
    }

    unsafe extern "C-unwind" fn digits(el: El) -> El {
        add(el, "digits, ".into())
    }

    unsafe extern "C-unwind" fn text(el: El, text: *mut Text) -> El {
        assert!((*text).0[0] as usize <= IN_PLACE, "nothing to give back");
        add(el, said(&*text))
    }

    unsafe extern "C-unwind" fn child(el: El, child: El) -> El {
        (*(el as *mut Node)).children.push(*Box::from_raw(child as *mut Node));
        el
    }

    const PARTS: Parts =
        Parts { state: STATE, timer, window_active, reduced_motion, color: 8, new, text_style, text_color, digits, text, child };

    /// The panel's texts as Discord collected them.
    fn texts(state: u8) -> [u8; 0x7F0] {
        let mut t = [0xEE; 0x7F0];
        t[STATE] = state;
        t
    }

    /// The time for channel 5 while the panel is in `state`.
    fn draw(state: u8) -> Option<u64> {
        let t = texts(state);
        let seconds = unsafe { seconds(&PARTS, t.as_ptr() as usize, 5, 6, 7, 8) };
        assert_eq!(t, texts(state), "the texts stay");
        seconds
    }

    #[test]
    fn the_time_is_a_line_of_its_own_below_the_others() {
        let colors: [u32; 40] = std::array::from_fn(|n| n as u32);
        for (form, color) in [(0, 2), (1, 30), (2, 6)] {
            let theme = Theme::new(form, colors.as_ptr() as usize);
            let column = node("column");
            unsafe {
                child(column, node("status"));
                child(column, node("channel"));
                add_line(&PARTS, column, 65, &theme);
                let column = Box::from_raw(column as *mut Node);
                let lines: Vec<_> = column.children.iter().map(|c| c.said.as_str()).collect();
                assert_eq!(lines, ["status", "channel", &format!("style 0x12, {color:#x}, digits, 01:05")]);
            }
            assert_eq!(LEFT.get(), 0, "each element has one owner");
        }
    }

    #[test]
    fn without_a_theme_or_with_a_long_text_there_is_no_line() {
        let column = node("column");
        let colors = [0u32; 4];
        let theme = Theme::new;
        let good = colors.as_ptr() as usize;
        unsafe {
            add_line(&PARTS, column, 1, std::ptr::null());
            for odd in [theme(3, good), theme(0, 0), theme(1, good + 1)] {
                add_line(&PARTS, column, 1, &odd);
            }
            add_line(&PARTS, column, u64::MAX, &theme(0, good));
            assert!(Box::from_raw(column as *mut Node).children.is_empty());
        }
        assert_eq!(LEFT.get(), 0);
    }

    #[test]
    fn the_timer_is_slow_like_discords_own() {
        for (active, reduced, slow) in [(true, false, 0), (false, false, 1), (true, true, 1), (false, true, 1)] {
            ACTIVE.set(active);
            REDUCED.set(reduced);
            draw(CONNECTED);
            assert_eq!(ASKED.take(), [format!("2 ruscord-call-timer 6 slow {slow} 7 8")]);
        }
    }

    #[test]
    fn nothing_changes_without_a_time() {
        assert_eq!(draw(CONNECTED), Some(65));
        SECONDS.set(None);
        assert_eq!(draw(CONNECTED), None);
        ASKED.take();
        SECONDS.set(Some(1));
        for state in [1, 2, 3, 0xFF] {
            assert_eq!(draw(state), None);
        }
        assert!(ASKED.take().is_empty(), "not even asked while connecting");
    }

    #[test]
    fn a_call_keeps_its_time_until_the_channel_changes() {
        assert_eq!(began(1, false, 10), None, "still connecting");
        assert_eq!(began(1, true, 20), Some(20));
        assert_eq!(began(1, true, 30), Some(20));
        assert_eq!(began(1, false, 40), None);
        assert_eq!(began(1, true, 50), Some(20), "a short interruption");
        assert_eq!(began(2, false, 60), None);
        assert_eq!(began(2, true, 70), Some(70));
        assert_eq!(began(1, true, 80), Some(80), "back again");
    }

    #[test]
    fn times_always_have_two_digits() {
        for (seconds, want) in [
            (0, "00:00"),
            (65, "01:05"),
            (754, "12:34"),
            (3599, "59:59"),
            (3600, "01:00:00"),
            (86399, "23:59:59"),
            (86400 + 2 * 3600 + 754, "1d 02:12:34"),
            (30 * 86400, "30d 00:00:00"),
        ] {
            assert_eq!(time(seconds), want);
        }
    }

    /// The timer as a Windows function: it writes to the 32 bytes above its
    /// return address and gives back one of its parameters.
    fn timer_giving(load: &[u8]) -> Timer {
        // mov [rsp+8],rcx; mov [rsp+20h],rcx; mov eax,1; `load` into rdx
        let start = [0x48, 0x89, 0x4C, 0x24, 8, 0x48, 0x89, 0x4C, 0x24, 0x20, 0xB8, 1, 0, 0, 0];
        let (_, base) = image(&[("timer", &[&start[..], load].concat())]);
        unsafe { std::mem::transmute(base) }
    }

    #[test]
    fn the_timer_gets_its_parameters_where_windows_has_them() {
        let mut key = Key { kind: 2, name: Text::fixed("k"), _unused: 0 };
        let at = &mut key as *mut Key;
        for (load, want) in [
            (&[0x48, 0x89, 0xCA][..], 11), // mov rdx,rcx
            (&[], at as u64),
            (&[0x4C, 0x89, 0xC2], 12),                // mov rdx,r8
            (&[0x4C, 0x89, 0xCA], 13),                // mov rdx,r9
            (&[0x48, 0x8B, 0x54, 0x24, 0x28], 14),    // mov rdx,[rsp+28h]
            (&[0x48, 0x8B, 0x54, 0x24, 0x30], 15),    // mov rdx,[rsp+30h]
        ] {
            let got = unsafe { timer_giving(load)(0, 0, at, 11, 12, 13, 0, 0, 0, 0, 14, 15) };
            assert_eq!((got.some, got.seconds), (1, want));
        }
    }

    #[test]
    fn the_panel_gets_the_line_when_its_first_button_is_drawn() {
        // mov rax,rcx: the row gives back where the texts are, the column itself.
        const SAME: &[u8] = &[0x48, 0x89, 0xC8];
        let to = |f: usize| [&[0x48, 0xB8][..], &f.to_le_bytes(), &[0x0F, 0x1F, 0x40, 0, 0xFF, 0xE0]].concat();
        let fakes = [
            ("voice.timer", timer as Timer as usize),
            ("voice.window_active", window_active as Asks as usize),
            ("voice.reduced_motion", reduced_motion as Asks as usize),
            ("kit.new", new as *const () as usize),
            ("kit.text_style", text_style as *const () as usize),
            ("kit.text_color", text_color as *const () as usize),
            ("voice.digits", digits as *const () as usize),
            ("kit.text", text as *const () as usize),
            ("kit.child", child as *const () as usize),
        ]
        .map(|(name, f)| (name, to(f)));
        let mut all = vec![("voice.row", SAME), ("voice.panel", SAME), ("voice.lines", SAME), ("voice.button", SAME)];
        all.extend(fakes.iter().map(|(name, code)| (*name, &code[..])));
        assert_eq!(all.iter().map(|a| a.0).collect::<BTreeSet<_>>(), CALL_TIMER.needs.iter().copied().collect());
        let (mut report, base) = image(&all);
        for (state, color, why) in [(0x7F0, 8, "voice.row_state"), (0x186, 6, "text_voice_connected"), (0x186, 0x1000, "text_voice_connected")] {
            report.constants.extend([("voice.row_state".to_string(), state), ("theme.text_voice_connected".to_string(), color)]);
            assert!(start(&Host { report: &report, base }).unwrap_err().contains(why));
        }
        report.constants.insert("theme.text_voice_connected".into(), 8);
        start(&Host { report: &report, base }).unwrap();

        let (row, panel, lines, button): (Row, Panel, Lines, Button) = unsafe {
            let at = |n: usize| base + n * 32;
            (std::mem::transmute(at(0)), std::mem::transmute(at(1)), std::mem::transmute(at(2)), std::mem::transmute(at(3)))
        };
        let colors = [1u32, 2, 3];
        let theme = Theme::new(0, colors.as_ptr() as usize);
        let draw = |state: u8| unsafe {
            let t = texts(state);
            let at = t.as_ptr() as usize;
            assert_eq!(row(at, 0, 6, 5, 0, 0, 0, 0, 0, 7, 8), at);
            let (other, column) = (node("other"), node("column"));
            for el in [other, column] {
                assert_eq!(lines(el), el);
            }
            let what = [node("button"), node("button")];
            for button_of in what {
                assert_eq!(button(button_of as usize, &theme), button_of);
                drop(Box::from_raw(button_of as *mut Node));
            }
            assert!(Box::from_raw(other as *mut Node).children.is_empty());
            Box::from_raw(column as *mut Node).children.iter().map(|c| c.said.clone()).collect::<Vec<_>>()
        };
        assert_eq!(draw(CONNECTED), ["style 0x12, 0x3, digits, 01:05"], "once, with two buttons");
        assert_eq!(draw(1), [""; 0], "connecting");
        assert_eq!(draw(CONNECTED).len(), 1);
        // The same functions, but no call: Discord may have freed the column.
        unsafe {
            let el = node("later");
            lines(el);
            drop(Box::from_raw(el as *mut Node));
            drop(Box::from_raw(button(node("button") as usize, &theme) as *mut Node));
        }
        assert_eq!((LEFT.get(), COLUMN.get(), TIME.get()), (0, None, None));

        assert!(SEEN.get());
        assert!(CALL.get().is_some_and(|c| c.0 == 5));
        assert_eq!(unsafe { panel(1, 0, 0, 0, 0, 0) }, 1);
        assert_eq!(CALL.get(), None, "no texts were collected inside");
    }
}
