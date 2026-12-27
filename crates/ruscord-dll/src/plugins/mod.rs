//! The plugins, built into Ruscord or in the person's folder (`custom`), and
//! which of them the person turned on.

mod better_formatting;
mod better_friend_list;
mod bigger_stream_preview;
mod call_timer;
pub mod choices;
mod collapsible_ui;
pub mod custom;
mod experiments;
mod format_bar;
mod game_activity_toggle;
mod image_details;
mod image_zoom;
mod jump_to_top;
mod message_click_actions;
pub mod message_logger;
mod music_controls;
mod no_track;
pub mod options;
pub mod origin;
mod permissions_viewer;
mod pin_dms;
mod platform_indicators;
mod quick_mention;
mod quick_reply;
mod read_all;
pub mod removed_connections;
mod reverse_image_search;
mod server_info;
mod split_large_messages;
mod split_text;
pub mod tags;
mod uncompressed_images;
mod view_icons;
mod volume_booster;
mod xs_overlay;

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use crate::guard::Marker;
use crate::host::Host;
use choices::Choices;
use options::Opt;
use origin::Origin;

/// Something the person can turn on in the Plugins page. Always off at first.
pub struct Plugin {
    /// Name in `ruscord.json`; never changes.
    pub id: &'static str,
    pub name: &'static str,
    /// Who made it first. Its window, the About page and `CREDITS.md` tell.
    pub origin: Origin,
    pub description: &'static str,
    /// Discord functions it cannot work without, by scanner role.
    pub needs: &'static [&'static str],
    /// What the person must agree to once, before it is turned on. A changed
    /// text is asked again. For plugins that contact anyone but Discord.
    pub notice: Option<&'static str>,
    /// What the person can set in its window, see `options`.
    pub options: &'static [&'static Opt],
    /// Runs once, before any of Discord's own code.
    pub start: fn(&Host) -> Result<(), String>,
    /// What it has done so far, for the log.
    pub status: Option<fn() -> String>,
}

/// Every built-in plugin, sorted by name.
pub static PLUGINS: &[Plugin] = &[
    better_formatting::BETTER_FORMATTING,
    better_friend_list::BETTER_FRIEND_LIST,
    bigger_stream_preview::BIGGER_STREAM_PREVIEW,
    call_timer::CALL_TIMER,
    collapsible_ui::COLLAPSIBLE_UI,
    experiments::EXPERIMENTS,
    game_activity_toggle::GAME_ACTIVITY_TOGGLE,
    image_details::IMAGE_DETAILS,
    image_zoom::IMAGE_ZOOM,
    jump_to_top::JUMP_TO_TOP,
    message_click_actions::MESSAGE_CLICK_ACTIONS,
    message_logger::MESSAGE_LOGGER,
    music_controls::MUSIC_CONTROLS,
    no_track::NO_TRACK,
    permissions_viewer::PERMISSIONS_VIEWER,
    pin_dms::PIN_DMS,
    platform_indicators::PLATFORM_INDICATORS,
    quick_mention::QUICK_MENTION,
    quick_reply::QUICK_REPLY,
    read_all::READ_ALL,
    removed_connections::REMOVED_CONNECTION_ALERTS,
    reverse_image_search::REVERSE_IMAGE_SEARCH,
    server_info::SERVER_INFO,
    split_large_messages::SPLIT_LARGE_MESSAGES,
    uncompressed_images::UNCOMPRESSED_IMAGES,
    view_icons::VIEW_ICONS,
    volume_booster::VOLUME_BOOSTER,
    xs_overlay::XS_OVERLAY,
];

