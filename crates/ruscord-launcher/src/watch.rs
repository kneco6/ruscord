//! Watching the Discord that was started with Ruscord, and keeping Ruscord
//! out of a Discord build that crashes with it.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HANDLE, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};

use crate::cache::file_safe;

/// An end with an error this soon after the start is blamed on Ruscord.
pub(crate) const EARLY: Duration = Duration::from_secs(60);

/// Phoenix's main function exits with this when its start failed (2.0.101989,
/// 0x67486c4), but Task Manager ends programs with it as well.
pub(crate) const UNSURE: u32 = 1;

/// The code of programs that Windows ends when the person signs out.
pub(crate) const SIGNED_OUT: u32 = 0x4001_0004;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Healthy,
    /// With its exit code.
    CrashedEarly(u32),
    ClosedEarly,
}

/// `exit` is the exit code, `None` while it still runs. `early`: `EARLY`.
///
/// 1 is a crash only if it comes twice in a row, see `UNSURE`.
pub fn outcome(alive_for: Duration, exit: Option<u32>, early: Duration) -> Outcome {
    match exit {
        Some(0 | SIGNED_OUT) if alive_for < early => Outcome::ClosedEarly,
        Some(code) if alive_for < early => Outcome::CrashedEarly(code),
        _ => Outcome::Healthy,
    }
}

/// How often it is asked whether Discord is shown, until it is.
const LOOK: Duration = Duration::from_millis(250);

/// Waits until `process` ends, which began at `began`, and calls `on_tick`
/// every `minute` until then, and `is_shown` until that is so, for a minute at
/// most. Also says its exit code, if that is known.
pub(crate) fn watch(minute: Duration, began: Instant, process: HANDLE, is_shown: impl Fn() -> bool, mut on_tick: impl FnMut()) -> (Outcome, Option<u32>) {
    let (mut looking, mut next) = (true, Instant::now() + minute);
    loop {
        let left = next.saturating_duration_since(Instant::now());
        // Rounded up, or the last part of a millisecond is spent awake.
        let wait = if looking { left.min(LOOK) } else { left }.as_millis() as u32 + 1;
        if unsafe { WaitForSingleObject(process, wait) } != WAIT_TIMEOUT {
            break;
        }
        looking = looking && !is_shown() && began.elapsed() < EARLY;
        if Instant::now() >= next {
            on_tick();
            next = Instant::now() + minute;
        }
    }
    let mut code = 0;
    let known = unsafe { GetExitCodeProcess(process, &mut code) } != 0;
    let code = known.then_some(code);
    (outcome(began.elapsed(), code, minute), code)
}

/// One per Discord build and Ruscord version, so that a new one of either
/// tries again.
fn off_marker(home: &Path, build: &str, ruscord: &str) -> PathBuf {
    home.join("guard").join(format!("dll-{}-{}.off", file_safe(build), file_safe(ruscord)))
}

/// There after a first `UNSURE`, until a start gets through its first minute.
fn unsure_marker(home: &Path, build: &str, ruscord: &str) -> PathBuf {
    off_marker(home, build, ruscord).with_extension("once")
}

/// Notes an `UNSURE` end. True if the start before it ended like that too, or
/// if it can't be noted: then it would be the first one forever.
pub(crate) fn unsure_again(home: &Path, build: &str, ruscord: &str) -> bool {
    let marker = unsure_marker(home, build, ruscord);
    if marker.exists() {
        let _ = std::fs::remove_file(marker);
        return true;
    }
    note_unsure(home, build, ruscord).is_err()
}

/// The next `UNSURE` end counts, whatever was before.
pub(crate) fn note_unsure(home: &Path, build: &str, ruscord: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(home.join("guard"))?;
    std::fs::write(unsure_marker(home, build, ruscord), "")
}

pub(crate) fn not_unsure(home: &Path, build: &str, ruscord: &str) {
    let _ = std::fs::remove_file(unsure_marker(home, build, ruscord));
}

/// True if this Ruscord stays out of this Discord build.
pub fn off_for(home: &Path, build: &str, ruscord: &str) -> bool {
    off_marker(home, build, ruscord).exists()
}

pub fn turn_off(home: &Path, build: &str, ruscord: &str) -> std::io::Result<()> {
    let marker = off_marker(home, build, ruscord);
    std::fs::create_dir_all(home.join("guard"))?;
    std::fs::write(marker, "Discord crashed in its first minute with Ruscord.\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::io::AsRawHandle;

    #[test]
    fn outcome_table() {
        let secs = Duration::from_secs;
        for (alive, exit, expected) in [
            (secs(5), None, Outcome::Healthy),
            (secs(5), Some(3), Outcome::CrashedEarly(3)),
            (secs(59), Some(0xC000_0005), Outcome::CrashedEarly(0xC000_0005)),
            (secs(5), Some(0), Outcome::ClosedEarly),
            // Signing out is not a crash.
            (secs(5), Some(0x4001_0004), Outcome::ClosedEarly),
            (secs(60), Some(3), Outcome::Healthy),
            (secs(3600), Some(0), Outcome::Healthy),
        ] {
            assert_eq!(outcome(alive, exit, EARLY), expected, "{alive:?} {exit:?}");
        }
    }

    #[test]
    fn off_marker_is_per_build_and_version() {
        let d = crate::testdir::tempdir();
        assert!(!off_for(d.path(), "2.0.1", "0.1.0"));
        turn_off(d.path(), "2.0.1", "0.1.0").unwrap();
        assert!(off_for(d.path(), "2.0.1", "0.1.0"));
        assert!(!off_for(d.path(), "2.0.2", "0.1.0"));
        assert!(!off_for(d.path(), "2.0.1", "0.1.1"));
        turn_off(d.path(), r"..\..\x", "0.1.0").unwrap();
        assert!(d.path().join("guard").join("dll-.._.._x-0.1.0.off").is_file());
    }

    #[test]
    fn only_the_second_unsure_end_in_a_row_counts() {
        let d = crate::testdir::tempdir();
        let again = |build| unsure_again(d.path(), build, "0.1.0-x.1");
        assert!(!again("2.0.1"));
        assert!(!again("2.0.2"), "another build");
        assert!(again("2.0.1"));
        assert!(!again("2.0.1"), "counted anew");
        not_unsure(d.path(), "2.0.1", "0.1.0-x.1");
        assert!(!again("2.0.1"));
        let blocked = d.path().join("file");
        std::fs::write(&blocked, "").unwrap();
        assert!(unsure_again(&blocked, "2.0.1", "0"));
    }

    #[test]
    fn watch_ticks_until_the_end_and_reads_the_exit_code() {
        let mut child = std::process::Command::new("cmd").args(["/C", "ping -n 2 127.0.0.1 >nul & exit 3"]).spawn().unwrap();
        let mut ticks = 0;
        let end = watch(Duration::from_millis(100), Instant::now(), child.as_raw_handle(), || true, || ticks += 1);
        child.wait().unwrap();
        assert_eq!(end, (Outcome::Healthy, Some(3)), "it lived for longer than what counts as a minute here");
        assert!((2..20).contains(&ticks), "{ticks}");
    }
}
