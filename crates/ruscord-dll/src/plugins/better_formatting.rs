//! BetterFormattingRedux: superscript, small caps and other letters for the
//! selected text.
//!
//! Discord has the usual styles itself, and the toolbar only repeats them. The
//! others are not markdown: the letters are replaced by others that look the
//! part.

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

use super::split_large_messages::{read, text_of};
use super::split_text::untouchable;
use super::options::Opt;
use super::{format_bar, Origin, Plugin};
use crate::host::Host;
use crate::log;
use crate::shared::menus::{self, Action, Item, Menu};

pub const BETTER_FORMATTING: Plugin = Plugin {
    id: "better-formatting",
    name: "BetterFormattingRedux",
    origin: Origin::better_discord("https://github.com/zerebos/BetterDiscordAddons", &["Zerebos"]),
    description: "Puts a small arrow above the message box that opens a toolbar. Select text and click a button to make it bold, a spoiler, superscript, small caps, upside down and more. The letter styles are also in the right-click menu; a few letters have no such form, and screen readers may read the text badly.",
    needs: &[
        "composer.replace",
        // As `menus::TEXT_BOX`.
        "media.menu_text_box",
        "media.menu_text_row",
        "media.menu_publish",
        "media.menu_clone_entity",
        "media.menu_cut",
        "media.menu_body",
        "media.menu_id",
        "media.menu_icon",
        "media.menu_grow",
        // As `format_bar::NEEDS`.
        "composer.entity",
        "composer.update",
        "app.notify",
        "format-bar.draw",
        "format-bar.notice",
        "format-bar.absolute",
        "format-bar.top",
        "format-bar.right",
        "format-bar.width",
        "format-bar.height",
        "format-bar.justify_center",
        "lists.items_center",
        "history.bg",
        "presence.icon",
        "kit.new",
        "kit.id",
        "kit.flex",
        "kit.px",
        "kit.gap",
        "kit.text_style",
        "kit.text_color",
        "kit.text",
        "kit.child",
        "kit.on_click",
        "lists.div",
        "lists.div_child",
        "lists.div_into",
        "lists.tree",
        "lists.tree_host",
    ],
    notice: None,
    options: OPTIONS,
    start,
    status: Some(status),
};

pub static CLOSE_ON_SEND: Opt = Opt::switch("close-on-send", "Close On Send", "Closes the toolbar when the message is sent.", true);
static REORDER: Opt = Opt::switch("reorder-upsidedown", "Reorder Upsidedown", "Also turns the order of the letters around, so that the text reads right upside down.", true);
static LARGE_FIRST: Opt = Opt::switch("varied-caps-start", "Start VaRiEd Caps With Capital", "Otherwise the first letter is a small one.", true);

const OPTIONS: &[&Opt] = &[
    &format_bar::BOLD,
    &format_bar::ITALIC,
    &format_bar::UNDERLINE,
    &format_bar::STRIKETHROUGH,
    &format_bar::SPOILER,
    &format_bar::CODE,
    &format_bar::CODEBLOCK,
    &format_bar::SUPERSCRIPT,
    &format_bar::SMALLCAPS,
    &format_bar::FULL_WIDTH,
    &format_bar::UPSIDEDOWN,
    &format_bar::VARIED_CAPS,
    &format_bar::LEET,
    &format_bar::THICC,
    &format_bar::FIRST_CAPS,
    &format_bar::UPPERCASE,
    &format_bar::LOWERCASE,
    &CLOSE_ON_SEND,
    &REORDER,
    &LARGE_FIRST,
];

type Replace = unsafe extern "C-unwind" fn(*mut c_void, usize, usize, *const u8, usize, *mut c_void);

/// Discord's function, and where the box has its text and its selection.
struct Api {
    replace: Replace,
    text: usize,
    selection: usize,
}

static API: OnceLock<Api> = OnceLock::new();
static CHANGED: AtomicUsize = AtomicUsize::new(0);

fn status() -> String {
    format!("formatted {} selections", CHANGED.load(Ordering::Relaxed))
}

fn start(host: &Host) -> Result<(), String> {
    let api = find(host)?;
    let _ = API.set(api);
    format_bar::start(host)?;
    menus::add(host, Menu::TextBox, |_| {
        let shown = MENU.iter().filter_map(|&(n, run)| Some((format_bar::BUTTONS.get(n)?, run))).filter(|(b, _)| b.shown.on());
        shown.map(|(b, run)| Item::new(b.name, None, Action::Text(run))).collect()
    })
}

