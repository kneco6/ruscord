//! Appending lines to `<home>/logs/ruscord.log`.

use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

/// `RUSCORD_HOME`, else `%LOCALAPPDATA%\Ruscord` (same rule as the launcher).
pub fn home() -> PathBuf {
    std::env::var_os("RUSCORD_HOME").map(Into::into).unwrap_or_else(|| {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("Ruscord")
    })
}

pub fn line(pid: u32, msg: &str) -> String {
    format!("[ruscord pid={pid}] {msg}")
}

/// Past this size the log moves to `ruscord.old.log` (replacing it).
pub const MAX_LOG: u64 = 1 << 20;

/// Best effort: a log failure must never break Discord.
pub fn append_in(home: &Path, pid: u32, msg: &str) {
    let dir = home.join("logs");
    let _ = std::fs::create_dir_all(&dir);
    let log = dir.join("ruscord.log");
    if std::fs::metadata(&log).is_ok_and(|m| m.len() >= MAX_LOG) {
        let _ = std::fs::rename(&log, dir.join("ruscord.old.log"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("ruscord.log")) {
        let _ = writeln!(f, "{}", line(pid, msg));
    }
}

pub fn append(msg: &str) {
    // Unit tests run inside the test program, and must not write to the
    // real log.
    if cfg!(test) {
        return;
    }
    append_in(&home(), std::process::id(), msg);
}

/// Runs our own code; a bug in it must not reach Discord. `who` and `what`
/// name it in the log.
pub fn safely<R>(who: &str, what: &str, f: impl FnOnce() -> Option<R>) -> Option<R> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
        append(&format!("{who}: {what} panicked"));
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_line_format() {
        assert_eq!(line(1234, "ruscord: ready"), "[ruscord pid=1234] ruscord: ready");
    }

    #[test]
    fn append_rotates_a_full_log() {
        let home = std::env::temp_dir().join(format!("ruscord-dll-rotate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("logs")).unwrap();
        std::fs::write(home.join("logs").join("ruscord.log"), vec![b'x'; MAX_LOG as usize]).unwrap();
        append_in(&home, 7, "fresh");
        let logs = home.join("logs");
        assert_eq!(std::fs::read_to_string(logs.join("ruscord.log")).unwrap(), "[ruscord pid=7] fresh\n");
        assert_eq!(std::fs::metadata(logs.join("ruscord.old.log")).unwrap().len(), MAX_LOG);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn append_creates_log_folder() {
        let home = std::env::temp_dir().join(format!("ruscord-dll-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        append_in(&home, 7, "hello");
        append_in(&home, 7, "world");
        let text = std::fs::read_to_string(home.join("logs").join("ruscord.log")).unwrap();
        assert_eq!(text, "[ruscord pid=7] hello\n[ruscord pid=7] world\n");
        let _ = std::fs::remove_dir_all(&home);
    }
}
