//! Ruscord on somebody else's PC, from the first install on, with the
//! programs as they were built. The PC is made up: its own folders, its own
//! registry key, and harmless copies of `ruscord-testee` in place of Discord.
//! `ruscord.exe` itself isn't started here: it knows only the real registry.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ruscord_launcher::cache::cached_report_in;
use ruscord_launcher::cli::choose_dll;
use ruscord_launcher::discord::DiscordRoot;
use ruscord_launcher::start::{Request, Start};
use ruscord_launcher::winver::{file_version, signer_of, DISCORD_SIGNER};
use ruscord_scan::testpe::build_pe;

use crate::checks::{unsupported, Problem};
use crate::steps::{self, is_settings, Agreed, Target};
use crate::testpc::Pc;
use crate::view::{view, State, Step, View};
use crate::window::Work;
use crate::work::tests::work;

const PHOENIX: &str = include_str!("../../ruscord-launcher/tests/fixtures/launcher_settings/phoenix.toml");
const FILES: [&str; 3] = ["ruscord.exe", "ruscord.dll", "RuscordInstaller.exe"];

/// Where cargo puts the programs. For a package its files are put there.
fn built() -> PathBuf {
    let own = std::env::current_exe().unwrap();
    let is = |d: &&Path| FILES.iter().chain(&["ruscord-testee.exe"]).all(|f| d.join(f).is_file());
    let folder = own.ancestors().skip(1).find(is).expect("run `cargo build -p ruscord-dll -p ruscord-launcher -p ruscord-setup` first");
    folder.into()
}

/// A PC on which nothing of Ruscord ever was. Discord is `phoenix-2.0.1`, and
/// Phoenix is chosen.
fn new_pc() -> (Pc, PathBuf, Target) {
    let (pc, _, t) = steps::tests::ready();
    std::fs::write(pc.root.dir.join("launcher_settings.toml"), PHOENIX).unwrap();
    for folder in [pc.root.dir.clone(), pc.root.dir.join("phoenix-2.0.1")] {
        discord(&folder);
    }
    // As downloaded: nothing else lies beside it.
    let source = pc.dir.path().join("Jürgen Łuk").join("My Downloads");
    std::fs::create_dir_all(&source).unwrap();
    for f in FILES {
        std::fs::copy(built().join(f), source.join(f)).unwrap();
    }
    assert!(!t.home.exists() && !t.program.exists());
    (pc, source, t)
}

fn discord(folder: &Path) {
    std::fs::create_dir_all(folder.join("seen")).unwrap();
    std::fs::write(folder.join("testee.txt"), "1500 0").unwrap();
    std::fs::copy(built().join("ruscord-testee.exe"), folder.join("Discord.exe")).unwrap();
}

/// One start of Discord until it has ended. `known`: as if Ruscord knew this
/// Discord. Which programs of it ran, and what was logged.
fn start(pc: &Pc, t: &Target, known: bool) -> (Vec<(String, bool)>, String) {
    let log = || std::fs::read_to_string(steps::log_file(&t.home)).unwrap_or_default();
    let before = log().len();
    let folders: Vec<_> = std::fs::read_dir(&pc.root.dir).unwrap().flatten().map(|e| e.path()).chain([pc.root.dir.clone()]).filter(|p| p.join("seen").is_dir()).collect();
    for f in &folders {
        std::fs::remove_dir_all(f.join("seen")).unwrap();
        std::fs::create_dir(f.join("seen")).unwrap();
    }
    let lock = format!(r"{}-start", pc.places.hkcu.replace('\\', "-"));
    let dll = t.program.join("ruscord.dll");
    let start = Start {
        root: &pc.root,
        home: &t.home,
        lock: &lock,
        request: Request { autostart: false, discord: Vec::new() },
        restart: None,
        notify: &|m| panic!("no message: {m}"),
        signed: &|_| true,
        tied: &|| false,
        wait: ruscord_launcher::start::Wait::NONE,
        minute: Duration::from_secs(1),
    };
    start.run(
        |install, _| {
            let (path, report) = cached_report_in(&t.home, &install.exe, file_version(&install.exe))?;
            match choose_dll(false, &dll, dll.is_file(), &report).map_err(|e| e.message)? {
                (None, why) if !known => Err(why.unwrap()),
                _ => Ok((dll.clone(), path)),
            }
        },
        &mut (),
    );
    let mut ran = Vec::new();
    for f in &folders {
        for seen in std::fs::read_dir(f.join("seen")).unwrap().flatten() {
            let seen: serde_json::Value = serde_json::from_slice(&std::fs::read(seen.path()).unwrap()).unwrap();
            let name = if *f == pc.root.dir { "launcher".into() } else { f.file_name().unwrap().to_string_lossy().into_owned() };
            ran.push((name, seen["dll"].as_bool().unwrap()));
        }
    }
    (ran, log()[before..].to_owned())
}

fn names(folder: &Path) -> BTreeSet<String> {
    std::fs::read_dir(folder).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()
}