type Run = unsafe extern "C-unwind" fn(*mut c_void, *mut c_void);
/// The letter styles, by their place in the toolbar. Discord's own marks are
/// in a menu of its own.
const MENU: [(usize, Run); 10] = [
    (7, nth::<7>),
    (8, nth::<8>),
    (9, nth::<9>),
    (10, nth::<10>),
    (11, nth::<11>),
    (12, nth::<12>),
    (13, nth::<13>),
    (14, nth::<14>),
    (15, nth::<15>),
    (16, nth::<16>),
];

unsafe extern "C-unwind" fn nth<const N: usize>(state: *mut c_void, cx: *mut c_void) {
    clicked(state, cx, format_bar::BUTTONS[N].format);
}

fn find(host: &Host) -> Result<Api, String> {
    let offset = |name: &str| {
        let at = host.constant(name)? as usize;
        if at < 0x1_0000 && at % 8 == 0 { Ok(at) } else { Err(format!("{name} makes no sense: {at:#x}")) }
    };
    // SAFETY: that is the type of the function.
    Ok(Api { replace: unsafe { host.call("composer.replace") }?, text: offset("composer.text")?, selection: offset("composer.selection")? })
}

/// What happens to the selected text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    /// Discord's own markdown: the same marks on both sides.
    Marks(&'static str),
    Letters(Style),
}

/// What happens to the selected letters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Style {
    Superscript,
    SmallCaps,
    FullWidth,
    UpsideDown,
    /// Large and small in turns.
    VariedCaps,
    Leet,
    /// Chinese characters that look like letters.
    Thicc,
    /// Every word starts large.
    FirstCaps,
    Upper,
    Lower,
}

/// Formats what is selected in the box with this state. `cx` must be the
/// box's own context.
pub unsafe fn clicked(state: *mut c_void, cx: *mut c_void, format: Format) {
    let ours = || API.get().is_some_and(|api| change_selection(api, state, cx, format));
    match catch_unwind(AssertUnwindSafe(ours)) {
        Ok(true) => drop(CHANGED.fetch_add(1, Ordering::Relaxed)),
        Ok(false) => {}
        Err(_) => log::append("plugin better-formatting: it panicked"),
    }
}

/// Whether there was something to change.
unsafe fn change_selection(api: &Api, state: *mut c_void, cx: *mut c_void, format: Format) -> bool {
    let Some(text) = text_of(state as *const u8, api.text) else { return false };
    let bound = |at| unsafe { read::<usize>(state as *const u8, api.selection + at) };
    let (start, end) = (bound(0).min(bound(8)), bound(0).max(bound(8)));
    let new = match format {
        Format::Marks(marks) => text.get(start..end).filter(|t| !t.is_empty()).map(|t| format!("{marks}{t}{marks}")),
        Format::Letters(style) => styled(&text, start, end, style),
    };
    let Some(new) = new else { return false };
    // Like typing over the selection, so Discord can undo it.
    (api.replace)(state, start, end, new.as_ptr(), new.len(), cx);
    true
}

/// `text[start..end]` with other letters; `None` if none would change.
fn styled(text: &str, start: usize, end: usize, style: Style) -> Option<String> {
    let old = text.get(start..end)?;
    let keep = untouchable(text);
    let mut name = false;
    let mut before = ' ';
    // Every letter, and whether it stays.
    let letters = text[..end].char_indices().filter_map(|(at, c)| {
        // The box shows people, roles and channels by name.
        name = !c.is_whitespace() && (name || (matches!(c, '@' | '#') && !before.is_alphanumeric()));
        before = c;
        let keep = name || keep.iter().any(|&(from, to)| from <= at && at < to);
        (at >= start).then_some((c, keep))
    });
    let new = match style {
        Style::UpsideDown if REORDER.on() => turned(letters),
        _ => {
            let mut last = style == Style::VariedCaps && !LARGE_FIRST.on();
            letters.map(|(c, keep)| if keep { c } else { style.letter(c, &mut last) }).collect()
        }
    };
    (new != old).then_some(new)
}

