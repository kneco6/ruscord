//! The program in the background, end to end, in made-up Discord folders whose
//! programs are copies of the harmless `ruscord-testee`. Never touches Discord.

mod common;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{built_dll, fresh_dir, testee, wait_for};
use ruscord_launcher::discord::DiscordRoot;
use ruscord_launcher::hook::{bring, Hook, Pace, WITHOUT_ARGS};
use ruscord_launcher::inject::spawn;
use ruscord_launcher::procs::{is_running, kill, running_images};
use ruscord_launcher::start::{Extras, Request, Start, Wait};
use ruscord_launcher::watch::turn_off;

const PATIENCE: Duration = Duration::from_secs(40);
/// Longer than any test takes.
const LONG: &str = "120000 0";

/// A PC with Discord on which Ruscord is installed.
struct Fake {
    base: PathBuf,
    root: DiscordRoot,
    home: PathBuf,
    lock: String,
    program: PathBuf,
    /// Whether Ruscord is installed.
    installed: Arc<AtomicBool>,
    ticks: Arc<AtomicU32>,
    /// Of which Discords the one in the background said that they run.
    said: Arc<Mutex<Vec<u32>>>,
    keepers: Vec<std::thread::JoinHandle<()>>,
    starts: Arc<Mutex<Vec<Vec<OsString>>>>,
    look: Duration,
    young: Duration,
}

struct Ticks(Arc<AtomicBool>, Arc<AtomicU32>, Arc<Mutex<Vec<u32>>>);

impl Extras for Ticks {
    fn wanted(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
    fn tick(&mut self, _root: &DiscordRoot) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
    fn runs(&mut self, which: (u32, u64)) {
        self.2.lock().unwrap().push(which.0);
    }
}

/// How a start with Ruscord goes in a test.
#[derive(Clone, Copy, PartialEq)]
enum With {
    Dll,
    /// It ends in a Discord without Ruscord.
    Refused,
    /// Nothing comes of it, not even that.
    Nothing,
    /// Discord runs, but Ruscord isn't in it and nobody knows why.
    Lost,
}

impl Fake {
    fn new(name: &str) -> Fake {
        let base = fresh_dir(&format!("hook-{name}"));
        let dir = base.join("Discord");
        let fake = Fake {
            root: DiscordRoot { dir: dir.clone() },
            home: base.join("home"),
            lock: format!(r"Local\RuscordTest-{}-hook-{name}", std::process::id()),
            program: base.join("Ruscord").join("ruscord.exe"),
            installed: Arc::new(AtomicBool::new(true)),
            ticks: Arc::default(),
            said: Arc::default(),
            keepers: Vec::new(),
            starts: Arc::default(),
            look: Duration::from_millis(30),
            young: Duration::from_secs(30),
            base,
        };
        put(&dir, r"0 0 phoenix-2.0.1\Discord.exe");
        put(&fake.phoenix(), LONG);
        std::fs::write(dir.join("launcher_settings.toml"), include_str!("fixtures/launcher_settings/phoenix.toml")).unwrap();
        std::fs::create_dir_all(fake.program.parent().unwrap()).unwrap();
        std::fs::write(&fake.program, "the first").unwrap();
        fake
    }

    fn phoenix(&self) -> PathBuf {
        self.root.dir.join("phoenix-2.0.1")
    }

    fn keep(&mut self, with: With) {
        self.keep_if(with, Ok(()));
    }

    fn keep_if(&mut self, with: With, usable: Result<(), String>) {
        let before = self.ticks.load(Ordering::SeqCst);
        self.keep_beside(with, usable);
        assert!(wait_for(|| self.ticks.load(Ordering::SeqCst) > before, PATIENCE), "it looks after things");
    }

