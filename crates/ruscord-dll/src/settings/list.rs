//! The Plugins page.

use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};

use super::draw::{Button, Door, Lists, Note, Shown, Switch, Tag};
use super::message::{Action, Filter};
use super::model::PAGES;
use super::pages::View;

/// One plugin, as the page shows it.
#[derive(Debug, Clone, Copy)]
pub struct PluginRow {
    pub index: usize,
    pub name: &'static str,
    pub description: &'static str,
    pub tags: &'static [&'static str],
    /// It is the person's own, from the plugins folder.
    pub custom: bool,
    /// Unique on the page.
    pub switch_id: &'static str,
    /// Unique as well.
    pub info_id: &'static str,
    pub window_id: &'static str,
    pub off_id: &'static str,
    /// It has options.
    pub settings: bool,
    /// Turned on by the person, who knows its notice.
    pub on: bool,
    /// Turned on as well, but its notice is another one since.
    pub paused: bool,
    /// This Discord version has everything the plugin needs.
    pub available: bool,
    /// It was on when Discord started, but did not start.
    pub failed: bool,
    /// Its notice, if that is to be shown now.
    pub notice: Option<&'static str>,
}

impl PluginRow {
    /// Why it does not run, or cannot be turned on.
    pub fn problem(&self) -> Option<&'static str> {
        match () {
            _ if !self.available => Some(NOT_AVAILABLE),
            _ if self.failed && self.on => Some(NOT_STARTED),
            _ => None,
        }
    }
}

const NOT_AVAILABLE: &str = "Not available in this Discord version.";
const NOT_STARTED: &str = "Could not start. The log says why.";
const PAUSED: &str = "Paused: its internet warning changed.";
const PAUSED_CUSTOM: &str = "Paused: its file changed since you turned it on.";

/// Beside the heading.
const BUTTONS: [[Button; 2]; 2] = [
    [
        Button { text: "Enable All", icon: None, action: Action::All(true), id: "ruscord-enable-all", main: false },
        Button { text: "Disable All", icon: None, action: Action::All(false), id: "ruscord-disable-all", main: false },
    ],
    [
        Button { text: "Plugins Folder", icon: Some("icons/Folder.svg"), action: Action::OpenPluginsFolder, id: "ruscord-plugins-folder", main: false },
        Button { text: "Reload", icon: Some("icons/Refresh.svg"), action: Action::Reload, id: "ruscord-reload", main: false },
    ],
];

/// The card at the top, for each state of things.
const LEAVES: Shown = Shown::Notice { warns: true, title: "Discord restarts", text: "It comes back in a moment.", restart: false };
const fn crashed(restart: bool) -> Shown {
    Shown::Notice { warns: true, title: "Discord crashed", text: "Plugins were left off after a crash. Restart Discord to try again.", restart }
}

/// How many plugins the bar at the top names.
const NAMED: usize = 5;

fn restart(plugins: &[&str], button: bool) -> Shown {
    let names = match plugins.len().saturating_sub(NAMED) {
        0 => plugins.join(", "),
        more => format!("{} and {more} more", plugins[..NAMED].join(", ")),
    };
    let ask = if button { "Restart" } else { "Please restart" };
    let text = kept(format!("{ask} Discord to apply your changes: {names}."));
    Shown::Notice { warns: true, title: "Some plugins need a restart", text, restart: button }
}

/// `None` if no plugin is paused.
fn pauses(plugins: &[&str], custom: bool, switches: bool) -> Option<Shown> {
    let names = match plugins {
        [] => return None,
        [one] => one.to_string(),
        [all @ .., last] if plugins.len() <= NAMED => format!("{} and {last}", all.join(", ")),
        _ => format!("{} and {} more", plugins[..NAMED].join(", "), plugins.len() - NAMED),
    };
    let (why, ask) = match plugins.len() {
        1 if custom => ("is paused: what you agreed to has changed.", " Turn it on again to use it."),
        _ if custom => ("are paused: what you agreed to has changed.", " Turn them on again to use them."),
        1 => ("is paused: its internet warning changed.", " Turn it on again to use it."),
        _ => ("are paused: their internet warnings changed.", " Turn them on again to use them."),
    };
    let text = kept(format!("{names} {why}{}", if switches { ask } else { "" }));
    Some(Shown::Notice { warns: true, title: "Some plugins are paused", text, restart: false })
}

