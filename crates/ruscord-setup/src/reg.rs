//! Text values under `HKEY_CURRENT_USER`.

use std::ffi::OsStr;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD, REG_EXPAND_SZ,
    REG_SZ, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
};

use crate::shortcut::wide;

#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    pub text: String,
    /// Windows replaces `%NAME%` in it (`REG_EXPAND_SZ`).
    pub expand: bool,
}

fn w(s: &str) -> Vec<u16> {
    wide(OsStr::new(s))
}

fn gone(code: u32) -> bool {
    code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND
}

fn done(code: u32) -> Result<(), String> {
    if code == ERROR_SUCCESS {
        return Ok(());
    }
    Err(std::io::Error::from_raw_os_error(code as i32).to_string())
}

/// `None` if there is no such value; an error if it isn't text.
pub fn get(key: &str, name: &str) -> Result<Option<Text>, String> {
    let (key, name) = (w(key), w(name));
    let mut buf = vec![0u16; 1024];
    loop {
        let (mut kind, mut size) = (0, (buf.len() * 2) as u32);
        let code = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
                &mut kind,
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if gone(code) {
            return Ok(None);
        }
        if code == ERROR_MORE_DATA {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        done(code)?;
        let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        return Ok(Some(Text { text: String::from_utf16_lossy(&buf[..end]), expand: kind == REG_EXPAND_SZ }));
    }
}

/// Creates the key if it isn't there.
pub fn set(key: &str, name: &str, value: &Text) -> Result<(), String> {
    let data = w(&value.text);
    let kind = if value.expand { REG_EXPAND_SZ } else { REG_SZ };
    done(unsafe {
        let size = (data.len() * 2) as u32;
        RegSetKeyValueW(HKEY_CURRENT_USER, w(key).as_ptr(), w(name).as_ptr(), kind, data.as_ptr().cast(), size)
    })
}

pub fn set_number(key: &str, name: &str, value: u32) -> Result<(), String> {
    done(unsafe {
        let data: *const u32 = &value;
        RegSetKeyValueW(HKEY_CURRENT_USER, w(key).as_ptr(), w(name).as_ptr(), REG_DWORD, data.cast(), 4)
    })
}

pub fn delete_value(key: &str, name: &str) -> Result<(), String> {
    let code = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, w(key).as_ptr(), w(name).as_ptr()) };
    if gone(code) { Ok(()) } else { done(code) }
}

/// Deletes the key with everything in it.
pub fn delete_key(key: &str) -> Result<(), String> {
    // With an empty name this would empty the whole user registry.
    assert!(key.contains('\\'), "refusing to delete {key:?}");
    let code = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, w(key).as_ptr()) };
    if gone(code) { Ok(()) } else { done(code) }
}
