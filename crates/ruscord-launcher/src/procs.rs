//! Finding and closing processes that run from a given folder.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, BOOL, ERROR_INVALID_PARAMETER, FILETIME, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, TRUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::JobObjects::{
    JobObjectExtendedLimitInformation, QueryInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::ProcessStatus::{K32EnumProcessModules, K32GetModuleBaseNameW};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
    PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, PROCESS_VM_READ,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE};

fn parts(p: &Path) -> Vec<String> {
    p.components()
        .filter(|c| !matches!(c, Component::CurDir))
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .collect()
}

/// True if `image` lies inside `dir` (whole components, case-insensitive).
pub fn in_folder(image: &Path, dir: &Path) -> bool {
    // A relative or empty dir has no drive to anchor it and would match anything.
    if !dir.is_absolute() {
        return false;
    }
    let (i, d) = (parts(image), parts(dir));
    i.len() > d.len() && i[..d.len()] == d[..]
}

/// An open handle to a process, closed on drop. Holding it from discovery to
/// exit means a reused pid can never point us at an unrelated process.
pub(crate) struct Proc {
    pub(crate) pid: u32,
    pub(crate) handle: HANDLE,
}

impl Proc {
    /// To look at and to wait for.
    pub(crate) fn open(pid: u32) -> Option<Proc> {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid) };
        (!handle.is_null()).then_some(Proc { pid, handle })
    }

    pub(crate) fn image(&self) -> Option<PathBuf> {
        image_path(self.handle)
    }

    pub(crate) fn began(&self) -> Option<u64> {
        began(self.handle).ok()
    }
}

/// From when to when a process ran, since 1970. No end: it still runs.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Life {
    pub(crate) began: Duration,
    pub(crate) ended: Option<Duration>,
}

impl Proc {
    pub(crate) fn life(&self) -> Option<Life> {
        // Asked first: Windows says when it ended only once it has.
        let has_ended = exit_code(self.handle).is_some();
        let (began, ended) = times(self.handle).ok()?;
        Some(Life { began: since_1970(began), ended: has_ended.then(|| since_1970(ended)) })
    }
}

/// A FILETIME as a time since 1970.
pub(crate) fn since_1970(filetime: u64) -> Duration {
    Duration::from_nanos((filetime.saturating_sub(116_444_736_000_000_000)).saturating_mul(100))
}

impl Drop for Proc {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.handle) };
    }
}

/// When this process began, as a FILETIME.
pub(crate) fn began(process: HANDLE) -> std::io::Result<u64> {
    Ok(times(process)?.0)
}

/// When it began and ended.
fn times(process: HANDLE) -> std::io::Result<(u64, u64)> {
    let mut t = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
    let [a, b, c, d] = &mut t;
    if unsafe { GetProcessTimes(process, a, b, c, d) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let number = |t: &FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
    Ok((number(&t[0]), number(&t[1])))
}

/// `None` while it runs.
pub(crate) fn exit_code(process: HANDLE) -> Option<u32> {
    let mut code = 0;
    unsafe { WaitForSingleObject(process, 0) == WAIT_OBJECT_0 && GetExitCodeProcess(process, &mut code) != 0 }.then_some(code)
}

fn image_path(h: HANDLE) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) };
    (ok != 0).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
}

/// Opens every other process whose exe is inside `dir`. Asks for terminate
/// rights, and falls back to query + wait (e.g. an elevated Discord) so such
/// a process is still seen, and reported if it cannot be closed.
fn open_in(dir: &Path) -> Vec<Proc> {
    let dir = final_path(dir);
    open_matching(true, |image| in_folder(&final_path(image), &dir))
}

/// `p` with junctions, symlinks, subst drives and 8.3 names resolved, as a
/// plain Win32 path; `p` itself if it can't be resolved.
pub fn final_path(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).map_or_else(|_| p.to_path_buf(), |c| strip_verbatim(&c))
}

