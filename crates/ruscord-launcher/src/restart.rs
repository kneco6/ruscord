//! `ruscord.exe restart <pid> <started> -- <program> <arguments>`: Discord
//! restarts itself. `ruscord.dll` puts this in place of the program that
//! Discord wanted to start, which would have waited for that Discord to end.
//!
//! `ruscord.exe restart-now <pid> <started> -- <its Discord.exe>`: the person
//! clicked Restart in Ruscord's settings. This one closes that Discord itself.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_INVALID_PARAMETER, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    CreateEventW, OpenEventW, OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    SYNCHRONIZATION_SYNCHRONIZE,
};

use crate::discord::DiscordRoot;
use crate::inject::Process;
use crate::install::Install;
use crate::procs::{began, close_exactly, final_path, in_folder};
use crate::winver::wide;

/// How long Discord may take to quit. Its launcher waits for 10 s, the helper
/// of `--phoenix-relaunch` for 25 s.
const QUIT_LIMIT: Duration = Duration::from_secs(30);
/// The same for `--phoenix-start-after`, as in Discord's own helper.
const START_AFTER_LIMIT: Duration = Duration::from_secs(60);

/// Discord's other processes may end a little after the main one.
const REST_LIMIT: Duration = Duration::from_secs(5);

/// How long a Discord that is asked to close gets for it.
const PATIENCE: Duration = Duration::from_secs(3);

/// And one that is ended by force.
const DYING: Duration = Duration::from_secs(5);

const NOW: &str = "restart-now";

/// True for both ways to restart, even if the rest makes no sense.
pub fn is_restart(args: &[OsString]) -> bool {
    args.first().is_some_and(|a| a == "restart" || a == NOW)
}

