//! Restarting Discord with Ruscord, for the button on the Plugins page.
//!
//! The program beside our DLL does it. An installed `ruscord.exe` is asked with
//! `restart-now`. Without an installer it is the launcher, as when a person
//! starts it by hand: `<launcher> <Discord's folder>`. Both close this Discord,
//! take back its crash markers and start it again. If something is wrong they
//! close nothing, and Discord just goes on.

use std::ffi::OsString;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HMODULE, WAIT_OBJECT_0};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetCurrentProcess, GetExitCodeProcess, GetProcessTimes, WaitForSingleObject, CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW,
    CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION, STARTUPINFOW,
};

use crate::log;

pub struct Restart {
    /// The folder of our DLL.
    ours: PathBuf,
    /// The running Discord.exe.
    discord: PathBuf,
    /// What is there. Empty until somebody looked.
    way: OnceLock<Result<Way, String>>,
    /// It was tried, and this Discord still runs.
    given_up: AtomicBool,
}

/// The program that restarts Discord, and how it wants to be asked.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Way {
    /// `<program> <Discord's folder>`
    Launcher(PathBuf),
    /// `<program> restart-now <pid> <started> -- <Discord.exe>`
    Now(PathBuf),
}

/// `ruscord.exe` is the launcher, or the program that the installer brings.
/// Beside that one, the launcher has the other name.
const NAME: &str = "ruscord.exe";
const LAUNCHER: &str = "ruscord-cli.exe";

const NOW: &str = "restart-now";

/// Longer than it takes to read a new Discord and to close this one.
const LIMIT: Duration = Duration::from_secs(60);

impl Restart {
    pub fn here() -> Option<Restart> {
        Some(Restart::new(own_folder()?, std::env::current_exe().ok()?))
    }

    pub(super) fn new(ours: PathBuf, discord: PathBuf) -> Restart {
        Restart { ours, discord, way: OnceLock::new(), given_up: AtomicBool::new(false) }
    }

    /// Looks at the programs beside our DLL. Reads whole files, so not on
    /// Discord's UI thread.
    pub fn look(&self) {
        if let Err(why) = self.way.get_or_init(|| self.find()) {
            log::append(&format!("settings: no button to restart Discord: {why}"));
        }
    }

    /// The one that would be asked, if there is still one.
    pub fn is_ready(&self) -> bool {
        let there = |w: &Way| matches!(w, Way::Launcher(p) | Way::Now(p) if p.is_file());
        !self.given_up.load(Ordering::Acquire) && self.way.get().is_some_and(|w| w.as_ref().is_ok_and(there))
    }

    pub fn give_up(&self) {
        self.given_up.store(true, Ordering::Release);
    }

    /// Goes by what the programs understand, not by where they are: an older
    /// `ruscord.exe` takes `restart-now` for a normal start.
    fn find(&self) -> Result<Way, String> {
        let launcher = self.ours.join(LAUNCHER);
        if launcher.is_file() && holds(&launcher, "usage: ruscord-cli [")? {
            return Ok(Way::Launcher(launcher));
        }
        let program = self.ours.join(NAME);
        match () {
            _ if !program.is_file() => Err(format!("{} is not there", program.display())),
            _ if holds(&program, "usage: ruscord [")? => Ok(Way::Launcher(program)),
            _ if holds(&program, NOW)? => Ok(Way::Now(program)),
            _ => Err(format!("{} does not know {NOW}", program.display())),
        }
    }

    /// Asks for the restart. If all goes well this never returns, because this
    /// Discord ends on the way. Otherwise it gives the reason.
    pub fn run(&self) -> String {
        self.run_within(LIMIT)
    }

    fn run_within(&self, limit: Duration) -> String {
        // Once more: the files may be others by now.
        let started = self.find().and_then(|way| {
            let (program, line) = self.call(&way)?;
            start(&program, line)
        });
        started.map_or_else(|why| why, |process| outcome(process, limit))
    }

    /// The program, and its command line.
    fn call(&self, way: &Way) -> Result<(PathBuf, Vec<u16>), String> {
        Ok(match way {
            Way::Launcher(p) => {
                let folder = self.discord.parent().ok_or("Discord is in no folder")?;
                (p.clone(), line(p, &[], folder))
            }
            Way::Now(p) => {
                let began = began(unsafe { GetCurrentProcess() }).ok_or("nobody knows when this Discord began")?;
                (p.clone(), line(p, &[NOW, &std::process::id().to_string(), &began.to_string(), "--"], &self.discord))
            }
        })
    }
}