/// `\\?\C:\x` → `C:\x` and `\\?\UNC\srv\share` → `\\srv\share`.
fn strip_verbatim(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        p.to_path_buf()
    }
}

/// True if `image` runs from an `app-*` folder (the Electron client) of the
/// Discord root that holds `install_dir`. An integrated Phoenix install
/// shares that client's single-instance lock, so while it runs, a Phoenix
/// launch is handed to it and quits.
pub fn is_electron_image(image: &Path, install_dir: &Path) -> bool {
    let Some(root) = install_dir.parent().filter(|r| r.is_absolute()) else {
        return false;
    };
    let (i, r) = (parts(image), parts(root));
    in_folder(image, root) && i.len() > r.len() + 1 && i[r.len()].starts_with("app-")
}

/// Pids of the Electron client running from the Discord root above
/// `install_dir`. Only looks; never asks for rights to close them.
pub fn electron_running(install_dir: &Path) -> Vec<u32> {
    let dir = final_path(install_dir);
    running_images(|image| is_electron_image(&final_path(image), &dir))
}

/// Pids of the other processes whose exe `keep` accepts. Only looks.
pub fn running_images(keep: impl Fn(&Path) -> bool) -> Vec<u32> {
    open_matching(false, keep).iter().map(|p| p.pid).collect()
}

/// A running process, without a look at it.
pub(crate) struct Listed {
    pub(crate) pid: u32,
    /// Of the one that started it, which may be gone.
    pub(crate) parent: u32,
    pub(crate) name: String,
}

/// All of them. This is done all the time, so it opens none.
pub(crate) fn list() -> Vec<Listed> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snap, &mut e) != 0;
        while more {
            let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            out.push(Listed { pid: e.th32ProcessID, parent: e.th32ParentProcessID, name: String::from_utf16_lossy(&e.szExeFile[..len]) });
            more = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
    out
}

/// To read its memory too. Fails for one with more rights than this program.
fn open_to_read(pid: u32) -> Option<Proc> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid) };
    (!handle.is_null()).then_some(Proc { pid, handle })
}

/// Whether the process has a DLL of this name in it. `None` if that can't be
/// told, for example because it is only just starting.
pub(crate) fn has_module(pid: u32, name: &str) -> Option<bool> {
    let p = open_to_read(pid)?;
    let mut all = vec![std::ptr::null_mut(); 2048];
    unsafe {
        let mut needed = 0;
        let size = (all.len() * std::mem::size_of::<usize>()) as u32;
        if K32EnumProcessModules(p.handle, all.as_mut_ptr(), size, &mut needed) == 0 || needed == 0 || needed > size {
            return None;
        }
        all.truncate(needed as usize / std::mem::size_of::<usize>());
        Some(all.iter().any(|m| {
            let mut buf = [0u16; 260];
            let n = K32GetModuleBaseNameW(p.handle, *m, buf.as_mut_ptr(), buf.len() as u32) as usize;
            String::from_utf16_lossy(&buf[..n]).eq_ignore_ascii_case(name)
        }))
    }
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryInformationProcess(process: HANDLE, class: i32, out: *mut std::ffi::c_void, size: u32, needed: *mut u32) -> i32;
}