    /// Beside a start that looks after things already.
    fn keep_beside(&mut self, with: With, usable: Result<(), String>) {
        let (root, home, lock, program) = (self.root.clone(), self.home.clone(), self.lock.clone(), self.program.clone());
        let (mut ticks, starts, none) = (Ticks(self.installed.clone(), self.ticks.clone(), self.said.clone()), self.starts.clone(), self.base.join("none.json"));
        let (look, young) = (self.look, self.young);
        self.keepers.push(std::thread::spawn(move || {
            let start = |args: Vec<OsString>| {
                starts.lock().unwrap().push(args.clone());
                let (root, home, lock, none) = (root.clone(), home.clone(), lock.clone(), none.clone());
                if with == With::Nothing {
                    return;
                }
                if with == With::Lost {
                    return drop(spawn(&root.phoenix().unwrap().exe, &args, None, &[]).unwrap());
                }
                std::thread::spawn(move || {
                    let all: Vec<OsString> = ["start".into(), "--".into()].into_iter().chain(args).collect();
                    let request = Request::parse(&all);
                    let checks = |_: &_, _: &mut _| if with == With::Dll { Ok((built_dll(), none)) } else { Err("refused".into()) };
                    Start { root: &root, home: &home, lock: &lock, request, restart: None, notify: &|_| {}, signed: &|_| true, tied: &|| false, minute: Duration::from_millis(300), wait: Wait::NONE }.run(checks, &mut ());
                });
            };
            let pace = Pace { minute: if look.as_secs() > 1 { look } else { Duration::from_millis(500) }, look, soon: Duration::from_millis(30), young };
            Hook { root: &root, home: &home, lock: &lock, program: &program, usable: Arc::new(move |_| usable.clone()), start: &start, pace }.run(&mut ticks);
        }));
    }

    /// Somebody opens Discord past Ruscord.
    fn open(&self, exe: &Path, args: &[&str]) -> u32 {
        spawn(exe, args, None, &[]).unwrap().pid
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.home.join("logs").join("ruscord.log")).unwrap_or_default()
    }

    fn wait_log(&self, text: &str) {
        assert!(wait_for(|| self.log().contains(text), PATIENCE), "no {text:?} in: {}", self.log());
    }

    fn starts(&self) -> Vec<Vec<OsString>> {
        self.starts.lock().unwrap().clone()
    }

    /// The Phoenix that runs, once Ruscord is in one.
    fn hooked(&self) -> Vec<String> {
        assert!(wait_for(|| seen(&self.phoenix()).iter().any(|(_, dll)| *dll), PATIENCE), "{}", self.log());
        seen(&self.phoenix()).into_iter().find(|(_, dll)| *dll).unwrap().0
    }

    /// Nothing more happens to the ones that run.
    fn stays(&self, pids: &[u32]) {
        std::thread::sleep(Duration::from_millis(700));
        assert!(pids.iter().all(|p| is_running(*p)), "{}", self.log());
    }

    /// As the person does it.
    fn quit(&self) {
        std::fs::write(self.phoenix().join("quit"), "").unwrap();
        assert!(wait_for(|| self.root.running().is_empty(), PATIENCE));
    }