fn window(found: crate::view::Found) -> View {
    view(&State { found, step: Step::Ready, to_uninstall: false, closing: false })
}

const WITH: &str = "phoenix-2.0.1";

#[test]
fn a_new_ruscord_has_nothing_on_and_nothing_saved() {
    let (pc, source, t) = new_pc();
    steps::install(&source, &pc.root, &t).unwrap();
    for f in FILES {
        assert!(std::fs::read(t.program.join(f)).unwrap() == std::fs::read(source.join(f)).unwrap(), "{f}");
    }
    assert_eq!(names(&t.home), ["cache", "install.json"].map(String::from).into());

    let (ran, log) = start(&pc, &t, true);
    assert_eq!(ran, [(WITH.into(), true)], "{log}");
    assert!(log.contains("ruscord: ready"), "{log}");
    assert!(!log.contains("plugin "), "no plugin is on: {log}");
    let now = names(&t.home);
    assert!(now.is_subset(&["cache", "guard", "install.json", "logs", "status.json", "status.phoenix"].map(String::from).into()), "{now:?}");
    assert!(!now.iter().any(|n| is_settings(&n.to_lowercase())), "{now:?}");

    // The same look does see a plugin that is on.
    std::fs::write(t.home.join("ruscord.json"), r#"{ "plugins": { "no-track": true } }"#).unwrap();
    let (_, log) = start(&pc, &t, true);
    assert!(log.contains("plugin no-track:"), "{log}");
}

/// Installing over it, Repair and a newer Ruscord.
#[test]
fn what_the_person_has_set_stays() {
    let (pc, source, t) = new_pc();
    steps::install(&source, &pc.root, &t).unwrap();
    let theirs = [
        ("ruscord.json", r#"{ "plugins": { "no-track": true }, "options": { "x": { "y": 1 } }, "later": 1 }"#),
        ("dm-categories.json", r#"{ "accounts": { "900000000000000001": { "categories": [] } } }"#),
        ("volume-boost.json", r#"{ "accounts": {} }"#),
        ("friends.json", "{}"),
        ("collapsible-ui.json", "{}"),
        ("connections-900000000000000001.json", "{}"),
        ("ruscord.json.bad", "damaged {"),
    ];
    for (name, text) in theirs {
        assert!(is_settings(name));
        std::fs::write(t.home.join(name), text).unwrap();
    }
    let same = |after: &str| {
        for (name, text) in theirs {
            assert_eq!(std::fs::read_to_string(t.home.join(name)).ok().as_deref(), Some(text), "{name} after {after}");
        }
        assert_eq!(names(&t.home).iter().filter(|n| is_settings(n)).count(), theirs.len(), "after {after}");
    };
    steps::install(&source, &pc.root, &t).unwrap();
    same("installing again");
    steps::repair(&source, &pc.root, &t).unwrap();
    same("a repair");
    // Programs may have anything behind their end.
    for f in FILES {
        let mut newer = std::fs::read(source.join(f)).unwrap();
        newer.extend(b"newer");
        std::fs::write(source.join(f), newer).unwrap();
    }
    let done = steps::install(&source, &pc.root, &t).unwrap();
    assert!(done.iter().any(|d| d.contains("ruscord.dll")), "{done:?}");
    same("a newer Ruscord");
    // Also if the person removes Ruscord, keeps the settings and comes back.
    steps::uninstall_from(&t, Some(pc.root.clone()), Agreed { quit_discord: false, keep_settings: true }).unwrap();
    assert!(!t.program.exists());
    same("an uninstall");
    steps::install(&source, &pc.root, &t).unwrap();
    same("coming back");
    let (ran, log) = start(&pc, &t, true);
    assert_eq!(ran, [(WITH.into(), true)]);
    assert!(log.contains("plugin no-track:"), "{log}");
}

/// Phoenix is there but not chosen, chosen but not there, or there is only the
/// old Discord: a plain message, and Discord starts as it always did.
#[test]
fn without_phoenix_nothing_is_installed_and_discord_starts() {
    for (chosen, there, why) in [(false, true, "Phoenix isn't turned on"), (true, false, "no Phoenix was found"), (false, false, "Phoenix isn't turned on")] {
        let (pc, source, t) = new_pc();
        if !chosen {
            std::fs::remove_file(pc.root.dir.join("launcher_settings.toml")).unwrap();
        }
        if !there {
            std::fs::remove_dir_all(pc.root.dir.join(WITH)).unwrap();
            discord(&pc.root.dir.join("app-1.0.9275"));
        }
        let before = pc.state();
        let w = work(t.clone(), source.clone());
        let v = window(w.check());
        assert_eq!(v.line, "Phoenix isn't turned on. Turn it on in Discord's settings, restart Discord, then click Retry.");
        assert!(!v.install && !v.repair && !v.uninstall && v.extra.is_some());
        assert_eq!(w.run(crate::view::Action::Install, &|_| {}), Err(Problem::PhoenixOff));
        assert_eq!(pc.state(), before, "nothing was changed");

        // Turned off again, or removed by Discord, after an install.
        steps::install(&source, &pc.root, &t).unwrap();
        let (ran, log) = start(&pc, &t, true);
        assert_eq!(ran, [("launcher".into(), false)], "{log}");
        assert!(log.contains(&format!("without Ruscord: {why}")), "{log}");
        assert!(w.check().installed && window(w.check()).uninstall, "it can still be removed");
    }
}

/// Ruscord can be installed, waits, and Discord starts without it.
#[test]
fn a_phoenix_nobody_has_seen_starts_without_ruscord() {
    let (pc, source, t) = new_pc();
    let folder = pc.root.dir.join("phoenix-9.8.7");
    std::fs::create_dir(&folder).unwrap();
    // Nothing in it is known. It must not even be tried.
    std::fs::write(folder.join("Discord.exe"), build_pe(&[(".text", 0x1000, &[0x90; 16]), (".rdata", 0x2000, &[0; 32])], (0, 0))).unwrap();
    let phoenix = pc.root.phoenix().unwrap();
    assert!(phoenix.dir.ends_with("phoenix-9.8.7"));
    assert_eq!(unsupported(&phoenix, &t.home), Some("9.8.7".into()));
    assert!(!t.home.exists(), "looking makes nothing");
    let found = crate::view::Found { discord: Some("9.8.7".into()), problems: vec![Problem::Unsupported("9.8.7".into())], ..Default::default() };
    let v = window(found);
    assert_eq!(v.line, "Ruscord doesn't support Discord 9.8.7 yet. Discord will start normally until an update does.");
    assert!(v.install);

    steps::install(&source, &pc.root, &t).unwrap();
    let (ran, log) = start(&pc, &t, false);
    assert_eq!(ran, [("launcher".into(), false)], "{log}");
    assert!(log.contains("without Ruscord: no anchors found"), "{log}");
}

/// Some of it is as Ruscord knows it, but not what the settings page needs.
#[test]
fn a_phoenix_that_is_partly_known_runs_and_the_person_is_told() {
    let (pc, source, t) = new_pc();
    std::fs::rename(pc.root.dir.join(WITH), pc.root.dir.join("phoenix-9.8.7")).unwrap();
    steps::install(&source, &pc.root, &t).unwrap();
    // The testee holds some of the texts that Ruscord looks for.
    let (ran, log) = start(&pc, &t, false);
    assert_eq!(ran, [("phoenix-9.8.7".into(), true)], "{log}");
    assert!(log.contains("ruscord: ready"), "{log}");
    let told = steps::wait_for_report(&t.home, 0, Duration::from_secs(5), || true);
    assert_eq!(told, Err(Problem::NotVisible), "{log}");
    assert_eq!(Problem::NotVisible.message(), "Ruscord loaded, but its settings page isn't available in this Discord version yet.");
}

/// With Discord's own files, which are only read. `RUSCORD_TEST_EXE` is a copy
/// of a Phoenix `Discord.exe`, `RUSCORD_TEST_LAUNCHER` one of the launcher.
#[test]
fn an_untouched_discord_is_ready_for_ruscord() {
    let given = |name| std::env::var_os(name).map(PathBuf::from);
    let (Some(phoenix), Some(launcher)) = (given("RUSCORD_TEST_EXE"), given("RUSCORD_TEST_LAUNCHER")) else {
        return eprintln!("RUSCORD_TEST_EXE or RUSCORD_TEST_LAUNCHER not set; skipping");
    };
    let (pc, source, t) = new_pc();
    let version = file_version(&phoenix).unwrap();
    std::fs::remove_dir_all(pc.root.dir.join(WITH)).unwrap();
    let folder = pc.root.dir.join(format!("phoenix-{version}"));
    std::fs::create_dir(&folder).unwrap();
    std::fs::copy(&phoenix, folder.join("Discord.exe")).unwrap();
    std::fs::copy(&launcher, pc.root.launcher()).unwrap();
    assert_eq!(signer_of(&pc.root.launcher()).as_deref(), Some(DISCORD_SIGNER));

    let root = DiscordRoot::at(&pc.root.dir).unwrap();
    let w = work(t.clone(), source.clone());
    let found = w.check();
    assert_eq!((found.discord.clone(), found.problems.clone(), found.installed), (Some(version), vec![], false));
    let v = window(found);
    assert!(v.install && v.line.starts_with("Install adds Ruscord to Discord"), "{}", v.line);
    steps::install(&source, &root, &t).unwrap();
    assert!(w.check().installed && w.check().problems.is_empty());
    assert!(!names(&t.home).iter().any(|n| is_settings(n)));
    // What a check remembers goes where the rest is, not to the person who runs this test.
    std::fs::remove_dir_all(t.home.join("cache")).unwrap();
    w.check();
    assert_eq!(names(&t.home.join("cache")).len(), 1);
}