/// The command line of a process, and its variables as `name=value`, each
/// with a 0 at the end.
pub(crate) fn told(pid: u32) -> Option<(Vec<u16>, Vec<u16>)> {
    // Where Windows keeps them, the same since Vista (64-bit).
    const PARAMETERS: usize = 0x20;
    const LINE: usize = 0x70;
    const VARIABLES: usize = 0x80;
    const VARIABLES_SIZE: usize = 0x3F0;
    /// More than Windows allows for either.
    const MOST: usize = 1 << 20;
    let p = open_to_read(pid)?;
    let read = |at: usize, bytes: usize| -> Option<Vec<u16>> {
        if at == 0 || bytes > MOST {
            return None;
        }
        let mut buf = vec![0u16; bytes / 2];
        let mut n = 0;
        let ok = unsafe { ReadProcessMemory(p.handle, at as *const _, buf.as_mut_ptr().cast(), buf.len() * 2, &mut n) };
        (ok != 0 && n == buf.len() * 2).then_some(buf)
    };
    let number = |at: usize| read(at, 8).map(|w| w.iter().rev().fold(0usize, |n, w| n << 16 | usize::from(*w)));
    // Its second field is where the process' own block is.
    let mut basic = [0usize; 6];
    let size = std::mem::size_of_val(&basic) as u32;
    if unsafe { NtQueryInformationProcess(p.handle, 0, basic.as_mut_ptr().cast(), size, std::ptr::null_mut()) } < 0 || basic[1] == 0 {
        return None;
    }
    let parameters = number(basic[1] + PARAMETERS).filter(|p| *p != 0)?;
    let line = read(number(parameters + LINE + 8)?, number(parameters + LINE)? & 0xFFFF)?;
    let variables = read(number(parameters + VARIABLES)?, number(parameters + VARIABLES_SIZE)?)?;
    Some((line, variables))
}

fn open_matching(terminate: bool, keep: impl Fn(&Path) -> bool) -> Vec<Proc> {
    open_with_parents(terminate, keep).into_iter().map(|(p, _)| p).collect()
}

/// Each with the pid of the process that started it.
fn open_with_parents(terminate: bool, keep: impl Fn(&Path) -> bool) -> Vec<(Proc, u32)> {
    let me = std::process::id();
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snap, &mut e) != 0;
        while more {
            let pid = e.th32ProcessID;
            if pid != me && pid != 0 {
                let query = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
                let mut h = if terminate { OpenProcess(query | PROCESS_TERMINATE, 0, pid) } else { std::ptr::null_mut() };
                if h.is_null() {
                    h = OpenProcess(query, 0, pid);
                }
                if !h.is_null() {
                    let p = Proc { pid, handle: h };
                    if image_path(h).is_some_and(|i| keep(&i)) {
                        out.push((p, e.th32ParentProcessID));
                    }
                }
            }
            more = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
    out
}

unsafe extern "system" fn post_close(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let pids = &*(lparam as *const HashSet<u32>);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pids.contains(&pid) {
        PostMessageW(hwnd, WM_CLOSE, 0, 0);
    }
    TRUE
}

/// The windows of some processes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Windows {
    None,
    Hidden,
    /// Also if minimized.
    Shown,
}

pub(crate) fn windows_of(pids: &[u32]) -> Windows {
    unsafe extern "system" fn look(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let (pids, found) = &mut *(lparam as *mut (&[u32], Windows));
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pids.contains(&pid) {
            *found = if IsWindowVisible(hwnd) != 0 { Windows::Shown } else { Windows::Hidden };
        }
        // Zero ends the search.
        BOOL::from(*found != Windows::Shown)
    }
    let mut all = (pids, Windows::None);
    unsafe { EnumWindows(Some(look), &raw mut all as LPARAM) };
    all.1
}

/// True if this process is in a job that ends it once nobody holds the job, as
/// may happen when the program that started it ends. If jobs are nested,
/// Windows tells only about the innermost.
pub fn ends_with_job() -> bool {
    unsafe {
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        let size = std::mem::size_of_val(&info) as u32;
        // Fails if there is no job.
        QueryInformationJobObject(std::ptr::null_mut(), JobObjectExtendedLimitInformation, (&raw mut info).cast(), size, std::ptr::null_mut()) != 0
            && info.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE != 0
    }
}

