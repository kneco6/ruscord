//! `ruscord.exe keep`: runs in the background as long as Ruscord is installed.
//! A Phoenix that was opened past Ruscord, whatever did that, is closed while
//! it is still starting, and started again the normal way.
//!
//! Better one Discord without Ruscord than one closed by mistake: whatever is
//! in doubt is left alone.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::FileSystem::{
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
};
use windows_sys::Win32::System::Threading::{CreateEventW, OpenMutexW, SetEvent, WaitForMultipleObjects, SYNCHRONIZATION_SYNCHRONIZE};

use crate::boot;
use crate::discord::{is_client, Client, DiscordRoot};
use crate::install::Install;
use crate::log;
use crate::procs::{self, close_exactly, exit_code, final_path, in_folder, since_1970, Listed, Proc};
use crate::start::{split, Extras, Lock, stay, Turn};
use crate::watch::off_for;
use crate::winver::{file_version, wide};

/// What `ruscord.exe` is told to be the one in the background.
pub const KEEP: &str = "keep";

/// Set for a Discord that is meant to run without Ruscord, to the time when it
/// was started. Everything that one starts gets it too, even a Phoenix that
/// the person turns on much later: for that it means nothing.
pub(crate) const WITHOUT: &str = "RUSCORD_WITHOUT";

/// Discord's launcher may wait 10 s before it starts Discord.
const MARKED: Duration = Duration::from_secs(30);

/// The arguments of the shortcut "Discord (without Ruscord)". Discord's
/// launcher puts the spaces into the command line of Phoenix, where they mean
/// nothing to it. That works without `ruscord.exe`, for which this is meant.
pub const WITHOUT_ARGS: &str = "--process-start-args \"        \"";
const SPACES: usize = 8;

/// Its place in the environment of a Phoenix: when Discord's launcher ran.
const LAUNCHED: &str = "DISCORD_LAUNCHER_INVOKED_AT_MS";

/// How long after a Discord without Ruscord the next one can be its restart.
const RESTART: Duration = Duration::from_secs(90);

/// For how long there are looks every `soon` after something happened.
const BUSY: Duration = Duration::from_secs(5);

/// How long one in the background waits for the one before it to end.
const GIVE_WAY: Duration = Duration::from_secs(10);

const DYING: Duration = Duration::from_secs(5);

/// How long the one in the background may need to notice that it is its turn.
const TAKES_OVER: Duration = Duration::from_secs(5);

/// How often things are done. The tests are quicker.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    pub minute: Duration,
    /// Between two looks, while no Discord runs. There are none while one does.
    pub look: Duration,
    /// The same once a Discord is about to start.
    pub soon: Duration,
    /// Only a Discord younger than this is closed: nobody is in a call yet.
    pub young: Duration,
}

impl Pace {
    pub const REAL: Pace = Pace { minute: Duration::from_secs(60), look: Duration::from_secs(1), soon: Duration::from_millis(100), young: Duration::from_secs(5) };
}

pub type Usable = Arc<dyn Fn(&Install) -> Result<(), String> + Send + Sync>;

pub struct Hook<'a> {
    pub root: &'a DiscordRoot,
    pub home: &'a Path,
    /// Name of the lock that all starts share.
    pub lock: &'a str,
    /// The installed `ruscord.exe`.
    pub program: &'a Path,
    /// Whether Ruscord can be used with this Phoenix: signed, and known. Takes
    /// seconds, so it is asked before it matters.
    pub usable: Usable,
    /// Starts Discord with Ruscord, with these arguments. Must start it in any
    /// case, as it was just closed.
    pub start: &'a dyn Fn(Vec<OsString>),
    pub pace: Pace,
}

/// What is known about one running Phoenix.
#[derive(Debug, Clone)]
struct Facts {
    age: Duration,
    /// `None` if it can't be read (yet).
    told: Option<Told>,
    /// Whether ruscord.dll is in it. `None` as above.
    dll: Option<bool>,
    /// Started by a client of this Discord that isn't about to restart it.
    child: bool,
    /// Started by a `ruscord.exe`.
    ours: bool,
    /// Another client of this Discord runs: this one will only bring that to
    /// the front.
    others: bool,
    updater: bool,
    /// It has ended meanwhile.
    ended: bool,
    /// Another start is going on.
    busy: bool,
    /// It is the one that Discord would start, and Phoenix is turned on.
    chosen: bool,
    /// Which attempt in a row it is, as Discord counts them.
    attempt: u64,
    /// The one before was without Ruscord on purpose, and has just ended.
    after_without: bool,
    /// One was started again, and has not been seen with Ruscord since.
    tried: bool,
    /// `None` while that is being found out.
    usable: Option<Result<(), String>>,
}