/// Whether the file has this text in it.
fn holds(file: &Path, text: &str) -> Result<bool, String> {
    let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(bytes.windows(text.len()).any(|w| w == text.as_bytes()))
}

/// When the process began, as a FILETIME.
fn began(process: HANDLE) -> Option<u64> {
    let mut t = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
    let [a, b, c, d] = &mut t;
    let ok = unsafe { GetProcessTimes(process, a, b, c, d) };
    (ok != 0).then_some(u64::from(t[0].dwHighDateTime) << 32 | u64::from(t[0].dwLowDateTime))
}

/// Where our DLL is.
pub(super) fn own_folder() -> Option<PathBuf> {
    Some(own_file()?.parent()?.to_owned())
}

fn own_file() -> Option<PathBuf> {
    static HERE: u8 = 0;
    let mut own: HMODULE = std::ptr::null_mut();
    let mut buf = vec![0u16; 32_768];
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    let n = unsafe {
        if GetModuleHandleExW(flags, &raw const HERE as *const u16, &mut own) == 0 {
            return None;
        }
        GetModuleFileNameW(own, buf.as_mut_ptr(), buf.len() as u32) as usize
    };
    use std::os::windows::ffi::OsStringExt;
    (n > 0 && n < buf.len()).then(|| OsString::from_wide(&buf[..n]).into())
}

/// The paths stand in quotes, which no path can hold. The last `\` of a path
/// would take away the meaning of the quote after it.
fn line(program: &Path, words: &[&str], path: &Path) -> Vec<u16> {
    const QUOTE: u16 = b'"' as u16;
    let quoted = |p: &Path| {
        let mut out: Vec<u16> = [QUOTE].into_iter().chain(p.as_os_str().encode_wide()).collect();
        if out.ends_with(&[b'\\' as u16]) {
            out.push(b'\\' as u16);
        }
        out.push(QUOTE);
        out
    };
    let words: String = words.iter().map(|w| format!(" {w}")).collect::<String>() + " ";
    [quoted(program), words.encode_utf16().collect(), quoted(path), vec![0]].concat()
}

/// The launcher gives these on to the next Discord.
fn block(all: impl Iterator<Item = (OsString, OsString)>) -> Vec<u16> {
    // With this one, a Discord waits for the end of the one that set it.
    let kept = all.filter(|(name, _)| !name.eq_ignore_ascii_case("PHOENIX_START_AFTER_PARENT"));
    let mut block: Vec<u16> = kept.flat_map(|(name, value)| [name.encode_wide().collect(), vec![b'=' as u16], value.encode_wide().collect(), vec![0]].concat()).collect();
    // Two in a row are the end.
    block.extend([0, 0]);
    block
}

const FLAGS: u32 = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_UNICODE_ENVIRONMENT;

/// A program that was started; its handle is closed in the end.
struct Process(HANDLE);

impl Drop for Process {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn start(program: &Path, mut line: Vec<u16>) -> Result<Process, String> {
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
    let variables = block(std::env::vars_os());
    // Not in Discord's folder, which its updater may want to remove.
    let dir = wide(program.parent().unwrap_or(program));
    unsafe {
        let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..std::mem::zeroed() };
        let mut process: PROCESS_INFORMATION = std::mem::zeroed();
        // Not with std: it lets the program inherit handles, and one that
        // tells that a Discord runs would stop the next one.
        let mut start = |flags| {
            CreateProcessW(
                wide(program).as_ptr(), line.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 0,
                flags, variables.as_ptr().cast(), dir.as_ptr(), &startup, &mut process,
            ) != 0
        };
        // Discord runs in a job, and the program must outlive it. Not every
        // job lets a process out, so there is a second try.
        if !start(FLAGS | CREATE_BREAKAWAY_FROM_JOB) && !start(FLAGS) {
            return Err(format!("{}: {}", program.display(), std::io::Error::last_os_error()));
        }
        CloseHandle(process.hThread);
        Ok(Process(process.hProcess))
    }
}

