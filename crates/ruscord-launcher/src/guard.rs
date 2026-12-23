//! The DLL's crash markers, `<home>/guard/*.armed`, seen from the launcher.
//!
//! Both watch for crashes, but only the launcher knows how Discord ended. So
//! it corrects what the DLL noted, and one crash has one consequence.

use std::path::{Path, PathBuf};

use crate::cache::file_safe;
use crate::procs::is_running;

/// Markers whose first line is the pid of a process that still runs. That
/// Discord has not crashed, so once the launcher has closed it, its markers
/// must go.
pub fn of_running(home: &Path) -> Vec<PathBuf> {
    let pid = |p: &Path| std::fs::read_to_string(p).ok()?.lines().next()?.parse::<u32>().ok();
    let Ok(dir) = std::fs::read_dir(home.join("guard")) else { return Vec::new() };
    dir.flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "armed") && pid(p).is_some_and(is_running))
        .collect()
}

/// For a marker whose Discord the launcher closed itself.
pub fn forget(marker: &Path) {
    let _ = std::fs::remove_file(marker);
    // What the marker becomes when Discord still ended by itself.
    let _ = std::fs::remove_file(marker.with_extension("early"));
}

fn is_of(note: &Path, pid: u32) -> bool {
    std::fs::read_to_string(note).is_ok_and(|t| t.lines().next() == Some(&pid.to_string()))
}

/// What the DLL in the process `pid` noted and has not taken back. `early` is
/// for one that ended by itself.
fn notes_of(home: &Path, pid: u32) -> Vec<PathBuf> {
    let Ok(dir) = std::fs::read_dir(home.join("guard")) else { return Vec::new() };
    dir.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "armed" || x == "early") && is_of(p, pid)).collect()
}

/// Empty unless the DLL saw a crash while plugins ran, and then with its pid:
/// it may be of an older Discord, or of one that has begun since. The DLL of
/// batch-2 wrote no pid; that is left to the next DLL.
fn crash_file(home: &Path, build: &str) -> PathBuf {
    home.join("guard").join(format!("plugins-{}.crash", file_safe(build)))
}

pub(crate) fn saw_crash(home: &Path, pid: u32, build: &str) -> bool {
    is_of(&crash_file(home, build), pid)
}

/// That Discord did not crash, or its crash has another consequence already.
/// True if the DLL had seen one.
pub(crate) fn no_crash(home: &Path, pid: u32, build: &str) -> bool {
    for note in notes_of(home, pid) {
        let _ = std::fs::remove_file(note);
    }
    let seen = saw_crash(home, pid, build);
    if seen {
        let _ = std::fs::remove_file(crash_file(home, build));
    }
    seen
}

/// That Discord crashed. True if plugins ran: then the DLL leaves them off the
/// next time.
pub(crate) fn plugins_crashed(home: &Path, pid: u32, build: &str) -> bool {
    let notes = notes_of(home, pid);
    let Some(note) = notes.iter().find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("plugins-"))) else {
        return saw_crash(home, pid, build);
    };
    // The DLL takes a first early end for a person who quits.
    let armed = note.with_extension("armed");
    *note == armed || std::fs::rename(note, armed).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crash_is_believed_only_for_its_own_discord() {
        let d = crate::testdir::tempdir();
        std::fs::create_dir_all(d.path().join("guard")).unwrap();
        let file = crash_file(d.path(), "2.0.1");
        for (text, seen) in [("7\n", true), ("77\n", false), ("crashed\n", false), ("", false)] {
            std::fs::write(&file, text).unwrap();
            assert_eq!(saw_crash(d.path(), 7, "2.0.1"), seen, "{text}");
            assert_eq!(no_crash(d.path(), 7, "2.0.1"), seen, "{text}");
            assert_eq!(file.exists(), !seen, "{text}");
        }
    }

    #[test]
    fn only_markers_of_running_processes_are_listed() {
        let d = crate::testdir::tempdir();
        assert!(of_running(d.path()).is_empty(), "no guard folder");
        let guard = d.path().join("guard");
        std::fs::create_dir_all(&guard).unwrap();
        let write = |name: &str, text: &str| std::fs::write(guard.join(name), text).unwrap();
        write("category-2.0.1.armed", &format!("{}\n2.0.1\n", std::process::id()));
        write("category-2.0.0.armed", "4294967292\n2.0.0\n");
        write("category-old.armed", "2.0.0");
        write("dll-x.off", &format!("{}\n", std::process::id()));
        assert_eq!(of_running(d.path()), [guard.join("category-2.0.1.armed")]);
        write("category-2.0.1.early", "");
        forget(&guard.join("category-2.0.1.armed"));
        assert!(!guard.join("category-2.0.1.armed").exists() && !guard.join("category-2.0.1.early").exists());
        assert!(guard.join("category-2.0.0.armed").exists());
    }
}