/// The arguments for a new Ruscord that goes on in place of this one, which
/// has closed the Discord already.
pub fn go_on(args: &[OsString]) -> Vec<OsString> {
    let mut out = args.to_vec();
    if let [mode, pid, ..] = args {
        if mode == NOW {
            out[0] = "restart".into();
            out.extend(["--phoenix-relaunch".into(), pid.clone()]);
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restart {
    /// The Discord that is about to quit, and when it began (as a FILETIME).
    pub(crate) pid: u32,
    started: u64,
    /// It doesn't quit by itself.
    pub(crate) close: bool,
    /// What Discord wanted to run.
    pub exe: PathBuf,
    pub args: Vec<OsString>,
}

/// See `Restart::own_way`.
pub enum Own {
    /// Discord's program with these arguments.
    Command(Vec<OsString>),
    /// This build itself. Its signature is still to be checked.
    Phoenix(Install, Vec<OsString>),
    Nothing,
}

fn is_number(a: &OsString) -> bool {
    a.to_str().is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

impl Restart {
    /// `None` if this is not such a call, or names a program that is not
    /// this Discord's.
    pub fn parse(args: &[OsString], root: &DiscordRoot) -> Option<Restart> {
        let [mode, pid, started, dashes, exe, rest @ ..] = args else { return None };
        // This also takes out any `..`.
        let exe = std::path::absolute(exe).ok()?;
        let ours = in_folder(&final_path(&exe), &final_path(&root.dir)) && exe.file_name()?.eq_ignore_ascii_case("Discord.exe");
        let close = mode == NOW && rest.is_empty();
        ((mode == "restart" || close) && dashes == "--" && ours).then_some(Restart {
            pid: pid.to_str()?.parse().ok()?,
            started: started.to_str()?.parse().ok()?,
            close,
            exe,
            // What Discord itself runs to restart like this.
            args: if close { vec!["--phoenix-relaunch".into(), pid.clone()] } else { rest.to_vec() },
        })
    }

    /// The same start as arguments for Discord's launcher, without the parts
    /// about waiting; `None` if it is of an unknown kind.
    pub fn for_launcher(&self) -> Option<Vec<OsString>> {
        match &self.args[..] {
            // After the pid comes the number of a handle to that Discord.
            [first, _, handle, rest @ ..] if first == "--phoenix-relaunch" && is_number(handle) => Some(rest.to_vec()),
            [first, _, rest @ ..] if first == "--phoenix-relaunch" => Some(rest.to_vec()),
            [first, _, _] if first == "--phoenix-start-after" => Some(Vec::new()),
            _ => self.without_wait(),
        }
    }

    /// The command for Discord's launcher, but without waiting for whoever
    /// starts it. `None` if it is of another kind.
    fn without_wait(&self) -> Option<Vec<OsString>> {
        let own = self.args.iter().position(|a| a == "--").unwrap_or(self.args.len());
        let mut out = self.args.clone();
        *out[..own].iter_mut().find(|a| *a == "--processStartAndWait")? = "--processStart".into();
        Some(out)
    }

    /// What to run so that it does what Discord's own command would do.
    pub fn own_way(&self, root: &DiscordRoot) -> Own {
        let helper = self.args.first().is_some_and(|a| a == "--phoenix-relaunch" || a == "--phoenix-start-after");
        match (helper, self.has_ended()) {
            // The program is a helper that works only for the process that
            // started it, and otherwise ends without a word. That would be us.
            (true, true) => {
                let named = if self.args[0] == "--phoenix-start-after" { self.args.get(2).map(PathBuf::from) } else { Some(self.exe.clone()) };
                match named.and_then(|n| root.build_at(&n)) {
                    Some(build) => Own::Phoenix(build, self.for_launcher().unwrap_or_default()),
                    None => Own::Nothing,
                }
            }
            (true, false) => Own::Nothing,
            // Its wait would be for us as well.
            (false, true) => Own::Command(self.without_wait().unwrap_or_else(|| self.args.clone())),
            (false, false) => Own::Command(self.args.clone()),
        }
    }

    /// True if starting `phoenix` is what Discord asked for.
    pub fn wants(&self, phoenix: &Install) -> bool {
        match &self.args[..] {
            [first, _, target] if first == "--phoenix-start-after" => {
                let target = final_path(Path::new(target));
                target == final_path(&phoenix.exe) || target == final_path(&phoenix.dir)
            }
            _ => true,
        }
    }

    /// Lets `is_handled` know, until this process ends: that can take days, and
    /// Windows gives the pid to others.
    pub fn announce(&self) -> Announced {
        let name = sign(self.pid, self.started);
        let (event, error) = unsafe { (CreateEventW(std::ptr::null(), 1, 0, name.as_ptr()), GetLastError()) };
        Announced { event, first: event.is_null() || error != ERROR_ALREADY_EXISTS }
    }

    /// False if it isn't there any more, an error if it can't be closed.
    pub(crate) fn close_discord(&self) -> Result<bool, String> {
        close_exactly(self.pid, self.started, &self.exe, PATIENCE, DYING)
    }

    /// When that Discord began, since 1970.
    pub(crate) fn began(&self) -> Duration {
        crate::procs::since_1970(self.started)
    }

    pub fn has_ended(&self) -> bool {
        wait_for_end(self.pid, self.started, Duration::ZERO).is_ok()
    }

    pub fn quit_limit(&self) -> Duration {
        match self.args.first() {
            Some(a) if a == "--phoenix-start-after" => START_AFTER_LIMIT,
            _ => QUIT_LIMIT,
        }
    }

    /// Waits until that Discord and its other processes have ended.
    pub fn wait(&self, root: &DiscordRoot, limit: Duration) -> Result<(), String> {
        wait_for_end(self.pid, self.started, limit)?;
        let begin = Instant::now();
        while !root.running().is_empty() && begin.elapsed() < REST_LIMIT {
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }
}

/// Stays without this too: only `withdraw` ends it.
pub struct Announced {
    event: HANDLE,
    /// False if somebody else had done so.
    pub first: bool,
}

impl Announced {
    /// The restart was given up, and the next one is a new one.
    pub fn withdraw(self) {
        if !self.event.is_null() {
            unsafe { CloseHandle(self.event) };
        }
    }
}

/// Exists while a restart of the Discord with this pid and start is handled.
/// Never change this name: after an update an old `ruscord.exe` still looks for it.
fn sign(pid: u32, started: u64) -> Vec<u16> {
    wide(format!(r"Local\Ruscord-restart-{pid}-{started}").as_ref())
}

/// True if this Discord quit to restart itself, so that an exit
/// code other than 0 is no crash.
pub fn is_handled(discord: &Process) -> bool {
    let Ok(started) = began(discord.handle) else { return false };
    unsafe {
        let h = OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, sign(discord.pid, started).as_ptr());
        !h.is_null() && CloseHandle(h) != 0
    }
}

/// An error if `pid` still runs after `limit`, or if that can't be told.
fn wait_for_end(pid: u32, started: u64, limit: Duration) -> Result<(), String> {
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            let e = std::io::Error::last_os_error();
            // What Windows says when there is no such process.
            return if e.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) { Ok(()) } else { Err(format!("the old Discord can't be watched: {e}")) };
        }
        let process = Process { pid, handle };
        // Another process got the pid: ours has ended.
        if began(process.handle).map_err(|e| format!("the old Discord can't be told apart: {e}"))? != started {
            return Ok(());
        }
        match WaitForSingleObject(process.handle, limit.as_millis() as u32) {
            WAIT_OBJECT_0 => Ok(()),
            _ => Err("the old Discord is still running".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    fn root() -> DiscordRoot {
        DiscordRoot { dir: r"C:\none\Discord".into() }
    }

    fn restart(args: &[&str]) -> Restart {
        Restart { pid: 7, started: 8, close: false, exe: r"C:\none\Discord\Discord.exe".into(), args: strings(args) }
    }

    #[test]
    fn only_this_discords_programs_are_accepted() {
        let parse = |v: &[&str]| Restart::parse(&strings(v), &root());
        let exe = r"C:\none\Discord\Discord.exe";
        assert_eq!(parse(&["restart", "7", "8", "--", exe, "--a", "--"]), Some(restart(&["--a", "--"])));
        assert!(parse(&["restart", "7", "8", "--", r"C:\none\Discord\phoenix-2.0.1\Discord.exe"]).is_some());
        for bad in [
            &[][..], &["start", "--", "--url", "--", exe], &["start", "7", "8", "--", exe], &["restart", "7", "8", "--"],
            &["restart", "x", "8", "--", exe], &["restart", "7", "8", "x", exe], &["restart", "7", "8", "--", r"C:\Windows\Discord.exe"],
            &["restart", "7", "8", "--", r"C:\none\Discord\Other.exe"], &["restart", "7", "8", "--", r"C:\none\Discord\..\Discord.exe\Discord.exe"],
        ] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_click_is_like_a_restart_of_discords_own() {
        let exe = r"C:\none\Discord\Discord.exe";
        let call = strings(&["restart-now", "7", "8", "--", exe]);
        let now = Restart::parse(&call, &root()).unwrap();
        assert_eq!(now, Restart { close: true, ..restart(&["--phoenix-relaunch", "7"]) });
        // A new Ruscord goes on after the old one has closed Discord.
        assert_eq!(Restart::parse(&go_on(&call), &root()), Some(Restart { close: false, ..now }));
        assert_eq!(go_on(&strings(&["start", "--", "restart-now"])), strings(&["start", "--", "restart-now"]));
        assert_eq!(Restart::parse(&strings(&["restart-now", "7", "8", "--", exe, "--x"]), &root()), None);
    }

    /// Programs of different versions meet here.
    #[test]
    fn the_name_of_the_event_stays() {
        assert_eq!(String::from_utf16_lossy(&sign(7, 8)), "Local\\Ruscord-restart-7-8\0");
    }

    #[test]
    fn a_reused_pid_is_another_discord() {
        let pid = std::process::id();
        let own = Process { pid, handle: unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) } };
        let handles = |started| Restart { pid, started, close: false, exe: PathBuf::new(), args: Vec::new() }.announce();
        let now = began(own.handle).unwrap();
        handles(now - 1);
        assert!(!is_handled(&own));
        handles(now);
        assert!(is_handled(&own));
    }

    #[test]
    fn waits_as_long_as_discords_own_helper() {
        for (first, seconds) in [("--phoenix-start-after", 60), ("--phoenix-relaunch", 30), ("--processStartAndWait", 30)] {
            assert_eq!(restart(&[first, "7", r"C:\x"]).quit_limit().as_secs(), seconds, "{first}");
        }
    }

    #[test]
    fn each_kind_becomes_a_normal_start() {
        for (args, expected) in [
            (&["--phoenix-relaunch", "7"][..], Some(&[][..])),
            (&["--phoenix-relaunch", "7", "1720", "--a", "12"], Some(&["--a", "12"])),
            (&["--phoenix-relaunch", "7", "--a", "--url", "--", "discord://b"], Some(&["--a", "--url", "--", "discord://b"])),
            (&["--phoenix-start-after", "7", r"C:\x"], Some(&[])),
            (&["--distribution=phoenix", "--processStartAndWait", "Discord.exe", "-a", "--b"], Some(&["--distribution=phoenix", "--processStart", "Discord.exe", "-a", "--b"])),
            (&["--processStartAndWait", "Discord.exe", "--", "--distribution=phoenix"], Some(&["--processStart", "Discord.exe", "--", "--distribution=phoenix"])),
            (&["--", "--processStartAndWait"], None),
            (&["--what"], None),
        ] {
            assert_eq!(restart(args).for_launcher(), expected.map(strings), "{args:?}");
        }
    }

    #[test]
    fn a_named_build_has_to_be_the_one_that_starts() {
        let dir = PathBuf::from(r"C:\none\Discord\phoenix-2.0.2");
        let phoenix = Install { exe: dir.join("Discord.exe"), dir };
        for (target, yes) in [(r"C:\none\Discord\phoenix-2.0.2", true), (r"C:\none\Discord\phoenix-2.0.2\Discord.exe", true), (r"C:\none\Discord\phoenix-2.0.1", false)] {
            assert_eq!(restart(&["--phoenix-start-after", "7", target]).wants(&phoenix), yes, "{target}");
        }
        assert!(restart(&["--phoenix-relaunch", "7"]).wants(&phoenix));
    }

    #[test]
    fn waiting_ends_with_that_very_process() {
        use std::os::windows::io::AsRawHandle;
        let mut child = std::process::Command::new("cmd").args(["/C", "ping -n 2 127.0.0.1 >nul"]).spawn().unwrap();
        let started = began(child.as_raw_handle()).unwrap();
        let long = Duration::from_secs(20);
        assert!(wait_for_end(child.id(), started, Duration::from_millis(50)).unwrap_err().contains("still running"));
        assert_eq!(wait_for_end(child.id(), started + 1, long), Ok(()), "another process with its pid");
        assert!(child.try_wait().unwrap().is_none(), "the last one did not wait");
        assert_eq!(wait_for_end(child.id(), started, long), Ok(()));
        assert!(child.try_wait().unwrap().is_some(), "it has ended");
        assert_eq!(wait_for_end(4_294_967_292, 1, long), Ok(()), "no such process");
    }
}
