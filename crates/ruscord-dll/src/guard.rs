//! Crash guards, one for the settings category and one for the plugins.
//!
//! A marker file naming the Discord build is written before something is done
//! that could crash it, and removed once Discord has proved stable. If it is
//! still there on the next start, that build crashed. The category then stays
//! off for that build; a newer build, or deleting the marker, retries. The
//! plugins stay off for one run.
//!
//! For the plugins a later crash counts too: `crash` then writes into a file of
//! its own.

use std::path::{Path, PathBuf};

pub struct Marker {
    /// `<home>/guard/<what>-<build>.armed`. The launcher looks for these.
    armed: PathBuf,
    /// Left by one early exit.
    early: PathBuf,
    /// Empty until a crash, whenever that is.
    crash: PathBuf,
    build: String,
}

impl Marker {
    pub fn category(home: &Path, build: &str) -> Marker {
        Marker::new(home, "category", build)
    }

    pub fn plugins(home: &Path, build: &str) -> Marker {
        Marker::new(home, "plugins", build)
    }

    /// Every character of the build outside `[A-Za-z0-9._-]` becomes `_`.
    fn new(home: &Path, what: &str, build: &str) -> Marker {
        let safe = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
        let name: String = build.chars().map(|c| if safe(c) { c } else { '_' }).collect();
        let file = |kind: &str| home.join("guard").join(format!("{what}-{name}.{kind}"));
        Marker { armed: file("armed"), early: file("early"), crash: file("crash"), build: build.into() }
    }

    /// True only for a marker of this same build.
    pub fn is_set(&self) -> bool {
        self.armed.exists()
    }

    pub fn crash(&self) -> &Path {
        &self.crash
    }

    /// Whether `crash` saw one.
    pub fn crashed(&self) -> bool {
        std::fs::metadata(&self.crash).is_ok_and(|m| m.len() > 0)
    }

    /// Only before `crash` has the file open.
    pub fn forget_crash(&self) {
        let _ = std::fs::remove_file(&self.crash);
    }

    /// Writes the marker. On an error there is no guard, so the caller must
    /// not go on.
    pub fn arm(&self) -> std::io::Result<()> {
        if let Some(folder) = self.armed.parent() {
            std::fs::create_dir_all(folder)?;
        }
        // The launcher reads the pid: a Discord it closes itself did not crash.
        std::fs::write(&self.armed, format!("{}\n{}\n", std::process::id(), self.build))
    }

    /// Removes the marker. Best effort: if it stays, the next start of this
    /// build counts as one after a crash, which is the safe side.
    pub fn disarm(&self) {
        let _ = std::fs::remove_file(&self.early);
        let _ = std::fs::remove_file(&self.armed);
    }

    /// The process exits while the marker is still set. That can be a person
    /// quitting, or a crash that ends in a normal exit. The first time counts
    /// as a quit; when the next run ends the same way, the marker stays.
    pub fn exited_early(&self) {
        if !self.early.exists() {
            let _ = std::fs::rename(&self.armed, &self.early);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(home: &Path, build: &str) -> Marker {
        Marker::category(home, build)
    }

    fn temp_home(test: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("ruscord-dll-guard-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        home
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let entries = std::fs::read_dir(dir).map(|d| d.flatten().collect()).unwrap_or_else(|_| Vec::new());
        entries.iter().map(|e| e.file_name().to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn a_crash_noted_by_an_older_version_counts_once() {
        let home = temp_home("older");
        let marker = mark(&home, "1");
        marker.arm().unwrap();
        std::fs::write(marker.crash(), "crashed\n").unwrap();
        assert!(marker.crashed());
        marker.forget_crash();
        assert!(!marker.crashed());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn fresh_home_may_arm() {
        let home = temp_home("fresh");
        assert!(!mark(&home, "2.0.1").is_set());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn armed_marker_blocks_same_build_only() {
        let home = temp_home("armed");
        mark(&home, "2.0.1").arm().unwrap();
        assert!(mark(&home, "2.0.1").is_set());
        assert!(!mark(&home, "2.0.2").is_set());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn disarm_allows_again() {
        let home = temp_home("disarm");
        mark(&home, "2.0.1").arm().unwrap();
        assert!(mark(&home, "2.0.1").is_set());
        mark(&home, "2.0.1").disarm();
        assert!(!mark(&home, "2.0.1").is_set());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn two_early_exits_in_a_row_count_as_a_crash() {
        // Discord may end a crash with a normal process exit, and a person
        // may simply quit early. Once is taken as a quit, twice is not.
        let home = temp_home("early");
        mark(&home, "1").arm().unwrap();
        mark(&home, "1").exited_early();
        assert!(!mark(&home, "1").is_set());
        mark(&home, "1").arm().unwrap();
        mark(&home, "1").exited_early();
        assert!(mark(&home, "1").is_set());
        assert!(!mark(&home, "2").is_set());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_run_that_goes_well_forgets_an_early_exit() {
        let home = temp_home("forget");
        mark(&home, "1").arm().unwrap();
        mark(&home, "1").exited_early();
        mark(&home, "1").arm().unwrap();
        mark(&home, "1").disarm();
        mark(&home, "1").arm().unwrap();
        mark(&home, "1").exited_early();
        assert!(!mark(&home, "1").is_set());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn build_names_are_file_safe() {
        let home = temp_home("names");
        let build = r"2.0\..:x";
        mark(&home, build).arm().unwrap();
        assert_eq!(names_in(&home), ["guard"]);
        assert_eq!(names_in(&home.join("guard")), ["category-2.0_.._x.armed"]);
        assert!(mark(&home, build).is_set());
        let _ = std::fs::remove_dir_all(&home);
    }
}