    fn close(&self) {
        self.root.running().into_iter().for_each(kill);
        assert!(wait_for(|| self.root.running().is_empty(), PATIENCE));
        for f in std::fs::read_dir(self.phoenix().join("seen")).unwrap().flatten() {
            let _ = std::fs::remove_file(f.path());
        }
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.installed.store(false, Ordering::SeqCst);
        let _ = bring(&self.base.join("none.exe"), &self.lock);
        for k in self.keepers.drain(..) {
            let _ = k.join();
        }
        let base = self.base.clone();
        running_images(|i| i.starts_with(&base)).into_iter().for_each(kill);
        // The threads of `start` see that no Discord is left.
        std::thread::sleep(Duration::from_millis(1500));
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn put(folder: &Path, behaviour: &str) {
    std::fs::create_dir_all(folder.join("seen")).unwrap();
    std::fs::write(folder.join("testee.txt"), behaviour).unwrap();
    std::fs::copy(testee(), folder.join("Discord.exe")).unwrap();
}

/// What the programs in `folder` were started with, and whether with the DLL.
fn seen(folder: &Path) -> Vec<(Vec<String>, bool)> {
    let files = std::fs::read_dir(folder.join("seen")).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json"));
    files
        .map(|p| {
            let v: serde_json::Value = serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap();
            (v["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_owned()).collect(), v["dll"].as_bool().unwrap())
        })
        .collect()
}

/// As it happened: the pinned taskbar icon led to Discord's own launcher.
#[test]
fn a_discord_opened_past_ruscord_comes_back_with_it() {
    let mut f = Fake::new("launcher");
    f.keep(With::Dll);
    f.open(&f.root.launcher(), &[]);
    assert_eq!(f.hooked(), [""; 0]);
    assert!(f.log().contains("Discord was opened without Ruscord"), "{}", f.log());
    assert_eq!(f.starts().len(), 1);
    assert_eq!(f.root.running().len(), 1, "the other one is closed");
    f.stays(&f.root.running());
    assert_eq!(f.starts().len(), 1);

    // And again, every time, as long as it helps.
    f.close();
    f.open(&f.root.launcher(), &[]);
    f.hooked();
    assert_eq!(f.starts().len(), 2, "{}", f.log());
}

#[test]
fn a_link_goes_with_it() {
    let mut f = Fake::new("link");
    f.keep(With::Dll);
    let args = ["--start-minimized", "--url", "--", "discord://ä/x"];
    f.open(&f.phoenix().join("Discord.exe"), &args);
    assert_eq!(f.hooked(), args);
}

/// Windows starts Discord like this after a click on a notification.
#[test]
fn a_click_on_a_notification_goes_with_it() {
    let mut f = Fake::new("toast");
    f.keep(With::Dll);
    let args = ["-ToastActivated", "-Embedding"];
    f.open(&f.phoenix().join("Discord.exe"), &args);
    assert_eq!(f.hooked(), args);
}

#[test]
fn a_discord_that_was_there_before_is_left_alone() {
    let mut f = Fake::new("before");
    let pid = f.open(&f.phoenix().join("Discord.exe"), &[]);
    // Much shorter than for the others: it is as if it had run for long.
    std::thread::sleep(Duration::from_millis(400));
    let (root, home, lock, program) = (f.root.clone(), f.home.clone(), f.lock.clone(), f.program.clone());
    let mut ticks = Ticks(f.installed.clone(), f.ticks.clone(), f.said.clone());
    f.keepers.push(std::thread::spawn(move || {
        let pace = Pace { minute: Duration::from_millis(500), look: Duration::from_millis(30), soon: Duration::from_millis(30), young: Duration::from_millis(300) };
        Hook { root: &root, home: &home, lock: &lock, program: &program, usable: Arc::new(|_| Ok(())), start: &|_| panic!("no start"), pace }.run(&mut ticks);
    }));
    f.wait_log("running for a while");
    // One more only brings the first to the front.
    std::fs::write(f.phoenix().join("testee.txt"), "200 0").unwrap();
    f.open(&f.root.launcher(), &[]);
    f.stays(&[pid]);
    assert_eq!(f.log().lines().count(), 1, "{}", f.log());
}

/// The shortcut "Discord (without Ruscord)", with Discord's real launcher if
/// `RUSCORD_TEST_LAUNCHER` is a copy of it.
#[test]
fn the_way_around_ruscord_stays_open() {
    let mut f = Fake::new("without");
    if let Some(real) = std::env::var_os("RUSCORD_TEST_LAUNCHER") {
        std::fs::copy(real, f.root.launcher()).unwrap();
    } else {
        eprintln!("RUSCORD_TEST_LAUNCHER not set; without Discord's launcher");
        // Hands the arguments on, and says when it ran, as that does.
        std::fs::write(f.root.dir.join("testee.txt"), r"0 0 phoenix-2.0.1\Discord.exe raw").unwrap();
    }
    f.keep(With::Dll);
    let open = |args: &str| {
        use std::os::windows::process::CommandExt;
        std::process::Command::new(f.root.launcher()).raw_arg(args).spawn().unwrap().wait().unwrap();
    };
    open(WITHOUT_ARGS);
    f.wait_log("without Ruscord on purpose");
    let pids = f.root.running();
    assert_eq!(pids.len(), 1);
    f.stays(&pids);
    assert!(f.starts().is_empty());
    // Opened the usual way, it is back.
    f.close();
    open("--processStart Discord.exe");
    f.hooked();
}

/// After a crash, or if something is wrong with Ruscord.
#[test]
fn a_start_without_ruscord_by_ruscord_is_left_alone() {
    let mut f = Fake::new("refused");
    f.keep(With::Refused);
    f.open(&f.root.launcher(), &[]);
    f.wait_log("without Ruscord on purpose");
    assert!(f.log().contains("starting Discord without Ruscord: refused"), "{}", f.log());
    f.stays(&f.root.running());
    assert_eq!((f.starts().len(), f.root.running().len()), (1, 1));
}

/// A click while the old Discord was ending, which was gone before the new
/// one could find it. That is not on purpose.
#[test]
fn a_start_for_a_discord_that_was_just_ending_gets_ruscord() {
    let mut f = Fake::new("reopened");
    std::fs::write(f.root.dir.join("testee.txt"), r"0 0 phoenix-2.0.1\Discord.exe").unwrap();
    let old = spawn(&f.phoenix().join("Discord.exe"), &[""; 0], Some(built_dll().as_path()), &[("RUSCORD_HOME", f.home.as_os_str())]).unwrap().pid;
    f.hooked();
    std::fs::remove_file(f.phoenix().join("seen").join(format!("{old}.json"))).unwrap();
    f.keep(With::Dll);
    let request = Request::parse(&["start".into()]);
    std::thread::scope(|s| {
        s.spawn(|| {
            let start = Start { root: &f.root, home: &f.home, lock: &f.lock, request, restart: None, notify: &|_| {}, signed: &|_| true, tied: &|| false, minute: Duration::from_millis(300), wait: Wait::NONE };
            start.run(|_, _| panic!("already running"), &mut ())
        });
        assert!(wait_for(|| !seen(&f.phoenix()).is_empty(), PATIENCE), "{}", f.log());
        kill(old);
        f.hooked();
    });
    assert!(f.log().contains("Discord is already running") && !f.log().contains("on purpose"), "{}", f.log());
    assert_eq!((f.starts().len(), f.root.running().len()), (1, 1), "{}", f.log());
}

fn attempts(f: &Fake) -> u64 {
    let text = std::fs::read(f.root.dir.join("phoenix").join("boot-state")).unwrap();
    serde_json::from_slice::<serde_json::Value>(&text).unwrap()["attempts"].as_u64().unwrap()
}

/// Discord turns Phoenix off at the fourth start in a row that ends soon.
#[test]
fn closing_a_discord_does_not_count_as_a_failed_start() {
    for before in 0..=2 {
        let mut f = Fake::new(&format!("counted-{before}"));
        std::fs::write(f.phoenix().join("counts"), "").unwrap();
        std::fs::create_dir_all(f.root.dir.join("phoenix")).unwrap();
        let state = format!(r#"{{"schema":1,"version":"2.0.1","attempts":{before},"started_at":1,"stable":false}}"#);
        std::fs::write(f.root.dir.join("phoenix").join("boot-state"), state).unwrap();
        f.keep(With::Dll);
        f.open(&f.root.launcher(), &[]);
        if before < 2 {
            f.hooked();
        } else {
            // One more could be the last.
            f.wait_log("is left alone: Discord counts");
            f.stays(&f.root.running());
        }
        assert_eq!((attempts(&f), f.starts().len()), (before + 1, (before < 2) as usize), "{}", f.log());
    }
}

/// The old app was opened without Ruscord on purpose, and later the person
/// turned Phoenix on there.
#[test]
fn a_mark_that_was_handed_on_means_nothing() {
    let mut f = Fake::new("handed-on");
    f.keep(With::Dll);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
    let old = (now - 60_000).to_string();
    for (n, mark) in ["1", &old].into_iter().enumerate() {
        spawn(&f.phoenix().join("Discord.exe"), &[""; 0], None, &[("RUSCORD_WITHOUT", mark.as_ref())]).unwrap();
        f.hooked();
        assert_eq!(f.starts().len(), n + 1, "{}", f.log());
        // Past its first minute, or this would be a crash.
        std::thread::sleep(Duration::from_millis(800));
        f.close();
    }
}

#[test]
fn it_does_not_go_round_in_circles() {
    // Everything waits for this time, so the long one is only for a busy PC.
    let short = circle(4);
    if short.log().contains("running for a while") {
        drop(short);
        let long = circle(30);
        assert!(!long.log().contains("running for a while"), "{}", long.log());
    }
}

/// Ends early if the first Discord wasn't noticed while it was young.
fn circle(young: u64) -> Fake {
    let mut f = Fake::new(&format!("circle-{young}"));
    f.young = Duration::from_secs(young);
    f.keep(With::Lost);
    f.open(&f.root.launcher(), &[]);
    let late = |f: &Fake| f.log().contains("running for a while");
    assert!(wait_for(|| late(&f) || f.starts().len() == 1, PATIENCE), "{}", f.log());
    if late(&f) {
        return f;
    }
    f.wait_log("with Ruscord didn't help");
    f.stays(&f.root.running());
    f.close();
    f.open(&f.root.launcher(), &[]);
    assert!(wait_for(|| f.log().matches("with Ruscord didn't help").count() == 2, PATIENCE), "{}", f.log());
    assert_eq!(f.starts().len(), 1);
    f
}

#[test]
fn one_that_ruscord_does_not_know_or_is_off_for_is_left_alone() {
    for off in [false, true] {
        let mut f = Fake::new(if off { "off" } else { "unknown" });
        if off {
            turn_off(&f.home, "unknown", env!("CARGO_PKG_VERSION")).unwrap();
        }
        f.keep_if(With::Nothing, if off { Ok(()) } else { Err("nothing in it is known".into()) });
        f.open(&f.root.launcher(), &[]);
        f.wait_log(if off { "Ruscord is off for Discord unknown" } else { "nothing in it is known" });
        f.stays(&f.root.running());
        assert_eq!((f.starts().len(), f.root.running().len()), (0, 1));
    }
}

/// The whole program, as it is installed, but in a made-up folder: it finds
/// Discord there, looks at it, and leaves one alone that isn't Discord's.
#[test]
fn a_program_that_is_not_signed_by_discord_is_left_alone() {
    let f = Fake::new("signed");
    std::fs::copy(testee(), &f.program).unwrap();
    std::fs::copy(built_dll(), f.program.with_file_name("ruscord.dll")).unwrap();
    let mut keeper = std::process::Command::new(&f.program).arg("keep").env("LOCALAPPDATA", &f.base).env("RUSCORD_HOME", &f.home).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    f.open(&f.root.launcher(), &[]);
    f.wait_log("is left alone: ");
    assert!(f.log().contains("sign"), "{}", f.log());
    f.stays(&f.root.running());
    assert!(keeper.try_wait().unwrap().is_none());
    keeper.kill().unwrap();
    keeper.wait().unwrap();
}

/// A copy elsewhere, the Electron client, and a Phoenix that isn't turned on.
#[test]
fn other_discords_are_left_alone() {
    let mut f = Fake::new("others");
    let copy = f.base.join("Portable").join("Discord").join("phoenix-2.0.1");
    put(&copy, LONG);
    f.keep(With::Nothing);
    let portable = f.open(&copy.join("Discord.exe"), &[]);
    f.stays(&[portable]);
    let app = f.root.dir.join("app-1.0.1");
    put(&app, LONG);
    let electron = f.open(&app.join("Discord.exe"), &[]);
    f.stays(&[portable, electron]);
    assert_eq!(f.log(), "");
    f.close();
    std::fs::write(f.root.dir.join("launcher_settings.toml"), include_str!("fixtures/launcher_settings/app.toml")).unwrap();
    f.open(&f.phoenix().join("Discord.exe"), &[]);
    f.wait_log("isn't the one that Discord's settings name");
    assert!(f.starts().is_empty());
}

/// Discord's updater goes first, and so does a start that is going on.
#[test]
fn nothing_is_closed_while_discord_is_updated() {
    let mut f = Fake::new("update");
    std::fs::copy(testee(), f.root.updater()).unwrap();
    f.keep(With::Dll);
    // Both read this file, right when they start.
    let told = f.root.dir.join("testee.txt");
    let launcher = std::fs::read(&told).unwrap();
    std::fs::write(&told, LONG).unwrap();
    let updater = f.open(&f.root.updater(), &[]);
    assert!(wait_for(|| !seen(&f.root.dir).is_empty(), PATIENCE));
    std::fs::write(&told, launcher).unwrap();
    let discord = f.open(&f.root.launcher(), &[]);
    assert!(wait_for(|| !seen(&f.phoenix()).is_empty() && !is_running(discord), PATIENCE), "{}", f.log());
    // Time for a mistake.
    f.stays(&f.root.running());
    assert!(is_running(updater) && f.starts().is_empty() && f.root.running().len() == 1, "{discord}: {}", f.log());
    kill(updater);
    f.hooked();
    assert_eq!(f.starts().len(), 1);
}

#[test]
fn there_is_one_until_ruscord_is_gone() {
    let mut f = Fake::new("one");
    f.keep(With::Dll);
    // One more waits for a while, and then there is nothing to do for it.
    bring(Path::new("C:\\no such program"), &f.lock).expect("it runs, so nothing is started");
    assert!(bring(&f.base.join("missing.exe"), &format!("{}-other", f.lock)).is_err(), "there is none, so one is started");
    let ticks = f.ticks.load(Ordering::SeqCst);
    assert!(wait_for(|| f.ticks.load(Ordering::SeqCst) >= ticks + 2, PATIENCE), "it goes on");
    f.installed.store(false, Ordering::SeqCst);
    assert!(wait_for(|| f.keepers[0].is_finished(), PATIENCE));
}

/// The new files are there, and the old program is still running.
#[test]
fn an_update_replaces_the_one_in_the_background() {
    let mut f = Fake::new("replaced");
    f.keep(With::Dll);
    // It looks at once when told, not at the next tick.
    let old = f.program.with_extension("exe.old");
    std::fs::rename(&f.program, &old).unwrap();
    bring(&f.program, &f.lock).unwrap();
    f.stays(&[]);
    assert!(!f.keepers[0].is_finished(), "in the middle of an update");
    std::fs::write(&f.program, "the second one").unwrap();
    let began = Instant::now();
    // It may have looked already, and then this would start that text file.
    let _ = bring(&f.program, &f.lock);
    assert!(wait_for(|| f.keepers[0].is_finished(), PATIENCE), "{}", f.log());
    assert!(began.elapsed() < PATIENCE && f.log().contains("makes way"), "{}", f.log());
    // Its place is free.
    f.keep(With::Dll);
}

/// One start in a thread, which looks after things before there is a `keep`.
/// Returns how often it did.
fn first_start(f: &Fake, minute: Duration) -> (std::thread::JoinHandle<()>, Arc<AtomicU32>) {
    let (root, home, lock, none) = (f.root.clone(), f.home.clone(), f.lock.clone(), f.base.join("none.json"));
    let ticks = Arc::<AtomicU32>::default();
    let mut own = Ticks(f.installed.clone(), ticks.clone(), Arc::default());
    let start = std::thread::spawn(move || {
        let request = Request::parse(&["start".into(), "--".into()]);
        Start { root: &root, home: &home, lock: &lock, request, restart: None, notify: &|_| {}, signed: &|_| true, tied: &|| false, minute, wait: Wait::NONE }.run(|_, _| Ok((built_dll(), none)), &mut own);
    });
    f.hooked();
    assert!(wait_for(|| ticks.load(Ordering::SeqCst) > 0, PATIENCE), "{}", f.log());
    (start, ticks)
}

/// As after an install: that start would stay as long as any Discord runs.
#[test]
fn a_start_hands_over_to_the_one_in_the_background() {
    let mut f = Fake::new("hands-on");
    // Neither looks again by itself while this runs.
    f.look = Duration::from_secs(120);
    let (start, _) = first_start(&f, f.look);
    f.keep_beside(With::Dll, Ok(()));
    f.stays(&f.root.running());
    assert_eq!(f.ticks.load(Ordering::SeqCst), 0, "one of them is enough");
    assert!(!start.is_finished());
    f.quit();
    assert!(wait_for(|| start.is_finished(), PATIENCE), "{}", f.log());
    assert!(wait_for(|| f.ticks.load(Ordering::SeqCst) > 0, PATIENCE), "at once, not at its next look");
}

/// Updates are looked for then. Most of all they are needed when Ruscord can't
/// be used with this Discord, and that start has nothing to stay for.
#[test]
fn the_one_in_the_background_says_that_a_discord_runs() {
    let mut f = Fake::new("says");
    f.keep_if(With::Dll, Err("not known".into()));
    std::thread::sleep(Duration::from_millis(700));
    assert!(f.said.lock().unwrap().is_empty(), "there is none");
    let says = |f: &Fake| {
        assert!(wait_for(|| !f.root.running().is_empty(), PATIENCE), "{}", f.log());
        let pid = f.root.running()[0];
        assert!(wait_for(|| f.said.lock().unwrap().contains(&pid), PATIENCE), "{}", f.log());
        f.close();
        f.said.lock().unwrap().clear();
    };

    let mut own = Ticks(f.installed.clone(), Arc::default(), Arc::default());
    let request = Request::parse(&["start".into(), "--".into()]);
    Start { root: &f.root, home: &f.home, lock: &f.lock, request, restart: None, notify: &|_| {}, signed: &|_| true, tied: &|| false, minute: Duration::from_millis(300), wait: Wait::NONE }.run(|_, _| Err("not known".into()), &mut own);
    assert_eq!((own.1.load(Ordering::SeqCst), own.2.lock().unwrap().len()), (0, 0), "that start is done, and the other one goes on");
    says(&f);

    f.open(&f.root.launcher(), &[]);
    says(&f);
    turn_off(&f.home, "unknown", env!("CARGO_PKG_VERSION")).unwrap();
    f.open(&f.root.launcher(), &[]);
    says(&f);

    f.said.lock().unwrap().clear();
    std::thread::sleep(Duration::from_millis(700));
    assert!(f.said.lock().unwrap().is_empty(), "it was closed");
}

/// Something is there, but doesn't answer.
#[test]
fn a_start_goes_on_if_nobody_takes_over() {
    let f = Fake::new("nobody");
    let (start, ticks) = first_start(&f, Duration::from_millis(300));
    let name: Vec<u16> = format!("{}-keep\0", f.lock).encode_utf16().collect();
    let there = unsafe { windows_sys::Win32::System::Threading::CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    let before = ticks.load(Ordering::SeqCst);
    f.quit();
    assert!(wait_for(|| start.is_finished(), PATIENCE), "{}", f.log());
    assert!(ticks.load(Ordering::SeqCst) >= before + 3, "{} -> {}: it looked twice more", before, ticks.load(Ordering::SeqCst));
    unsafe { windows_sys::Win32::Foundation::CloseHandle(there) };
}

/// Nothing looks all the time: Discord's launcher writes into its folder.
#[test]
fn discords_launcher_is_noticed_at_once() {
    let mut f = Fake::new("folder");
    f.look = Duration::from_secs(600);
    f.keep(With::Dll);
    std::thread::sleep(Duration::from_millis(300));
    match std::env::var_os("RUSCORD_TEST_LAUNCHER") {
        Some(real) => drop(std::fs::copy(real, f.root.launcher()).unwrap()),
        None => std::fs::write(f.root.dir.join("updater_launcher.log"), "selected").unwrap(),
    }
    // Long after the copy, which is a change too.
    std::thread::sleep(Duration::from_secs(6));
    if std::env::var_os("RUSCORD_TEST_LAUNCHER").is_none() {
        std::fs::write(f.root.dir.join("updater_launcher.log"), "selected again").unwrap();
    }
    f.open(&f.root.launcher(), &[]);
    f.hooked();
    assert_eq!(f.starts().len(), 1);
}

/// Discord's own children are called the same.
#[test]
fn a_child_of_discord_is_neither_in_the_way_nor_a_discord() {
    let mut f = Fake::new("child");
    std::fs::write(f.phoenix().join("testee.txt"), "120000 0 Discord.exe child").unwrap();
    let main = f.open(&f.phoenix().join("Discord.exe"), &[]);
    assert!(wait_for(|| f.root.running().len() == 2, PATIENCE));
    f.keep(With::Dll);
    f.hooked();
    assert!(!is_running(main));
    f.wait_log("started again with it");
    f.stays(&f.root.running());
    assert_eq!((f.starts().len(), f.log().matches("is left alone").count()), (1, 0), "{}", f.log());
}
