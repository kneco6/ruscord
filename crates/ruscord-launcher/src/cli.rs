//! Argument parsing and launch decisions for `ruscord-cli`, kept pure for tests.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use ruscord_scan::report::{ScanReport, Status};

use crate::winver::DISCORD_SIGNER;

pub const USAGE: &str = "usage: ruscord-cli [--safe] [--allow-unsigned] [--scan-only] <install folder or exe>
exit codes: 0 started (or scanned), 1 bad arguments, 2 error, 3 signature refused, 4 ruscord.dll missing,
            5 Discord could not be closed, 6 the Electron Discord is running";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub safe: bool,
    pub allow_unsigned: bool,
    pub scan_only: bool,
    pub target: PathBuf,
}

/// A reason to stop, with the process exit code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exit {
    pub code: u8,
    pub message: String,
}

impl Exit {
    pub fn new(code: u8, message: impl Into<String>) -> Self {
        Exit { code, message: message.into() }
    }
}

pub fn parse_args(args: impl Iterator<Item = OsString>) -> Result<Args, Exit> {
    let (mut safe, mut allow_unsigned, mut scan_only, mut target) = (false, false, false, None);
    for a in args {
        match a.to_str() {
            Some("--safe") => safe = true,
            Some("--allow-unsigned") => allow_unsigned = true,
            Some("--scan-only") => scan_only = true,
            Some(s) if s.starts_with("--") => return Err(Exit::new(1, format!("unknown option {s}\n{USAGE}"))),
            _ if target.is_none() => target = Some(PathBuf::from(a)),
            _ => return Err(Exit::new(1, USAGE)),
        }
    }
    let target = target.ok_or_else(|| Exit::new(1, USAGE))?;
    Ok(Args { safe, allow_unsigned, scan_only, target })
}

/// `signer` is the publisher of a valid signature, `None` if there is none.
/// Only Discord's own signature passes, unless `--allow-unsigned`.
pub fn check_signature(exe: &Path, signer: Option<&str>, allow_unsigned: bool) -> Result<(), Exit> {
    match signer {
        _ if allow_unsigned => Ok(()),
        Some(DISCORD_SIGNER) => Ok(()),
        Some(other) => Err(Exit::new(
            3,
            format!(
                "{} is signed by {other:?}, not {DISCORD_SIGNER:?}: refusing to launch it (use --allow-unsigned to override)",
                exe.display()
            ),
        )),
        None => Err(Exit::new(
            3,
            format!(
                "signature check failed for {}: refusing to launch a modified Discord (use --allow-unsigned to override)",
                exe.display()
            ),
        )),
    }
}

/// Refuses to launch while the Electron client of the same Discord root
/// runs: an integrated Phoenix hands its launch to it and quits. Ruscord
/// never closes the Electron client, so the user has to quit it.
pub fn check_electron(pids: &[u32], root: &Path) -> Result<(), Exit> {
    if pids.is_empty() {
        return Ok(());
    }
    Err(Exit::new(
        6,
        format!(
            "the Electron Discord is running from {} (pid {pids:?}); this Phoenix install would hand its launch to it \
             and quit. Quit the Electron Discord (also from the tray) and run ruscord-cli again",
            root.display()
        ),
    ))
}