/// Adds what the process `pid`, or one of `helpers`, has started from `folder`.
/// All of these must be held open, so that their pids still mean them.
fn add_helpers(pid: u32, started: u64, folder: &Path, helpers: &mut Vec<Proc>) {
    let mut rest = open_with_parents(true, |image| in_folder(&final_path(image), folder));
    loop {
        let known: HashSet<u32> = helpers.iter().map(|p| p.pid).chain([pid]).collect();
        rest.retain(|(p, _)| !known.contains(&p.pid));
        // One that is older was started by an earlier owner of the pid.
        let (its, others): (Vec<_>, Vec<_>) = rest.into_iter().partition(|(p, parent)| known.contains(parent) && began(p.handle).is_ok_and(|b| b >= started));
        if its.is_empty() {
            return;
        }
        helpers.extend(its.into_iter().map(|(p, _)| p));
        rest = others;
    }
}

/// Closes the process `pid` if it began at `started` and runs from `exe`, and
/// then what it started from the same folder. First politely; after `patience`
/// by force, which may take up to `dying`, or longer: whoever needs its end
/// has to wait for that. False if there is no such process, an error if it
/// can't be opened.
pub(crate) fn close_exactly(pid: u32, started: u64, exe: &Path, patience: Duration, dying: Duration) -> Result<bool, String> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid) };
    if handle.is_null() {
        let e = std::io::Error::last_os_error();
        // What Windows says when there is no such process.
        return if e.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) { Ok(false) } else { Err(e.to_string()) };
    }
    // As long as this is open, nobody else gets the pid.
    let main = Proc { pid, handle };
    let ends = |p: &Proc, within: Duration| unsafe { WaitForSingleObject(p.handle, within.as_millis() as u32) } == WAIT_OBJECT_0;
    let image = image_path(handle).map(|i| final_path(&i));
    if ends(&main, Duration::ZERO) || began(handle).ok() != Some(started) || image != Some(final_path(exe)) {
        return Ok(false);
    }
    let folder = final_path(exe).parent().map(Path::to_path_buf).unwrap_or_default();
    // Before it ends: a helper may end first, and then nothing says whose its own are.
    let mut helpers: Vec<Proc> = Vec::new();
    add_helpers(pid, started, &folder, &mut helpers);

    // Discord may only hide its window then.
    unsafe { EnumWindows(Some(post_close), &HashSet::from([pid]) as *const HashSet<u32> as LPARAM) };
    if !ends(&main, patience) {
        // 0, because an error would look like a crash.
        unsafe { TerminateProcess(handle, 0) };
        ends(&main, dying);
    }
    // It may have started more meanwhile.
    add_helpers(pid, started, &folder, &mut helpers);
    let deadline = Instant::now() + Duration::from_secs(1);
    for p in &helpers {
        if !ends(p, deadline.saturating_duration_since(Instant::now())) {
            unsafe { TerminateProcess(p.handle, 0) };
            ends(p, Duration::from_secs(2));
        }
    }
    Ok(true)
}

/// WM_CLOSE to their windows, up to 1.5 s, then TerminateProcess. Returns
/// how many exited.
fn close_round(procs: &[Proc]) -> usize {
    let set: HashSet<u32> = procs.iter().map(|p| p.pid).collect();
    unsafe {
        EnumWindows(Some(post_close), &set as *const HashSet<u32> as LPARAM);
    }
    let deadline = Instant::now() + Duration::from_millis(1500);
    let mut exited = 0;
    for p in procs {
        unsafe {
            let left = deadline.saturating_duration_since(Instant::now()).as_millis() as u32;
            if WaitForSingleObject(p.handle, left) == WAIT_TIMEOUT {
                // 0, because an error would look like a crash to `ruscord.exe`.
                TerminateProcess(p.handle, 0);
            }
            if WaitForSingleObject(p.handle, 2000) == WAIT_OBJECT_0 {
                exited += 1;
            }
        }
    }
    exited
}

/// Closes every process whose exe is inside `dir`: posts WM_CLOSE to their
/// windows, waits up to 1.5 s, then terminates what is left. A second round
/// catches helpers started meanwhile. Returns how many exited, or an error
/// naming the pids still running (Discord would hand off to them and exit).
pub fn close_running(dir: &Path) -> Result<usize, String> {
    let mut closed = 0;
    for _ in 0..2 {
        let procs = open_in(dir);
        if procs.is_empty() {
            return Ok(closed);
        }
        closed += close_round(&procs);
    }
    let left: Vec<u32> = open_in(dir).iter().map(|p| p.pid).collect();
    if left.is_empty() {
        Ok(closed)
    } else {
        Err(format!(
            "could not close Discord process(es) {left:?} running from {}; quit Discord yourself and try again",
            dir.display()
        ))
    }
}