/// Leaks a text once, however often it is drawn. There are only as many as
/// what the person tried.
pub(super) fn kept(text: String) -> &'static str {
    static ALL: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
    let mut all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = all.get(text.as_str()) {
        return known;
    }
    let text: &'static str = text.leak();
    all.insert(text);
    text
}

/// What the page can do besides telling.
#[derive(Debug, Clone, Copy)]
pub struct Clicks {
    pub switches: bool,
    /// Needed to filter.
    pub links: bool,
    pub search: bool,
    /// Plugins have windows.
    pub windows: bool,
}

/// Whether a click can restart Discord.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CanRestart {
    #[default]
    No,
    Yes,
    /// It was clicked.
    Now,
}

/// How things are with all plugins.
#[derive(Debug, Clone, Copy, Default)]
pub struct State<'a> {
    /// None was started this time.
    pub after_crash: bool,
    /// The plugins that the next start would change: they are turned on or off,
    /// or have options that only count from a start on.
    pub changed: &'a [&'static str],
    pub restart: CanRestart,
    /// What the last reload found.
    pub found: Option<&'static str>,
}

/// Below the heading.
fn summary(rows: &[PluginRow], clicks: Clicks, found: Option<&str>) -> &'static str {
    let on = rows.iter().filter(|r| r.on && r.available).count();
    let gear = if clicks.windows { " The gear opens the settings of a plugin." } else { "" };
    let found = found.map(|f| format!(" {f}")).unwrap_or_default();
    kept(format!("{on} of {} are on.{gear}{found}", rows.len()))
}

/// The tags of all plugins, sorted. Leaks each set of them once.
fn tags(rows: &[PluginRow]) -> &'static [Tag] {
    static ALL: Mutex<BTreeSet<&'static [Tag]>> = Mutex::new(BTreeSet::new());
    let names: BTreeSet<&'static str> = rows.iter().flat_map(|r| r.tags.iter().copied()).collect();
    let tags: Vec<Tag> = names.into_iter().map(|name| Tag { name, id: kept(format!("ruscord-tag-{name}")) }).collect();
    let mut all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = all.get(tags.as_slice()) {
        return known;
    }
    let tags: &'static [Tag] = tags.leak();
    all.insert(tags);
    tags
}

/// Without switches the page only tells what is on: nobody would take the
/// clicks. `rows` are sorted by name.
pub fn page(rows: &[PluginRow], clicks: Clicks, state: State, view: &View) -> Vec<Shown> {
    let button = clicks.links && state.restart == CanRestart::Yes;
    let paused = |r: &PluginRow| r.paused && r.available;
    // Whatever is listed below.
    let names: Vec<_> = rows.iter().filter(|r| paused(r)).map(|r| r.name).collect();
    let custom = rows.iter().any(|r| paused(r) && r.custom);
    let pauses = pauses(&names, custom, clicks.switches);
    let top = match state {
        State { restart: CanRestart::Now, .. } => Some(LEAVES),
        State { after_crash: true, .. } => Some(crashed(button)),
        State { changed: [], .. } => None,
        State { changed, .. } => Some(restart(changed, button)),
    };
    let buttons: &[_] = if clicks.links && clicks.switches { &BUTTONS } else { &[] };
    let mut page = vec![Shown::Top { title: PAGES[1], text: summary(rows, clicks, state.found), buttons }];
    page.extend(top.into_iter().chain(pauses));
    if clicks.search || clicks.links {
        let lists = clicks.links.then(|| Lists { filter: view.filter, tags: tags(rows), tag: view.tag, open: view.open });
        page.push(Shown::Bar { search: clicks.search, lists });
    }
    let before = page.len();
    for r in rows.iter().filter(|r| wanted(r, view)) {
        let on = r.on && r.available;
        let problem = r.problem();
        if !clicks.switches {
            page.push(Shown::Row(r.name, problem.unwrap_or(if paused(r) { "Paused" } else { on_off(on) })));
            continue;
        }
        let description = problem.unwrap_or(r.description);
        // One icon a card: the settings tell what the information does, too.
        let info = (clicks.windows && !r.settings).then_some(Door { action: Action::Info(r.index), id: r.info_id });
        let settings = (clicks.windows && r.settings).then_some(Door { action: Action::Window(r.index), id: r.window_id });
        let switch = Switch { action: Action::Toggle(r.index), id: r.switch_id, name: r.name, description, on, enabled: r.available, info, settings };
        let note = if paused(r) {
            Some(Note { text: if r.custom { PAUSED_CUSTOM } else { PAUSED }, off: clicks.links.then_some(Door { action: Action::KeepOff(r.index), id: r.off_id }) })
        } else {
            r.notice.filter(|_| on).map(|text| Note { text, off: None })
        };
        page.push(Shown::Card(switch, note));
    }
    if page.len() == before {
        page.push(Shown::Text("No plugins meet the search criteria."));
    }
    page
}

