//! The program behind Discord's shortcuts, autostart entry and links. It
//! starts Phoenix with Ruscord, or hands over to Discord's own launcher.
//!
//! Whatever goes wrong here, Discord starts. Nothing here closes a process.

use std::ffi::{OsStr, OsString};
use std::ops::ControlFlow;
use std::os::windows::ffi::OsStringExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ruscord_scan::status::Status;
use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForInputIdle, WaitForSingleObject};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT};
use windows_sys::Win32::UI::Shell::CommandLineToArgvW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, MessageBoxW, ASFW_ANY, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND,
};

use crate::boot;
use crate::cache::{cached_report_in, home};
use crate::cli::{check_signature, choose_dll};
use crate::discord::{shared_name, Client, DiscordRoot};
use crate::guard;
use crate::hook::{self, Hook, Pace, WITHOUT};
use crate::inject::{spawn, Process};
use crate::install::Install;
use crate::log;
use crate::procs::{ends_with_job, exit_code, final_path, since_1970, windows_of, Proc, Windows};
use crate::restart::{is_handled, is_restart, Announced, Own, Restart};
use crate::watch::{not_unsure, note_unsure, off_for, turn_off, unsure_again, watch, Outcome, EARLY, SIGNED_OUT, UNSURE};
use crate::winver::{file_version, signer, wide, LockedExe, DISCORD_SIGNER};

const RUSCORD: &str = env!("CARGO_PKG_VERSION");

/// Reading a new Discord build takes seconds. Past this, Discord starts
/// without Ruscord rather than not at all.
const SCAN_LIMIT: Duration = Duration::from_secs(20);

/// Tells a build that Phoenix restarts into to wait. Ruscord does that.
const START_AFTER: &str = "PHOENIX_START_AFTER_PARENT";

/// For a Discord that starts without Ruscord for a reason, so that the one in
/// the background leaves it alone. With the time, because whatever that
/// Discord starts later gets it too.
fn on_purpose(meant: bool) -> Vec<(&'static str, OsString)> {
    meant.then(|| (WITHOUT, now().to_string().into())).into_iter().collect()
}

/// In milliseconds since 1970.
fn now() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis())
}

/// There as long as Phoenix with Ruscord was the last Discord. The name begins
/// like the DLL's report, which an uninstall removes.
const WAS_PHOENIX: &str = "status.phoenix";

/// Longer than one start can take, `SCAN_LIMIT` included.
const LOCK_LIMIT: Duration = Duration::from_secs(40);

const NO_DISCORD: &str = "Discord isn't installed. Install it from discord.com, then run this again.";
const CRASHED: &str = "Discord closed unexpectedly, so it was started again without Ruscord.\n\n\
    Ruscord stays off until the next update of Discord or Ruscord. To turn it on again now, open the Ruscord installer and click Repair.";

const PLUGINS_OFF: &str = "Discord closed unexpectedly, so it was started again without Ruscord.\n\n\
    The next time you start Discord, Ruscord is back, with your plugins off for that one time. If this happens again, turn off the plugin you added last.";

const OLD_APP: &str = "Discord went back to its old app by itself. That can happen after a few starts that ended quickly.\n\n\
    Ruscord works only in the new app (Phoenix). To get it back, turn on Phoenix again in Discord's settings and restart Discord.";

const OLD_APP_OR_OFF: &str = "Discord now opens its old app. Either Phoenix was turned off in Discord's settings, or Discord went back by itself after a few starts that ended quickly.\n\n\
    Ruscord works only in the new app (Phoenix). To get it back, turn on Phoenix in Discord's settings and restart Discord.";

const RUNNING: &str = "Discord is already running";
const GOING_ON: &str = "another start is still going on";

/// Whether a start without Ruscord is on purpose. Not if there was only
/// nothing to start: that Discord may be gone when the new one looks for it,
/// and then the new one stays, and should have Ruscord.
fn is_meant(why: &str) -> bool {
    why != RUNNING && why != GOING_ON
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// To Discord's own launcher, and why.
    HandOver(String),
    StartPhoenix { exe: PathBuf, dll: PathBuf, report: PathBuf },
}

/// `checks` gives the DLL and the scan report to use with this Phoenix.
pub fn decide(root: &DiscordRoot, running: &[u32], checks: impl FnOnce(&Install) -> Result<(PathBuf, PathBuf), String>) -> Decision {
    if !running.is_empty() {
        return Decision::HandOver(RUNNING.into());
    }
    if root.selected() != Client::Phoenix {
        return Decision::HandOver("Phoenix isn't turned on".into());
    }
    let Some(install) = root.phoenix() else {
        return Decision::HandOver("no Phoenix was found".into());
    };
    match checks(&install) {
        Ok((dll, report)) => Decision::StartPhoenix { exe: install.exe, dll, report },
        Err(why) => Decision::HandOver(why),
    }
}

/// `start [--autostart] -- <Discord's arguments>`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub autostart: bool,
    /// What Discord's own launcher would have been started with.
    pub discord: Vec<OsString>,
}

impl Request {
    /// Never fails, because Discord has to start.
    pub fn parse(args: &[OsString]) -> Request {
        let split = args.iter().position(|a| a == "--").unwrap_or(args.len());
        Request {
            // Only ahead of the first `--`: what follows can come from a web page.
            autostart: args[..split].iter().any(|a| a == "--autostart"),
            discord: one_link(args.get(split + 1..).unwrap_or_default()),
        }
    }
}

