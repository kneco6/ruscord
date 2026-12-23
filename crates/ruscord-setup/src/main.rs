//! `RuscordInstaller.exe [--uninstall]`

#![windows_subsystem = "windows"]

use std::ptr::{null, null_mut};
use std::sync::Arc;

use ruscord_launcher::discord::shared_name;
use ruscord_setup::checks::{as_admin, is_redirected, AS_ADMIN, REDIRECTED};
use ruscord_setup::steps::{Inside, Target};
use ruscord_setup::window::{Options, Window, CLASS};
use ruscord_setup::work::Real;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, MessageBoxW, SetForegroundWindow, ShowWindow, MB_ICONINFORMATION, MB_OK, SW_RESTORE,
};

include!("system_dlls.rs");
// `FILES`, see build.rs.
include!(concat!(env!("OUT_DIR"), "/files.rs"));

const ONE: &str = "Local\\RuscordInstaller";

fn main() {
    only_system_dlls();
    if show_open_one() {
        return;
    }
    let redirected = || std::env::var_os("LOCALAPPDATA").is_some_and(|d| is_redirected(d.as_ref()));
    if let Some(why) = as_admin().then_some(AS_ADMIN).or_else(|| redirected().then_some(REDIRECTED)) {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        unsafe { MessageBoxW(null_mut(), wide(why).as_ptr(), wide("Ruscord installer").as_ptr(), MB_OK | MB_ICONINFORMATION) };
        return;
    }
    let to_uninstall = std::env::args_os().any(|a| a == "--uninstall");
    let work = Arc::new(Real::new(FILES));
    let title = "Ruscord installer".into();
    match Window::create(work, Options { title, to_uninstall, ..Options::default() }) {
        Ok(w) => w.run(),
        Err(e) => eprintln!("RuscordInstaller: {e}"),
    }
}

/// Two installers at once would undo each other's work, so a second one
/// brings the first to the front.
fn show_open_one() -> bool {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    // Another in a test must not show the person's.
    let name = shared_name(ONE, &Target::real().discord);
    unsafe {
        // Held until the process ends.
        CreateMutexW(null(), 0, wide(&name).as_ptr());
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return false;
        }
        if name != ONE {
            return true;
        }
        let open = FindWindowW(wide(CLASS).as_ptr(), null_mut());
        ShowWindow(open, SW_RESTORE);
        SetForegroundWindow(open);
        true
    }
}