pub fn is_running(pid: u32) -> bool {
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if h.is_null() {
            return false;
        }
        let running = WaitForSingleObject(h, 0) == WAIT_TIMEOUT;
        CloseHandle(h);
        running
    }
}

/// Terminates `pid` if it is still running.
pub fn kill(pid: u32) {
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
        if !h.is_null() {
            TerminateProcess(h, 1);
            WaitForSingleObject(h, 2000);
            CloseHandle(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// It has been told to end, so it will: that is no reason to give up.
    #[test]
    fn a_process_that_takes_long_to_end_counts_as_closed() {
        use std::os::windows::io::AsRawHandle;
        let cmd = Path::new(r"C:\Windows\System32\cmd.exe");
        let mut child = std::process::Command::new(cmd).args(["/C", "ping -n 30 127.0.0.1 >nul"]).spawn().unwrap();
        let started = began(child.as_raw_handle()).unwrap();
        assert_eq!(close_exactly(child.id(), started, cmd, Duration::ZERO, Duration::ZERO), Ok(true));
        assert_eq!(child.wait().unwrap().code(), Some(0));
    }

    #[test]
    fn in_folder_matches_component_not_prefix() {
        assert!(in_folder(Path::new(r"C:\a\b\x.exe"), Path::new(r"C:\A\b")));
        assert!(in_folder(Path::new(r"C:\a\b\sub\x.exe"), Path::new(r"C:\a\b\")));
        assert!(!in_folder(Path::new(r"C:\a\bb\x.exe"), Path::new(r"C:\a\b")));
        assert!(!in_folder(Path::new(r"D:\a\b\x.exe"), Path::new(r"C:\a\b")));
    }

    #[test]
    fn strip_verbatim_keeps_plain_win32_paths() {
        assert_eq!(strip_verbatim(Path::new(r"\\?\C:\a\b")), PathBuf::from(r"C:\a\b"));
        assert_eq!(strip_verbatim(Path::new(r"\\?\UNC\srv\share\x")), PathBuf::from(r"\\srv\share\x"));
        assert_eq!(strip_verbatim(Path::new(r"C:\a")), PathBuf::from(r"C:\a"));
    }

    #[test]
    fn electron_image_is_an_app_folder_of_the_parent_root() {
        let install = Path::new(r"C:\L\Discord\phoenix-2.0.1");
        assert!(is_electron_image(Path::new(r"C:\L\Discord\app-1.0.9275\Discord.exe"), install));
        assert!(is_electron_image(Path::new(r"C:\l\discord\APP-1.0.9275\modules\x\y.exe"), install));
        assert!(!is_electron_image(Path::new(r"C:\L\Discord\phoenix-2.0.1\Discord.exe"), install));
        assert!(!is_electron_image(Path::new(r"C:\L\Discord\Update.exe"), install));
        assert!(!is_electron_image(Path::new(r"C:\L\Other\app-1.0\Discord.exe"), install));
        assert!(!is_electron_image(Path::new(r"C:\L\Discord\app-1.0\Discord.exe"), Path::new("phoenix")));
    }

    #[test]
    fn in_folder_rejects_relative_or_empty_dir() {
        // A relative dir has no prefix to compare, so every path would "match".
        let img = Path::new(r"C:\Windows\explorer.exe");
        assert!(!in_folder(img, Path::new("")));
        assert!(!in_folder(img, Path::new(".")));
        assert!(!in_folder(img, Path::new("Windows")));
        assert!(!in_folder(img, Path::new(r"\Windows")));
    }
}
