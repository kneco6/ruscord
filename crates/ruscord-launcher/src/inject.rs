//! Starting a process suspended and loading a DLL into it via an APC.
//!
//! Phoenix only loads its imports from System32 (`DependentLoadFlags`
//! 0x800), so a DLL placed beside it is never picked up. Instead the main
//! thread is created suspended and `LoadLibraryW(dll)` is queued as an APC
//! on it; the APC runs as the thread starts, before the exe's entry point.

use std::ffi::{c_void, OsStr, OsString};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, PAPCFUNC};
use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{VirtualAllocEx, MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, QueueUserAPC, ResumeThread, TerminateProcess, CREATE_SUSPENDED,
    CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION, STARTUPINFOW,
};

use crate::winver::wide;

/// A process started here. Holding the handle means that its pid can't be
/// taken by another process, and its exit code can still be read.
pub struct Process {
    pub pid: u32,
    pub handle: HANDLE,
}

impl Drop for Process {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.handle) };
    }
}

/// `spawn`, for callers that only need the pid.
pub fn spawn_with_dll(exe: &Path, args: &[&str], dll: Option<&Path>, env: &[(&str, &OsStr)]) -> Result<u32, String> {
    spawn(exe, args, dll, env).map(|p| p.pid)
}

/// Starts `exe args…` with the current environment plus `env`, cwd = the
/// exe's folder. If `dll` is given it is loaded before the exe's entry point.
pub fn spawn<S: AsRef<OsStr>>(exe: &Path, args: &[S], dll: Option<&Path>, env: &[(&str, &OsStr)]) -> Result<Process, String> {
    if !exe.is_file() {
        return Err(format!("{} does not exist", exe.display()));
    }
    let app = wide(exe.as_os_str());
    let mut cmd: Vec<u16> = command_line(exe, args);
    let env_block = env_block(env);
    let cwd = wide(exe.parent().unwrap_or(Path::new(".")).as_os_str());

    unsafe {
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let ok = CreateProcessW(
            app.as_ptr(),
            cmd.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
            env_block.as_ptr() as *const c_void,
            cwd.as_ptr(),
            &si,
            &mut pi,
        );
        if ok == 0 {
            return Err(format!("CreateProcessW failed: {}", std::io::Error::last_os_error()));
        }
        let result = match dll {
            Some(dll) => queue_load_library(pi.hProcess, pi.hThread, dll),
            None => Ok(()),
        };
        if let Err(e) = result {
            TerminateProcess(pi.hProcess, 1);
            CloseHandle(pi.hThread);
            CloseHandle(pi.hProcess);
            return Err(e);
        }
        if ResumeThread(pi.hThread) == u32::MAX {
            let e = format!("ResumeThread failed: {}", std::io::Error::last_os_error());
            TerminateProcess(pi.hProcess, 1);
            CloseHandle(pi.hThread);
            CloseHandle(pi.hProcess);
            return Err(e);
        }
        CloseHandle(pi.hThread);
        Ok(Process { pid: pi.dwProcessId, handle: pi.hProcess })
    }
}

unsafe fn queue_load_library(process: *mut c_void, thread: *mut c_void, dll: &Path) -> Result<(), String> {
    let path = wide(dll.as_os_str());
    let bytes = path.len() * 2;
    let remote = VirtualAllocEx(process, std::ptr::null(), bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if remote.is_null() {
        return Err(format!("VirtualAllocEx failed: {}", std::io::Error::last_os_error()));
    }
    let mut written = 0usize;
    if WriteProcessMemory(process, remote, path.as_ptr().cast(), bytes, &mut written) == 0 || written != bytes {
        return Err(format!("WriteProcessMemory failed: {}", std::io::Error::last_os_error()));
    }
    // kernel32 is mapped at the same address in every process of a boot.
    let k32 = wide("kernel32.dll".as_ref());
    let load = GetProcAddress(GetModuleHandleW(k32.as_ptr()), c"LoadLibraryW".as_ptr().cast())
        .ok_or("LoadLibraryW not found")?;
    let apc: PAPCFUNC = Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(usize)>(load));
    if QueueUserAPC(apc, thread, remote as usize) == 0 {
        return Err(format!("QueueUserAPC failed: {}", std::io::Error::last_os_error()));
    }
    Ok(())
}

/// Quoted so that `CommandLineToArgvW`, and C and Rust programs, read back
/// exactly `s`. Arguments can be links from web pages, written to break out
/// of the quotes.
fn quote(s: &OsStr) -> Vec<u16> {
    const QUOTE: u16 = b'"' as u16;
    const BACKSLASH: u16 = b'\\' as u16;
    let mut v = vec![QUOTE];
    let mut backslashes = 0;
    for c in s.encode_wide() {
        if c == QUOTE {
            // Backslashes count as escapes only in front of a quote: double
            // them, and add one for the quote itself.
            v.extend(std::iter::repeat_n(BACKSLASH, backslashes + 1));
        }
        backslashes = if c == BACKSLASH { backslashes + 1 } else { 0 };
        v.push(c);
    }
    v.extend(std::iter::repeat_n(BACKSLASH, backslashes));
    v.push(QUOTE);
    v
}

fn command_line<S: AsRef<OsStr>>(exe: &Path, args: &[S]) -> Vec<u16> {
    let mut v = quote(exe.as_os_str());
    for a in args {
        v.push(b' ' as u16);
        v.extend(quote(a.as_ref()));
    }
    v.push(0);
    v
}

/// Current environment with `overrides` applied, sorted case-insensitively,
/// as a double-NUL-terminated UTF-16 block.
fn env_block(overrides: &[(&str, &OsStr)]) -> Vec<u16> {
    let mut vars: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(k, _)| !overrides.iter().any(|(o, _)| k.to_string_lossy().eq_ignore_ascii_case(o)))
        .collect();
    vars.extend(overrides.iter().map(|(k, v)| (OsString::from(k), v.to_os_string())));
    vars.sort_by_key(|(k, _)| k.to_string_lossy().to_uppercase());
    let mut block = Vec::new();
    for (k, v) in vars {
        block.extend(k.encode_wide());
        block.push(b'=' as u16);
        block.extend(v.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::UI::Shell::CommandLineToArgvW;

    fn parsed(line: &[u16]) -> Vec<String> {
        unsafe {
            let mut n = 0;
            let argv = CommandLineToArgvW(line.as_ptr(), &mut n);
            assert!(!argv.is_null());
            let text = |p: *const u16| {
                let len = (0..).take_while(|i| *p.add(*i) != 0).count();
                String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
            };
            let all = (0..n as usize).map(|i| text(*argv.add(i))).collect();
            LocalFree(argv.cast());
            all
        }
    }

    #[test]
    fn hostile_link_stays_one_argument() {
        let exe = r"C:\Users\Jörg Ä\Discord.exe";
        let hostile = [
            r#"discord://a" --evil "b"#,
            r"C:\dir with space\",
            "",
            "ä",
            r#"\"#,
            r#"a\\"#,
            r#"a\" --evil"#,
            r#"a\\" --evil \\\"b"#,
            r#"""""#,
            "tab\tand\nline",
            "& calc.exe | %PATH% ^",
        ];
        for a in hostile {
            assert_eq!(parsed(&command_line(Path::new(exe), &[a])), [exe, a]);
        }
        let mut all = vec![exe];
        all.extend(hostile);
        assert_eq!(parsed(&command_line(Path::new(exe), &hostile)), all);
    }
}
