//! File version and Authenticode signature checks (Windows APIs).

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Cryptography::{CertGetNameStringW, CERT_NAME_SIMPLE_DISPLAY_TYPE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ,
    OPEN_EXISTING,
};
use windows_sys::Win32::Security::WinTrust::{
    WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
    WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_REVOKE_NONE,
    WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
};

pub(crate) fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

/// The `FileVersion` string from the exe's version resource.
pub fn file_version(exe: &Path) -> Option<String> {
    let path = wide(exe.as_os_str());
    unsafe {
        let size = GetFileVersionInfoSizeW(path.as_ptr(), std::ptr::null_mut());
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(path.as_ptr(), 0, size, buf.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let mut p: *mut c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let q = wide("\\VarFileInfo\\Translation".as_ref());
        if VerQueryValueW(buf.as_ptr().cast(), q.as_ptr(), &mut p, &mut len) == 0 || len < 4 {
            return None;
        }
        let lang = *(p as *const u16);
        let cp = *(p as *const u16).add(1);
        let q = wide(format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\FileVersion").as_ref());
        if VerQueryValueW(buf.as_ptr().cast(), q.as_ptr(), &mut p, &mut len) == 0 || len == 0 {
            return None;
        }
        let s = std::slice::from_raw_parts(p as *const u16, len as usize);
        let s = String::from_utf16_lossy(s);
        Some(s.trim_end_matches('\0').trim().to_owned())
    }
}

/// The publisher name on Discord's own Authenticode signatures.
pub const DISCORD_SIGNER: &str = "Discord Inc.";

/// The exe, opened so that nobody can write, rename or delete it while this
/// is held. Kept from the signature check until the process is started, so
/// the file that starts is the file that was checked.
pub struct LockedExe {
    pub path: PathBuf,
    handle: HANDLE,
}

impl LockedExe {
    pub fn open(path: &Path) -> Result<LockedExe, String> {
        let w = wide(path.as_os_str());
        let handle = unsafe {
            CreateFileW(w.as_ptr(), GENERIC_READ, FILE_SHARE_READ, std::ptr::null(), OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, std::ptr::null_mut())
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(format!("{}: {}", path.display(), std::io::Error::last_os_error()));
        }
        Ok(LockedExe { path: path.to_path_buf(), handle })
    }
}

impl Drop for LockedExe {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.handle) };
    }
}

/// The signer's name if the file has a valid Authenticode signature, else
/// `None`. No UI, no revocation check, no network fetches.
pub fn signer(exe: &LockedExe) -> Option<String> {
    let path = wide(exe.path.as_os_str());
    unsafe {
        let mut file = WINTRUST_FILE_INFO {
            cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
            pcwszFilePath: path.as_ptr(),
            hFile: exe.handle,
            pgKnownSubject: std::ptr::null_mut(),
        };
        let mut data: WINTRUST_DATA = std::mem::zeroed();
        data.cbStruct = std::mem::size_of::<WINTRUST_DATA>() as u32;
        data.dwUIChoice = WTD_UI_NONE;
        data.fdwRevocationChecks = WTD_REVOKE_NONE;
        data.dwUnionChoice = WTD_CHOICE_FILE;
        data.Anonymous = WINTRUST_DATA_0 { pFile: &mut file };
        data.dwStateAction = WTD_STATEACTION_VERIFY;
        data.dwProvFlags = WTD_CACHE_ONLY_URL_RETRIEVAL;
        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let status = WinVerifyTrust(std::ptr::null_mut(), &mut action, (&mut data as *mut WINTRUST_DATA).cast());
        let name = if status == 0 { signer_name(data.hWVTStateData) } else { None };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(std::ptr::null_mut(), &mut action, (&mut data as *mut WINTRUST_DATA).cast());
        name
    }
}

/// Simple display name of the leaf certificate of the first signer.
unsafe fn signer_name(state: HANDLE) -> Option<String> {
    let prov = WTHelperProvDataFromStateData(state);
    if prov.is_null() {
        return None;
    }
    let sgnr = WTHelperGetProvSignerFromChain(prov, 0, 0, 0);
    if sgnr.is_null() || (*sgnr).csCertChain == 0 || (*sgnr).pasCertChain.is_null() {
        return None;
    }
    let cert = (*(*sgnr).pasCertChain).pCert;
    if cert.is_null() {
        return None;
    }
    let mut buf = [0u16; 256];
    let n = CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, std::ptr::null(), buf.as_mut_ptr(), buf.len() as u32);
    (n > 1).then(|| String::from_utf16_lossy(&buf[..n as usize - 1]))
}

/// `signer` for a path; `None` if the file can't be opened.
pub fn signer_of(path: &Path) -> Option<String> {
    signer(&LockedExe::open(path).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> Option<std::path::PathBuf> {
        std::env::var_os("RUSCORD_TEST_DIR").map(Into::into)
    }

    #[test]
    fn real_version() {
        let Some(d) = dir() else { return eprintln!("RUSCORD_TEST_DIR not set; skipping") };
        assert_eq!(file_version(&d.join("DiscordDevelopment.exe")).as_deref(), Some("2.0.102043"));
    }

    #[test]
    fn real_signers() {
        let Some(d) = dir() else { return eprintln!("RUSCORD_TEST_DIR not set; skipping") };
        assert_eq!(signer_of(&d.join("discord_media.exe")).as_deref(), Some(DISCORD_SIGNER));
        // Signed by Discord, then modified: the hash no longer matches.
        assert_eq!(signer_of(&d.join("DiscordDevelopment.exe")), None);
    }

    #[test]
    fn other_publishers_are_reported_by_name() {
        let git = Path::new(r"C:\Program Files\Git\cmd\git.exe");
        if !git.is_file() {
            return eprintln!("no Git for Windows; skipping");
        }
        assert_eq!(signer_of(git).as_deref(), Some("Johannes Schindelin"));
    }

    #[test]
    fn locked_exe_cannot_be_changed_until_dropped() {
        let d = crate::testdir::tempdir();
        let exe = d.path().join("x.exe");
        std::fs::write(&exe, b"one").unwrap();
        let lock = LockedExe::open(&exe).unwrap();
        assert!(std::fs::write(&exe, b"two").is_err(), "write went through");
        assert!(std::fs::rename(&exe, d.path().join("y.exe")).is_err(), "rename went through");
        assert_eq!(std::fs::read(&exe).unwrap(), b"one", "reads still work");
        drop(lock);
        std::fs::write(&exe, b"two").unwrap();
    }

    #[test]
    fn missing_file_has_no_version_or_signature() {
        let p = Path::new("C:/definitely/not/here.exe");
        assert_eq!(file_version(p), None);
        assert_eq!(signer_of(p), None);
        assert!(LockedExe::open(p).is_err());
    }
}