/// Waits for the end of this Discord, and gives the reason if it doesn't come.
fn outcome(process: Process, limit: Duration) -> String {
    let until = Instant::now() + limit;
    let ended = unsafe { WaitForSingleObject(process.0, limit.as_millis() as u32) } == WAIT_OBJECT_0;
    let mut code = 0;
    if ended && unsafe { GetExitCodeProcess(process.0, &mut code) } != 0 && code != 0 {
        return format!("nothing was closed (code {code})");
    }
    // Done, or somebody else is at it: then this Discord is about to end.
    std::thread::sleep(until.saturating_duration_since(Instant::now()));
    format!("Discord still runs after {} s", limit.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn folder(test: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("ruscord restart-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Folder(dir)
    }

    /// A folder with these programs, each a file with that text in it.
    fn beside(d: &Folder, files: &[(&str, &str)]) -> Restart {
        let ours = d.0.join("ours");
        let _ = std::fs::remove_dir_all(&ours);
        std::fs::create_dir_all(&ours).unwrap();
        for (name, text) in files {
            std::fs::write(ours.join(name), format!("MZ\0\u{1}{text}\0more")).unwrap();
        }
        Restart::new(ours, d.0.join(r"phoenix 2\Discord.exe"))
    }

    // What the real programs have in them.
    const OLD_LAUNCHER: (&str, &str) = (NAME, "usage: ruscord [--safe]");
    const NEW_LAUNCHER: (&str, &str) = (LAUNCHER, "usage: ruscord-cli [--safe] restart-now");
    const INSTALLED: (&str, &str) = (NAME, "start restart restart-now");
    const OLDER: (&str, &str) = (NAME, "start restart");

    #[test]
    fn the_programs_are_told_apart_by_what_they_know() {
        let d = folder("which");
        let found = |files: &[(&str, &str)]| {
            let r = beside(&d, files);
            let name = |p: PathBuf| p.strip_prefix(&r.ours).unwrap().display().to_string();
            let way = r.find().map(|w| match w {
                Way::Launcher(p) => format!("{} <folder>", name(p)),
                Way::Now(p) => format!("{} now", name(p)),
            });
            r.look();
            assert_eq!(r.is_ready(), way.is_ok());
            way
        };
        assert_eq!(found(&[OLD_LAUNCHER]).unwrap(), "ruscord.exe <folder>");
        assert_eq!(found(&[INSTALLED]).unwrap(), "ruscord.exe now");
        // What a build makes, and is not installed.
        assert_eq!(found(&[INSTALLED, NEW_LAUNCHER]).unwrap(), "ruscord-cli.exe <folder>");
        assert!(found(&[]).unwrap_err().contains("is not there"));
        // An older one would take it for a normal start.
        assert!(found(&[OLDER]).unwrap_err().contains("does not know restart-now"));
        assert!(found(&[(NAME, "")]).is_err() && found(&[(NAME, "usage: ruscord-scan <exe>")]).is_err());
        assert!(found(&[(LAUNCHER, "")]).is_err() && found(&[("other.exe", INSTALLED.1)]).is_err());
        // A wrong launcher does not stop the right program.
        assert_eq!(found(&[(LAUNCHER, "x"), INSTALLED]).unwrap(), "ruscord.exe now");
    }

    #[test]
    fn it_is_ready_only_after_a_look_and_while_it_can_work() {
        let d = folder("ready");
        let r = beside(&d, &[INSTALLED]);
        assert!(!r.is_ready(), "nobody looked yet");
        r.look();
        assert!(r.is_ready());
        std::fs::remove_file(r.ours.join(NAME)).unwrap();
        assert!(!r.is_ready(), "uninstalled meanwhile");
        let r = beside(&d, &[INSTALLED]);
        r.look();
        r.give_up();
        assert!(!r.is_ready());
    }

    #[test]
    fn each_is_asked_in_its_way() {
        let r = Restart::new(PathBuf::new(), r"C:\Discord\phoenix 2\Discord.exe".into());
        let of = |way: Way| {
            let (program, line) = r.call(&way).unwrap();
            assert_eq!(program, Path::new(r"C:\a b\ruscord.exe"));
            String::from_utf16(&line).unwrap()
        };
        let program = || PathBuf::from(r"C:\a b\ruscord.exe");
        assert_eq!(of(Way::Launcher(program())), "\"C:\\a b\\ruscord.exe\" \"C:\\Discord\\phoenix 2\"\0");
        let (pid, began) = (std::process::id(), began(unsafe { GetCurrentProcess() }).unwrap());
        assert_eq!(of(Way::Now(program())), format!("\"C:\\a b\\ruscord.exe\" restart-now {pid} {began} -- \"C:\\Discord\\phoenix 2\\Discord.exe\"\0"));
        // 100 ns steps since 1601: this process began within the last day.
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64 / 100 + 116_444_736_000_000_000;
        assert!((now - 864_000_000_000..=now).contains(&began));
        let root = line(&program(), &[], Path::new(r"D:\"));
        assert_eq!(String::from_utf16(&root).unwrap(), "\"C:\\a b\\ruscord.exe\" \"D:\\\\\"\0");
    }

    #[test]
    fn the_next_discord_waits_for_nobody() {
        let all = [("A", "1"), ("Phoenix_Start_After_Parent", "7"), ("=C:", r"C:\x")].map(|(n, v)| (n.into(), v.into()));
        assert_eq!(String::from_utf16(&block(all.into_iter())).unwrap(), "A=1\0=C:=C:\\x\0\0\0");
    }

    const SHORT: Duration = Duration::from_millis(300);

    /// In place of ours, a program of Windows that only looks for a file. What
    /// stands after its end does not stop it.
    #[test]
    fn a_refusal_comes_back_at_once() {
        let d = folder("refused");
        let mut bytes = std::fs::read(r"C:\Windows\System32\where.exe").unwrap();
        bytes.extend(NOW.as_bytes());
        for text in [&[][..], b"usage: ruscord [--safe]"] {
            let r = beside(&d, &[]);
            std::fs::write(r.ours.join(NAME), [&bytes[..], text].concat()).unwrap();
            let t = Instant::now();
            let why = r.run();
            assert!(why.starts_with("nothing was closed (code ") && t.elapsed() < LIMIT / 2, "{why}");
        }
    }

    #[test]
    fn what_cannot_be_asked_says_why() {
        let d = folder("cannot");
        assert!(beside(&d, &[]).run().contains("is not there"));
        assert!(beside(&d, &[OLDER]).run().contains("does not know restart-now"));
        let why = beside(&d, &[INSTALLED]).run();
        assert!(why.contains(NAME) && why.contains("os error"), "no program: {why}");
    }

    fn windows(program: &str, words: &[&str], last: &str) -> Process {
        let program = Path::new(r"C:\Windows\System32").join(program);
        start(&program, line(&program, words, Path::new(last))).unwrap()
    }

    #[test]
    fn one_that_is_at_it_gets_time_but_not_forever() {
        // Ended with 0, and one that goes on.
        for process in [windows("where.exe", &[], "cmd.exe"), windows("ping.exe", &["-n", "3"], "127.0.0.1")] {
            let t = Instant::now();
            assert!(outcome(process, SHORT).starts_with("Discord still runs"));
            assert!(t.elapsed() >= SHORT);
        }
    }

    #[test]
    fn no_handle_goes_to_the_program() {
        use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
        use windows_sys::Win32::System::Threading::{CreateEventW, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE};
        let name: Vec<u16> = format!(r"Local\RuscordTest-inherit-{}", std::process::id()).encode_utf16().chain([0]).collect();
        let inherit = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: std::ptr::null_mut(), bInheritHandle: 1 };
        unsafe {
            let event = CreateEventW(&inherit, 1, 0, name.as_ptr());
            assert!(!event.is_null());
            let process = windows("ping.exe", &["-n", "3"], "127.0.0.1");
            CloseHandle(event);
            let left = OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr());
            assert_ne!(WaitForSingleObject(process.0, 0), WAIT_OBJECT_0, "it still runs");
            assert!(left.is_null(), "the program has it");
        }
    }

    #[test]
    fn it_knows_where_it_is() {
        let r = Restart::here().unwrap();
        // In the tests both are the test program.
        assert_eq!(Some(&*r.ours), r.discord.parent());
        assert!(r.discord.is_file());
    }
}