/// How a plugin's start went, by its id.
pub type Started = (&'static str, Result<(), String>);

/// How long after the start even an exit that `crash` did not see may count as
/// a crash.
const WATCH: Duration = Duration::from_secs(60);

/// The marker, as long as it is set.
struct Watch(Mutex<Option<Marker>>);

static WATCHED: Watch = Watch(Mutex::new(None));

impl Watch {
    fn begin(&'static self, marker: Marker, time: Duration) -> std::io::Result<()> {
        marker.arm()?;
        crate::crash::mark(marker.crash()).inspect_err(|_| marker.disarm())?;
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(marker);
        let wait = move || {
            std::thread::sleep(time);
            self.end();
            log_status();
        };
        // Without the thread the marker would stay.
        std::thread::Builder::new().spawn(wait).map(|_| ()).inspect_err(|_| self.end())
    }

    fn end(&self) {
        if let Some(m) = self.0.lock().unwrap_or_else(PoisonError::into_inner).take() {
            m.disarm();
        }
    }

    fn exit(&self) {
        // Windows may have ended the thread while it held the lock.
        if let Some(m) = self.0.try_lock().ok().and_then(|mut m| m.take()) {
            m.exited_early();
        }
    }
}

/// The process is exiting, by itself or because of an error.
pub fn process_exit() {
    WATCHED.exit();
    log_status();
}

/// Tells in the log what the running plugins have done.
fn log_status() {
    let running = PLUGINS.iter().filter(|p| STARTED.get().is_some_and(|s| s.contains(&p.id)));
    for (p, status) in running.filter_map(|p| Some((p, p.status?))) {
        crate::log::append(&format!("plugin {}: {}", p.id, status()));
    }
    for (id, status) in custom::status() {
        crate::log::append(&format!("plugin {id}: {status}"));
    }
}

/// True if the last run crashed while plugins ran. They stay off for this one
/// run, so the marker goes.
///
/// The settings category's marker goes too: a plugin is the likelier cause,
/// and without the page nobody could turn it off. If it was the category, its
/// next crash leaves its marker alone, and then it stays off.
pub fn after_crash(plugins: &Marker, category: &Marker) -> bool {
    let crashed = plugins.is_set() || plugins.crashed();
    if crashed {
        plugins.disarm();
        plugins.forget_crash();
        category.disarm();
    }
    crashed
}

/// Starts what the person turned on, except after a crash; the custom ones come
/// last. Must run before any of Discord's own code.
pub fn start_all(choices: &Choices, host: &Host, marker: Marker, after_crash: bool) -> Vec<Started> {
    let custom = custom::find_on(choices);
    let started = start(PLUGINS, &custom, choices, host, marker, after_crash, &WATCHED, WATCH);
    let ids = |ok: bool| started.iter().filter(|(_, r)| r.is_ok() == ok).map(|&(id, _)| id).collect();
    let _ = (STARTED.set(ids(true)), FAILED.set(ids(false)));
    let runs = |p: &&Plugin| STARTED.get().is_some_and(|s| s.contains(&p.id));
    custom::running(&custom.into_iter().filter(runs).collect::<Vec<_>>());
    started
}

/// The plugins that are on, but wait for the person.
pub fn all_paused(choices: &Choices) -> Vec<&'static str> {
    paused(PLUGINS.iter().chain(custom::find_on(choices)), choices)
}

fn paused<'a>(plugins: impl IntoIterator<Item = &'a Plugin>, choices: &Choices) -> Vec<&'static str> {
    plugins.into_iter().filter(|p| choices.paused(p)).map(|p| p.id).collect()
}

static STARTED: OnceLock<Vec<&'static str>> = OnceLock::new();
static FAILED: OnceLock<Vec<&'static str>> = OnceLock::new();

/// The plugin was turned on when Discord started, but did not start.
pub fn failed(id: &str) -> bool {
    FAILED.get().is_some_and(|f| f.contains(&id))
}