/// What a process was started with.
#[derive(Debug, Clone, Default, PartialEq)]
struct Told {
    args: Vec<OsString>,
    without: bool,
    /// Discord's launcher has started it, just before it began.
    launched: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum Verdict {
    Act,
    /// Look again soon.
    Wait,
    Hooked,
    /// On purpose.
    Without,
    /// One of Discord's other processes, which only looks like it.
    Helper,
    Leave(String),
}

/// Not the Discord that a person opens, or one with a special task.
fn is_special(args: &[OsString]) -> bool {
    let own = args.iter().take_while(|a| *a != "--");
    own.filter_map(|a| a.to_str()).any(|a| {
        ["--phoenix-", "--type", "--multi-instance", "--bench", "--diag-dump", "--print-", "--logout"].iter().any(|s| a.starts_with(s))
            || a.starts_with("--") && a.contains("self-test")
    })
}

fn judge(f: &Facts, young: Duration) -> Verdict {
    let is_young = f.age < young;
    let leave = |why: &str| Verdict::Leave(why.into());
    let Some(told) = &f.told else {
        // One that is just ending can't be read.
        let why = if f.others || f.ended { "" } else { "it can't be read" };
        return if is_young { Verdict::Wait } else { leave(why) };
    };
    if f.child || is_special(&told.args) {
        return Verdict::Helper;
    }
    if f.dll == Some(true) {
        return Verdict::Hooked;
    }
    if told.without || f.after_without && !told.launched {
        return Verdict::Without;
    }
    if !is_young {
        // It only brings the other one to the front, and ends.
        return leave(match (f.others, f.tried) {
            (true, _) => "",
            (_, true) => "starting it again with Ruscord didn't help",
            _ => "it has been running for a while",
        });
    }
    if !f.chosen {
        return leave("it isn't the one that Discord's settings name");
    }
    if f.attempt + 1 >= boot::LAST {
        return leave("Discord counts several failed starts, and closing this one could be one more");
    }
    // The one that was started again may still be loading ruscord.dll.
    if f.ours || f.others || f.updater || f.busy || f.tried || f.dll.is_none() {
        return Verdict::Wait;
    }
    match &f.usable {
        None => Verdict::Wait,
        Some(Err(why)) => leave(why),
        Some(Ok(())) => Verdict::Act,
    }
}

/// A running client of this Discord.
struct Running {
    process: Proc,
    parent: u32,
    began: u64,
    image: PathBuf,
    electron: bool,
}

impl Running {
    fn key(&self) -> (u32, u64) {
        (self.process.pid, self.began)
    }
}

/// Tells when something in a folder is written, but not in the folders in it.
struct Folder(HANDLE);

impl Folder {
    fn watch(dir: &Path) -> Option<Folder> {
        let what = FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE;
        let h = unsafe { FindFirstChangeNotificationW(wide(dir.as_os_str()).as_ptr(), 0, what) };
        (h != INVALID_HANDLE_VALUE && !h.is_null()).then_some(Folder(h))
    }

    /// False if there is nothing more to come, as when the folder is gone.
    fn again(&self) -> bool {
        unsafe { FindNextChangeNotification(self.0) != 0 }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        unsafe { FindCloseChangeNotification(self.0) };
    }
}

/// Whether Ruscord can be used with the Phoenix that Discord would start.
#[derive(Default)]
struct Known {
    of: Option<(PathBuf, u64, SystemTime)>,
    answer: Option<Result<(), String>>,
    coming: Option<Receiver<Result<(), String>>>,
    asked: u32,
}

impl Known {
    fn ask(&mut self, install: &Install, usable: &Usable) -> Option<Result<(), String>> {
        let now = stamp(&install.exe).map(|(len, time)| (install.exe.clone(), len, time))?;
        if self.of.as_ref() != Some(&now) {
            *self = Known { of: Some(now), ..Known::default() };
        }
        if self.answer.is_none() && self.coming.is_none() {
            self.asked += 1;
            self.coming = Some(answer(install, usable));
        }
        match self.coming.as_ref().map(Receiver::try_recv) {
            Some(Ok(a)) => (self.answer, self.coming) = (Some(a), None),
            Some(Err(TryRecvError::Disconnected)) => (self.answer, self.coming) = (Some(Err("looking at Discord's program failed inside".into())), None),
            _ => {}
        }
        self.answer.clone()
    }