/// Which DLL to load, if any, plus a note to show the user.
pub fn choose_dll(
    safe: bool,
    dll: &Path,
    dll_exists: bool,
    report: &ScanReport,
) -> Result<(Option<PathBuf>, Option<String>), Exit> {
    if safe {
        return Ok((None, Some("safe mode: starting Discord without Ruscord".into())));
    }
    if !dll_exists {
        return Err(Exit::new(4, format!("ruscord.dll not found at {}", dll.display())));
    }
    if report.anchors.iter().all(|a| a.status == Status::Missing) {
        return Ok((None, Some("no anchors found in this build: starting Discord without Ruscord".into())));
    }
    Ok((Some(dll.to_path_buf()), None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruscord_scan::report::scan_bytes;
    use ruscord_scan::testpe::build_pe;

    fn args(v: &[&str]) -> Result<Args, Exit> {
        parse_args(v.iter().map(OsString::from))
    }

    fn report_with(found: bool) -> ScanReport {
        let mut rdata = vec![0u8; 32];
        rdata[..9].copy_from_slice(b"us-logout");
        let mut text = vec![0x90u8; 16];
        if found {
            let disp = (0x2000i64 - (0x1000 + 7)) as i32;
            text[..3].copy_from_slice(&[0x48, 0x8D, 0x0D]);
            text[3..7].copy_from_slice(&disp.to_le_bytes());
        }
        scan_bytes("x".into(), &build_pe(&[(".text", 0x1000, &text), (".rdata", 0x2000, &rdata)], (0, 0))).unwrap()
    }

    #[test]
    fn parses_flags_and_target() {
        let a = args(&["--safe", "--allow-unsigned", "--scan-only", "C:/d"]).unwrap();
        assert!(a.safe && a.allow_unsigned && a.scan_only);
        assert_eq!(a.target, PathBuf::from("C:/d"));
    }

    #[test]
    fn usage_lists_exit_codes() {
        assert!(USAGE.contains("exit codes"), "{USAGE}");
        for code in 0..=6 {
            assert!(USAGE.contains(&format!(" {code} ")), "exit code {code} missing from:\n{USAGE}");
        }
    }

    #[test]
    fn usage_errors() {
        assert_eq!(args(&[]).unwrap_err().code, 1);
        assert_eq!(args(&["--bogus", "C:/d"]).unwrap_err().code, 1);
        assert_eq!(args(&["C:/a", "C:/b"]).unwrap_err().code, 1);
    }

    #[test]
    fn unsigned_refused_without_flag() {
        let e = check_signature(Path::new("C:/d/Discord.exe"), None, false).unwrap_err();
        assert_eq!(e.code, 3);
        assert!(e.message.contains("refusing to launch a modified Discord"), "{}", e.message);
        assert!(check_signature(Path::new("x"), None, true).is_ok());
        assert!(check_signature(Path::new("x"), Some("Discord Inc."), false).is_ok());
    }

    #[test]
    fn other_signer_refused_without_flag() {
        let e = check_signature(Path::new("C:/d/Discord.exe"), Some("Johannes Schindelin"), false).unwrap_err();
        assert_eq!(e.code, 3);
        assert!(e.message.contains("Johannes Schindelin"), "{}", e.message);
        assert!(check_signature(Path::new("x"), Some("Someone"), true).is_ok());
    }

    #[test]
    fn running_electron_client_refuses_launch() {
        let e = check_electron(&[29020], Path::new(r"C:\L\Discord")).unwrap_err();
        assert_eq!(e.code, 6);
        assert!(e.message.contains("29020") && e.message.contains("Electron"), "{}", e.message);
        assert!(check_electron(&[], Path::new(r"C:\L\Discord")).is_ok());
    }

    #[test]
    fn missing_dll_errors_before_spawn() {
        let e = choose_dll(false, Path::new("C:/nope/ruscord.dll"), false, &report_with(true)).unwrap_err();
        assert_eq!(e.code, 4);
        assert!(e.message.contains("C:/nope/ruscord.dll"), "{}", e.message);
    }

    #[test]
    fn safe_mode_skips_dll() {
        let (dll, note) = choose_dll(true, Path::new("C:/nope/ruscord.dll"), false, &report_with(true)).unwrap();
        assert_eq!(dll, None);
        assert!(note.unwrap().contains("safe mode"));
    }

    #[test]
    fn all_missing_drops_dll() {
        let (dll, note) = choose_dll(false, Path::new("C:/r/ruscord.dll"), true, &report_with(false)).unwrap();
        assert_eq!(dll, None);
        assert!(note.unwrap().contains("no anchors"));
    }

    #[test]
    fn normal_launch_uses_dll() {
        let (dll, note) = choose_dll(false, Path::new("C:/r/ruscord.dll"), true, &report_with(true)).unwrap();
        assert_eq!(dll, Some(PathBuf::from("C:/r/ruscord.dll")));
        assert_eq!(note, None);
    }
}
