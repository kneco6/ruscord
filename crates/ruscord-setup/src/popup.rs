//! The small windows of `ruscord.exe` about updates, in Windows' own style.

use std::ptr::{null, null_mut};

use windows_sys::core::HRESULT;
use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, WPARAM};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, SetWindowPos, HWND_NOTOPMOST, HWND_TOPMOST, MB_OK, MB_SETFOREGROUND, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_SHOWNORMAL};

use crate::look::wide;

const UPDATE: i32 = 101;
const LATER: i32 = 102;

/// "Ruscord 1.2.3 is available". True only after a click on Update.
pub fn update(version: &str, page: &str) -> bool {
    let (title, text, page) = (wide("Ruscord"), wide(&format!("Ruscord {version} is available")), wide(page));
    let link = wide("<a href=\"new\">What's new</a>");
    let (yes, later) = (wide("Update"), wide("Later"));
    let buttons = [
        TASKDIALOG_BUTTON { nButtonID: UPDATE, pszButtonText: yes.as_ptr() },
        TASKDIALOG_BUTTON { nButtonID: LATER, pszButtonText: later.as_ptr() },
    ];
    let mut clicked = 0;
    unsafe {
        let mut c: TASKDIALOGCONFIG = std::mem::zeroed();
        c.cbSize = size_of::<TASKDIALOGCONFIG>() as u32;
        c.dwFlags = TDF_ENABLE_HYPERLINKS | TDF_ALLOW_DIALOG_CANCELLATION;
        c.pszWindowTitle = title.as_ptr();
        c.pszMainInstruction = text.as_ptr();
        c.pszContent = link.as_ptr();
        c.cButtons = buttons.len() as u32;
        c.pButtons = buttons.as_ptr();
        // It appears by itself, maybe while someone is typing.
        c.nDefaultButton = LATER;
        c.pfCallback = Some(happened);
        c.lpCallbackData = page.as_ptr() as isize;
        // Only comctl32 6 has it, which programs without our manifest, such as
        // the tests, don't get. As an import it would keep those from starting.
        let Some(show) = GetProcAddress(LoadLibraryW(wide("comctl32.dll").as_ptr()), c"TaskDialogIndirect".as_ptr().cast()) else { return false };
        type Show = unsafe extern "system" fn(*const TASKDIALOGCONFIG, *mut i32, *mut i32, *mut BOOL) -> HRESULT;
        let show: Show = std::mem::transmute(show);
        show(&c, &mut clicked, null_mut(), null_mut()) == 0 && clicked == UPDATE
    }
}

unsafe extern "system" fn happened(hwnd: HWND, what: TASKDIALOG_NOTIFICATIONS, _: WPARAM, _: LPARAM, page: isize) -> HRESULT {
    if what == TDN_CREATED {
        // A program in the background opens its windows behind the others.
        // This brings it up without taking the keyboard from anyone.
        for z in [HWND_TOPMOST, HWND_NOTOPMOST] {
            SetWindowPos(hwnd, z, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }
    if what == TDN_HYPERLINK_CLICKED {
        ShellExecuteW(hwnd, wide("open").as_ptr(), page as *const u16, null(), null(), SW_SHOWNORMAL);
    }
    0
}

pub fn tell(text: &str) {
    unsafe { MessageBoxW(null_mut(), wide(text).as_ptr(), wide("Ruscord").as_ptr(), MB_OK | MB_SETFOREGROUND) };
}