impl Style {
    /// `last`: whether the last letter was a large one of varied caps, or in
    /// a word.
    fn letter(self, c: char, last: &mut bool) -> char {
        match self {
            Style::Superscript => raised(c),
            Style::SmallCaps => small_cap(c),
            Style::FullWidth => wide(c),
            Style::UpsideDown => flipped(c),
            Style::VariedCaps => {
                let Some((up, low)) = cases(c) else { return c };
                *last = !*last;
                if *last { up } else { low }
            }
            Style::Leet => mapped(&c.to_ascii_lowercase(), "abegiostz", "483610572").unwrap_or(c),
            Style::Thicc => mapped(&c.to_ascii_lowercase(), "abcdefghijklmnopqrstuvwxyz", "卂乃匚刀乇下厶卄工丁长乚从𠘨口尸㔿尺丂丅凵リ山乂丫乙").unwrap_or(c),
            Style::FirstCaps => {
                // The letter after an apostrophe goes on with the word.
                let inside = std::mem::replace(last, c.is_alphanumeric() || *last && matches!(c, '\'' | '’'));
                cases(c).filter(|_| !inside).map_or(c, |(up, _)| up)
            }
            Style::Upper => cases(c).map_or(c, |(up, _)| up),
            Style::Lower => cases(c).map_or(c, |(_, low)| low),
        }
    }
}

/// A letter large and small, if both are one character: not so for ß.
fn cases(c: char) -> Option<(char, char)> {
    let (mut up, mut low) = (c.to_uppercase(), c.to_lowercase());
    let ((Some(up), None), (Some(low), None)) = ((up.next(), up.next()), (low.next(), low.next())) else { return None };
    (up != low).then_some((up, low))
}

/// Every line upside down and from its end to its start. What stays as it is
/// moves as a whole.
fn turned(letters: impl Iterator<Item = (char, bool)>) -> String {
    let mut out = String::new();
    let mut line: Vec<String> = Vec::new();
    // Whether the next letter belongs to the last piece.
    let mut goes_on = false;
    for (c, keep) in letters {
        if c == '\n' && !keep {
            out.extend(line.drain(..).rev());
            out.push(c);
            goes_on = false;
            continue;
        }
        // An emoji can be several characters, and an accent follows its letter.
        let whole = keep || !c.is_ascii() && !c.is_alphabetic();
        let piece = if keep { c } else { flipped(c) };
        match line.last_mut().filter(|_| whole && goes_on || !keep && joins(c)) {
            Some(last) => last.push(piece),
            None => line.push(piece.into()),
        }
        goes_on = whole;
    }
    out.extend(line.drain(..).rev());
    out
}

/// Accents, and what joins the parts of an emoji.
fn joins(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36F}' | '\u{200D}' | '\u{20E3}' | '\u{FE00}'..='\u{FE0F}')
}

fn raised(c: char) -> char {
    // Letters without a raised capital take the small one; q has neither.
    const FROM: &str = "0123456789abcdefghijklmnoprstuvwxyzABCDEFGHIJKLMNOPRSTUVWXYZ";
    const TO: &str = "⁰¹²³⁴⁵⁶⁷⁸⁹ᵃᵇᶜᵈᵉᶠᵍʰⁱʲᵏˡᵐⁿᵒᵖʳˢᵗᵘᵛʷˣʸᶻᴬᴮᶜᴰᴱᶠᴳᴴᴵᴶᴷᴸᴹᴺᴼᴾᴿˢᵀᵁⱽᵂˣʸᶻ";
    mapped(&c, FROM, TO).unwrap_or(c)
}

fn small_cap(c: char) -> char {
    // An x looks like its small capital already.
    mapped(&c, "abcdefghijklmnoprstuvwyz", "ᴀʙᴄᴅᴇꜰɢʜɪᴊᴋʟᴍɴᴏᴘʀꜱᴛᴜᴠᴡʏᴢ").unwrap_or(c)
}

/// As wide as a Chinese character. Spaces stay: a wide one looks like two.
fn wide(c: char) -> char {
    match c {
        '!'..='~' => char::from_u32(c as u32 + 0xFEE0).unwrap_or(c),
        _ => c,
    }
}