fn wanted(r: &PluginRow, view: &View) -> bool {
    let on = r.on && r.available;
    let filter = match view.filter {
        Filter::All => true,
        Filter::On => on,
        Filter::Off => !on,
    };
    let tag = view.tag.is_none_or(|tag| r.tags.contains(&tag));
    let search = view.search.trim().to_lowercase();
    // "BF" finds BetterFolders.
    let capitals: String = r.name.chars().filter(|c| c.is_uppercase()).collect();
    filter && tag && [r.name, &capitals, r.description].iter().any(|text| text.to_lowercase().contains(&search))
}

pub fn on_off(on: bool) -> &'static str {
    if on {
        "On"
    } else {
        "Off"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::message::List;

    const ALL: Clicks = Clicks { switches: true, links: true, search: true, windows: false };
    const NONE: Clicks = Clicks { switches: false, links: false, search: false, windows: false };

    fn row(name: &'static str, on: bool, available: bool) -> PluginRow {
        PluginRow { index: 3, name, description: "Does x.", tags: &["Chat"], custom: false, switch_id: "ruscord-switch-x", info_id: "ruscord-info-x", window_id: "ruscord-window-x", off_id: "ruscord-off-x", settings: false, on, available, paused: false, failed: false, notice: None }
    }

    fn card(name: &'static str, on: bool, enabled: bool, description: &'static str) -> Shown {
        Shown::Card(Switch { action: Action::Toggle(3), id: "ruscord-switch-x", name, description, on, enabled, info: None, settings: None }, None)
    }

    /// The page without any filter, and only the plugins on it.
    fn plugins(rows: &[PluginRow], clicks: Clicks) -> Vec<Shown> {
        let page = page(rows, clicks, State::default(), &View::default());
        let start = page.iter().rposition(|s| matches!(s, Shown::Top { .. } | Shown::Bar { .. } | Shown::Notice { .. })).unwrap();
        page[start + 1..].to_vec()
    }

    #[test]
    fn the_page_from_top_to_bottom() {
        let rows = [row("X", true, true)];
        let view = View { filter: Filter::On, open: Some(List::Tags), tag: Some("Chat"), search: String::new() };
        let top = |buttons| Shown::Top { title: "Plugins", text: "1 of 1 are on.", buttons };
        let lists = Some(Lists { filter: Filter::On, tags: &[Tag { name: "Chat", id: "ruscord-tag-Chat" }], tag: Some("Chat"), open: Some(List::Tags) });
        let list = page(&rows, ALL, State::default(), &view);
        assert_eq!(list, [top(&BUTTONS), Shown::Bar { search: true, lists }, card("X", true, true, "Does x.")]);
        let list = page(&rows, Clicks { search: false, ..ALL }, State::default(), &view);
        assert_eq!(list[1], Shown::Bar { search: false, lists });
        let list = page(&rows, Clicks { links: false, ..ALL }, State::default(), &View::default());
        assert_eq!(list[..2], [top(&[]), Shown::Bar { search: true, lists: None }]);
        let list = page(&rows, NONE, State::default(), &View::default());
        assert_eq!(list, [top(&[]), Shown::Row("X", "On")]);
    }

    #[test]
    fn the_top_counts_what_is_on() {
        let rows = [row("A", true, true), row("B", false, true), row("C", true, false)];
        let text = |clicks, found| match page(&rows, clicks, State { found, ..State::default() }, &View { filter: Filter::Off, ..View::default() })[0] {
            Shown::Top { text, .. } => text,
            other => panic!("{other:?}"),
        };
        assert_eq!(text(ALL, None), "1 of 3 are on.", "whatever is listed; what cannot run is not on");
        let windows = Clicks { windows: true, ..ALL };
        assert_eq!(text(windows, None), "1 of 3 are on. The gear opens the settings of a plugin.");
        assert_eq!(text(ALL, Some("Nothing new was found.")), "1 of 3 are on. Nothing new was found.");
    }

    #[test]
    fn a_tag_lists_only_its_plugins() {
        let rows = [PluginRow { tags: &["Voice", "Chat"], ..row("A", true, true) }, PluginRow { tags: &["Voice"], ..row("B", false, true) }, PluginRow { tags: &[], ..row("C", true, true) }];
        let names = |tag, filter| -> Vec<_> {
            let page = page(&rows, ALL, State::default(), &View { tag, filter, ..View::default() });
            page.iter().filter_map(|s| if let Shown::Card(s, _) = s { Some(s.name) } else { None }).collect()
        };
        assert_eq!(names(None, Filter::All), ["A", "B", "C"]);
        assert_eq!(names(Some("Chat"), Filter::All), ["A"]);
        assert_eq!(names(Some("Voice"), Filter::All), ["A", "B"]);
        assert_eq!(names(Some("Voice"), Filter::Off), ["B"], "both together");
        assert!(names(Some("Gone"), Filter::All).is_empty());
        assert_eq!(tags(&rows).iter().map(|t| t.name).collect::<Vec<_>>(), ["Chat", "Voice"], "each once, sorted");
        assert!(std::ptr::eq(tags(&rows), tags(&rows)), "kept once, however often it is drawn");
    }

    #[test]
    fn the_top_says_if_a_restart_is_needed() {
        let top = |after_crash, changed: &[&'static str]| page(&[row("X", true, true)], ALL, State { after_crash, changed, ..State::default() }, &View::default())[1];
        assert!(matches!(top(false, &[]), Shown::Bar { .. }), "nothing to say");
        assert_eq!([top(true, &[]), top(true, &["X"])], [crashed(false), crashed(false)]);
        let text = |changed: &[&'static str]| match top(false, changed) {
            Shown::Notice { warns: true, title: "Some plugins need a restart", text, restart: false } => text,
            other => panic!("{other:?}"),
        };
        assert_eq!(text(&["X"]), "Please restart Discord to apply your changes: X.");
        assert_eq!(text(&["A", "B", "C", "D", "E"]), "Please restart Discord to apply your changes: A, B, C, D, E.");
        assert_eq!(text(&["A", "B", "C", "D", "E", "F", "G"]), "Please restart Discord to apply your changes: A, B, C, D, E and 2 more.");
        assert!(std::ptr::eq(text(&["X"]), text(&["X"])), "kept once, however often it is drawn");
        let text = "Plugins were left off after a crash. Restart Discord to try again.";
        assert!(matches!(crashed(false), Shown::Notice { warns: true, text: t, .. } if t == text));
    }

    #[test]
    fn the_top_can_restart_discord() {
        let top = |after_crash, changed: &[&'static str], restart, clicks| page(&[row("X", true, true)], clicks, State { after_crash, changed, restart, found: None }, &View::default())[1];
        use CanRestart::{Now, Yes};
        assert!(matches!(top(false, &["X"], Yes, ALL), Shown::Notice { text: "Restart Discord to apply your changes: X.", restart: true, .. }));
        assert_eq!(top(true, &["X"], Yes, ALL), crashed(true));
        assert!(matches!(top(false, &[], Yes, ALL), Shown::Bar { .. }), "no reason to");
        assert!(matches!(top(false, &["X"], Yes, Clicks { links: false, ..ALL }), Shown::Notice { text: "Please restart Discord to apply your changes: X.", restart: false, .. }));
        assert_eq!([top(false, &["X"], Now, ALL), top(true, &[], Now, ALL)], [LEAVES; 2]);
    }

    #[test]
    fn a_plugin_this_version_lacks_is_off_and_says_so() {
        // Turned on earlier, when it was there.
        let gone = [row("X", true, false)];
        assert_eq!(plugins(&gone, ALL), [card("X", false, false, NOT_AVAILABLE)]);
        assert_eq!(plugins(&gone, NONE), [Shown::Row("X", NOT_AVAILABLE)]);
    }

    #[test]
    fn a_plugin_that_did_not_start_says_so() {
        let failed = PluginRow { failed: true, ..row("X", true, true) };
        assert_eq!(plugins(&[failed], ALL), [card("X", true, true, NOT_STARTED)]);
        assert_eq!(plugins(&[failed], NONE), [Shown::Row("X", NOT_STARTED)]);
        // Turned off since: nothing to say any more.
        assert_eq!(plugins(&[PluginRow { on: false, ..failed }], ALL), [card("X", false, true, "Does x.")]);
    }

    #[test]
    fn a_card_has_one_icon() {
        let clicks = Clicks { windows: true, ..ALL };
        for (settings, available) in [(true, true), (false, true), (true, false)] {
            let row = PluginRow { settings, ..row("X", true, available) };
            let Shown::Card(s, None) = plugins(&[row], clicks)[0] else { panic!() };
            assert_eq!(s.info, (!settings).then_some(Door { action: Action::Info(3), id: "ruscord-info-x" }));
            assert_eq!(s.settings, settings.then_some(Door { action: Action::Window(3), id: "ruscord-window-x" }));
            let Shown::Card(s, None) = plugins(&[row], ALL)[0] else { panic!() };
            assert_eq!((s.info, s.settings), (None, None));
        }
        assert_eq!(plugins(&[row("X", true, true)], Clicks { switches: false, ..clicks }), [Shown::Row("X", "On")]);
    }

    #[test]
    fn a_notice_stands_on_the_card_and_asks_nothing() {
        let told = PluginRow { notice: Some("Tells x."), ..row("X", true, true) };
        let Shown::Card(card_on, None) = card("X", true, true, "Does x.") else { panic!() };
        assert_eq!(plugins(&[told], ALL), [Shown::Card(card_on, Some(Note { text: "Tells x.", off: None }))]);
        assert_eq!(plugins(&[PluginRow { on: false, ..told }], ALL), [card("X", false, true, "Does x.")], "off again");
        assert_eq!(plugins(&[PluginRow { available: false, ..told }], ALL), [card("X", false, false, NOT_AVAILABLE)]);
        assert_eq!(plugins(&[told], NONE), [Shown::Row("X", "On")]);
    }

    fn paused(name: &'static str) -> PluginRow {
        PluginRow { paused: true, ..row(name, false, true) }
    }

    /// The notices at the top.
    fn tops(rows: &[PluginRow], clicks: Clicks, state: State) -> Vec<Shown> {
        page(rows, clicks, state, &View { filter: Filter::On, ..View::default() }).into_iter().filter(|s| matches!(s, Shown::Notice { .. })).collect()
    }

    #[test]
    fn the_top_names_the_paused_plugins() {
        let says = |text| Shown::Notice { warns: true, title: "Some plugins are paused", text, restart: false };
        let one = says("X is paused: its internet warning changed. Turn it on again to use it.");
        assert_eq!(tops(&[paused("X"), row("Y", true, true)], ALL, State::default()), [one], "whatever the filter lists");
        let two = says("X and Y are paused: their internet warnings changed. Turn them on again to use them.");
        assert_eq!(tops(&[paused("X"), paused("Y")], ALL, State::default()), [two]);
        let many = says("A, B, C, D, E and 1 more are paused: their internet warnings changed. Turn them on again to use them.");
        assert_eq!(tops(&["A", "B", "C", "D", "E", "F"].map(paused), ALL, State::default()), [many]);

        // A restart or a crash is still told, and first.
        let state = State { changed: &["Z"], ..State::default() };
        assert_eq!(tops(&[paused("X")], ALL, state), [restart(&["Z"], false), one]);
        assert_eq!(tops(&[paused("X")], ALL, State { after_crash: true, ..State::default() }), [crashed(false), one]);
        assert_eq!(tops(&[paused("X")], NONE, State::default()), [says("X is paused: its internet warning changed.")], "there is no switch");
        assert_eq!(tops(&[PluginRow { available: false, ..paused("X") }], ALL, State::default()), [], "it cannot be turned on");
        let mine = PluginRow { custom: true, ..paused("X") };
        assert_eq!(tops(&[mine], ALL, State::default()), [says("X is paused: what you agreed to has changed. Turn it on again to use it.")]);
        assert!(matches!(plugins(&[mine], ALL)[0], Shown::Card(_, Some(Note { text: PAUSED_CUSTOM, .. }))));
    }

    #[test]
    fn a_paused_plugin_says_so_on_its_card() {
        let Shown::Card(off, None) = card("X", false, true, "Does x.") else { panic!() };
        let note = |off| Some(Note { text: PAUSED, off });
        let keep = Door { action: Action::KeepOff(3), id: "ruscord-off-x" };
        assert_eq!(plugins(&[paused("X")], ALL), [Shown::Card(off, note(Some(keep)))]);
        assert_eq!(plugins(&[paused("X")], Clicks { links: false, ..ALL }), [Shown::Card(off, note(None))]);
        assert_eq!(plugins(&[paused("X")], NONE), [Shown::Row("X", "Paused")]);
        assert_eq!(plugins(&[PluginRow { available: false, ..paused("X") }], ALL), [card("X", false, false, NOT_AVAILABLE)]);
    }

    fn found(rows: &[PluginRow], filter: Filter, search: &str) -> Vec<&'static str> {
        let view = View { filter, search: search.into(), ..View::default() };
        let page = page(rows, ALL, State::default(), &view);
        page.iter().filter_map(|s| if let Shown::Card(s, _) = s { Some(s.name) } else { None }).collect()
    }

    #[test]
    fn the_filter_goes_by_the_switch() {
        let rows = [row("A", true, true), row("B", false, true), row("C", true, false)];
        assert_eq!(found(&rows, Filter::All, ""), ["A", "B", "C"]);
        assert_eq!(found(&rows, Filter::On, ""), ["A"]);
        assert_eq!(found(&rows, Filter::Off, ""), ["B", "C"], "the last one's switch is off as well");
    }

    #[test]
    fn the_search_looks_at_name_capitals_and_description() {
        let folders = PluginRow { description: "Größere Ordner.", ..row("BetterFolders", true, true) };
        let rows = [folders, row("NoTrack", false, true)];
        for (search, names) in [
            ("folder", &["BetterFolders"][..]),
            ("BF", &["BetterFolders"]),
            ("bf", &["BetterFolders"]),
            ("GRÖSSERE", &[]),
            ("GRÖß", &["BetterFolders"]),
            ("does X", &["NoTrack"]),
            ("  nt ", &["NoTrack"]),
            ("t", &["BetterFolders", "NoTrack"]),
            ("fb", &[]),
        ] {
            assert_eq!(found(&rows, Filter::All, search), names, "{search}");
        }
        assert_eq!(found(&rows, Filter::Off, "t"), ["NoTrack"], "both together");
    }

    #[test]
    fn nothing_found_is_said() {
        let view = View { search: "zzz".into(), ..View::default() };
        let none = Shown::Text("No plugins meet the search criteria.");
        let list = page(&[row("X", true, true)], ALL, State::default(), &view);
        assert!(matches!(list[1..], [Shown::Bar { search: true, lists: Some(_) }, last] if last == none), "the field stays, to change it");
    }
}
