//! Installs all hooks into a real Discord image that is only mapped, never
//! run. Needs `RUSCORD_TEST_EXE`, a copy of a Phoenix `Discord.exe`.

use std::collections::BTreeSet;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use ruscord::guard::Marker;
use ruscord::host::Host;
use ruscord::plugins::{self, choices::Choices, PLUGINS};
use ruscord::settings::model::AboutInfo;
use ruscord::settings::plan::{decide, CategoryPlan};
use ruscord::settings::ui;
use ruscord::shared::chat;
use ruscord::shared::events;
use ruscord::shared::field;
use ruscord::shared::header;
use ruscord::shared::keys;
use ruscord::shared::menus::{self, Menu};
use ruscord::shared::modal;
use ruscord::shared::own_icons;
use ruscord::shared::panel_part;
use ruscord::shared::state;
use ruscord::shared::hover_bar;
use ruscord::shared::titlebar::{self, Button};
use ruscord_scan::locate::EXPECTED;
use ruscord_scan::report::ScanReport;
use windows_sys::Win32::System::LibraryLoader::{LoadLibraryExW, DONT_RESOLVE_DLL_REFERENCES};

/// What the settings and NoTrack hook. Each area of the scanner has its own.
const HOOKED: &[&str] = &[
    "settings.message",
    "settings.set_page",
    "settings.page_view",
    "settings.header",
    "settings.categories",
    "analytics.enqueue",
];

/// What the shared pieces hook, once for all plugins that use them.
const SHARED: &[&[&str]] = &[
    events::NEEDS,
    menus::MESSAGE,
    menus::USER,
    menus::GROUP,
    menus::SERVER,
    menus::IMAGE,
    menus::TEXT_BOX,
    header::NEEDS,
    titlebar::NEEDS,
    hover_bar::NEEDS,
    chat::NEEDS,
    keys::NEEDS,
    modal::NEEDS,
    own_icons::NEEDS,
    panel_part::NEEDS,
];

/// Set for a run that starts the plugins from the last to the first.
const REVERSED: &str = "RUSCORD_TEST_REVERSED";

fn hooked() -> impl Iterator<Item = &'static str> {
    HOOKED.iter().chain(EXPECTED.iter().flat_map(|a| a.hooked)).copied()
}

/// Maps the image without loading its imports or calling anything in it.
fn map(exe: &Path) -> usize {
    let wide: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let base = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), DONT_RESOLVE_DLL_REFERENCES) } as usize;
    assert_ne!(base, 0, "{}", std::io::Error::last_os_error());
    base
}

/// A folder of this process: the person's own log and choices stay as they are.
fn home() -> PathBuf {
    let home = std::env::temp_dir().join(format!("ruscord-real-image-{}", std::process::id()));
    // A run that failed leaves its own, and Windows gives numbers out again.
    let _ = std::fs::remove_dir_all(&home);
    std::env::set_var("RUSCORD_HOME", &home);
    home
}

fn arm(plan: &CategoryPlan, host: &Host, home: &Path) {
    let info = AboutInfo { ruscord: "0".into(), discord: None, anchors: vec![], log: "l".into() };
    unsafe { ui::arm(plan, host, &info, home, Marker::category(home, "real-image-test"), false) }.unwrap();
}

/// The roles whose functions have our jump.
fn changed(report: &ScanReport, base: usize) -> BTreeSet<&str> {
    let ours = |rva: u32| unsafe { std::slice::from_raw_parts((base + rva as usize) as *const u8, 6) } == [0xFF, 0x25, 0, 0, 0, 0];
    report.functions.iter().filter(|f| f.rva.is_some_and(ours)).map(|f| f.name.as_str()).collect()
}

