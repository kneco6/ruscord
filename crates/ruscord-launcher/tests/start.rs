//! The start mode, end to end, in made-up Discord folders whose programs are
//! copies of the harmless `ruscord-testee`. Never touches Discord.

mod common;

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use common::{built_dll, fresh_dir, testee, wait_for};
use ruscord_launcher::discord::DiscordRoot;
use ruscord_launcher::inject::{spawn, Process};
use ruscord_launcher::procs::{is_running, kill, running_images};
use ruscord_launcher::restart::{is_handled, Restart};
use ruscord_launcher::start::{Extras, Next, Request, Start, Wait};
use ruscord_launcher::watch::off_for;
use ruscord_scan::status::Status;
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
use windows_sys::Win32::System::Threading::{CreateMutexW, GetProcessTimes, OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE};

struct Fake {
    base: PathBuf,
    root: DiscordRoot,
    home: PathBuf,
    lock: String,
    messages: Mutex<Vec<String>>,
    /// Ends the thread of `others_stay`.
    others: Option<std::sync::mpsc::Sender<()>>,
    /// Whether programs count as signed by Discord.
    signed: bool,
    /// How long it takes to find that out.
    signing: Duration,
    /// Whether the start could end with the Discord it closes.
    tied: fn() -> bool,
    wait: Wait,
}

/// Notes what it is called for.
#[derive(Default)]
struct Notes {
    refuse: bool,
    elsewhere: bool,
    /// How often `before` was called.
    asked: usize,
    /// What `crashed` answers.
    back: Option<String>,
    ticks: usize,
    /// Ticks while no Discord ran.
    quiet: usize,
    healthy: usize,
    started: usize,
    /// Written once it is healthy or after this many ticks, and Discord quits.
    quit: Option<(PathBuf, usize)>,
    /// Writes the DLL's notes, as told, once a Discord runs: its folder, the
    /// data folder, and the names under `guard`. Then Discord ends, and not
    /// sooner, however slow the PC is.
    notes: Option<(PathBuf, PathBuf, &'static [&'static str])>,
    /// How long `started` takes.
    slow: Duration,
    /// Puts a report in place of the DLL's: which folder, and whether loaded.
    report: Option<(PathBuf, bool)>,
}

impl Extras for Notes {
    fn before(&mut self) -> Result<Next, String> {
        self.asked += 1;
        if let Some((discord, ..)) = &self.notes {
            let _ = std::fs::remove_file(discord.join("phoenix-2.0.1").join("quit"));
        }
        match self.elsewhere {
            _ if self.refuse => Err("half an update".into()),
            true => Ok(Next::Elsewhere),
            false => Ok(Next::Here),
        }
    }
    fn tick(&mut self, root: &DiscordRoot) {
        self.ticks += 1;
        if let Some((home, loaded)) = &self.report {
            let _ = std::fs::write(Status::file(home), format!(r#"{{"pid":7,"ruscord":"0","loaded":{loaded},"category":true}}"#));
        }
        if let Some((file, _)) = self.quit.as_ref().filter(|(_, n)| *n == self.ticks) {
            std::fs::write(file, "").unwrap();
        }
        self.quiet += root.running().is_empty() as usize;
        if self.ticks == 1 {
            panic!("a tick that fails harms nothing");
        }
    }
    fn started(&mut self) {
        self.started += 1;
        std::thread::sleep(self.slow);
        if let Some((discord, home, names)) = &self.notes {
            let pid = DiscordRoot::at(discord).unwrap().running()[0];
            std::fs::create_dir_all(home.join("guard")).unwrap();
            for name in *names {
                let (name, of) = name.strip_prefix("other ").map_or((*name, pid), |n| (n, pid + 1));
                std::fs::write(home.join("guard").join(name), format!("{of}\nunknown\n")).unwrap();
            }
            std::fs::write(discord.join("phoenix-2.0.1").join("quit"), "").unwrap();
        }
    }
    fn healthy(&mut self) {
        self.healthy += 1;
        if let Some((file, _)) = &self.quit {
            std::fs::write(file, "").unwrap();
        }
    }
    fn crashed(&mut self) -> Option<String> {
        self.back.clone()
    }
}

/// Nothing takes this long, unless the PC is very busy.
const PATIENCE: Duration = Duration::from_secs(40);
/// A first minute in which whatever crashes early surely does.
const LONG: Duration = Duration::from_secs(30);

type Checked = Result<(PathBuf, PathBuf), String>;

impl Fake {
    /// Phoenix is chosen, and behaves as told: `<ms> <exit code>`.
    fn new(name: &str, phoenix: &str) -> Fake {
        let base = fresh_dir(name);
        let dir = base.join("Discord");
        for (folder, behaviour) in [(dir.clone(), "0 0"), (dir.join("phoenix-2.0.1"), phoenix)] {
            std::fs::create_dir_all(folder.join("seen")).unwrap();
            std::fs::write(folder.join("testee.txt"), behaviour).unwrap();
            std::fs::copy(testee(), folder.join("Discord.exe")).unwrap();
        }
        let choice = include_str!("fixtures/launcher_settings/phoenix.toml");
        std::fs::write(dir.join("launcher_settings.toml"), choice).unwrap();
        Fake {
            root: DiscordRoot::at(&dir).unwrap(),
            home: base.join("home"),
            lock: format!(r"Local\RuscordTest-{}-{name}", std::process::id()),
            messages: Mutex::default(),
            others: None,
            signed: true,
            signing: Duration::ZERO,
            tied: || false,
            wait: Wait::NONE,
            base,
        }
    }

    fn start(&self, args: &[&str], checks: impl FnOnce() -> Checked) -> bool {
        self.start_with(args, checks, Duration::from_secs(1), &mut Notes::default())
    }

    fn start_with(&self, args: &[&str], checks: impl FnOnce() -> Checked, minute: Duration, extras: &mut dyn Extras) -> bool {
        let args: Vec<_> = args.iter().map(Into::into).collect();
        let notify = |m: &str| self.messages.lock().unwrap().push(m.into());
        let signed = |_: &_| {
            std::thread::sleep(self.signing);
            self.signed
        };
        let request = Request::parse(&args);
        let restart = Restart::parse(&args, &self.root);
        let request = match &restart {
            Some(r) => Request { autostart: false, discord: r.for_launcher().unwrap_or_default() },
            None => request,
        };
        Start { root: &self.root, home: &self.home, lock: &self.lock, request, restart, notify: &notify, signed: &signed, tied: &self.tied, minute, wait: self.wait }.run(|_, _| checks(), extras)
    }

    /// Another `ruscord.exe` looks after things, so that a start is over with
    /// its Discord, however long the first minute is.
    fn others_stay(mut self) -> Fake {
        let name: Vec<u16> = format!("{}-stay\0", self.lock).encode_utf16().collect();
        let (end, ended) = std::sync::mpsc::channel::<()>();
        let (ready, is_ready) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            assert!(!unsafe { CreateMutexW(std::ptr::null(), 1, name.as_ptr()) }.is_null());
            ready.send(()).unwrap();
            let _ = ended.recv();
        });
        is_ready.recv().unwrap();
        self.others = Some(end);
        self
    }

    /// Discord's launcher starts Phoenix, and ends.
    fn launcher_starts_phoenix(&self) {
        std::fs::write(self.root.dir.join("testee.txt"), r"0 0 phoenix-2.0.1\Discord.exe").unwrap();
    }

    /// Phoenix ends now, with the exit code it was told.
    fn quit(&self) {
        std::fs::write(self.phoenix().join("quit"), "").unwrap();
    }

    /// The DLL, with a report that it can't read, so it touches nothing.
    fn with_dll(&self) -> Checked {
        Ok((built_dll(), self.base.join("none.json")))
    }