    /// It may have been in use just then. Not for ever: this reads all of it.
    fn ask_again(&mut self) {
        if matches!(self.answer, Some(Err(_))) && self.asked < 3 {
            self.answer = None;
        }
    }
}

fn answer(install: &Install, usable: &Usable) -> Receiver<Result<(), String>> {
    let (send, receive) = std::sync::mpsc::channel();
    let (install, usable) = (install.clone(), usable.clone());
    std::thread::spawn(move || {
        let _ = send.send(usable(&install));
    });
    receive
}

fn stamp(file: &Path) -> Option<(u64, SystemTime)> {
    let m = std::fs::metadata(file).ok()?;
    Some((m.len(), m.modified().ok()?))
}

#[derive(Default)]
struct Memory {
    /// Something is not decided yet.
    waiting: bool,
    known: Known,
    /// What was decided about the ones that run.
    judged: HashMap<(u32, u64), Verdict>,
    /// When one without Ruscord on purpose last ran.
    without: Option<Instant>,
    tried: bool,
}

/// Seen by all, so that there is one only.
fn one(lock: &str) -> String {
    format!("{lock}-keep")
}

/// Tells the one in the background to look now whether its files were
/// replaced, and whether Ruscord is still installed.
fn bell(lock: &str) -> HANDLE {
    unsafe { CreateEventW(std::ptr::null(), 0, 0, wide(format!("{lock}-keep-look").as_ref()).as_ptr()) }
}

/// Whether some process has this lock, or waits for it.
fn is_there(name: &str) -> bool {
    unsafe {
        let h = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, wide(name.as_ref()).as_ptr());
        !h.is_null() && CloseHandle(h) != 0
    }
}

fn ring(lock: &str) {
    unsafe {
        let bell = bell(lock);
        SetEvent(bell);
        CloseHandle(bell);
    }
}