#[allow(clippy::too_many_arguments)]
fn start(plugins: &[Plugin], custom: &[&Plugin], choices: &Choices, host: &Host, marker: Marker, after_crash: bool, watch: &'static Watch, time: Duration) -> Vec<Started> {
    // Also for those that are off: their windows show them.
    choices.load_options(plugins);
    let on: Vec<_> = plugins.iter().chain(custom.iter().copied()).filter(|p| !after_crash && choices.runs(p)).collect();
    // All are looked up before the first one changes Discord's code.
    let ready: Vec<Result<(), String>> = on.iter().map(|p| p.needs.iter().try_for_each(|role| host.get(role).map(|_| ()))).collect();
    let marked = match ready.iter().any(Result::is_ok) {
        true => watch.begin(marker, time).map_err(|e| format!("no crash marker: {e}")),
        false => Ok(()),
    };
    let begin = |p: &Plugin| if custom::is_custom(p) { custom::start(p, host) } else { (p.start)(host) };
    let start = |p: &Plugin| catch_unwind(AssertUnwindSafe(|| begin(p))).unwrap_or(Err("it panicked".into()));
    on.iter().zip(ready).map(|(p, ready)| (p.id, ready.and_then(|_| marked.clone()).and_then(|_| start(p)))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use ruscord_scan::locate::ROLES;
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    #[test]
    fn plugin_ids_are_unique_and_sorted_by_name() {
        let names: Vec<_> = PLUGINS.iter().map(|p| p.name.to_lowercase()).collect();
        assert!(names.is_sorted(), "{names:?}");
        let mut ids: Vec<_> = PLUGINS.iter().map(|p| p.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), PLUGINS.len());
        for p in PLUGINS {
            let keys: std::collections::BTreeSet<_> = p.options.iter().map(|o| o.key).collect();
            assert_eq!(keys.len(), p.options.len(), "{} has two options with one key", p.id);
            assert!(p.needs.iter().all(|r| ROLES.contains(r)), "{} needs an unknown role", p.id);
        }
    }

    thread_local! {
        static HOME: RefCell<PathBuf> = const { RefCell::new(PathBuf::new()) };
        static RAN: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
    }

    fn ran(id: &'static str) {
        assert!(marker(&HOME.with_borrow(Clone::clone)).is_set(), "the marker comes first");
        RAN.with_borrow_mut(|r| r.push(id));
    }

    static TEST_PLUGINS: [Plugin; 5] = [
        Plugin { id: "bad", name: "", origin: Origin::TEST, description: "", needs: &[], notice: None, options: &[], start: |_| { ran("bad"); Err("no luck".into()) }, status: None },
        Plugin { id: "good", name: "", origin: Origin::TEST, description: "", needs: &["there"], notice: None, options: &[], start: |h| { ran("good"); h.get("there").map(|_| ()) }, status: None },
        Plugin { id: "lacking", name: "", origin: Origin::TEST, description: "", needs: &["there", "gone"], notice: None, options: &[], start: |_| { ran("lacking"); Ok(()) }, status: None },
        Plugin { id: "last", name: "", origin: Origin::TEST, description: "", needs: &[], notice: None, options: &[], start: |_| { ran("last"); Ok(()) }, status: None },
        Plugin { id: "panics", name: "", origin: Origin::TEST, description: "", needs: &[], notice: None, options: &[], start: |_| { ran("panics"); panic!("on purpose") }, status: None },
    ];

    #[test]
    fn options_are_there_when_a_plugin_starts() {
        static LOUD: Opt = Opt::switch("loud", "Loud", "", false);
        static READS: [Plugin; 1] =
            [Plugin { id: "reads", name: "", origin: Origin::TEST, description: "", needs: &[], notice: None, options: &[&LOUD], start: |_| LOUD.on().then_some(()).ok_or("not yet".into()), status: None }];
        let home = temp_home("options");
        std::fs::write(home.join("ruscord.json"), r#"{ "plugins": { "reads": true }, "options": { "reads": { "loud": true } } }"#).unwrap();
        let (report, base) = image(&[]);
        let watch: &'static Watch = Box::leak(Box::new(Watch(Mutex::new(None))));
        let started = start(&READS, &[], &Choices::load(&home), &Host { report: &report, base }, marker(&home), false, watch, LONG);
        assert_eq!(started, [("reads", Ok(()))]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_plugin_with_a_notice_starts_once_it_is_agreed_to() {
        static ASKS: [Plugin; 1] =
            [Plugin { id: "asks", name: "", origin: Origin::TEST, description: "", needs: &[], notice: Some("Tells x."), options: &[], start: |_| Ok(()), status: None }];
        let home = temp_home("notice");
        let (report, base) = image(&[]);
        let started = |choices: &Choices| {
            let watch: &'static Watch = Box::leak(Box::new(Watch(Mutex::new(None))));
            start(&ASKS, &[], choices, &Host { report: &report, base }, marker(&home), false, watch, LONG)
        };
        let mut choices = Choices::load(&home);
        assert_eq!(paused(&ASKS, &choices), [""; 0], "it is off");
        // As if the notice came with an update.
        choices.set("asks", true).unwrap();
        assert_eq!(started(&choices), []);
        assert_eq!(paused(&ASKS, &choices), ["asks"]);
        choices.agree(&ASKS[0]).unwrap();
        assert_eq!(paused(&ASKS, &choices), [""; 0]);
        assert_eq!(started(&choices), [("asks", Ok(()))]);
        let _ = std::fs::remove_dir_all(&home);
    }

    fn marker(home: &Path) -> Marker {
        Marker::plugins(home, "1")
    }

    /// One start of Discord with the plugins in `on` turned on.
    fn run(home: &Path, on: &[&str], time: Duration) -> (Vec<Started>, Vec<&'static str>, &'static Watch) {
        HOME.set(home.into());
        let mut choices = Choices::load(home);
        for p in &TEST_PLUGINS {
            choices.set(p.id, on.contains(&p.id)).unwrap();
        }
        let (report, base) = image(&[("there", &[])]);
        let watch: &'static Watch = Box::leak(Box::new(Watch(Mutex::new(None))));
        let after = after_crash(&marker(home), &Marker::category(home, "1"));
        let started = start(&TEST_PLUGINS, &[], &choices, &Host { report: &report, base }, marker(home), after, watch, time);
        (started, RAN.take(), watch)
    }

    fn temp_home(test: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("ruscord-plugins-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    const LONG: Duration = Duration::from_secs(60);

    #[test]
    fn only_switched_on_plugins_start() {
        let home = temp_home("on");
        let (started, ran, _) = run(&home, &[], LONG);
        assert_eq!((started, ran), (vec![], vec![]));
        assert!(!marker(&home).is_set(), "nothing to watch");
        let (started, ran, _) = run(&home, &["good"], LONG);
        assert_eq!((started, ran), (vec![("good", Ok(()))], vec!["good"]));
        assert!(marker(&home).is_set());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn one_failing_plugin_does_not_stop_the_rest() {
        let home = temp_home("failing");
        let (started, ran, _) = run(&home, &["bad", "last", "panics"], LONG);
        assert_eq!(started, [("bad", Err("no luck".into())), ("last", Ok(())), ("panics", Err("it panicked".into()))]);
        assert_eq!(ran, ["bad", "last", "panics"]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn plugin_without_its_functions_does_not_start() {
        let home = temp_home("lacking");
        let (started, ran, _) = run(&home, &["lacking"], LONG);
        assert_eq!(started, [("lacking", Err("gone was not found".into()))]);
        assert!(ran.is_empty());
        assert!(!marker(&home).is_set(), "nothing to watch");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn crash_marker_turns_plugins_off_for_one_start() {
        let home = temp_home("crash");
        assert_eq!(run(&home, &["good"], LONG).1, ["good"]);
        // It crashed: nothing removed the marker.
        assert_eq!(run(&home, &["good"], LONG).1, [""; 0]);
        assert!(!marker(&home).is_set());
        assert_eq!(run(&home, &["good"], LONG).1, ["good"]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_crash_with_both_markers_gives_the_settings_page_back() {
        // Without the page nobody could turn off the plugin that crashes.
        let home = temp_home("both");
        let (plugins, category) = (Marker::plugins(&home, "1"), Marker::category(&home, "1"));
        category.arm().unwrap();
        assert!(!after_crash(&plugins, &category));
        assert!(category.is_set(), "the category crashed by itself, and stays off");
        plugins.arm().unwrap();
        assert!(after_crash(&plugins, &category));
        assert!(!plugins.is_set() && !category.is_set());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn plugins_need_a_marker_to_start() {
        let home = temp_home("no-marker");
        std::fs::write(home.join("guard"), "a file where the folder should be").unwrap();
        let (started, ran, _) = run(&home, &["good"], LONG);
        assert!(matches!(&started[..], [("good", Err(e))] if e.contains("marker")), "{started:?}");
        assert!(ran.is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn marker_goes_when_discord_keeps_running() {
        let home = temp_home("stable");
        let (_, ran, watch) = run(&home, &["good"], Duration::from_millis(200));
        assert_eq!(ran, ["good"]);
        assert!(marker(&home).is_set());
        let t = Instant::now();
        while marker(&home).is_set() {
            assert!(t.elapsed() < Duration::from_secs(5), "the marker stays");
            std::thread::sleep(Duration::from_millis(10));
        }
        // Exits after that say nothing.
        watch.exit();
        assert_eq!(std::fs::read_dir(home.join("guard")).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn two_early_exits_in_a_row_count_as_a_crash() {
        let home = temp_home("early");
        for expected in [&["good"][..], &["good"], &[], &["good"]] {
            let (_, ran, watch) = run(&home, &["good"], LONG);
            assert_eq!(ran, expected);
            watch.exit();
        }
        let _ = std::fs::remove_dir_all(&home);
    }
}