/// Windows puts a clicked link into the command line as it is, so a quote in
/// it ends the argument and starts new ones. All of `--url -- <link>` after
/// the `--` is the link: this makes it one argument again, without any
/// character that could split it further on. Real links have none of those.
fn one_link(args: &[OsString]) -> Vec<OsString> {
    let start = match args {
        [url, dashes, _, ..] if url == "--url" && dashes == "--" => 2,
        [url, _, ..] if url == "--url" => 1,
        _ => return args.to_vec(),
    };
    let link = args[start..].join(OsStr::new(" "));
    let mut safe = String::new();
    for c in link.to_string_lossy().chars() {
        match c {
            '"' | '\\' | ' ' | '\0'..='\x1F' | '\x7F' => safe.push_str(&format!("%{:02X}", c as u32)),
            _ => safe.push(c),
        }
    }
    let mut out = args[..start].to_vec();
    out.push(safe.into());
    out
}

/// The arguments with which Discord's launcher would start Phoenix, or why
/// only the launcher can do what these ask for.
fn phoenix_args(discord: &[OsString]) -> Result<Vec<OsString>, String> {
    let (mut first, mut out) = (Vec::new(), Vec::new());
    let mut args = discord.iter();
    while let Some(a) = args.next() {
        match a.to_str().unwrap_or_default() {
            // It is what is being started. If the settings say otherwise, the
            // launcher gets this argument.
            "--distribution=phoenix" => {}
            // All that follows is for the client.
            "--" => {
                out.push(a.clone());
                out.extend(args.by_ref().cloned());
            }
            "--processStart" if args.next().is_some_and(|exe| exe.eq_ignore_ascii_case("Discord.exe")) => {}
            // The launcher puts this text in front, unquoted, so it can hold
            // several arguments.
            "--process-start-args" | "-a" => first = split(args.next().ok_or("arguments are missing")?),
            option if for_launcher(option) => return Err(format!("{option} is for Discord's launcher")),
            _ => out.push(a.clone()),
        }
    }
    first.extend(out);
    Ok(first)
}

/// Options that make the launcher do something other than start the chosen
/// client, or refuse to start at all.
fn for_launcher(option: &str) -> bool {
    const OPTIONS: &[&str] = &[
        "--distribution", "--processStart", "--processStartAndWait", "--install", "--uninstall", "--download", "--update",
        "--check", "--checkForUpdate", "--updateSelf", "--createShortcut", "--removeShortcut", "--releasify",
    ];
    option.split(['=', ':']).next().is_some_and(|name| OPTIONS.contains(&name))
}

/// `text` as separate arguments, the way a program reads its command line.
pub(crate) fn split(text: &OsStr) -> Vec<OsString> {
    // The first is the program's name, which follows other rules.
    let mut line = OsString::from("x ");
    line.push(text);
    unsafe {
        let mut n = 0;
        let argv = CommandLineToArgvW(wide(&line).as_ptr(), &mut n);
        if argv.is_null() {
            return Vec::new();
        }
        let one = |p: *const u16| OsString::from_wide(std::slice::from_raw_parts(p, (0..).take_while(|i| *p.add(*i) != 0).count()));
        let all = (1..n as usize).map(|i| one(*argv.add(i))).collect();
        LocalFree(argv.cast());
        all
    }
}

/// Held from looking for a running Discord until the new one is up, so that
/// two starts at once don't both start one.
pub(crate) struct Lock(HANDLE);

impl Lock {
    pub(crate) fn take(name: &str, wait: Duration) -> Result<Lock, String> {
        unsafe {
            let h = CreateMutexW(std::ptr::null(), 0, wide(name.as_ref()).as_ptr());
            if h.is_null() {
                return Err(format!("no start lock: {}", std::io::Error::last_os_error()));
            }
            if matches!(WaitForSingleObject(h, wait.as_millis() as u32), WAIT_OBJECT_0 | WAIT_ABANDONED) {
                return Ok(Lock(h));
            }
            CloseHandle(h);
            Err(GOING_ON.into())
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

/// Who starts Discord.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    Here,
    /// Another `ruscord.exe`, which was started with the same arguments.
    Elsewhere,
}

/// What came of a start.
enum Began {
    /// The running Phoenix, when it began, and its version.
    Here(Process, Instant, String),
    /// A new Ruscord has been started, and starts Discord.
    Elsewhere,
    /// A Discord that ran before goes on.
    HandedOver,
}

/// What belongs to a start but needs more than this crate: looking after the
/// shortcuts, and updates. Nothing that goes wrong in here stops Discord.
pub trait Extras {
    /// Before Discord starts, while none runs. The error says why this start
    /// must do without Ruscord.
    fn before(&mut self) -> Result<Next, String> {
        Ok(Next::Here)
    }
    /// Discord has been started, with Ruscord or without.
    fn started(&mut self) {}
    /// Right after the start, then every minute as long as a Discord runs, and
    /// for a while after that. Only in one `ruscord.exe` at a time.
    fn tick(&mut self, _root: &DiscordRoot) {}
    /// A Discord runs, with Ruscord or without. `which` tells it from a later
    /// one. Only the one in the background says so, and at least every minute:
    /// it is the only one that sees every Discord and doesn't end with it.
    fn runs(&mut self, _which: (u32, u64)) {}
    /// Whether Ruscord is still installed. If not, the one in the background ends.
    fn wanted(&self) -> bool {
        true
    }
    /// Discord got through its first minute with Ruscord in it.
    fn healthy(&mut self) {}
    /// It crashed in that minute. `Some` if an update was to blame and has
    /// been taken back: Ruscord then stays on. The text is for the person.
    fn crashed(&mut self) -> Option<String> {
        None
    }
}

impl Extras for () {}

/// One start of Discord.
pub struct Start<'a> {
    pub root: &'a DiscordRoot,
    pub home: &'a Path,
    /// Name of the lock that all starts share.
    pub lock: &'a str,
    pub request: Request,
    /// Set if Discord restarts itself; `request` then says how it is started.
    pub restart: Option<Restart>,
    /// Shows the person a message.
    pub notify: &'a (dyn Fn(&str) + Sync),
    /// Whether an exe has Discord's signature.
    pub signed: &'a (dyn Fn(&LockedExe) -> bool + Sync),
    /// Whether this process may end together with the Discord it closes.
    pub tied: &'a (dyn Fn() -> bool + Sync),
    /// A minute, except in tests.
    pub minute: Duration,
    pub wait: Wait,
}

/// How long a start waits for a running Discord that could be about to end.
#[derive(Debug, Clone, Copy)]
pub struct Wait {
    /// If its windows are hidden. It can also be a Discord in the tray, which
    /// the person wants to see at once.
    pub hidden: Duration,
    /// If it has no windows at all, as only at its end.
    pub none: Duration,
    /// For how long it is watched after it was asked to come to the front.
    pub after: Duration,
}

impl Wait {
    pub const REAL: Wait = Wait { hidden: Duration::from_millis(300), none: Duration::from_secs(5), after: Duration::from_secs(10) };
    pub const NONE: Wait = Wait { hidden: Duration::ZERO, none: Duration::ZERO, after: Duration::ZERO };
}

/// The one `ruscord.exe` that looks after things has the lock, or there would
/// be one more for every click on a shortcut while Discord runs.
pub(crate) struct Turn<'a> {
    pub(crate) lock: &'a str,
    pub(crate) held: Option<Lock>,
}

