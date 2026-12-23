//! The Plugins page.

use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};

use super::draw::{Door, Note, Shown, Switch};
use super::message::{Action, Filter};
use super::model::PAGES;
use super::pages::View;

/// One plugin, as the page shows it.
#[derive(Debug, Clone, Copy)]
pub struct PluginRow {
    pub index: usize,
    pub name: &'static str,
    pub description: &'static str,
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

/// The card at the top, for each state of things.
const MANAGE: Shown =
    Shown::Notice { warns: false, title: "Plugin Management", text: "Turn on what you like. Changes apply the next time Discord starts.", restart: false };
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
fn pauses(plugins: &[&str], switches: bool) -> Option<Shown> {
    let names = match plugins {
        [] => return None,
        [one] => one.to_string(),
        [all @ .., last] if plugins.len() <= NAMED => format!("{} and {last}", all.join(", ")),
        _ => format!("{} and {} more", plugins[..NAMED].join(", "), plugins.len() - NAMED),
    };
    let (why, ask) = match plugins.len() {
        1 => ("is paused: its internet warning changed.", " Turn it on again to use it."),
        _ => ("are paused: their internet warnings changed.", " Turn them on again to use them."),
    };
    let text = kept(format!("{names} {why}{}", if switches { ask } else { "" }));
    Some(Shown::Notice { warns: true, title: "Some plugins are paused", text, restart: false })
}

/// Leaks a text once, however often it is drawn. There are only as many as
/// what the person tried.
fn kept(text: String) -> &'static str {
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
}

/// Without switches the page only tells what is on: nobody would take the
/// clicks. `rows` are sorted by name.
pub fn page(rows: &[PluginRow], clicks: Clicks, state: State, view: &View) -> Vec<Shown> {
    let button = clicks.links && state.restart == CanRestart::Yes;
    let paused = |r: &PluginRow| r.paused && r.available;
    // Whatever is listed below.
    let names: Vec<_> = rows.iter().filter(|r| paused(r)).map(|r| r.name).collect();
    let pauses = pauses(&names, clicks.switches);
    let top = match state {
        State { restart: CanRestart::Now, .. } => Some(LEAVES),
        State { after_crash: true, .. } => Some(crashed(button)),
        State { changed: [], .. } => pauses.is_none().then_some(MANAGE),
        State { changed, .. } => Some(restart(changed, button)),
    };
    let mut page = vec![Shown::Heading(PAGES[1])];
    page.extend(top.into_iter().chain(pauses));
    if clicks.search || clicks.links {
        page.push(Shown::Section("Filters"));
        page.extend(clicks.search.then_some(Shown::Search));
        page.extend(clicks.links.then_some(Shown::Filters { now: view.filter, open: view.choosing }));
        page.push(Shown::Section("Plugins"));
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
        let info = clicks.windows.then_some(Door { action: Action::Info(r.index), id: r.info_id });
        let settings = (clicks.windows && r.settings).then_some(Door { action: Action::Window(r.index), id: r.window_id });
        let switch = Switch { action: Action::Toggle(r.index), id: r.switch_id, name: r.name, description, on, enabled: r.available, info, settings };
        let note = if paused(r) {
            Some(Note { text: PAUSED, off: clicks.links.then_some(Door { action: Action::KeepOff(r.index), id: r.off_id }) })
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
    let search = view.search.trim().to_lowercase();
    // "BF" finds BetterFolders.
    let capitals: String = r.name.chars().filter(|c| c.is_uppercase()).collect();
    filter && [r.name, &capitals, r.description].iter().any(|text| text.to_lowercase().contains(&search))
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

    const ALL: Clicks = Clicks { switches: true, links: true, search: true, windows: false };
    const NONE: Clicks = Clicks { switches: false, links: false, search: false, windows: false };

    fn row(name: &'static str, on: bool, available: bool) -> PluginRow {
        PluginRow { index: 3, name, description: "Does x.", switch_id: "ruscord-switch-x", info_id: "ruscord-info-x", window_id: "ruscord-window-x", off_id: "ruscord-off-x", settings: false, on, available, paused: false, failed: false, notice: None }
    }

    fn card(name: &'static str, on: bool, enabled: bool, description: &'static str) -> Shown {
        Shown::Card(Switch { action: Action::Toggle(3), id: "ruscord-switch-x", name, description, on, enabled, info: None, settings: None }, None)
    }

    /// The page without any filter, and only the plugins on it.
    fn plugins(rows: &[PluginRow], clicks: Clicks) -> Vec<Shown> {
        let page = page(rows, clicks, State::default(), &View::default());
        let start = page.iter().rposition(|s| matches!(s, Shown::Section(_) | Shown::Notice { .. })).unwrap();
        page[start + 1..].to_vec()
    }

    #[test]
    fn the_page_from_top_to_bottom() {
        let rows = [row("X", true, true)];
        let view = View { filter: Filter::On, choosing: true, search: String::new() };
        let [filters, all] = ["Filters", "Plugins"].map(Shown::Section);
        let list = page(&rows, ALL, State::default(), &view);
        assert_eq!(list, [Shown::Heading("Plugins"), MANAGE, filters, Shown::Search, Shown::Filters { now: Filter::On, open: true }, all, card("X", true, true, "Does x.")]);
        let list = page(&rows, Clicks { search: false, ..ALL }, State::default(), &view);
        assert_eq!(list[2..5], [filters, Shown::Filters { now: Filter::On, open: true }, all]);
        let list = page(&rows, NONE, State::default(), &View::default());
        assert_eq!(list, [Shown::Heading("Plugins"), MANAGE, Shown::Row("X", "On")]);
    }

    #[test]
    fn the_top_says_if_a_restart_is_needed() {
        let top = |after_crash, changed: &[&'static str]| page(&[row("X", true, true)], ALL, State { after_crash, changed, ..State::default() }, &View::default())[1];
        assert_eq!([top(false, &[]), top(true, &[]), top(true, &["X"])], [MANAGE, crashed(false), crashed(false)]);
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
        let top = |after_crash, changed: &[&'static str], restart, clicks| page(&[row("X", true, true)], clicks, State { after_crash, changed, restart }, &View::default())[1];
        use CanRestart::{Now, Yes};
        assert!(matches!(top(false, &["X"], Yes, ALL), Shown::Notice { text: "Restart Discord to apply your changes: X.", restart: true, .. }));
        assert_eq!(top(true, &["X"], Yes, ALL), crashed(true));
        assert_eq!(top(false, &[], Yes, ALL), MANAGE, "no reason to");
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
    fn every_card_has_information_and_only_some_have_settings() {
        let clicks = Clicks { windows: true, ..ALL };
        for (settings, available) in [(true, true), (false, true), (true, false)] {
            let row = PluginRow { settings, ..row("X", true, available) };
            let Shown::Card(s, None) = plugins(&[row], clicks)[0] else { panic!() };
            assert_eq!(s.info, Some(Door { action: Action::Info(3), id: "ruscord-info-x" }));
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
        assert_eq!(tops(&[PluginRow { available: false, ..paused("X") }], ALL, State::default()), [MANAGE], "it cannot be turned on");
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
        let view = View { filter, choosing: false, search: search.into() };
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
        let view = View { filter: Filter::All, choosing: false, search: "zzz".into() };
        let none = Shown::Text("No plugins meet the search criteria.");
        let list = page(&[row("X", true, true)], ALL, State::default(), &view);
        assert_eq!(list[3..], [Shown::Search, Shown::Filters { now: Filter::All, open: false }, Shown::Section("Plugins"), none], "the field stays, to change it");
    }
}
