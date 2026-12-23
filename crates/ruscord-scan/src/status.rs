//! What `ruscord.dll` managed in the Discord it was loaded into. The DLL
//! writes it once; the installer reads it to tell whether Ruscord works.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub pid: u32,
    /// Ruscord's version.
    pub ruscord: String,
    /// Discord's version, if known.
    pub discord: Option<String>,
    /// The DLL got through its start.
    pub loaded: bool,
    /// The RUSCORD category is in Discord's settings.
    pub category: bool,
    /// Why `loaded` or `category` is false.
    pub reason: Option<String>,
}

impl Status {
    pub fn file(home: &Path) -> PathBuf {
        home.join("status.json")
    }

    /// `None` as long as there is no complete file.
    pub fn read(home: &Path) -> Option<Status> {
        serde_json::from_slice(&std::fs::read(Status::file(home)).ok()?).ok()
    }

    /// Goes through a second file, so that a reader never sees half of it.
    pub fn write(&self, home: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(home)?;
        let part = home.join(format!("status.{}.tmp", self.pid));
        std::fs::write(&part, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&part, Status::file(home)).inspect_err(|_| {
            let _ = std::fs::remove_file(&part);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_round_trips() {
        let home = std::env::temp_dir().join(format!("ruscord-status-{}", std::process::id())).join("new");
        assert_eq!(Status::read(&home), None);
        let mut status = Status {
            pid: 7,
            ruscord: "0.1.0".into(),
            discord: Some("2.0.1".into()),
            loaded: true,
            category: false,
            reason: Some("not found: ä".into()),
        };
        for reason in [status.reason.clone(), None] {
            status.reason = reason;
            status.write(&home).unwrap();
            assert_eq!(Status::read(&home).as_ref(), Some(&status));
        }
        assert_eq!(std::fs::read_dir(&home).unwrap().count(), 1, "only the status file is left");
        std::fs::write(Status::file(&home), r#"{"pid": 7, "#).unwrap();
        assert_eq!(Status::read(&home), None);
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }
}