fn flipped(c: char) -> char {
    // What looks the same upside down, such as l, o, s, x and z, is left out.
    const FROM: &str = "abcdefghijkmnpqrtuvwyABCDEFGJKLMPQRTUVWY12345679.,'\"!?&_()[]{}<>";
    const TO: &str = "ɐqɔpǝɟƃɥᴉɾʞɯudbɹʇnʌʍʎ∀ᗺƆᗡƎℲ⅁ſꓘ⅂WԀΌᴚ⊥∩ΛMλƖᄅƐㄣϛ9ㄥ6˙',„¡¿⅋‾)(][}{><";
    mapped(&c, FROM, TO).unwrap_or(c)
}

fn mapped(c: &char, from: &str, to: &str) -> Option<char> {
    from.chars().zip(to.chars()).find(|(f, _)| f == c).map(|(_, t)| t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use std::cell::RefCell;

    #[test]
    fn needs_what_the_menu_needs() {
        let bar = 1 + menus::TEXT_BOX.len();
        assert_eq!(BETTER_FORMATTING.needs[1..bar], *menus::TEXT_BOX);
        assert_eq!(BETTER_FORMATTING.needs[bar..], *format_bar::NEEDS);
        // The menu has all letter styles, and every button can be hidden.
        let letters = format_bar::BUTTONS.iter().enumerate().filter(|(_, b)| matches!(b.format, Format::Letters(_)));
        assert!(letters.map(|(n, _)| n).eq(MENU.iter().map(|m| m.0)));
        assert!(format_bar::BUTTONS.iter().map(|b| b.shown.key).eq(OPTIONS[..format_bar::BUTTONS.len()].iter().map(|o| o.key)));
    }

    #[test]
    fn letters_are_replaced() {
        let up = |t: &str| t.chars().map(raised).collect::<String>();
        assert_eq!(up("abc XYZ 019 q?"), "ᵃᵇᶜ ˣʸᶻ ⁰¹⁹ q?");
        assert_eq!("The quick 5".chars().map(small_cap).collect::<String>(), "Tʜᴇ qᴜɪᴄᴋ 5");
        // Every letter and digit but q has its own place.
        for c in ('a'..='z').chain('A'..='Z').chain('0'..='9') {
            assert_eq!(raised(c) == c, c.eq_ignore_ascii_case(&'q'), "{c}");
        }
        for c in 'a'..='z' {
            assert_eq!(small_cap(c) == c, "qx".contains(c), "{c}");
        }
    }

    fn all(text: &str, style: Style) -> String {
        styled(text, 0, text.len(), style).unwrap_or(text.into())
    }

    #[test]
    fn full_width_covers_all_of_ascii() {
        assert_eq!(all("Hi you! 5~", Style::FullWidth), "Ｈｉ ｙｏｕ！ ５～");
        assert_eq!(all("é ß 語", Style::FullWidth), "é ß 語");
    }

    #[test]
    fn varied_caps_start_large() {
        assert_eq!(all("varied caps", Style::VariedCaps), "VaRiEd CaPs");
        assert_eq!(all("HELLO", Style::VariedCaps), "HeLlO");
        // Only letters count, and nothing grows.
        assert_eq!(all("a-1b ßüö", Style::VariedCaps), "A-1b ßÜö");
        assert_eq!(all("ab @name cd", Style::VariedCaps), "Ab @name Cd");
    }

    #[test]
    fn upside_down_reads_backwards() {
        assert_eq!(all("hello you", Style::UpsideDown), "noʎ ollǝɥ");
        assert_eq!(all("(What?)", Style::UpsideDown), "(¿ʇɐɥM)");
        assert_eq!(all("ab\ncd", Style::UpsideDown), "qɐ\npɔ", "lines keep their order");
        // What has a meaning, and emoji, move as a whole.
        for token in [":smile:", "@name", "👨\u{200D}👩", "☺\u{FE0F}", "https://a.b/c"] {
            assert_eq!(all(&format!("ab {token} cd"), Style::UpsideDown), format!("pɔ {token} qɐ"));
        }
        assert_eq!(all("ae\u{301}", Style::UpsideDown), "ǝ\u{301}ɐ");
        assert_eq!(all("```\nab\ncd\n```", Style::UpsideDown), "```\nab\ncd\n```");
        for c in ('a'..='z').chain('A'..='Z') {
            assert_eq!(flipped(c) == c, "losxzHINOSXZ".contains(c), "{c}");
        }
    }

    #[test]
    fn the_styles_that_are_off_at_first() {
        assert_eq!(all("Elite Goats 7", Style::Leet), "3l173 60475 7");
        assert_eq!(all("Thicc!", Style::Thicc), "丅卄工匚匚!");
        assert_eq!(all("it's a Test of-that", Style::FirstCaps), "It's A Test Of-That");
        assert_eq!(all("Straße 1a", Style::Upper), "STRAßE 1A");
        assert_eq!(all("ÄBC @Name", Style::Lower), "äbc @Name");
    }

    #[test]
    fn only_the_selection_changes() {
        assert_eq!(styled("one two three", 4, 7, Style::SmallCaps).as_deref(), Some("ᴛᴡᴏ"));
        assert_eq!(styled("one", 0, 0, Style::SmallCaps), None);
        assert_eq!(styled("ONE ?", 0, 5, Style::SmallCaps), None, "nothing to undo");
        // Not a place in this text.
        assert_eq!(styled("one", 1, 9, Style::SmallCaps), None);
        assert_eq!(styled("éa", 1, 3, Style::SmallCaps), None);
    }

    #[test]
    fn what_has_a_meaning_stays() {
        for token in ["<@123>", "https://a.b/c", ":smile:", "`code`", "```\ncode\n```", "@name", "#general", "<a:party:12>"] {
            let text = format!("ab {token} ab");
            let want = format!("ᴀʙ {token} ᴀʙ");
            assert_eq!(styled(&text, 0, text.len(), Style::SmallCaps).as_deref(), Some(want.as_str()));
            // Also when only a part of it is selected.
            assert_eq!(styled(&text, 5, 3 + token.len() - 1, Style::SmallCaps), None, "{token}");
        }
        assert_eq!(styled("me@home", 0, 7, Style::SmallCaps).as_deref(), Some("ᴍᴇ@ʜᴏᴍᴇ"));
    }

    thread_local!(static CALLS: RefCell<Vec<(usize, usize, usize, String, usize)>> = const { RefCell::new(vec![]) });

    unsafe extern "C-unwind" fn replace(state: *mut c_void, start: usize, end: usize, text: *const u8, len: usize, cx: *mut c_void) {
        let text = std::str::from_utf8(std::slice::from_raw_parts(text, len)).unwrap();
        CALLS.with_borrow_mut(|c| c.push((state as usize, start, end, text.into(), cx as usize)));
    }

    #[test]
    fn a_click_replaces_the_selection_once() {
        let api = Api { replace, text: 0x10, selection: 0x20 };
        let text = "one two";
        for (from, to) in [(4, 7), (7, 4)] {
            let state = [0, 0, text.as_ptr() as usize, text.len(), from, to];
            let at = state.as_ptr() as *mut c_void;
            for (format, new) in [(Format::Letters(Style::SmallCaps), "ᴛᴡᴏ"), (Format::Marks("**"), "**two**")] {
                assert!(unsafe { change_selection(&api, at, 5 as *mut c_void, format) });
                assert_eq!(CALLS.take(), [(at as usize, 4, 7, new.to_string(), 5)]);
            }
        }
        let state = [0, 0, text.as_ptr() as usize, text.len(), 4, 4];
        assert!(!unsafe { change_selection(&api, state.as_ptr() as *mut c_void, 5 as *mut c_void, Format::Marks("**")) }, "nothing is selected");
        let state = [0, 0, text.as_ptr() as usize, text.len(), 4, 50];
        assert!(!unsafe { change_selection(&api, state.as_ptr() as *mut c_void, 5 as *mut c_void, Format::Letters(Style::SmallCaps)) });
        assert!(CALLS.take().is_empty());
    }

    #[test]
    fn needs_to_know_every_place() {
        for (text, selection) in [(None, Some(8)), (Some(8), None), (Some(8), Some(7)), (Some(0x1_0000), Some(8))] {
            let (mut report, base) = image(&[("composer.replace", &[])]);
            report.constants.extend(text.map(|t| ("composer.text".to_string(), t)));
            report.constants.extend(selection.map(|s| ("composer.selection".to_string(), s)));
            assert!(find(&Host { report: &report, base }).is_err(), "{text:?} {selection:?}");
        }
    }
}