    fn phoenix(&self) -> PathBuf {
        self.root.dir.join("phoenix-2.0.1")
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.home.join("logs").join("ruscord.log")).unwrap_or_default()
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.root.running().into_iter().for_each(kill);
        std::thread::sleep(Duration::from_millis(200));
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

/// What the programs in `folder` were started with, and whether with the DLL.
fn seen(folder: &Path) -> Vec<(Vec<String>, bool)> {
    let files = std::fs::read_dir(folder.join("seen")).unwrap().flatten().map(|e| e.path());
    files
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .map(|p| {
            let v: serde_json::Value = serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap();
            let args = v["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_owned()).collect();
            (args, v["dll"].as_bool().unwrap())
        })
        .collect()
}

/// `seen`, once there is something.
fn wait_seen(folder: &Path) -> Vec<(Vec<String>, bool)> {
    wait_for(|| !seen(folder).is_empty(), PATIENCE);
    seen(folder)
}

#[test]
fn arguments_reach_the_client() {
    let f = Fake::new("args", "300 0");
    f.start(&["start", "--", "--url", "--", "discord://ä/x y\\"], || f.with_dll());
    let link = ["--url", "--", "discord://ä/x%20y%5C"].map(String::from).to_vec();
    assert_eq!(seen(&f.phoenix()), [(link, true)], "{}", f.log());
    assert!(seen(&f.root.dir).is_empty(), "the launcher was started too");
}

#[test]
fn a_failure_hands_over_with_the_original_arguments() {
    let given = ["start", "--", "--processStart", "Discord.exe", r#"a" --b "c\"#];
    let fails: [(&str, fn() -> Checked); 3] = [
        ("refused", || Err("refused on purpose".into())),
        ("panic", || panic!("on purpose")),
        ("nophoenix", || Ok(("x.dll".into(), "x".into()))),
    ];
    for (name, checks) in fails {
        let f = Fake::new(name, "0 0");
        if name == "nophoenix" {
            std::fs::write(f.phoenix().join("Discord.exe"), "not a program").unwrap();
        }
        f.start(&given, checks);
        assert_eq!(wait_seen(&f.root.dir), [(given[2..].iter().map(|a| a.to_string()).collect(), false)], "{name}: {}", f.log());
        assert!(seen(&f.phoenix()).is_empty());
        assert!(f.log().contains("without Ruscord"), "{name}: {}", f.log());
    }
}

#[test]
fn autostart_hands_over_to_the_launcher() {
    let f = Fake::new("autostart", "0 0");
    let args = ["start", "--autostart", "--", "--processStart", "Discord.exe"];
    // The updater is not even tried: it would start the Electron client.
    std::fs::write(f.root.dir.join("Update.exe"), "not a program").unwrap();
    f.start(&args, || Err("refused".into()));
    assert_eq!(wait_seen(&f.root.dir).len(), 1);
    assert!(!f.log().contains("could not start"), "{}", f.log());

    // Without the launcher too, the person gets the Phoenix they chose.
    std::fs::copy(testee(), f.root.dir.join("Update.exe")).unwrap();
    std::fs::write(f.root.launcher(), "not a program").unwrap();
    f.start(&["start", "--", "--processStart", "Discord.exe", "--url", "--", "discord://a"], || Err("refused".into()));
    let link = ["--url", "--", "discord://a"].map(String::from).to_vec();
    assert_eq!(wait_seen(&f.phoenix()), [(link, false)], "{}", f.log());
    assert_eq!(seen(&f.root.dir).len(), 1, "{}", f.log());

    // With no Phoenix there: better the Electron client than none.
    std::fs::remove_file(f.phoenix().join("Discord.exe")).unwrap();
    std::fs::remove_file(f.root.launcher()).unwrap();
    f.start(&["start"], || Err("refused".into()));
    assert!(wait_for(|| seen(&f.root.dir).len() == 2, PATIENCE), "{}", f.log());
}

/// If the person turned Phoenix off, that is respected without a launcher too.
#[test]
fn without_a_launcher_the_choice_of_the_person_counts() {
    let f = Fake::new("chose-app", "0 0");
    std::fs::write(f.root.dir.join("launcher_settings.toml"), include_str!("fixtures/launcher_settings/app.toml")).unwrap();
    std::fs::copy(testee(), f.root.updater()).unwrap();
    std::fs::remove_file(f.root.launcher()).unwrap();
    f.start(&["start"], || panic!("Phoenix is off"));
    let own = (vec!["--processStart".to_string(), "Discord.exe".to_string()], false);
    assert_eq!(wait_seen(&f.root.dir), [own], "{}", f.log());
    assert!(seen(&f.phoenix()).is_empty());
}

#[test]
fn second_start_hands_over() {
    let f = Fake::new("second", "60000 0");
    let slow = || {
        std::thread::sleep(Duration::from_millis(300));
        f.with_dll()
    };
    std::thread::scope(|s| {
        s.spawn(|| f.start(&["start"], slow));
        s.spawn(|| f.start(&["start"], slow));
        assert_eq!(wait_seen(&f.root.dir), [(vec![], false)], "{}", f.log());
        let running = f.root.running().len();
        f.quit();
        assert_eq!(running, 1, "the first one was left alone");
    });
    assert_eq!(seen(&f.phoenix()), [(vec![], true)]);
    assert_eq!(seen(&f.root.dir).len(), 1);
    assert!(f.log().contains("already running"), "{}", f.log());
    assert!(f.messages.lock().unwrap().is_empty());
}

#[test]
fn early_crash_restarts_once_without_dll() {
    let f = Fake::new("crash", "200 3").others_stay();
    f.start_with(&["start", "--", "--x"], || f.with_dll(), LONG, &mut Notes::default());
    let x = vec!["--x".to_string()];
    assert_eq!(seen(&f.phoenix()), [(x.clone(), true)]);
    assert_eq!(wait_seen(&f.root.dir), [(x, false)], "{}", f.log());
    // The stand-in has no version of its own.
    assert!(off_for(&f.home, "unknown", env!("CARGO_PKG_VERSION")));
    assert_eq!(f.messages.lock().unwrap().len(), 1);
}

/// Task Manager ends programs with 1, but so does a Phoenix that can't start.
#[test]
fn exit_code_1_counts_only_twice_in_a_row() {
    let f = Fake::new("one", "200 1").others_stay();
    let off = || off_for(&f.home, "unknown", env!("CARGO_PKG_VERSION"));
    let mut n = Notes { back: Some("an update is taken back".into()), ..Notes::default() };
    let mut start = |ends: &str| {
        std::fs::write(f.phoenix().join("testee.txt"), ends).unwrap();
        f.start_with(&["start"], || f.with_dll(), LONG, &mut n);
    };
    start("200 1");
    assert_eq!(wait_seen(&f.root.dir), [(vec![], false)], "{}", f.log());
    assert!(!off() && f.messages.lock().unwrap().is_empty(), "{}", f.log());
    // A start that works in between.
    start("200 0");
    start("200 1");
    assert!(!off() && f.messages.lock().unwrap().is_empty(), "{}", f.log());
    start("200 1");
    assert_eq!(*f.messages.lock().unwrap(), ["an update is taken back"], "{}", f.log());
    f.messages.lock().unwrap().clear();

    start("200 1");
    assert!(!off());
    f.start_with(&["start"], || f.with_dll(), LONG, &mut Notes::default());
    assert!(off(), "{}", f.log());
    assert_eq!(f.messages.lock().unwrap().len(), 1);

    let f = Fake::new("panic101", "200 101").others_stay();
    f.start_with(&["start"], || f.with_dll(), LONG, &mut Notes::default());
    assert!(off_for(&f.home, "unknown", env!("CARGO_PKG_VERSION")), "101 counts at once: {}", f.log());
}

/// The DLL and the launcher both watch the first minute.
#[test]
fn one_crash_is_counted_once() {
    const PLUGINS: &str = "plugins-unknown.armed";
    const EARLY: &str = "plugins-unknown.early";
    const CATEGORY: &str = "category-unknown.armed";
    const CRASH: &str = "plugins-unknown.crash";
    // How it ends, the DLL's notes, whether an update is taken back; then the
    // notes that are left, whether Ruscord is off, and how many messages.
    type Case = (&'static str, &'static [&'static str], bool, &'static [&'static str], bool, usize);
    let cases: [Case; 11] = [
        // Never a crash, however often.
        ("600000 0", &[PLUGINS, CATEGORY, CRASH], false, &[], false, 0),
        ("600000 0", &[EARLY], false, &[], false, 0),
        // The DLL leaves the plugins off once. That is enough.
        ("600000 3", &[PLUGINS, CATEGORY], false, &[PLUGINS, CATEGORY], false, 1),
        ("600000 3", &[EARLY], false, &[PLUGINS], false, 1),
        // No plugin ran: Ruscord is off, and the next version tries it all.
        ("600000 3", &[CATEGORY], false, &[], true, 1),
        ("600000 3", &[], false, &[], true, 1),
        // The update was to blame.
        ("600000 3", &[PLUGINS, CATEGORY, CRASH], true, &[], false, 1),
        // Task Manager, most likely.
        ("600000 1", &[PLUGINS, CATEGORY], false, &[], false, 0),
        // The DLL saw the crash.
        ("600000 1", &[PLUGINS, CRASH], false, &[PLUGINS, CRASH], false, 1),
        // It is about another Discord: an old one, or one that has begun since.
        ("600000 1", &["other plugins-unknown.crash"], false, &["plugins-unknown.crash"], false, 0),
        // That is no crash of this Discord.
        ("600000 3", &["plugins-unknown.off"], false, &["plugins-unknown.off"], true, 1),
    ];
    for (n, (ends, notes, back, left, off, messages)) in cases.into_iter().enumerate() {
        let f = Fake::new(&format!("once-{n}"), ends).others_stay();
        let mut extras = Notes { notes: Some((f.root.dir.clone(), f.home.clone(), notes)), back: back.then(|| "taken back".into()), ..Notes::default() };
        f.start_with(&["start"], || f.with_dll(), LONG, &mut extras);
        let mut there: Vec<String> = std::fs::read_dir(f.home.join("guard")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        there.retain(|name| !name.starts_with("dll-"));
        there.sort();
        let mut left = left.to_vec();
        left.sort();
        assert_eq!(there, left, "{n}: {}", f.log());
        assert_eq!(off_for(&f.home, "unknown", env!("CARGO_PKG_VERSION")), off, "{n}: {}", f.log());
        assert_eq!(f.messages.lock().unwrap().len(), messages, "{n}");
    }
}

/// 1 may be Task Manager, but not every time.
#[test]
fn code_1_again_and_again_turns_ruscord_off_with_plugins_too() {
    let f = Fake::new("ones", "600000 1").others_stay();
    let plugins = f.home.join("guard").join("plugins-unknown.armed");
    for start in 1..=3 {
        // As the DLL does it: the marker leaves the plugins off once.
        let on = !plugins.exists();
        let _ = std::fs::remove_file(&plugins);
        assert_eq!(on, start != 3, "{}", f.log());
        let names: &[&str] = if on { &["plugins-unknown.armed"] } else { &[] };
        let mut extras = Notes { notes: Some((f.root.dir.clone(), f.home.clone(), names)), ..Notes::default() };
        f.start_with(&["start"], || f.with_dll(), LONG, &mut extras);
        assert_eq!(off_for(&f.home, "unknown", env!("CARGO_PKG_VERSION")), start == 3, "{start}: {}", f.log());
    }
}

/// The DLL measures its minute from there too.
#[test]
fn the_first_minute_begins_with_discord() {
    let f = Fake::new("slow", "1500 3").others_stay();
    let mut extras = Notes { slow: Duration::from_millis(1200), ..Notes::default() };
    f.start_with(&["start"], || f.with_dll(), Duration::from_secs(1), &mut extras);
    assert!(f.messages.lock().unwrap().is_empty() && !f.home.join("guard").exists(), "{}", f.log());
}

/// Live, a restart of Discord's own ended with 0 after 71 s.
#[test]
fn an_end_with_0_is_never_a_crash_however_late() {
    for (code, left) in [(0, 0), (3, 1)] {
        let f = Fake::new(&format!("late-{code}"), &format!("600000 {code}")).others_stay();
        let mut extras = Notes { slow: Duration::from_millis(600), notes: Some((f.root.dir.clone(), f.home.clone(), &["plugins-unknown.crash"])), ..Notes::default() };
        f.start_with(&["start"], || f.with_dll(), Duration::from_millis(300), &mut extras);
        assert_eq!(std::fs::read_dir(f.home.join("guard")).unwrap().count(), left, "{code}: {}", f.log());
        assert!(f.messages.lock().unwrap().is_empty());
        assert_eq!(f.log().contains("had seen a crash"), code == 0, "{}", f.log());
    }
}

#[test]
fn clean_early_exit_is_not_a_crash() {
    let f = Fake::new("clean", "200 0");
    std::fs::create_dir_all(&f.home).unwrap();
    std::fs::write(Status::file(&f.home), "of an older start").unwrap();
    f.start(&["start"], || f.with_dll());
    assert_eq!(seen(&f.phoenix()).len(), 1);
    assert!(seen(&f.root.dir).is_empty());
    assert!(!f.home.join("guard").exists());
    assert!(f.messages.lock().unwrap().is_empty());
    assert!(!std::fs::read_to_string(Status::file(&f.home)).is_ok_and(|t| t.contains("older")));
}

/// The Discord that runs then can reset the shortcuts at any time.
#[test]
fn stays_with_a_discord_that_runs_without_ruscord() {
    for (name, choice) in [("offstays", "app"), ("refusedstays", "phoenix")] {
        let f = Fake::new(name, "0 0");
        let app = f.root.dir.join("app-1.0.1");
        std::fs::create_dir_all(app.join("seen")).unwrap();
        std::fs::copy(testee(), app.join("Discord.exe")).unwrap();
        if choice == "app" {
            std::fs::write(f.root.dir.join("launcher_settings.toml"), include_str!("fixtures/launcher_settings/app.toml")).unwrap();
        }
        let mut client = std::process::Command::new(app.join("Discord.exe")).args(["60000", "0"]).spawn().unwrap();
        let mut n = Notes { quit: Some((app.join("quit"), 4)), ..Notes::default() };
        let checks = || Err("off for this Discord".into());
        f.start_with(&["start"], checks, Duration::from_millis(100), &mut n);
        assert!(client.try_wait().unwrap().is_some(), "{name}: it left before Discord did");
        assert!(n.ticks > 4 && (2..=3).contains(&n.quiet), "{name}: {} {}", n.ticks, n.quiet);
    }
}

#[test]
fn only_one_stays() {
    let f = Fake::new("onestays", "60000 0");
    let (mut first, mut second) = (Notes::default(), Notes::default());
    std::thread::scope(|s| {
        s.spawn(|| f.start_with(&["start"], || f.with_dll(), Duration::from_millis(100), &mut first));
        assert!(wait_for(|| f.log().contains("started Discord"), PATIENCE));
        std::thread::sleep(Duration::from_millis(500));
        f.start_with(&["start"], || panic!("already running"), Duration::from_millis(100), &mut second);
        let runs = !f.root.running().is_empty();
        f.quit();
        assert!(runs, "the second click did not wait for Discord's end");
    });
    assert_eq!((second.ticks, second.started), (0, 1), "the first one does it");
    assert!(first.ticks > 3);
}

#[test]
fn an_update_is_told_how_its_first_minute_went() {
    // Healthy, once, and only with Ruscord in it.
    for loaded in [true, false] {
        let f = Fake::new(if loaded { "healthy" } else { "notloaded" }, if loaded { "60000 0" } else { "3000 0" });
        let mut n = Notes { quit: Some((f.phoenix().join("quit"), 0)), report: Some((f.home.clone(), loaded)), ..Notes::default() };
        f.start_with(&["start"], || f.with_dll(), Duration::from_millis(300), &mut n);
        assert_eq!(n.healthy, loaded as usize, "{}", f.log());
        assert!(!f.home.join("guard").exists());
    }

    // Crashed, and taken back: Ruscord stays on.
    let f = Fake::new("takenback", "200 3").others_stay();
    let mut n = Notes { back: Some("the old one is back".into()), ..Notes::default() };
    f.start_with(&["start"], || f.with_dll(), LONG, &mut n);
    assert_eq!(n.healthy, 0);
    assert_eq!(wait_seen(&f.root.dir), [(vec![], false)]);
    assert_eq!(*f.messages.lock().unwrap(), ["the old one is back"]);
    assert!(!off_for(&f.home, "unknown", env!("CARGO_PKG_VERSION")));

    // Half an update: Discord starts without.
    let f = Fake::new("half", "0 0");
    let mut n = Notes { refuse: true, ..Notes::default() };
    f.start_with(&["start"], || f.with_dll(), Duration::from_millis(100), &mut n);
    assert_eq!(wait_seen(&f.root.dir), [(vec![], false)]);
    assert!(seen(&f.phoenix()).is_empty() && f.log().contains("half an update"), "{}", f.log());
}

/// The whole start program, started the way Windows starts it for a link. The
/// made-up Phoenix isn't signed by Discord, so it hands over.
#[test]
fn the_program_hands_a_hostile_link_to_discord() {
    let f = Fake::new("program", "0 0");
    let program = f.base.join("ruscord.exe");
    std::fs::copy(testee(), &program).unwrap();
    let mut started = std::process::Command::new(program)
        .raw_arg(r#"start -- --url -- "discord://a" --autostart -- "b\""#)
        .env("LOCALAPPDATA", &f.base)
        .env("RUSCORD_HOME", &f.home)
        .spawn()
        .unwrap();
    let link = ["--url", "--", "discord://a%20--autostart%20--%20b%22"].map(String::from).to_vec();
    let seen_there = wait_seen(&f.root.dir);
    // It would stay for two minutes.
    let _ = started.kill();
    let _ = started.wait();
    assert_eq!(seen_there, [(link, false)], "{}", f.log());
    assert!(seen(&f.phoenix()).is_empty());
    assert!(f.log().contains("signature"), "{}", f.log());
    assert!(!f.log().contains("discord://"), "links can hold secrets: {}", f.log());
}

/// A Discord that is about to quit: its pid and when it began.
fn quitting(f: &Fake, ms: u32) -> [String; 2] {
    let dir = f.root.dir.join("phoenix-2.0.0");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(testee(), dir.join("Discord.exe")).unwrap();
    let p = spawn(&dir.join("Discord.exe"), &[ms.to_string()], None, &[]).unwrap();
    [p.pid.to_string(), began(p.pid)]
}

fn began(pid: u32) -> String {
    let mut t = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
    let [a, b, c, d] = &mut t;
    unsafe {
        let p = Process { pid, handle: OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        assert_ne!(GetProcessTimes(p.handle, a, b, c, d), 0);
    }
    (u64::from(t[0].dwHighDateTime) << 32 | u64::from(t[0].dwLowDateTime)).to_string()
}

#[test]
fn a_restart_waits_for_the_old_discord_and_keeps_ruscord() {
    let f = Fake::new("restart", "200 0");
    let [pid, started] = quitting(&f, 1000);
    let exe = f.phoenix().join("Discord.exe").display().to_string();
    f.start(&["restart", &pid, &started, "--", &exe, "--phoenix-relaunch", &pid, "1720", "--x"], || {
        assert!(!is_running(pid.parse().unwrap()), "did not wait");
        f.with_dll()
    });
    assert_eq!(seen(&f.phoenix()), [(vec!["--x".into()], true)], "{}", f.log());
    assert!(seen(&f.root.dir).is_empty());
}

#[test]
fn a_restart_in_doubt_is_done_discords_way() {
    let update = ["--processStartAndWait", "Discord.exe", "--distribution=phoenix", "--process-start-args", "--a \"b c\""];
    // Only without the wait, which would be for whoever starts the launcher.
    let normal = ["--processStart", "Discord.exe", "--distribution=phoenix", "--process-start-args", "--a \"b c\""];
    for (name, args, expected) in [("refused", &update[..], &normal[..]), ("unknown", &["--new", "way"][..], &["--new", "way"][..])] {
        let f = Fake::new(&format!("restart-{name}"), "60000 0").others_stay();
        f.launcher_starts_phoenix();
        let [pid, started] = quitting(&f, 100);
        let exe = f.root.launcher().display().to_string();
        f.start(&[&["restart", &pid, &started, "--", &exe], args].concat(), || Err("refused".into()));
        let original = expected.iter().map(|a| a.to_string()).collect();
        assert_eq!(wait_seen(&f.root.dir), [(original, false)], "{}", f.log());
        assert_eq!(seen(&f.phoenix()), [(vec![], false)]);
        assert_eq!(f.root.running().len(), 1);
    }
}

/// A build in a folder of its own, which stays.
fn build(f: &Fake, version: &str) -> PathBuf {
    let dir = f.root.dir.join(format!("phoenix-{version}"));
    std::fs::create_dir_all(dir.join("seen")).unwrap();
    std::fs::write(dir.join("testee.txt"), "60000 0").unwrap();
    std::fs::copy(testee(), dir.join("Discord.exe")).unwrap();
    dir
}

/// A normal start would open another build, or the Electron client. Discord's
/// own command would do nothing, as its helper works for its parent only.
#[test]
fn a_refused_restart_still_starts_what_discord_asked_for() {
    for by_folder in [false, true] {
        let f = Fake::new(&format!("restart-build-{by_folder}"), "0 0").others_stay();
        let [pid, started] = quitting(&f, 100);
        let named = build(&f, "1.9.0");
        let exe = named.join("Discord.exe").display().to_string();
        let target = if by_folder { named.display().to_string() } else { exe.clone() };
        f.start(&["restart", &pid, &started, "--", &exe, "--phoenix-start-after", &pid, &target], || panic!("it is another build"));
        assert_eq!(wait_seen(&named), [(vec![], false)], "{}", f.log());
        assert!(seen(&f.phoenix()).is_empty() && seen(&f.root.dir).is_empty(), "{}", f.log());
        assert_eq!(f.root.running().len(), 1);
    }

    let f = Fake::new("restart-nolauncher", "60000 0").others_stay();
    let [pid, started] = quitting(&f, 100);
    std::fs::copy(testee(), f.root.updater()).unwrap();
    std::fs::remove_file(f.root.launcher()).unwrap();
    let exe = f.phoenix().join("Discord.exe").display().to_string();
    f.start(&["restart", &pid, &started, "--", &exe, "--phoenix-relaunch", &pid, "1720", "--x"], || Err("refused".into()));
    assert_eq!(wait_seen(&f.phoenix()), [(vec!["--x".into()], false)], "{}", f.log());
    assert!(seen(&f.root.dir).is_empty(), "{}", f.log());
}

#[test]
fn only_a_finished_and_signed_build_is_started_directly() {
    for case in ["unsigned", "unfinished", "elsewhere", "not a version"] {
        let mut f = Fake::new(&format!("restart-{}", case.replace(' ', "-")), "60000 0").others_stay();
        f.launcher_starts_phoenix();
        f.signed = case != "unsigned";
        let [pid, started] = quitting(&f, 100);
        let named = build(&f, if case == "not a version" { "x" } else { "1.9.0" });
        let mut target = named.clone();
        match case {
            "unfinished" => std::fs::write(named.join(".__discord_updater_host_install_staging"), "").unwrap(),
            "elsewhere" => {
                target = f.base.join("phoenix-1.9.0");
                std::fs::rename(&named, &target).unwrap();
                std::fs::create_dir_all(&named).unwrap();
                std::fs::copy(testee(), named.join("Discord.exe")).unwrap();
            }
            _ => {}
        }
        let exe = named.join("Discord.exe").display().to_string();
        f.start(&["restart", &pid, &started, "--", &exe, "--phoenix-start-after", &pid, &target.display().to_string()], || panic!("it is another build"));
        assert_eq!(wait_seen(&f.root.dir), [(vec![], false)], "{case}: {}", f.log());
        assert!(seen(&target).is_empty(), "{case}");
        assert_eq!(wait_seen(&f.phoenix()).len(), 1, "{case}");
        assert_eq!(f.root.running().len(), 1, "{case}");
    }
}

/// Something starts, but no Discord comes of it: hand over, once.
#[test]
fn a_start_without_a_discord_does_not_count() {
    let f = Fake::new("restart-nothing", "60000 0").others_stay();
    let [pid, started] = quitting(&f, 100);
    f.launcher_starts_phoenix();
    let named = build(&f, "1.9.0");
    std::fs::write(named.join("testee.txt"), "0 2").unwrap();
    let exe = named.join("Discord.exe").display().to_string();
    f.start(&["restart", &pid, &started, "--", &exe, "--phoenix-start-after", &pid, &exe], || panic!("it is another build"));
    assert_eq!(seen(&named).len(), 1, "{}", f.log());
    assert_eq!(wait_seen(&f.root.dir), [(vec![], false)], "{}", f.log());
    assert_eq!(wait_seen(&f.phoenix()).len(), 1);
    assert_eq!(f.root.running().len(), 1);

    // Nor does the hand-over help: it is not repeated.
    let f = Fake::new("restart-never", "60000 0").others_stay();
    let [pid, started] = quitting(&f, 100);
    let exe = f.root.launcher().display().to_string();
    f.start(&["restart", &pid, &started, "--", &exe, "--processStartAndWait", "Discord.exe"], || Err("refused".into()));
    wait_for(|| seen(&f.root.dir).len() > 1, PATIENCE);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(seen(&f.root.dir).len(), 2, "{}", f.log());

    // One that still runs could yet open Discord.
    let f = Fake::new("restart-busy", "60000 0").others_stay();
    let [pid, started] = quitting(&f, 100);
    std::fs::write(f.root.dir.join("testee.txt"), "60000 0").unwrap();
    let exe = f.root.launcher().display().to_string();
    f.start(&["restart", &pid, &started, "--", &exe, "--processStartAndWait", "Discord.exe"], || Err("refused".into()));
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(seen(&f.root.dir).len(), 1, "{}", f.log());
    std::fs::write(f.root.dir.join("quit"), "").unwrap();
}

/// Discord's launcher takes the client from its arguments first.
#[test]
fn without_a_launcher_the_arguments_choose_the_client() {
    for (name, settings, wanted) in [("args-phoenix", "app", "phoenix"), ("args-app", "phoenix", "app")] {
        let f = Fake::new(name, "0 0");
        if settings == "app" {
            std::fs::write(f.root.dir.join("launcher_settings.toml"), include_str!("fixtures/launcher_settings/app.toml")).unwrap();
        }
        std::fs::copy(testee(), f.root.updater()).unwrap();
        std::fs::remove_file(f.root.launcher()).unwrap();
        f.start(&["start", "--", &format!("--distribution={wanted}"), "--x", "--", "--distribution=other"], || Err("refused".into()));
        let (yes, no) = if wanted == "phoenix" { (f.phoenix(), f.root.dir.clone()) } else { (f.root.dir.clone(), f.phoenix()) };
        assert_eq!(wait_seen(&yes).len(), 1, "{name}: {}", f.log());
        assert!(seen(&no).is_empty(), "{name}: {}", f.log());
    }
}

#[test]
fn a_crash_after_a_restart_does_not_repeat_the_restart() {
    let f = Fake::new("restart-crash", "200 3").others_stay();
    let [pid, started] = quitting(&f, 100);
    let exe = f.phoenix().join("Discord.exe").display().to_string();
    f.start_with(&["restart", &pid, &started, "--", &exe, "--phoenix-relaunch", &pid, "--x"], || f.with_dll(), LONG, &mut Notes::default());
    assert_eq!(seen(&f.phoenix()), [(vec!["--x".into()], true)]);
    assert_eq!(wait_seen(&f.root.dir), [(vec!["--x".into()], false)], "{}", f.log());
}

/// The whole program: the made-up Phoenix isn't signed, so Discord's own
/// command runs, as it was.
#[test]
fn the_program_understands_a_restart() {
    let f = Fake::new("restart-program", "0 0");
    let [pid, started] = quitting(&f, 100);
    let program = f.base.join("ruscord.exe");
    std::fs::copy(testee(), &program).unwrap();
    // They would stay for two minutes.
    let run = |args: &[&str], folder: &Path| {
        let mut started = std::process::Command::new(&program).args(args).env("LOCALAPPDATA", &f.base).env("RUSCORD_HOME", &f.home).spawn().unwrap();
        let seen = wait_seen(folder);
        let _ = started.kill();
        let _ = started.wait();
        seen
    };
    let exe = f.phoenix().join("Discord.exe").display().to_string();
    let there = run(&["restart", &pid, &started, "--", &exe, "--phoenix-relaunch", &pid], &f.root.dir);
    assert_eq!(there, [(vec![], false)], "{}", f.log());
    std::fs::remove_dir_all(f.root.dir.join("seen")).unwrap();
    std::fs::create_dir(f.root.dir.join("seen")).unwrap();
    assert!(f.log().contains("signature"), "{}", f.log());
    // Damaged: Discord starts normally, and nothing else does.
    let there = run(&["restart", "x", "--", r"C:\Windows\System32\cmd.exe", "/c"], &f.root.dir);
    assert_eq!(there, [(vec![], false)], "{}", f.log());
}

#[test]
fn a_restart_in_the_first_minute_is_not_a_crash() {
    let f = &Fake::new("restart-early", "60000 3").others_stay();
    std::thread::scope(|s| {
        s.spawn(|| f.start_with(&["start"], || f.with_dll(), LONG, &mut Notes::default()));
        assert_eq!(wait_seen(&f.phoenix()).len(), 1);
        let pid = f.root.running()[0];
        let started = began(pid);
        // What the next one does.
        std::fs::write(f.phoenix().join("testee.txt"), "200 0").unwrap();
        let exe = f.phoenix().join("Discord.exe").display().to_string();
        s.spawn(move || {
            let pid = pid.to_string();
            f.start(&["restart", &pid, &started, "--", &exe, "--phoenix-relaunch", &pid], || f.with_dll());
        });
        let old = Process { pid, handle: unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) } };
        assert!(wait_for(|| is_handled(&old), PATIENCE));
        f.quit();
    });
    assert_eq!(seen(&f.phoenix()).len(), 2, "{}", f.log());
    assert!(seen(&f.root.dir).is_empty(), "{}", f.log());
    assert!(!f.home.join("guard").exists());
    assert!(f.messages.lock().unwrap().is_empty());
}

/// A restart passes the same places as any start, after the old Discord ended.
#[test]
fn a_restart_gets_updates_and_looks_after_the_entries() {
    let f = Fake::new("restart-extras", "1000 0");
    let [pid, started] = quitting(&f, 500);
    let exe = f.phoenix().join("Discord.exe").display().to_string();
    let args = ["restart", &pid, &started, "--", &exe, "--phoenix-relaunch", &pid];
    // A new Ruscord goes on: this one starts nothing, and doesn't stay.
    let mut n = Notes { elsewhere: true, ..Notes::default() };
    let none = || panic!("the new Ruscord checks this");
    f.start_with(&args, none, Duration::from_millis(100), &mut n);
    assert_eq!((n.asked, n.ticks), (1, 0));
    assert!(!is_running(pid.parse().unwrap()), "files were replaced while the old Discord ran");
    assert!(seen(&f.phoenix()).is_empty() && seen(&f.root.dir).is_empty(), "{}", f.log());

    let mut n = Notes::default();
    f.start_with(&args, || f.with_dll(), Duration::from_millis(100), &mut n);
    assert_eq!(n.asked, 1);
    assert!(n.ticks > 1, "{}", n.ticks);
    assert_eq!(seen(&f.phoenix()).len(), 1, "{}", f.log());
}

/// The person clicks a shortcut while Discord restarts.
#[test]
fn a_restart_and_clicks_start_one_discord() {
    let f = Fake::new("restart-click", "600000 0");
    let [pid, started] = quitting(&f, 500);
    let exe = f.phoenix().join("Discord.exe").display().to_string();
    std::thread::scope(|s| {
        s.spawn(|| f.start(&["restart", &pid, &started, "--", &exe, "--phoenix-relaunch", &pid], || f.with_dll()));
        for _ in 0..2 {
            s.spawn(|| f.start(&["start"], || f.with_dll()));
        }
        s.spawn(|| {
            // Of the three, one starts Phoenix and two hand over.
            let all = || seen(&f.root.dir).len() + seen(&f.phoenix()).len() == 3;
            // A start after the end would rightly begin a second one.
            let came = wait_for(all, 3 * PATIENCE);
            f.quit();
            assert!(came, "the PC was too slow for this: {}", f.log());
        });
    });
    assert_eq!(seen(&f.phoenix()).len(), 1, "{}", f.log());
}

/// The same, but the restart can't be done with Ruscord.
#[test]
fn a_refused_restart_and_a_click_start_one_discord() {
    let mut f = Fake::new("restart-refused-click", "600000 0");
    // Between the refusal and the start of Discord.
    f.signing = Duration::from_millis(1500);
    let [pid, started] = quitting(&f, 100);
    let exe = f.phoenix().join("Discord.exe").display().to_string();
    let (checking, is_checked) = std::sync::mpsc::channel();
    std::thread::scope(|s| {
        s.spawn(|| {
            f.start(&["restart", &pid, &started, "--", &exe, "--phoenix-relaunch", &pid], || {
                checking.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(500));
                Err("refused".into())
            })
        });
        is_checked.recv().unwrap();
        s.spawn(|| f.start(&["start"], || f.with_dll()));
        s.spawn(|| {
            let came = wait_for(|| seen(&f.root.dir).len() + seen(&f.phoenix()).len() == 2, 3 * PATIENCE);
            f.quit();
            assert!(came, "{}", f.log());
        });
    });
    assert_eq!((seen(&f.phoenix()).len(), seen(&f.root.dir).len()), (1, 1), "{}", f.log());
}

/// The old Discord has ended, and a click was faster than the restart.
#[test]
fn a_restart_that_comes_too_late_starts_no_second_discord() {
    let f = Fake::new("restart-late", "60000 0");
    let [pid, started] = quitting(&f, 0);
    assert!(wait_for(|| !is_running(pid.parse().unwrap()), PATIENCE));
    let exe = f.phoenix().join("Discord.exe").display().to_string();
    std::thread::scope(|s| {
        s.spawn(|| f.start(&["start"], || f.with_dll()));
        wait_seen(&f.phoenix());
        s.spawn(|| f.start(&["restart", &pid, &started, "--", &exe, "--phoenix-relaunch", &pid], || panic!("already running")));
        wait_seen(&f.root.dir);
        f.quit();
    });
    assert_eq!(seen(&f.phoenix()).len(), 1, "{}", f.log());
    // Which only brings the running one to the front.
    assert_eq!(wait_seen(&f.root.dir), [(vec![], false)], "{}", f.log());
}

/// An old Discord in a folder of its own, with this kind of window: none,
/// `window` or `shown`. It runs until it is killed.
fn old_discord(f: &Fake, window: &str) -> u32 {
    let dir = f.root.dir.join("phoenix-2.0.0");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(testee(), dir.join("Discord.exe")).unwrap();
    std::fs::write(dir.join("testee.txt"), "600000 0").unwrap();
    if !window.is_empty() {
        std::fs::write(dir.join("window"), "").unwrap();
        std::fs::write(dir.join(window), "").unwrap();
    }
    let pid = spawn(&dir.join("Discord.exe"), &[""; 0], None, &[]).unwrap().pid;
    assert!(window.is_empty() || wait_for(|| dir.join("has-window").exists(), PATIENCE));
    pid
}

/// Quit, and opened again at once: the old one has closed its windows, but
/// still runs.
#[test]
fn a_click_while_discord_ends_starts_the_next_with_ruscord() {
    let mut f = Fake::new("ending", "600000 0").others_stay();
    f.wait = Wait { none: 3 * PATIENCE, ..Wait::NONE };
    let old = old_discord(&f, "");
    std::thread::scope(|s| {
        s.spawn(|| f.start(&["start"], || f.with_dll()));
        std::thread::sleep(Duration::from_millis(700));
        kill(old);
        wait_for(|| seen(&f.phoenix()).len() + seen(&f.root.dir).len() > 0, PATIENCE);
        f.quit();
    });
    assert_eq!(seen(&f.phoenix()), [(vec![], true)], "{}", f.log());
    assert!(seen(&f.root.dir).is_empty(), "nothing was handed over: {}", f.log());
}

/// It was asked to come to the front, and ended instead. No Discord is left.
#[test]
fn a_discord_that_ends_after_all_is_replaced() {
    for window in ["window", "shown"] {
        let mut f = Fake::new(&format!("ends-{window}"), "600000 0").others_stay();
        f.wait = Wait { after: 5 * PATIENCE, ..Wait::NONE };
        let old = old_discord(&f, window);
        std::thread::scope(|s| {
            s.spawn(|| f.start(&["start", "--", "--url", "--", "discord://a"], || f.with_dll()));
            wait_seen(&f.root.dir);
            kill(old);
            wait_for(|| !seen(&f.phoenix()).is_empty(), PATIENCE);
            f.quit();
        });
        let link = ["--url", "--", "discord://a"].map(String::from).to_vec();
        assert_eq!(seen(&f.phoenix()), [(link, true)], "{window}: {}", f.log());
        assert_eq!(seen(&f.root.dir).len(), 1, "{window}: {}", f.log());
    }
}

#[test]
fn a_discord_that_goes_on_comes_to_the_front_at_once() {
    for (window, hidden) in [("shown", 3 * PATIENCE), ("window", Duration::from_millis(300))] {
        let mut f = Fake::new(&format!("goes-on-{window}"), "600000 0").others_stay();
        f.wait = Wait { hidden, none: 3 * PATIENCE, after: Duration::from_secs(2) };
        let old = old_discord(&f, window);
        let began = std::time::Instant::now();
        f.start(&["start"], || panic!("already running"));
        assert!(began.elapsed() < PATIENCE, "{window}: {:?}", began.elapsed());
        assert_eq!(wait_seen(&f.root.dir), [(vec![], false)], "{window}: {}", f.log());
        assert!(is_running(old) && seen(&f.phoenix()).is_empty(), "{window}: {}", f.log());
        kill(old);
    }
}

/// How many starts in a row Discord counts as failed.
fn attempts(root: &DiscordRoot) -> u64 {
    // Not there yet, or only half of it.
    let text = std::fs::read(root.dir.join("phoenix").join("boot-state")).unwrap_or_default();
    serde_json::from_slice::<serde_json::Value>(&text).map_or(0, |v| v["attempts"].as_u64().unwrap())
}

fn counts(f: &Fake) {
    std::fs::write(f.phoenix().join("counts"), "").unwrap();
}

/// Phoenix shows a window.
fn shows(f: &Fake) {
    for file in ["window", "shown"] {
        std::fs::write(f.phoenix().join(file), "").unwrap();
    }
}

/// Ruscord has noted that the Phoenix that runs shows a window.
fn is_noted(f: &Fake) -> bool {
    let read = |p: PathBuf| std::fs::read_to_string(p).unwrap_or_default();
    let shown = read(f.home.join("guard").join("boot-shown"));
    // Once taken back, it is of the one before.
    attempts(&f.root) > 0 && !shown.is_empty() && read(f.root.dir.join("phoenix").join("boot-state")).contains(&format!("\"started_at\":{shown},"))
}

/// As when the person quits it.
fn quit(pid: u32) {
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        assert!(!h.is_null() && TerminateProcess(h, 0) != 0);
        CloseHandle(h);
    }
}

/// As it happened: quit and opened again four times, each within half a
/// minute, then a click on Restart. Discord took that for four failed starts.
#[test]
fn quick_quits_and_a_restart_never_turn_phoenix_off() {
    for at_once in [false, true] {
        let mut f = Fake::new(&format!("quick-{at_once}"), "90000 0").others_stay();
        f.wait = Wait { none: 3 * PATIENCE, hidden: 3 * PATIENCE, ..Wait::NONE };
        counts(&f);
        shows(&f);
        let f = &f;
        let up = |n: usize| {
            assert!(wait_for(|| f.log().matches("started Discord").count() == n, PATIENCE), "{n}: {}", f.log());
            let pid = f.root.running()[0];
            // Seen, and then on its way out: its window goes first.
            let _ = std::fs::remove_file(f.phoenix().join("hide"));
            let mut fine = wait_for(|| is_noted(f), PATIENCE) && attempts(&f.root) == 1;
            let _ = std::fs::remove_file(f.phoenix().join("hidden"));
            std::fs::write(f.phoenix().join("hide"), "").unwrap();
            fine = fine && wait_for(|| f.phoenix().join("hidden").exists(), PATIENCE);
            if !fine {
                // The other threads wait for its end.
                std::fs::write(f.phoenix().join("testee.txt"), "0 0").unwrap();
                quit(pid);
                panic!("{n}: {} {}", attempts(&f.root), f.log());
            }
            pid
        };
        std::thread::scope(|s| {
            let start = || s.spawn(|| f.start_with(&["start"], || f.with_dll(), LONG, &mut Notes::default()));
            let mut last = start();
            for n in 1..=4 {
                let pid = up(n);
                if at_once {
                    // It is there before the old one has ended.
                    last = start();
                    std::thread::sleep(Duration::from_millis(300));
                    quit(pid);
                } else {
                    quit(pid);
                    last.join().unwrap();
                    last = start();
                }
            }
            let pid = up(5);
            let exe = f.phoenix().join("Discord.exe").display().to_string();
            let call = ["restart-now".into(), pid.to_string(), began(pid), "--".into(), exe];
            s.spawn(move || f.start(&strs(&call), || f.with_dll()));
            quit(up(6));
        });
        // Windows can give a pid twice, so there may be fewer than six.
        assert!(seen(&f.phoenix()).iter().all(|s| *s == (vec![], true)), "{}", f.log());
        assert!(f.messages.lock().unwrap().is_empty() && seen(&f.root.dir).is_empty(), "{}", f.log());
    }
}

/// A Discord that shows its window and crashes without an error.
#[test]
fn quick_ends_are_not_taken_back_for_ever() {
    let f = Fake::new("quick-row", "600000 0").others_stay();
    let f = &f;
    counts(f);
    shows(f);
    let row = f.home.join("guard").join("boot-quick");
    let end = |minute| {
        let _ = std::fs::remove_file(f.phoenix().join("quit"));
        std::thread::scope(|s| {
            s.spawn(move || f.start_with(&["start"], || f.with_dll(), minute, &mut Notes::default()));
            let shown = wait_for(|| is_noted(f), PATIENCE);
            if minute < LONG {
                // It got through its first minute.
                assert!(wait_for(|| !row.exists(), PATIENCE), "{}", f.log());
            }
            f.quit();
            assert!(shown, "{}", f.log());
        });
        attempts(&f.root)
    };
    std::fs::create_dir_all(row.parent().unwrap()).unwrap();
    std::fs::write(&row, "6").unwrap();
    assert_eq!((end(LONG), end(LONG)), (0, 1), "{}", f.log());
    end(Duration::from_secs(1));
    assert_eq!((row.exists(), attempts(&f.root)), (true, 1), "{}", f.log());
}

/// So that Discord can still help itself.
#[test]
fn a_crash_stays_counted() {
    let f = Fake::new("counted-3", "200 3").others_stay();
    counts(&f);
    f.start_with(&["start"], || f.with_dll(), LONG, &mut Notes::default());
    assert_eq!(attempts(&f.root), 1, "{}", f.log());

    // It was seen and ended with 0, but the DLL had seen a crash.
    for crashed in [true, false] {
        let f = Fake::new(&format!("counted-0-{crashed}"), "600000 0").others_stay();
        counts(&f);
        shows(&f);
        std::thread::scope(|s| {
            s.spawn(|| f.start_with(&["start"], || f.with_dll(), LONG, &mut Notes::default()));
            let shown = wait_for(|| is_noted(&f), PATIENCE);
            if crashed {
                std::fs::write(f.home.join("guard").join("plugins-unknown.crash"), format!("{}\nunknown\n", f.root.running()[0])).unwrap();
            }
            f.quit();
            assert!(shown, "{}", f.log());
        });
        assert_eq!(attempts(&f.root), crashed as u64, "{}", f.log());
    }
}

/// A crash can end with 0 as well. What was never seen may be one.
#[test]
fn an_end_before_anything_was_seen_stays_counted() {
    let f = Fake::new("counted-unseen", "200 0").others_stay();
    counts(&f);
    f.start_with(&["start"], || f.with_dll(), LONG, &mut Notes::default());
    assert_eq!(attempts(&f.root), 1, "{}", f.log());
}

/// Whether the programs in `folder` were marked to stay without Ruscord.
fn marked(folder: &Path) -> Vec<bool> {
    let files = std::fs::read_dir(folder.join("seen")).unwrap().flatten();
    files.map(|e| serde_json::from_slice::<serde_json::Value>(&std::fs::read(e.path()).unwrap()).unwrap()["marked"].as_bool().unwrap()).collect()
}

#[test]
fn only_phoenix_is_marked_to_stay_without_ruscord() {
    let app = include_str!("fixtures/launcher_settings/app.toml");
    for (name, choice, args, mark) in [
        ("mark-phoenix", None, &["start"][..], true),
        ("mark-app", Some(app), &["start"], false),
        ("mark-argument", None, &["start", "--", "--distribution=app"], false),
        ("mark-restart", Some(app), &["restart", "4294967292", "8", "--", "EXE", "--processStartAndWait", "Discord.exe"], false),
    ] {
        let f = Fake::new(name, "0 0");
        if let Some(choice) = choice {
            std::fs::write(f.root.dir.join("launcher_settings.toml"), choice).unwrap();
        }
        let exe = f.root.launcher().display().to_string();
        let args: Vec<&str> = args.iter().map(|a| if *a == "EXE" { &exe } else { *a }).collect();
        f.start(&args, || Err("refused".into()));
        wait_seen(&f.root.dir);
        let all = marked(&f.root.dir);
        assert!(!all.is_empty() && all.iter().all(|m| *m == mark), "{name}: {all:?} {}", f.log());
    }
}

/// Once, however often the person clicks.
#[test]
fn a_discord_that_went_back_to_its_old_app_is_explained_once() {
    let app = |f: &Fake| std::fs::write(f.root.dir.join("launcher_settings.toml"), include_str!("fixtures/launcher_settings/app.toml")).unwrap();
    let told = |f: &Fake| f.messages.lock().unwrap().len();
    let f = Fake::new("fallback", "0 0").others_stay();
    for n in 1..=2 {
        std::fs::write(f.root.dir.join("launcher_settings.toml"), include_str!("fixtures/launcher_settings/phoenix.toml")).unwrap();
        f.start(&["start"], || f.with_dll());
        app(&f);
        assert_eq!(told(&f), n - 1);
        // The second time one runs already.
        let old = (n == 2).then(|| old_discord(&f, ""));
        f.start(&["start"], || panic!("the old app"));
        f.start(&["start"], || panic!("the old app"));
        assert_eq!(told(&f), n, "{}", f.log());
        old.into_iter().for_each(kill);
    }
    // Nothing says who did it.
    assert!(f.messages.lock().unwrap()[0].contains("Either Phoenix was turned off"));

    // Never with Ruscord before: the person knows no other.
    let f = Fake::new("fallback-never", "0 0");
    app(&f);
    f.start(&["start"], || panic!("the old app"));
    assert_eq!(told(&f), 0);

    // Discord restarts into it: the person chose it, or Discord gave up.
    for by_itself in [false, true] {
        let f = Fake::new(&format!("fallback-{by_itself}"), "0 0");
        f.start(&["start"], || f.with_dll());
        app(&f);
        if by_itself {
            std::fs::create_dir_all(f.root.dir.join("phoenix")).unwrap();
            let state = r#"{"schema":1,"version":"2.0.1","attempts":0,"started_at":1,"stable":false,"fell_back_after":3}"#;
            std::fs::write(f.root.dir.join("phoenix").join("boot-state"), state).unwrap();
        }
        let exe = f.root.launcher().display().to_string();
        f.start(&["restart", "4294967292", "8", "--", &exe, "--processStartAndWait", "Discord.exe"], || panic!("the old app"));
        f.start(&["start"], || panic!("the old app"));
        assert_eq!(told(&f), by_itself as usize, "{}", f.log());
        assert!(f.messages.lock().unwrap().iter().all(|m| m.starts_with("Discord went back to its old app by itself.")));
    }
}

/// Discord's updater replaces the launcher, or lost it.
#[test]
fn the_program_starts_discord_without_its_launcher() {
    for (name, back) in [("launcher-back", true), ("launcher-gone", false)] {
        let f = Fake::new(name, "0 0");
        let program = f.base.join("ruscord.exe");
        std::fs::copy(testee(), &program).unwrap();
        // Not even that one is left.
        assert!(!f.root.updater().exists());
        std::fs::remove_file(f.root.launcher()).unwrap();
        let args = ["start", "--autostart", "--", "--x"];
        let mut started = std::process::Command::new(&program).args(args).env("LOCALAPPDATA", &f.base).env("RUSCORD_HOME", &f.home).spawn().unwrap();
        if back {
            std::thread::sleep(Duration::from_secs(1));
            std::fs::copy(testee(), f.root.launcher()).unwrap();
        }
        let folder = if back { f.root.dir.clone() } else { f.phoenix() };
        wait_seen(&folder);
        let _ = started.kill();
        let _ = started.wait();
        assert_eq!(seen(&folder), [(vec!["--x".to_string()], false)], "{name}: {}", f.log());
        assert_eq!(seen(&f.phoenix()).is_empty(), back);
    }
}

/// A Discord as it runs when the person clicks Restart on the Plugins page,
/// and the call that `ruscord.dll` then makes. The next one ends by itself.
fn clicked(f: &Fake) -> (u32, Vec<String>) {
    let exe = f.phoenix().join("Discord.exe");
    let old = spawn(&exe, &[] as &[&str], None, &[]).unwrap();
    assert!(wait_for(|| seen(&f.phoenix()).len() == 1, PATIENCE));
    std::fs::write(f.phoenix().join("testee.txt"), "200 0").unwrap();
    let call = ["restart-now".into(), old.pid.to_string(), began(old.pid), "--".into(), exe.display().to_string()];
    (old.pid, call.into())
}

fn strs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

#[test]
fn a_click_restarts_exactly_that_discord() {
    let f = Fake::new("now", "60000 0").others_stay();
    // Another Discord altogether, and one of its programs that stays behind.
    let other = Fake::new("now-other", "60000 0");
    let stays = spawn(&other.phoenix().join("Discord.exe"), &[] as &[&str], None, &[]).unwrap();
    std::fs::write(f.phoenix().join("testee.txt"), r"60000 0 helper\Discord.exe").unwrap();
    let helper = f.phoenix().join("helper");
    std::fs::create_dir_all(helper.join("seen")).unwrap();
    std::fs::write(helper.join("testee.txt"), "60000 0").unwrap();
    std::fs::copy(testee(), helper.join("Discord.exe")).unwrap();
    let (old, call) = clicked(&f);
    assert_eq!(wait_seen(&helper).len(), 1);
    let helper: u32 = std::fs::read_dir(helper.join("seen")).unwrap().next().unwrap().unwrap().path().file_stem().unwrap().to_str().unwrap().parse().unwrap();
    // The plugins ran, so this end would count as a crash.
    let guard = f.home.join("guard");
    std::fs::create_dir_all(&guard).unwrap();
    std::fs::write(guard.join("plugins-unknown.armed"), format!("{old}\nunknown\n")).unwrap();
    f.start(&strs(&call), || {
        assert!(!is_running(old) && !is_running(helper), "it comes first");
        f.with_dll()
    });
    let mut all = seen(&f.phoenix());
    all.sort();
    assert_eq!(all, [(vec![], false), (vec![], true)], "{}", f.log());
    assert!(seen(&f.root.dir).is_empty(), "{}", f.log());
    assert_eq!(std::fs::read_dir(&guard).unwrap().count(), 0);
    assert!(is_running(stays.pid) && f.messages.lock().unwrap().is_empty());
}

/// The `ruscord.exe` that started the old one watches it all the while.
#[test]
fn a_restart_by_click_is_polite_and_no_crash() {
    let f = &Fake::new("now-polite", "60000 3").others_stay();
    std::fs::write(f.phoenix().join("window"), "").unwrap();
    std::thread::scope(|s| {
        s.spawn(|| f.start_with(&["start"], || f.with_dll(), LONG, &mut Notes::default()));
        assert!(wait_for(|| f.phoenix().join("has-window").exists() && f.log().contains("started Discord"), PATIENCE));
        std::fs::remove_file(f.phoenix().join("window")).unwrap();
        std::fs::write(f.phoenix().join("testee.txt"), "200 0").unwrap();
        let pid = f.root.running()[0];
        let exe = f.phoenix().join("Discord.exe").display().to_string();
        f.start(&["restart-now", &pid.to_string(), &began(pid), "--", &exe], || f.with_dll());
    });
    assert!(f.phoenix().join("closed").exists(), "{}", f.log());
    assert_eq!(seen(&f.phoenix()), [(vec![], true), (vec![], true)], "{}", f.log());
    assert!(seen(&f.root.dir).is_empty() && f.messages.lock().unwrap().is_empty(), "{}", f.log());
    assert!(!f.home.join("guard").exists());
}

#[test]
fn a_second_click_does_nothing() {
    let f = &Fake::new("now-twice", "60000 0").others_stay();
    let (_, call) = clicked(f);
    let call = &strs(&call);
    std::thread::scope(|s| {
        for _ in 0..3 {
            s.spawn(|| f.start(call, || f.with_dll()));
        }
    });
    assert_eq!(seen(&f.phoenix()).len(), 2, "{}", f.log());
    assert!(seen(&f.root.dir).is_empty(), "{}", f.log());
}

#[test]
fn a_click_closes_no_other_discord() {
    let f = Fake::new("now-wrong", "60000 0").others_stay();
    let (pid, call) = clicked(&f);
    let mut later = call.clone();
    later[2] = (began(pid).parse::<u64>().unwrap() + 1).to_string();
    // Its pid, but not the program it says.
    let mut program = call.clone();
    program[4] = f.root.launcher().display().to_string();
    let mut gone = call.clone();
    gone[1] = "4294967292".into();
    for wrong in [&later, &program, &gone] {
        f.start(&strs(wrong), || panic!("nothing is to be started"));
        assert!(is_running(pid), "{wrong:?}");
    }
    assert_eq!(seen(&f.phoenix()).len(), 1);
    assert!(seen(&f.root.dir).is_empty(), "{}", f.log());
}

#[test]
fn after_a_click_discord_starts_also_without_ruscord() {
    let f = Fake::new("now-refused", "60000 0").others_stay();
    let (old, call) = clicked(&f);
    std::fs::write(f.phoenix().join("testee.txt"), "60000 0").unwrap();
    f.start(&strs(&call), || Err("refused".into()));
    assert!(!is_running(old));
    assert_eq!(seen(&f.phoenix()), [(vec![], false), (vec![], false)], "{}", f.log());
    assert_eq!(f.root.running().len(), 1);
}

/// Discord still runs then, so there is nothing to start either.
#[test]
fn a_click_that_makes_no_sense_changes_nothing() {
    let f = Fake::new("now-nonsense", "60000 0");
    let (pid, call) = clicked(&f);
    let program = f.base.join("ruscord.exe");
    std::fs::copy(testee(), &program).unwrap();
    for bad in [&["restart-now"][..], &["restart-now", "x", "8", "--", &call[4]], &["restart-now", &call[1], &call[2], "--", r"C:\Windows\System32\cmd.exe"]] {
        let ended = std::process::Command::new(&program).args(bad).env("LOCALAPPDATA", &f.base).env("RUSCORD_HOME", &f.home).status().unwrap();
        assert!(ended.success(), "the stand-in always says so");
    }
    assert_eq!(f.log().matches("makes no sense").count(), 3, "{}", f.log());
    assert!(is_running(pid) && seen(&f.phoenix()).len() == 1 && seen(&f.root.dir).is_empty());
}

/// Then nobody would be left to start Discord again.
#[test]
fn a_click_closes_nothing_if_the_start_could_end_with_it() {
    let mut f = Fake::new("now-tied", "60000 0").others_stay();
    let (pid, call) = clicked(&f);
    f.tied = || true;
    assert!(!f.start(&strs(&call), || panic!("nothing is to be started")));
    assert!(is_running(pid) && seen(&f.phoenix()).len() == 1 && seen(&f.root.dir).is_empty(), "{}", f.log());
    assert!(f.log().contains("nothing is closed"), "{}", f.log());

    // Whatever else goes wrong there ends in Discord's launcher.
    f.tied = || panic!("on purpose");
    assert!(!f.start(&strs(&call), || panic!("nothing is to be started")));
    assert_eq!(wait_seen(&f.root.dir), [(vec![], false)], "{}", f.log());
}

#[test]
fn a_click_closes_also_what_discord_started_last() {
    let f = Fake::new("now-last", "60000 0").others_stay();
    let helper = f.phoenix().join("helper");
    std::fs::create_dir_all(helper.join("seen")).unwrap();
    std::fs::write(helper.join("testee.txt"), "60000 0").unwrap();
    std::fs::copy(testee(), helper.join("Discord.exe")).unwrap();
    std::fs::write(f.phoenix().join("window"), r"helper\Discord.exe").unwrap();
    let (_, call) = clicked(&f);
    assert!(wait_for(|| f.phoenix().join("has-window").exists(), PATIENCE));
    std::fs::remove_file(f.phoenix().join("window")).unwrap();
    f.start(&strs(&call), || f.with_dll());
    assert!(f.phoenix().join("closed").exists(), "{}", f.log());
    // Discord itself is not one of these.
    assert!(running_images(|image| image.starts_with(&helper)).is_empty(), "{}", f.log());
    assert_eq!(seen(&f.phoenix()).len(), 2, "{}", f.log());
    assert!(seen(&f.root.dir).is_empty(), "{}", f.log());
}

/// Discord wanted to restart itself, but did not quit in time.
#[test]
fn a_click_works_after_a_restart_that_was_given_up() {
    let f = Fake::new("now-after", "60000 0").others_stay();
    std::fs::write(f.phoenix().join("testee.txt"), "300000 0").unwrap();
    let (old, call) = clicked(&f);
    let own = ["restart", &call[1], &call[2], "--", &call[4], "--phoenix-relaunch", &call[1]];
    f.start(&own, || panic!("it still runs"));
    assert!(is_running(old), "{}", f.log());
    assert!(f.start(&strs(&call), || f.with_dll()));
    assert!(!is_running(old), "{}", f.log());
    let mut all = seen(&f.phoenix());
    all.sort();
    assert_eq!(all, [(vec![], false), (vec![], true)], "{}", f.log());
}