/// Lets the one in the background look after things, if it does. For a start
/// that has nothing else left to do.
pub(crate) fn hand_on(turn: &mut Turn) -> bool {
    if !is_there(&one(turn.lock)) {
        return false;
    }
    turn.held = None;
    ring(turn.lock);
    let asked = Instant::now();
    while asked.elapsed() < TAKES_OVER {
        if is_there(&stay(turn.lock)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // Then so does another one by now, or it is this one again.
    !turn.mine()
}

/// Starts the one in the background if there is none. If its program file was
/// replaced, it makes way for a new one.
pub fn bring(program: &Path, lock: &str) -> Result<(), String> {
    if is_there(&one(lock)) {
        ring(lock);
        return Ok(());
    }
    crate::inject::spawn(program, &[KEEP], None, &[]).map(|_| ())
}

impl Hook<'_> {
    /// Until Ruscord is uninstalled or its files are replaced. Returns at once
    /// if there is one already.
    pub fn run(&self, extras: &mut dyn Extras) {
        let Ok(_one) = Lock::take(&one(self.lock), GIVE_WAY) else { return };
        let bell = bell(self.lock);
        let own = stamp(self.program);
        let mut turn = Turn { lock: self.lock, held: None };
        let mut memory = Memory::default();
        let mut next = Instant::now();
        let mut busy = Instant::now();
        // Discord's launcher notes in its folder what it is about to start.
        let mut folder = Folder::watch(&self.root.dir);
        loop {
            // In the middle of an update there is none for a moment.
            let replaced = stamp(self.program).is_some_and(|now| Some(now) != own);
            if replaced {
                log::append(self.home, "the background program makes way for a new one");
                drop(turn);
                drop(_one);
                if let Err(e) = crate::inject::spawn(self.program, &[KEEP], None, &[]) {
                    log::append(self.home, &format!("the new background program did not start: {e}"));
                }
                break;
            }
            if Instant::now() >= next {
                if !extras.wanted() {
                    break;
                }
                if turn.mine() {
                    self.guarded(|| extras.tick(self.root));
                }
                memory.known.ask_again();
                self.guarded(|| {
                    self.root.phoenix().map(|p| memory.known.ask(&p, &self.usable));
                });
                next = Instant::now() + self.pace.minute;
            }
            // While a Discord runs there is nothing to look for, so this waits
            // for its end and needs no time at all.
            let mut until = None;
            if !self.guarded(|| until = self.look(&mut memory, extras)) {
                next = next.max(Instant::now() + self.pace.minute);
                std::thread::sleep(self.pace.minute);
                continue;
            }
            if let Some(r) = &until {
                self.guarded(|| extras.runs(r.key()));
            }
            let left = next.saturating_duration_since(Instant::now());
            let look = if memory.waiting || Instant::now() < busy { self.pace.soon } else { self.pace.look };
            let mut handles = vec![bell];
            // What Discord does there while it runs is its own business.
            let wait = match (&until, &folder) {
                (Some(r), _) => {
                    handles.push(r.process.handle);
                    left
                }
                (None, Some(f)) => {
                    handles.push(f.0);
                    left.min(look)
                }
                (None, None) => left.min(look),
            };
            let which = unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, wait.as_millis() as u32) };
            if which == WAIT_OBJECT_0 {
                next = Instant::now();
            }
            let ended = which == WAIT_OBJECT_0 + 1;
            if ended {
                // It may be restarting itself.
                busy = Instant::now() + BUSY;
            }
            if ended && until.is_none() && !folder.as_ref().is_some_and(Folder::again) {
                folder = None;
            }
            if until.is_some_and(|r| ended && memory.judged.get(&r.key()) == Some(&Verdict::Without)) {
                memory.without = Some(Instant::now());
            }
        }
        unsafe { CloseHandle(bell) };
    }

    fn guarded(&self, f: impl FnOnce()) -> bool {
        catch_unwind(AssertUnwindSafe(f)).map_err(|_| log::append(self.home, "looking after Discord failed inside")).is_ok()
    }

    /// Decides about every Discord that runs. Returns the one whose end is to
    /// be waited for before the next look; `None`: look again soon.
    fn look(&self, memory: &mut Memory, extras: &mut dyn Extras) -> Option<Running> {
        memory.waiting = false;
        let all = procs::list();
        let clients = self.clients(&all);
        let running: HashSet<_> = clients.iter().map(Running::key).collect();
        // The ones that ended may have children that go on.
        memory.judged.retain(|(pid, _), _| running.iter().any(|(p, _)| p == pid) || all.iter().any(|l| l.parent == *pid));
        for c in &clients {
            if !memory.judged.contains_key(&c.key()) && !self.decide(c, &clients, &all, memory, extras) {
                memory.waiting = true;
                return None;
            }
        }
        if clients.iter().any(|c| memory.judged.get(&c.key()) == Some(&Verdict::Without)) {
            memory.without = Some(Instant::now());
        }
        clients.into_iter().find(|c| memory.judged.get(&c.key()).is_some_and(|v| *v != Verdict::Helper))
    }

    /// False if there is more to come soon.
    fn decide(&self, c: &Running, clients: &[Running], all: &[Listed], memory: &mut Memory, extras: &mut dyn Extras) -> bool {
        let mut lock = None;
        let verdict = if c.electron {
            Verdict::Leave(String::new())
        } else {
            lock = Lock::take(self.lock, Duration::ZERO).ok();
            judge(&self.facts(c, clients, all, memory, lock.is_none()), self.pace.young)
        };
        let pid = c.process.pid;
        match &verdict {
            Verdict::Wait => return false,
            Verdict::Act => {
                // An uninstall may be at work.
                if !extras.wanted() {
                    return true;
                }
                let Some(told) = told(&c.process, c.began) else { return false };
                match close_exactly(pid, c.began, &c.image, Duration::ZERO, DYING) {
                    Ok(true) => {
                        memory.tried = true;
                        log::append(self.home, &format!("Discord was opened without Ruscord (pid {pid}), so it is started again with it"));
                        if let (Some(lock), Some(life)) = (&lock, c.process.life()) {
                            boot::take_back(lock, self.root, self.home, &c.image, life);
                        }
                        // The new one needs it.
                        drop(lock);
                        (self.start)(told.args);
                        return false;
                    }
                    // It has ended by itself.
                    Ok(false) => return false,
                    Err(e) => {
                        log::append(self.home, &format!("Discord was opened without Ruscord (pid {pid}) and can't be closed: {e}"));
                        memory.judged.insert(c.key(), Verdict::Leave(e));
                        return true;
                    }
                }
            }
            Verdict::Hooked => memory.tried = false,
            Verdict::Without => log::append(self.home, &format!("Discord runs without Ruscord on purpose (pid {pid})")),
            Verdict::Leave(why) if !why.is_empty() => log::append(self.home, &format!("Discord was opened without Ruscord (pid {pid}) and is left alone: {why}")),
            Verdict::Leave(_) | Verdict::Helper => {}
        }
        memory.judged.insert(c.key(), verdict);
        true
    }

    fn clients(&self, all: &[Listed]) -> Vec<Running> {
        let root = final_path(&self.root.dir);
        let named = all.iter().filter(|l| l.name.eq_ignore_ascii_case("Discord.exe") && l.pid != std::process::id());
        let mut out: Vec<Running> = named
            .filter_map(|l| {
                let process = Proc::open(l.pid)?;
                let image = final_path(&process.image()?);
                let folder = image.parent()?.file_name()?.to_string_lossy().to_ascii_lowercase();
                let began = process.began()?;
                is_client(&image, &root).then(|| Running { process, parent: l.parent, began, image, electron: folder.starts_with("app-") })
            })
            .collect();
        out.sort_by_key(|r| r.began);
        out
    }

    fn facts(&self, c: &Running, clients: &[Running], all: &[Listed], memory: &mut Memory, busy: bool) -> Facts {
        let of = |r: &Running| memory.judged.get(&r.key());
        let started_by = |pid: u32, began: u64| pid == c.parent && began <= c.began;
        // A helper that restarts Discord is the parent of the real one.
        let child = clients.iter().any(|r| started_by(r.process.pid, r.began) && of(r) != Some(&Verdict::Helper))
            || memory.judged.iter().any(|((pid, began), v)| started_by(*pid, *began) && *v != Verdict::Helper);
        let its_own = |r: &Running| r.parent == c.process.pid && r.began >= c.began;
        let others = clients.iter().any(|r| r.key() != c.key() && !its_own(r) && of(r) != Some(&Verdict::Helper));
        let folder = self.program.parent().unwrap_or(Path::new(""));
        let parent = all.iter().find(|l| l.pid == c.parent).filter(|l| l.name.to_ascii_lowercase().starts_with("ruscord.exe"));
        let ours = parent.and_then(|l| Proc::open(l.pid)).is_some_and(|p| {
            p.began().is_some_and(|b| b <= c.began) && p.image().is_some_and(|i| in_folder(&final_path(&i), &final_path(folder)))
        });
        let updater = all.iter().filter(|l| ["update.exe", "updater_bootstrap.exe"].contains(&&*l.name.to_ascii_lowercase()));
        let updater = updater.filter_map(|l| Proc::open(l.pid)?.image()).any(|i| in_folder(&final_path(&i), &final_path(&self.root.dir)));
        let phoenix = self.root.phoenix().filter(|_| self.root.selected() == Client::Phoenix);
        let chosen = phoenix.as_ref().is_some_and(|p| final_path(&p.exe) == c.image);
        let usable = phoenix.filter(|_| chosen).and_then(|p| {
            let build = file_version(&p.exe).unwrap_or_else(|| "unknown".into());
            if off_for(self.home, &build, env!("CARGO_PKG_VERSION")) {
                return Some(Err(format!("Ruscord is off for Discord {build}, which crashed with it")));
            }
            memory.known.ask(&p, &self.usable)
        });
        Facts {
            age: age(c.began),
            told: told(&c.process, c.began),
            // Asked after that: an ended one can't be read.
            ended: exit_code(c.process.handle).is_some(),
            dll: procs::has_module(c.process.pid, "ruscord.dll"),
            child,
            ours,
            others,
            updater,
            busy,
            chosen,
            attempt: boot::attempt(self.root, &c.image, since_1970(c.began)),
            after_without: memory.without.is_some_and(|w| w.elapsed() < RESTART),
            tried: memory.tried,
            usable,
        }
    }
}

