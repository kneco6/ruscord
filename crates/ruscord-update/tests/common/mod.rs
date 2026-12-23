//! A console without a window, to type at hidden prompts.

use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::io::FromRawHandle;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Console::{ClosePseudoConsole, CreatePseudoConsole, COORD};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess, InitializeProcThreadAttributeList, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
    EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, STARTF_USESTDHANDLES, STARTUPINFOEXW,
};

const PATIENCE: Duration = Duration::from_secs(60);

/// Runs `command`. For each step it waits until the text is on the screen, and
/// then types the answer. Returns the exit code and all that was shown.
pub fn in_console(command: &str, steps: &[(&str, &str)]) -> (u32, String) {
    unsafe {
        let (mut in_r, mut in_w, mut out_r, mut out_w): (HANDLE, HANDLE, HANDLE, HANDLE) = (null_mut(), null_mut(), null_mut(), null_mut());
        assert!(CreatePipe(&mut in_r, &mut in_w, null(), 0) != 0 && CreatePipe(&mut out_r, &mut out_w, null(), 0) != 0);
        let mut console = Default::default();
        assert_eq!(CreatePseudoConsole(COORD { X: 250, Y: 100 }, in_r, out_w, 0, &mut console), 0);
        CloseHandle(in_r);
        CloseHandle(out_w);

        let mut size = 0;
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size);
        let mut list = vec![0usize; size / 8 + 1];
        let mut start: STARTUPINFOEXW = std::mem::zeroed();
        start.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        // Or it would get the redirected ones of the test.
        start.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        start.lpAttributeList = list.as_mut_ptr().cast();
        assert!(InitializeProcThreadAttributeList(start.lpAttributeList, 1, 0, &mut size) != 0);
        assert!(UpdateProcThreadAttribute(start.lpAttributeList, 0, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize, console as *const _, size_of_val(&console), null_mut(), null()) != 0);
        let mut line: Vec<u16> = command.encode_utf16().chain([0]).collect();
        let mut p: PROCESS_INFORMATION = std::mem::zeroed();
        assert!(CreateProcessW(null(), line.as_mut_ptr(), null(), null(), 0, EXTENDED_STARTUPINFO_PRESENT, null(), null(), &start.StartupInfo, &mut p) != 0, "{command}");
        DeleteProcThreadAttributeList(start.lpAttributeList);

        let shown = Arc::<Mutex<String>>::default();
        let (mut keyboard, mut screen, all) = (File::from_raw_handle(in_w), File::from_raw_handle(out_r), shown.clone());
        let reader = std::thread::spawn(move || {
            let mut buf = [0; 4096];
            while let Ok(n @ 1..) = screen.read(&mut buf) {
                all.lock().unwrap().push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        });
        let (end, mut from) = (Instant::now() + PATIENCE, 0);
        for (text, answer) in steps {
            loop {
                let found = shown.lock().unwrap()[from..].find(text);
                if let Some(at) = found {
                    from += at + text.len();
                    break;
                }
                if Instant::now() > end || WaitForSingleObject(p.hProcess, 20) == WAIT_OBJECT_0 && !shown.lock().unwrap()[from..].contains(text) {
                    TerminateProcess(p.hProcess, 99);
                    panic!("no {text:?} in: {}", shown.lock().unwrap());
                }
            }
            // The prompt is there just before the program reads.
            std::thread::sleep(Duration::from_millis(300));
            write!(keyboard, "{answer}\r").unwrap();
        }
        if WaitForSingleObject(p.hProcess, PATIENCE.as_millis() as u32) != WAIT_OBJECT_0 {
            TerminateProcess(p.hProcess, 99);
        }
        let mut code = 0;
        GetExitCodeProcess(p.hProcess, &mut code);
        ClosePseudoConsole(console);
        reader.join().unwrap();
        CloseHandle(p.hProcess);
        CloseHandle(p.hThread);
        let shown = shown.lock().unwrap().clone();
        (code, shown)
    }
}