#[test]
fn hooks_fit_a_real_image() {
    let Some(exe) = std::env::var_os("RUSCORD_TEST_EXE").map(PathBuf::from) else {
        return eprintln!("RUSCORD_TEST_EXE not set; skipping");
    };
    let report = ruscord_scan::report::scan(&exe).unwrap();
    let plan = decide(&report.functions, true);
    assert_eq!(plan, CategoryPlan::Native { missing: vec![] });
    let rva = |role: &str| report.functions.iter().find(|f| f.name == role).unwrap().rva.unwrap();
    for role in hooked() {
        // A second hook would fail, and a call would depend on the order.
        let same: Vec<_> = report.functions.iter().filter(|f| f.rva == Some(rva(role))).map(|f| &f.name).collect();
        assert_eq!(same, [role], "one function with two names, and a hook in it");
    }

    let base = map(&exe);
    let home = home();
    let host = Host { report: &report, base };
    arm(&plan, &host, &home);
    if std::env::var_os(REVERSED).is_some() {
        for p in PLUGINS.iter().rev() {
            assert_eq!((p.start)(&host), Ok(()), "{}", p.id);
        }
    } else {
        let mut choices = Choices::load(&home);
        for p in PLUGINS {
            choices.agree(p).unwrap();
        }
        let started = plugins::start_all(&choices, &host, Marker::plugins(&home, "real-image-test"), false);
        assert_eq!(started, PLUGINS.iter().map(|p| (p.id, Ok(()))).collect::<Vec<_>>());
    }
    // The shared pieces, also those that no plugin uses yet.
    state::init_guilds(&host).unwrap();
    modal::init(&host).unwrap();
    titlebar::add(&host, Button { id: "test", icon: "Settings", tooltip: "Test", action: |_| {} }).unwrap();
    events::on(&host, "GUILD_DELETE", |_| {}).unwrap();
    for menu in [Menu::User, Menu::Group, Menu::Server, Menu::Image, Menu::Message, Menu::TextBox] {
        menus::add(&host, menu, |_| vec![]).unwrap();
    }

    unsafe { field::Parts::new(&host) }.unwrap();

    let changed = changed(&report, base);
    assert_eq!(changed, hooked().collect(), "our jump is in these, and in no others");
    // There is none if nothing was logged.
    let log = std::fs::read_to_string(home.join("logs").join("ruscord.log")).unwrap_or_default();
    assert!(!log.contains("no menu for Spotify"), "{log}");
    let _ = std::fs::remove_dir_all(&home);
}

/// In a process of its own: hooks stay in.
#[test]
fn plugins_start_in_any_order() {
    let run = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "hooks_fit_a_real_image", "--nocapture"])
        .env(REVERSED, "1")
        .output()
        .unwrap();
    assert!(run.status.success(), "{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
}

/// Set for a run as after a new installation.
const FIRST: &str = "RUSCORD_TEST_FIRST";