/// How long ago that was. Very long if it is still to come: the clock was
/// changed, and nothing says how old it is.
fn age(began: u64) -> Duration {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    // The two clocks can be a tick apart.
    (now + Duration::from_millis(50)).checked_sub(since_1970(began)).unwrap_or(Duration::MAX)
}

fn told(process: &Proc, began: u64) -> Option<Told> {
    let (line, env) = procs::told(process.pid)?;
    Some(read_told(&line, &env, since_1970(began)))
}

/// `line` is the command line, `env` the variables, each with a 0 at its end.
fn read_told(line: &[u16], env: &[u16], began: Duration) -> Told {
    let get = |name: &str| {
        env.split(|c| *c == 0).find_map(|v| {
            let v = String::from_utf16_lossy(v);
            let (n, value) = v.split_once('=')?;
            n.eq_ignore_ascii_case(name).then(|| value.to_owned())
        })
    };
    // The program's name, up to its second quote or, without any, a space.
    const QUOTE: u16 = b'"' as u16;
    let is_space = |c: &u16| *c == b' ' as u16 || *c == b'\t' as u16;
    let end = match line.first() {
        Some(&QUOTE) => line[1..].iter().position(|c| *c == QUOTE).map_or(line.len(), |at| at + 2),
        _ => line.iter().position(is_space).unwrap_or(line.len()),
    };
    let rest = &line[end..];
    // One that restarts itself hands an old time on.
    let just = |name: &str, limit| get(name).and_then(|ms| ms.parse().ok()).is_some_and(|ms| began.saturating_sub(Duration::from_millis(ms)) < limit);
    Told {
        args: split(&OsString::from_wide(rest)),
        without: just(WITHOUT, MARKED) || rest.iter().take_while(|c| is_space(c)).count() >= SPACES,
        launched: just(LAUNCHED, Duration::from_secs(10)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const YOUNG: Duration = Duration::from_secs(5);

    fn opened() -> Facts {
        Facts {
            age: Duration::from_millis(300),
            told: Some(Told { launched: true, ..Told::default() }),
            dll: Some(false),
            child: false,
            ours: false,
            others: false,
            updater: false,
            ended: false,
            busy: false,
            chosen: true,
            attempt: 1,
            after_without: false,
            tried: false,
            usable: Some(Ok(())),
        }
    }

    fn with_args(args: &[&str]) -> Option<Told> {
        Some(Told { args: args.iter().map(Into::into).collect(), ..Told::default() })
    }

    #[test]
    fn only_one_that_was_just_opened_past_ruscord_is_closed() {
        let is = |f: Facts| judge(&f, YOUNG);
        assert_eq!(is(opened()), Verdict::Act);
        assert_eq!(is(Facts { told: with_args(&[]), ..opened() }), Verdict::Act, "Phoenix itself was opened");
        for args in [&["--start-minimized"][..], &["--url", "--", "discord://--type"], &["discord://x"]] {
            assert_eq!(is(Facts { told: with_args(args), ..opened() }), Verdict::Act, "{args:?}");
        }
        // It isn't clear yet, or something else has to be over first.
        for f in [
            Facts { told: None, ..opened() },
            Facts { dll: None, ..opened() },
            Facts { ours: true, ..opened() },
            Facts { others: true, ..opened() },
            Facts { updater: true, ..opened() },
            Facts { busy: true, ..opened() },
            Facts { tried: true, ..opened() },
            Facts { usable: None, ..opened() },
        ] {
            assert_eq!(is(f.clone()), Verdict::Wait, "{f:?}");
            let old = Facts { age: YOUNG, ..f };
            assert!(matches!(is(old.clone()), Verdict::Leave(_)), "{old:?}");
        }
        for f in [
            Facts { age: YOUNG, ..opened() },
            Facts { age: Duration::MAX, ..opened() },
            Facts { chosen: false, ..opened() },
            Facts { attempt: 3, ..opened() },
            Facts { usable: Some(Err("unknown".into())), ..opened() },
        ] {
            assert!(matches!(is(f.clone()), Verdict::Leave(_)), "{f:?}");
        }
        assert_eq!(is(Facts { dll: Some(true), age: Duration::MAX, ..opened() }), Verdict::Hooked);
        assert_eq!(is(Facts { told: Some(Told { without: true, ..Told::default() }), ..opened() }), Verdict::Without);
    }

    /// Nothing was opened without Ruscord then.
    #[test]
    fn one_that_is_just_ending_is_not_worth_a_word() {
        let unread = Facts { told: None, age: YOUNG, ..opened() };
        assert_eq!(judge(&unread, YOUNG), Verdict::Leave("it can't be read".into()));
        assert_eq!(judge(&Facts { others: true, ..unread.clone() }, YOUNG), Verdict::Leave(String::new()));
        assert_eq!(judge(&Facts { ended: true, ..unread }, YOUNG), Verdict::Leave(String::new()));
    }

    #[test]
    fn a_restart_of_one_without_ruscord_stays_without() {
        let after = Facts { after_without: true, ..opened() };
        assert_eq!(judge(&Facts { told: with_args(&[]), ..after.clone() }, YOUNG), Verdict::Without);
        assert_eq!(judge(&after, YOUNG), Verdict::Act, "opened anew");
    }

    #[test]
    fn discords_helpers_are_no_discord() {
        for args in [&["--phoenix-relaunch", "7"][..], &["--phoenix-start-after", "7", "x"], &["--type=gpu"], &["--multi-instance"], &["--krisp-self-test"], &["--a", "--logout"]] {
            assert_eq!(judge(&Facts { told: with_args(args), ..opened() }, YOUNG), Verdict::Helper, "{args:?}");
        }
        assert_eq!(judge(&Facts { child: true, ..opened() }, YOUNG), Verdict::Helper);
    }

    #[test]
    fn a_command_line_says_whether_ruscord_is_wanted() {
        let began = Duration::from_secs(1000);
        let read = |line: &str, env: &str| {
            let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
            read_told(&w(line), &w(env), began)
        };
        let told = |args: &[&str], without, launched| Told { args: args.iter().map(Into::into).collect(), without, launched };
        assert_eq!(read(r#""C:\a b\Discord.exe""#, "A=1\0\0"), told(&[], false, false));
        // As Windows' own ways to start something leave it.
        assert_eq!(read(r#""C:\a b\Discord.exe"  "#, ""), told(&[], false, false));
        assert_eq!(read(r"C:\a\Discord.exe --x", "discord_launcher_invoked_at_ms=999500\0"), told(&["--x"], false, true));
        assert_eq!(read(r"C:\a\Discord.exe", "DISCORD_LAUNCHER_INVOKED_AT_MS=900000\0"), told(&[], false, false), "handed on");
        assert_eq!(read(r#""C:\a b\Discord.exe"          --url -- "discord://a b""#, ""), told(&["--url", "--", "discord://a b"], true, false));
        assert_eq!(read(r#""C:\a b\Discord.exe""#, "X=\0RUSCORD_WITHOUT=999500\0"), told(&[], true, false));
        for old in ["1", "969000", ""] {
            assert_eq!(read(r#""C:\a b\Discord.exe""#, &format!("RUSCORD_WITHOUT={old}\0")), told(&[], false, false), "handed on: {old}");
        }
        assert_eq!(read(r#""C:\a b\Discord.exe" --url -- "x          y""#, "").without, false);
    }

    #[test]
    fn a_time_to_come_is_not_young() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let filetime = |d: Duration| (d.as_nanos() / 100) as u64 + 116_444_736_000_000_000;
        assert!(age(filetime(now)) < Duration::from_secs(1));
        assert!(age(filetime(now - Duration::from_secs(100))) >= Duration::from_secs(100));
        assert_eq!(age(filetime(now + Duration::from_secs(100))), Duration::MAX);
    }

    #[test]
    fn a_build_is_looked_at_once_and_a_failure_not_for_ever() {
        let d = crate::testdir::tempdir();
        let install = Install { dir: d.path().into(), exe: d.path().join("Discord.exe") };
        std::fs::write(&install.exe, "1").unwrap();
        let asked = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let n = asked.clone();
        let usable: Usable = Arc::new(move |i: &Install| {
            n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if std::fs::read(&i.exe).unwrap() == b"2x" { Ok(()) } else { Err("no".into()) }
        });
        let mut known = Known::default();
        let ask = |known: &mut Known| loop {
            if let Some(a) = known.ask(&install, &usable) {
                break a;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        for _ in 0..6 {
            assert!(ask(&mut known).is_err());
            known.ask_again();
        }
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 3);
        std::fs::write(&install.exe, "2x").unwrap();
        assert_eq!(ask(&mut known), Ok(()));
        known.ask_again();
        assert_eq!(ask(&mut known), Ok(()));
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 4);
    }
}