/// Held by the one that looks after things.
pub(crate) fn stay(lock: &str) -> String {
    format!("{lock}-stay")
}

impl Turn<'_> {
    /// Asks again each time: the one that had it may be gone.
    pub(crate) fn mine(&mut self) -> bool {
        if self.held.is_none() {
            self.held = Lock::take(&stay(self.lock), Duration::ZERO).ok();
        }
        self.held.is_some()
    }
}

/// `tick` every minute until no Discord has run for two of them. Between two
/// looks one can restart, and what it reset last is put right too. Ends sooner
/// once somebody else does that.
fn linger(root: &DiscordRoot, minute: Duration, mut tick: impl FnMut(), mut is_done: impl FnMut() -> bool) {
    let mut quiet = 0;
    while quiet < 2 && !is_done() {
        std::thread::sleep(minute);
        quiet = if root.running().is_empty() { quiet + 1 } else { 0 };
        tick();
    }
}

impl Start<'_> {
    /// Starts Discord, with Ruscord or without, and stays until it has ended.
    /// Without Ruscord too: its entries have to survive that Discord as well.
    ///
    /// `checks` is as in `decide`. It can lock the exe that it checked, so
    /// that this very file is started.
    ///
    /// False if a click on Restart changed nothing: its Discord still runs.
    pub fn run(&self, checks: impl FnOnce(&Install, &mut Option<LockedExe>) -> Result<(PathBuf, PathBuf), String>, extras: &mut dyn Extras) -> bool {
        // For Discord's helper, which never runs from here.
        std::env::remove_var(START_AFTER);
        // From a Discord without Ruscord, through whatever that has started.
        std::env::remove_var(WITHOUT);
        let mut announced = None;
        if let Some(r) = &self.restart {
            let closed = if r.close {
                catch_unwind(AssertUnwindSafe(|| self.closed(r))).unwrap_or_else(|_| {
                    log::append(self.home, "closing Discord to restart it failed inside");
                    self.hand_over();
                    ControlFlow::Break(false)
                })
            } else {
                // First: whoever watches the old Discord asks as soon as that ends.
                ControlFlow::Continue(r.announce())
            };
            match closed {
                ControlFlow::Continue(a) => announced = Some((r, a)),
                ControlFlow::Break(done) => return done,
            }
        }
        let mut lock = None;
        let started = catch_unwind(AssertUnwindSafe(|| self.start_phoenix(checks, extras, &mut lock))).unwrap_or_else(|_| Err("the start failed inside".into()));
        let mut message = None;
        let mut turn = Turn { lock: self.lock, held: None };
        match started {
            Ok(Began::HandedOver) => {
                drop(lock);
                self.guarded(|| extras.started());
            }
            Ok(Began::Elsewhere) => {
                log::append(self.home, "the new Ruscord goes on");
                // Until that has announced the restart too.
                if self.restart.is_some() {
                    std::thread::sleep(Duration::from_secs(1));
                }
                return true;
            }
            Ok(Began::Here(process, began, build)) => {
                drop(lock);
                log::append(self.home, &format!("started Discord {build} with Ruscord (pid {})", process.pid));
                let _ = std::fs::write(self.home.join(WAS_PHOENIX), "");
                self.guarded(|| extras.started());
                message = self.watch(process, began, &build, extras, &mut turn);
            }
            Err(why) => {
                log::append(self.home, &format!("starting Discord without Ruscord: {why}"));
                self.start_original(lock, is_meant(&why));
                message = self.went_back().map(Into::into);
                // Else every later click would be taken for a second one.
                if let Some((_, a)) = announced.take_if(|(r, _)| !r.has_ended()) {
                    a.withdraw();
                }
                self.guarded(|| extras.started());
            }
        }
        std::thread::scope(|s| {
            // Beside the rest, which must not wait for a click.
            if let Some(text) = message {
                s.spawn(move || (self.notify)(&text));
            }
            if turn.mine() {
                self.tick(extras);
                linger(self.root, self.minute, || self.tick(extras), || hook::hand_on(&mut turn));
            }
        });
        true
    }

    /// What to tell if Discord left Phoenix since the last start with Ruscord,
    /// once.
    fn went_back(&self) -> Option<&'static str> {
        if self.root.selected() == Client::Phoenix || std::fs::remove_file(self.home.join(WAS_PHOENIX)).is_err() {
            return None;
        }
        match boot::fell_back(self.root) {
            true => Some(OLD_APP),
            // A restart into the old app is what the person asked for.
            false => self.restart.is_none().then_some(OLD_APP_OR_OFF),
        }
    }

    /// If this Discord, with its program, ended well, its start was no failed one.
    fn take_back(&self, lock: &Lock, (old, exe): &(Proc, PathBuf)) {
        if let (Some(0), Some(life)) = (exit_code(old.handle), old.life()) {
            if !guard::saw_crash(self.home, old.pid, &build_of(exe)) {
                boot::take_back_ended(lock, self.root, self.home, exe, life);
            }
        }
    }

    /// After a click on Restart: closes that Discord. If there is nothing left
    /// to do then, what `run` answers.
    fn closed(&self, r: &Restart) -> ControlFlow<bool, Announced> {
        if (self.tied)() {
            log::append(self.home, "could end together with Discord, so nothing is closed");
            return ControlFlow::Break(false);
        }
        // Before it ends, as whoever watches it asks right then.
        let announced = r.announce();
        if !announced.first {
            log::append(self.home, "that Discord is being restarted already");
            return ControlFlow::Break(true);
        }
        let this = with_program(r.pid);
        match r.close_discord() {
            Ok(true) => {
                log::append(self.home, "closed Discord to restart it");
                // Also if nobody watched it.
                guard::no_crash(self.home, r.pid, &build_of(&r.exe));
                // Discord would take this end for a failed start.
                if let Some((life, exe)) = this.and_then(|(p, exe)| Some((p.life()?, exe))) {
                    match Lock::take(self.lock, LOCK_LIMIT) {
                        Ok(lock) => boot::take_back(&lock, self.root, self.home, &exe, life),
                        Err(e) => log::append(self.home, &e),
                    }
                }
                ControlFlow::Continue(announced)
            }
            Ok(false) if self.root.running().is_empty() => ControlFlow::Continue(announced),
            Ok(false) => {
                log::append(self.home, "the Discord to restart is gone, and another one runs");
                ControlFlow::Break(true)
            }
            Err(e) => {
                log::append(self.home, &format!("could not close Discord to restart it: {e}"));
                // It still runs.
                self.hand_over_as(false);
                ControlFlow::Break(false)
            }
        }
    }

    /// Until Phoenix ends. After a crash in its first minute it is started
    /// again without Ruscord, and the text to show is returned.
    fn watch(&self, process: Process, began: Instant, build: &str, extras: &mut dyn Extras, turn: &mut Turn) -> Option<String> {
        let mut told = false;
        if turn.mine() {
            self.tick(extras);
        }
        let this = with_program(process.pid);
        // Without it, an end without an error may still have been a crash.
        let is_shown = || windows_of(&[process.pid]) == Windows::Shown && this.as_ref().and_then(|(p, _)| p.life()).is_none_or(|l| boot::note_shown(self.root, self.home, l));
        let (end, code) = watch(self.minute, began, process.handle, is_shown, || {
            if turn.mine() {
                self.tick(extras);
            }
            if !told && began.elapsed() >= self.minute {
                told = true;
                boot::not_quick(self.home);
                not_unsure(self.home, build, RUSCORD);
                if Status::read(self.home).is_some_and(|s| s.loaded) {
                    self.guarded(|| extras.healthy());
                }
            }
        });
        if !told && end == Outcome::Healthy {
            boot::not_quick(self.home);
        }
        // Before the note of a crash goes.
        if let Some((exe, life)) = this.as_ref().and_then(|(p, exe)| Some((exe, p.life()?))).filter(|_| code == Some(0)) {
            if !guard::saw_crash(self.home, process.pid, build) {
                boot::note_end(self.root, self.home, exe, life);
                // If another start has the lock, that one reads the note.
                if let Ok(lock) = Lock::take(self.lock, Duration::from_secs(1)) {
                    boot::take_back_ended(&lock, self.root, self.home, exe, life);
                }
            }
        }
        let handled = is_handled(&process);
        // At any time, also long after the first minute.
        if handled || matches!(code, Some(0 | SIGNED_OUT)) {
            if guard::no_crash(self.home, process.pid, build) {
                // It isn't proven that Discord never ends a crash like that.
                log::append(self.home, &format!("Discord ended with code {}, which is no crash, but the DLL had seen a crash", code.unwrap_or(0)));
            }
        }
        let code = match end {
            Outcome::CrashedEarly(code) if !handled => code,
            _ => {
                not_unsure(self.home, build, RUSCORD);
                if handled {
                    log::append(self.home, "Discord restarts itself");
                }
                return None;
            }
        };
        if code == UNSURE && !guard::saw_crash(self.home, process.pid, build) && !unsure_again(self.home, build, RUSCORD) {
            guard::no_crash(self.home, process.pid, build);
            log::append(self.home, &format!("Discord {build} ended with code {code} in its first minute; starting it without Ruscord this once"));
            self.hand_over();
            return None;
        }
        log::append(self.home, &format!("Discord {build} crashed in its first minute ({code:#x}); starting it without Ruscord"));
        let back = self.guarded(|| extras.crashed());
        // One consequence for one crash, the smallest that helps.
        if back.is_none() && guard::plugins_crashed(self.home, process.pid, build) {
            log::append(self.home, "plugins ran, so they stay off for the next start");
            // If that one ends like this too, it is not the plugins.
            if code == UNSURE {
                let _ = note_unsure(self.home, build, RUSCORD);
            }
            self.hand_over();
            return Some(PLUGINS_OFF.into());
        }
        guard::no_crash(self.home, process.pid, build);
        if back.is_none() {
            if let Err(e) = turn_off(self.home, build, RUSCORD) {
                log::append(self.home, &format!("could not turn Ruscord off for this Discord: {e}"));
            }
        }
        self.hand_over();
        Some(back.unwrap_or_else(|| CRASHED.into()))
    }

    fn tick(&self, extras: &mut dyn Extras) {
        self.guarded(|| extras.tick(self.root));
    }

    /// Nothing that depends on Ruscord may cost the person a started or a
    /// watched Discord.
    fn guarded<T: Default>(&self, f: impl FnOnce() -> T) -> T {
        catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
            log::append(self.home, "something beside the start of Discord failed");
            T::default()
        })
    }

    /// Starts Phoenix, or says why not. `lock` stays with the caller, who may
    /// have to start Discord another way.
    fn start_phoenix(&self, checks: impl FnOnce(&Install, &mut Option<LockedExe>) -> Result<(PathBuf, PathBuf), String>, extras: &mut dyn Extras, lock: &mut Option<Lock>) -> Result<Began, String> {
        // Held until the next one starts, or nobody could tell how they ended.
        let mut old: Vec<(Proc, PathBuf)> = Vec::new();
        if let Some(restart) = &self.restart {
            old.extend(with_program(restart.pid).filter(|(p, _)| p.began().map(since_1970) == Some(restart.began())));
            restart.for_launcher().ok_or("an unknown kind of restart")?;
            // Before anything can fail, or Discord would start too soon.
            restart.wait(self.root, restart.quit_limit())?;
        }
        let args = phoenix_args(&self.request.discord)?;
        *lock = Some(Lock::take(self.lock, LOCK_LIMIT)?);
        let running = self.root.running();
        old.extend(running.iter().filter_map(|p| with_program(*p)));
        let could_start = self.restart.is_none() && self.root.selected() == Client::Phoenix;
        if could_start && !running.is_empty() && !self.is_ending(&running) {
            log::append(self.home, &format!("starting Discord without Ruscord: {RUNNING}"));
            // Whatever else is to start need not wait for this.
            *lock = None;
            let launcher = self.hand_over_as(false);
            if !self.ends_after_all(&running, launcher) {
                return Ok(Began::HandedOver);
            }
            log::append(self.home, "that Discord has ended, so a new one is started");
            *lock = Some(Lock::take(self.lock, LOCK_LIMIT)?);
        }
        // Now the files of an update can be put in place, and only now.
        if self.root.running().is_empty() {
            if let Some(lock) = lock {
                old.iter().for_each(|p| self.take_back(lock, p));
                boot::take_back_noted(lock, self.root, self.home);
            }
            if let Next::Elsewhere = extras.before()? {
                return Ok(Began::Elsewhere);
            }
        }
        let mut exe_lock = None;
        let (exe, dll, report) = match decide(self.root, &self.root.running(), |i| match &self.restart {
            Some(r) if !r.wants(i) => Err("Discord restarts into another build".into()),
            _ => checks(i, &mut exe_lock),
        }) {
            Decision::HandOver(why) => return Err(why),
            Decision::StartPhoenix { exe, dll, report } => (exe, dll, report),
        };
        // Whoever waits for the new status must not find the old one.
        let _ = std::fs::remove_file(Status::file(self.home));
        // Phoenix gets this from Discord's launcher as well.
        let now = now().to_string();
        let env = [
            ("DISCORD_LAUNCHER_INVOKED_AT_MS", now.as_ref()),
            ("RUSCORD_REPORT", report.as_os_str()),
            ("RUSCORD_HOME", self.home.as_os_str()),
        ];
        // The DLL's minute begins now as well, not once Discord is up.
        let began = Instant::now();
        let process = spawn(&exe, &args, Some(&dll), &env)?;
        // Discord's updater has to be able to replace it.
        drop(exe_lock);
        // Until it is up, a second Discord would not notice it and could take
        // its place, without Ruscord.
        unsafe { WaitForInputIdle(process.handle, 10_000) };
        Ok(Began::Here(process, began, build_of(&exe)))
    }

    /// Whether the Discord that runs is on its way out, and gone now. One that
    /// can be seen goes on, and the person wants it in front at once.
    fn is_ending(&self, running: &[u32]) -> bool {
        // Held, so that their pids still mean them.
        let all: Vec<_> = running.iter().filter_map(|p| Proc::open(*p)).collect();
        let began = Instant::now();
        loop {
            if all.iter().all(|p| unsafe { WaitForSingleObject(p.handle, 0) == WAIT_OBJECT_0 }) {
                return self.root.running().is_empty();
            }
            let limit = match windows_of(running) {
                Windows::Shown => return false,
                Windows::Hidden => self.wait.hidden,
                Windows::None => self.wait.none,
            };
            if began.elapsed() >= limit {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Whether the Discord that was asked to come to the front ended instead,
    /// and `launcher` has brought no other. Not if the person quits it later.
    fn ends_after_all(&self, running: &[u32], launcher: Option<Process>) -> bool {
        let began = Instant::now();
        let was_shown = windows_of(running) == Windows::Shown;
        while began.elapsed() < self.wait.after {
            // Asked first: what it started is there before it ends.
            let done = launcher.as_ref().is_none_or(|l| unsafe { WaitForSingleObject(l.handle, 0) == WAIT_OBJECT_0 });
            let now = self.root.running();
            if now.is_empty() && done {
                return true;
            }
            // It has come to the front. If it was there before, it may only be
            // about to close its window.
            if (!was_shown || began.elapsed() >= self.wait.after / 5) && windows_of(&now) == Windows::Shown {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    /// What Discord wanted to run when it restarted, else `hand_over`.
    fn start_original(&self, lock: Option<Lock>, meant: bool) {
        if let Some(r) = &self.restart {
            // Until that Discord is up, or a click now would start a second one.
            let lock = lock.or_else(|| Lock::take(self.lock, Duration::ZERO).ok());
            // With another Discord there already, or on its way, its own command would start
            // a second one, or replace that one.
            let too_late = lock.is_none() || r.has_ended() && !self.root.running().is_empty();
            if !too_late {
                match self.own_way(r, meant) {
                    Ok(started) if self.comes_up(&started) => return,
                    Ok(_) => log::append(self.home, "no Discord came of its own way to restart"),
                    Err(e) => log::append(self.home, &format!("could not restart Discord its own way: {e}")),
                }
            }
        }
        self.hand_over_as(meant);
    }

    fn own_way(&self, r: &Restart, meant: bool) -> Result<Process, String> {
        let own = r.own_way(self.root);
        let mark = on_purpose(meant && (matches!(own, Own::Phoenix(..)) || self.chosen(self.root) == Client::Phoenix));
        let env: Vec<_> = mark.iter().map(|(n, v)| (*n, v.as_os_str())).collect();
        match own {
            Own::Command(args) => spawn(&r.exe, &args, None, &env),
            Own::Phoenix(build, args) => {
                // Held, so that the very file that was checked is started.
                let exe = LockedExe::open(&build.exe)?;
                if !(self.signed)(&exe) {
                    return Err(format!("{} is not signed by Discord", build.exe.display()));
                }
                spawn(&build.exe, &args, None, &env)
            }
            Own::Nothing => Err("it works only for Discord itself".into()),
        }
    }

    /// Whether a Discord runs shortly after this start. It can be one that
    /// `started`, like Discord's launcher, has started and left behind.
    fn comes_up(&self, started: &Process) -> bool {
        let ended = |ms| unsafe { WaitForSingleObject(started.handle, ms) == WAIT_OBJECT_0 };
        let runs = || !self.root.running().is_empty();
        // A program that is of no use ends sooner.
        ended(5_000);
        // The launcher can wait for a Discord that is still ending.
        for _ in 0..75 {
            if runs() {
                return true;
            }
            if ended(200) {
                break;
            }
        }
        for _ in 0..20 {
            if runs() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        // Whatever it still does, one more start could make a second Discord.
        !ended(0)
    }

    /// As in Discord's launcher: an argument counts more than the settings.
    fn chosen(&self, root: &DiscordRoot) -> Client {
        let own = self.request.discord.iter().take_while(|a| *a != "--");
        match own.filter_map(|a| a.to_str()?.strip_prefix("--distribution=")).next() {
            Some("phoenix") => Client::Phoenix,
            Some(_) => Client::Electron,
            None => root.selected(),
        }
    }

    /// What would have happened without Ruscord. If Discord runs already, its
    /// launcher only brings it to the front.
    pub(crate) fn hand_over(&self) {
        self.hand_over_as(true);
    }

    /// `meant`: that Discord is to stay without Ruscord. The program that was
    /// started, if any.
    fn hand_over_as(&self, meant: bool) -> Option<Process> {
        // We were started by the person's click; Discord may use that to come
        // to the front.
        unsafe { AllowSetForegroundWindow(ASFW_ANY) };
        // The Electron client may turn into Phoenix later, which should have Ruscord.
        let env = on_purpose(meant && self.chosen(self.root) == Client::Phoenix);
        let env: Vec<_> = env.iter().map(|(n, v)| (*n, v.as_os_str())).collect();
        let start = |exe: PathBuf, args: &[OsString], env: &[_]| spawn(&exe, args, None, env).map_err(|e| format!("could not start {}: {e}", exe.display()));
        // Discord's updater may just be replacing it.
        for again in [true, true, true, false] {
            match start(self.root.launcher(), &self.request.discord, &env) {
                Ok(p) => return Some(p),
                Err(_) if again => std::thread::sleep(Duration::from_secs(1)),
                Err(e) => log::append(self.home, &e),
            }
        }
        // The launcher would start the client that the person chose, so Phoenix
        // must not turn into Electron here.
        if let Some(phoenix) = Some(self.root).filter(|r| self.chosen(r) == Client::Phoenix).and_then(DiscordRoot::phoenix) {
            let args = phoenix_args(&self.request.discord).unwrap_or_else(|e| {
                log::append(self.home, &format!("starting Phoenix without arguments: {e}"));
                Vec::new()
            });
            match start(phoenix.exe, &args, &env) {
                Ok(p) => return Some(p),
                Err(e) => log::append(self.home, &e),
            }
        }
        // It always starts Electron. Better that, without the link, than none.
        let own = ["--processStart".into(), "Discord.exe".into()];
        start(self.root.updater(), &own, &[]).map_err(|e| log::append(self.home, &e)).ok()
    }
}

/// Nothing says the program of one that has ended.
fn with_program(pid: u32) -> Option<(Proc, PathBuf)> {
    let p = Proc::open(pid)?;
    let exe = final_path(&p.image()?);
    Some((p, exe))
}

fn build_of(exe: &Path) -> String {
    file_version(exe).unwrap_or_else(|| "unknown".into())
}

/// Whether this Phoenix can be started with Ruscord. `late` gets a scan that
/// took too long and still goes on.
fn checks(home: &Path, dll: &Path, install: &Install, lock: &mut Option<LockedExe>, late: &mut Option<JoinHandle<()>>) -> Result<(PathBuf, PathBuf), String> {
    let build = build_of(&install.exe);
    if off_for(home, &build, RUSCORD) {
        return Err(format!("it is off for Discord {build}, which crashed with it"));
    }
    usable(home, dll, install, lock, late)
}

/// `checks`, whether Ruscord was turned off or not.
fn usable(home: &Path, dll: &Path, install: &Install, lock: &mut Option<LockedExe>, late: &mut Option<JoinHandle<()>>) -> Result<(PathBuf, PathBuf), String> {
    let exe = lock.insert(LockedExe::open(&install.exe)?);
    check_signature(&install.exe, signer(exe).as_deref(), false).map_err(|e| e.message)?;
    let (h, e) = (home.to_path_buf(), install.exe.clone());
    let (report_path, report) = in_time(SCAN_LIMIT, late, move || cached_report_in(&h, &e, file_version(&e)))??;
    match choose_dll(false, dll, dll.is_file(), &report).map_err(|e| e.message)? {
        (Some(dll), _) => Ok((dll, report_path)),
        (None, note) => Err(note.unwrap_or_default()),
    }
}

/// The result of `f`, unless it panics or takes too long; it then goes on in
/// `late`.
fn in_time<T: Send + 'static>(limit: Duration, late: &mut Option<JoinHandle<()>>, f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    let (send, receive) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let _ = send.send(f());
    });
    receive.recv_timeout(limit).map_err(|e| {
        *late = Some(thread);
        format!("reading Discord's program failed: {e}")
    })
}

/// Lets the programs started next come to the front. Windows allows that only
/// after the person did something here, and an empty input counts.
fn allow_to_the_front() {
    unsafe {
        let nothing: INPUT = std::mem::zeroed();
        SendInput(1, &nothing, std::mem::size_of::<INPUT>() as i32);
        AllowSetForegroundWindow(ASFW_ANY);
    }
}

fn message(text: &str) {
    let (text, title) = (wide(text.as_ref()), wide("Ruscord".as_ref()));
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND) };
}

/// `ruscord.exe` (`start …`, or `restart …` from ruscord.dll), with the arguments after the program's name.
pub fn run(args: &[OsString]) -> ExitCode {
    run_with(args, &mut ())
}

/// What all starts of one Discord share, see `shared_name`.
pub const LOCK: &str = r"Local\Ruscord-start";

fn lock_of(root: &DiscordRoot) -> String {
    shared_name(LOCK, &root.dir)
}

/// `ruscord.exe keep`: looks after Discord's entries, and brings back a
/// Discord that was opened past them, until Ruscord is uninstalled.
pub fn look_after(extras: &mut dyn Extras) {
    std::env::remove_var(WITHOUT);
    let Some(root) = DiscordRoot::find_patiently() else { return };
    let lock = lock_of(&root);
    let (home, here) = (home(), std::env::current_exe().unwrap_or_default());
    // Not a folder of Discord's, as in `run_with`.
    let _ = here.parent().map(std::env::set_current_dir);
    let usable = {
        let (home, dll) = (home.clone(), here.with_file_name("ruscord.dll"));
        move |install: &Install| {
            let mut late = None;
            let found = usable(&home, &dll, install, &mut None, &mut late).map(|_| ());
            if let Some(scan) = late {
                let _ = scan.join();
            }
            found
        }
    };
    let again = |args: Vec<OsString>| {
        allow_to_the_front();
        let all: Vec<OsString> = ["start".into(), "--".into()].into_iter().chain(args.iter().cloned()).collect();
        if let Err(e) = spawn(&here, &all, None, &[]) {
            log::append(&home, &format!("ruscord.exe did not start, so Discord starts without it: {e}"));
            let request = Request { autostart: true, discord: args };
            Start { root: &root, home: &home, lock: &lock, request, restart: None, notify: &message, signed: &|_| false, tied: &|| false, minute: EARLY, wait: Wait::REAL }.hand_over();
        }
    };
    Hook { root: &root, home: &home, lock: &lock, program: &here, usable: std::sync::Arc::new(usable), start: &again, pace: Pace::REAL }.run(extras);
}

/// Makes sure that the installed `ruscord.exe` runs in the background, for the
/// Discord in this folder.
pub fn bring_keeper(program: &Path, discord: &Path) -> Result<(), String> {
    hook::bring(program, &shared_name(LOCK, discord))
}

/// `run`, with something to do beside it.
pub fn run_with(args: &[OsString], extras: &mut dyn Extras) -> ExitCode {
    let mut request = Request::parse(args);
    let home = home();
    let Some(root) = DiscordRoot::find_patiently() else {
        log::append(&home, "Discord isn't installed");
        if !request.autostart {
            message(NO_DISCORD);
        }
        return ExitCode::FAILURE;
    };
    let restart = Restart::parse(args, &root);
    if restart.is_none() && args.first().is_some_and(|a| a == "restart-now") {
        // Discord still runs, and nothing says which one was meant.
        log::append(&home, "a restart that makes no sense");
        return ExitCode::FAILURE;
    }
    if is_restart(args) {
        // Never the program's path as an argument, whatever this was.
        request.discord = one_link(&restart.as_ref().and_then(Restart::for_launcher).unwrap_or_default());
    }
    let here = std::env::current_exe().unwrap_or_default();
    // Shortcuts start us in a folder of Discord's, which its updater could
    // not remove as long as we are in it.
    let _ = here.parent().map(std::env::set_current_dir);
    let start = Start { root: &root, home: &home, lock: &lock_of(&root), request, restart, notify: &message, signed: &|exe| signer(exe).as_deref() == Some(DISCORD_SIGNER), tied: &ends_with_job, minute: EARLY, wait: Wait::REAL };
    let mut late = None;
    let done = start.run(|install, lock| checks(&home, &here.with_file_name("ruscord.dll"), install, lock, &mut late), extras);
    // Discord is up. Its scan gets saved at the end, so the next start has it.
    if let Some(scan) = late {
        let _ = scan.join();
    }
    if done { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testdir::{tempdir, TestDir};

    fn root(choice: &str) -> (TestDir, DiscordRoot) {
        let d = tempdir();
        std::fs::create_dir_all(d.path().join("phoenix-2.0.1")).unwrap();
        std::fs::write(d.path().join("Discord.exe"), "").unwrap();
        std::fs::write(d.path().join(r"phoenix-2.0.1\Discord.exe"), "").unwrap();
        std::fs::write(d.path().join("launcher_settings.toml"), choice).unwrap();
        let root = DiscordRoot::at(d.path()).unwrap();
        (d, root)
    }

    const PHOENIX: &str = include_str!("../tests/fixtures/launcher_settings/phoenix.toml");
    const APP: &str = include_str!("../tests/fixtures/launcher_settings/app.toml");

    fn strings(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    fn why(d: Decision) -> String {
        let Decision::HandOver(why) = d else { panic!("{d:?}") };
        why
    }

    #[test]
    fn running_discord_hands_over() {
        let (_d, root) = root(PHOENIX);
        assert!(why(decide(&root, &[7], |_| panic!("no need to check"))).contains("running"));
    }

    #[test]
    fn only_what_is_meant_stays_without_ruscord() {
        let (_d, root) = root(PHOENIX);
        assert!(!is_meant(&why(decide(&root, &[7], |_| panic!()))));
        let name = format!(r"Local\RuscordTest-{}-meant", std::process::id());
        let _held = Lock::take(&name, Duration::ZERO).unwrap();
        // A lock is held by a thread.
        let e = std::thread::spawn(move || Lock::take(&name, Duration::ZERO).err()).join().unwrap();
        assert!(!is_meant(&e.unwrap()));
        assert!(is_meant("Discord crashed with it"));
    }

    #[test]
    fn electron_choice_hands_over() {
        for choice in [APP, "", "something new"] {
            let (_d, root) = root(choice);
            assert!(why(decide(&root, &[], |_| panic!("no need to check"))).contains("Phoenix isn't turned on"));
        }
    }

    #[test]
    fn missing_phoenix_hands_over() {
        let (d, root) = root(PHOENIX);
        std::fs::remove_dir_all(d.path().join("phoenix-2.0.1")).unwrap();
        assert!(why(decide(&root, &[], |_| panic!("nothing to check"))).contains("no Phoenix"));
    }

    #[test]
    fn failed_checks_hand_over_with_reason() {
        let (_d, root) = root(PHOENIX);
        assert_eq!(decide(&root, &[], |_| Err("not signed".into())), Decision::HandOver("not signed".into()));
    }

    #[test]
    fn phoenix_choice_starts_phoenix() {
        let (d, root) = root(PHOENIX);
        let exe = d.path().join(r"phoenix-2.0.1\Discord.exe");
        let decision = decide(&root, &[], |i| {
            assert_eq!(i.exe, exe);
            Ok(("r.dll".into(), "r.json".into()))
        });
        assert_eq!(decision, Decision::StartPhoenix { exe, dll: "r.dll".into(), report: "r.json".into() });
    }

    #[test]
    fn an_unsigned_or_crashing_phoenix_fails_the_checks() {
        let (d, root) = root(PHOENIX);
        let (home, dll, install) = (d.path().join("home"), d.path().join("ruscord.dll"), root.phoenix().unwrap());
        let check = || checks(&home, &dll, &install, &mut None, &mut None).unwrap_err();
        assert!(check().contains("signature"), "{}", check());
        turn_off(&home, "unknown", RUSCORD).unwrap();
        assert!(check().contains("crashed"), "{}", check());
    }

    #[test]
    fn a_slow_or_failing_scan_does_not_hold_up_discord() {
        let mut late = None;
        assert_eq!(in_time(Duration::from_secs(5), &mut late, || 7), Ok(7));
        assert!(late.is_none());
        assert!(in_time::<()>(Duration::from_secs(5), &mut late, || panic!("on purpose")).is_err());
        let (send, done) = std::sync::mpsc::channel();
        let slow = move || {
            std::thread::sleep(Duration::from_millis(500));
            send.send(()).unwrap();
        };
        assert!(in_time(Duration::from_millis(50), &mut late, slow).is_err());
        assert!(done.try_recv().is_err(), "waited for it");
        late.unwrap().join().unwrap();
        assert!(done.try_recv().is_ok(), "it was not finished");
    }

    #[test]
    fn requests_are_read_whatever_they_look_like() {
        let parse = |v: &[&str]| {
            let r = Request::parse(&strings(v));
            (r.autostart, r.discord)
        };
        assert_eq!(parse(&["start", "--autostart", "--", "--processStart", "Discord.exe"]), (true, strings(&["--processStart", "Discord.exe"])));
        assert_eq!(parse(&["start", "--", "--", "a"]), (false, strings(&["--", "a"])));
        for nothing in [&[][..], &["start"], &["start", "--"], &["--what", "ever"]] {
            assert_eq!(parse(nothing), (false, vec![]), "{nothing:?}");
        }
    }

    #[test]
    fn a_link_never_becomes_an_option() {
        let link = |rest: &[&str]| {
            let r = Request::parse(&strings(&[&["start", "--", "--url", "--"], rest].concat()));
            assert!(!r.autostart);
            assert_eq!(r.discord[..2], strings(&["--url", "--"]));
            assert_eq!(r.discord.len(), 3, "{:?}", r.discord);
            assert_eq!(phoenix_args(&r.discord), Ok(r.discord.clone()));
            r.discord[2].to_string_lossy().into_owned()
        };
        assert_eq!(link(&["discord://-/channels/@me?a=b&c=%20#ä"]), "discord://-/channels/@me?a=b&c=%20#ä");
        assert_eq!(link(&["discord://a", "--autostart", "--", "--url", "b"]), "discord://a%20--autostart%20--%20--url%20b");
        assert_eq!(link(&["discord://a\" \\\n"]), "discord://a%22%20%5C%0A");
    }

    #[test]
    fn phoenix_gets_what_discords_launcher_would_give_it() {
        let given = |v: &[&str]| phoenix_args(&strings(v));
        for (args, expected) in [
            (&[][..], &[][..]),
            (&["--processStart", "Discord.exe"], &[]),
            (&["--x", "--processStart", "discord.exe", "--process-start-args", r#"--start-minimized "a b""#], &["--start-minimized", "a b", "--x"]),
            (&["-a", ""], &[]),
            (&["--url", "--", "--processStart"], &["--url", "--", "--processStart"]),
        ] {
            assert_eq!(given(args), Ok(strings(expected)), "{args:?}");
        }
        for args in [
            &["--processStart"][..], &["--processStart", "Other.exe"], &["--processStartAndWait", "Discord.exe"], &["-a"],
            &["--distribution=app"], &["--uninstall"], &["--update:x"],
        ] {
            assert!(given(args).is_err(), "{args:?}");
        }
    }
}