/// In a process of its own, as `plugins_start_in_any_order`.
#[test]
fn the_first_start_is_empty() {
    let Some(exe) = std::env::var_os("RUSCORD_TEST_EXE").map(PathBuf::from) else {
        return eprintln!("RUSCORD_TEST_EXE not set; skipping");
    };
    if std::env::var_os(FIRST).is_none() {
        let run = Command::new(std::env::current_exe().unwrap()).args(["--exact", "the_first_start_is_empty", "--nocapture"]).env(FIRST, "1").output().unwrap();
        assert!(run.status.success(), "{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
        return;
    }
    let report = ruscord_scan::report::scan(&exe).unwrap();
    let (base, home) = (map(&exe), home());
    let host = Host { report: &report, base };
    let (plugins_marker, category) = (Marker::plugins(&home, "first"), Marker::category(&home, "first"));
    assert!(!plugins::after_crash(&plugins_marker, &category), "nothing crashed before");
    arm(&decide(&report.functions, true), &host, &home);

    let choices = Choices::load(&home);
    for p in PLUGINS {
        assert!(!choices.is_on(p.id) && !choices.paused(p), "{} is off", p.id);
        assert!(p.needs.iter().all(|role| host.get(role).is_ok()), "{} can be turned on", p.id);
    }
    assert_eq!(plugins::all_paused(&choices), [""; 0]);
    assert_eq!(plugins::start_all(&choices, &host, plugins_marker, false), []);
    assert!(PLUGINS.iter().all(|p| !plugins::failed(p.id)));
    // `modal.receive` is for the windows that the page opens.
    let settings = changed(&report, base);
    assert!(settings.iter().all(|role| role.starts_with("settings.") || *role == "modal.receive"), "only the settings are changed: {settings:?}");
    for file in ["ruscord.json", "ruscord.json.bad", "dm-categories.json", "dm-categories.json.bad"] {
        assert!(!home.join(file).exists(), "{file} comes with the first choice");
    }
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn two_plugins_never_hook_the_same_function() {
    let shared = SHARED.concat();
    for role in hooked().filter(|role| !shared.contains(role)) {
        let users: Vec<_> = PLUGINS.iter().filter(|p| p.needs.contains(&role)).map(|p| p.id).collect();
        assert!(users.len() < 2, "{role} is used by {users:?}");
    }
}

/// For a run that starts only these plugins: their ids, with commas between.
const ONLY: &str = "RUSCORD_TEST_ONLY";
/// Where such a run finds the scan's report, so that it need not scan again.
const REPORT: &str = "RUSCORD_TEST_REPORT";

/// As Discord starts: the settings first, then `start_all` with what is on.
#[test]
fn only_these_plugins_start() {
    let (Some(exe), Some(only), Some(report)) = (std::env::var_os("RUSCORD_TEST_EXE"), std::env::var(ONLY).ok(), std::env::var_os(REPORT)) else {
        return eprintln!("only for `plugins_start_in_every_combination`");
    };
    let report: ScanReport = serde_json::from_slice(&std::fs::read(report).unwrap()).unwrap();
    let plan = decide(&report.functions, true);
    let host = Host { report: &report, base: map(&PathBuf::from(exe)) };
    let home = home();
    arm(&plan, &host, &home);
    let on: Vec<_> = PLUGINS.iter().filter(|p| only.split(',').any(|id| id == p.id)).collect();
    assert_eq!(on.len(), only.split(',').count(), "{only}");
    let mut choices = Choices::load(&home);
    for p in &on {
        choices.agree(p).unwrap();
    }
    let started = plugins::start_all(&choices, &host, Marker::plugins(&home, "real-image-test"), false);
    let _ = std::fs::remove_dir_all(&home);
    assert_eq!(started, on.iter().map(|p| (p.id, Ok(()))).collect::<Vec<_>>());
    // It also starts without its lens, but here it must have it.
    for zoom in on.iter().filter(|p| p.id == "image-zoom") {
        assert_eq!(zoom.status.map(|s| s()).as_deref(), Some("with the lens"));
    }
}

/// Those that need the same hooked function, or the same shared piece: a
/// plugin must start whether another one has put the hook in or not.
fn sharing() -> BTreeSet<Vec<&'static str>> {
    let of = |needs: &dyn Fn(&&str) -> bool| PLUGINS.iter().filter(|p| p.needs.iter().any(needs)).map(|p| p.id).collect::<Vec<_>>();
    let roles = hooked().map(|role| of(&|r| *r == role));
    // The hook of the windows is the settings' own, so no plugin names it.
    let windows = PLUGINS.iter().filter(|p| modal::NEEDS.iter().all(|r| p.needs.contains(r))).map(|p| p.id).collect();
    roles.chain([windows, SAME_ROWS.to_vec(), OWN_ICONS.to_vec(), SAME_PICTURE.to_vec()]).filter(|users| users.len() > 1).collect()
}

/// These use `own_icons`, or what that hooks. MessageLogger can do without, so
/// its needs do not say so.
const OWN_ICONS: [&str; 5] = ["game-activity-toggle", "message-logger", "music-controls", "pin-dms", "platform-indicators"];
/// The one paints what the other has loaded.
const SAME_PICTURE: [&str; 2] = ["image-zoom", "uncompressed-images"];
/// These draw in the same rows.
const SAME_ROWS: [&str; 3] = ["better-friend-list", "pin-dms", "platform-indicators"];
/// Up to this many, all combinations are tried.
const FEW: usize = 6;

/// Of a larger group: each alone, each two, all but one, and all. A shared
/// hook is put in by the first that starts and used by each later one, so the
/// two are what can differ.
fn combinations(group: &[&'static str]) -> Vec<Vec<&'static str>> {
    let n = group.len();
    let some = (1..1u32 << n).filter(|bits| n <= FEW || matches!(bits.count_ones() as usize, k if k <= 2 || k + 1 >= n));
    some.map(|bits| (0..n).filter(|i| bits & 1 << i != 0).map(|i| group[i]).collect()).collect()
}

#[test]
fn plugins_start_in_every_combination() {
    let Some(exe) = std::env::var_os("RUSCORD_TEST_EXE").map(PathBuf::from) else {
        return eprintln!("RUSCORD_TEST_EXE not set; skipping");
    };
    let all: Vec<_> = PLUGINS.iter().map(|p| p.id).collect();
    let groups = sharing();
    // Also each plugin alone, and all together.
    let mut runs: BTreeSet<Vec<_>> = all.iter().map(|&id| vec![id]).chain([all.clone()]).collect();
    runs.extend(groups.iter().flat_map(|g| combinations(g)));
    let report = std::env::temp_dir().join(format!("ruscord-real-image-{}.json", std::process::id()));
    std::fs::write(&report, serde_json::to_vec(&ruscord_scan::report::scan(&exe).unwrap()).unwrap()).unwrap();
    eprintln!("{} runs for the groups {groups:?}", runs.len());

    let runs: Vec<String> = runs.into_iter().map(|ids| ids.join(",")).collect();
    let next = AtomicUsize::new(0);
    let failed = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while let Some(ids) = runs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let run = Command::new(std::env::current_exe().unwrap())
                        .args(["--exact", "only_these_plugins_start"])
                        .envs([(ONLY, ids.as_ref()), (REPORT, report.as_os_str())])
                        .output()
                        .unwrap();
                    let said = String::from_utf8_lossy(&run.stdout);
                    if !run.status.success() || !said.contains("1 passed") {
                        failed.lock().unwrap().push(format!("{ids}: {said}"));
                    }
                }
            });
        }
    });
    let _ = std::fs::remove_file(&report);
    let failed = failed.into_inner().unwrap();
    assert!(failed.is_empty(), "{} of {} failed\n{}", failed.len(), runs.len(), failed.join("\n"));
}
