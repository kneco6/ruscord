//! Plays the installer's work for tests and pictures. Nothing here reads or
//! changes anything on the PC.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::checks::Problem;
use crate::view::{Action, Found, INSTALLER};
use crate::window::Work;
use crate::work::{INSTALLED, OPENING};

/// Plays an install without doing anything.
pub struct Fake {
    pub installed: AtomicBool,
    /// How long each step takes.
    pub pause: Duration,
}

impl Work for Fake {
    fn check(&self) -> Found {
        let installed = self.installed.load(Ordering::Relaxed);
        Found {
            version: installed.then(|| INSTALLER.into()),
            compared: installed.then_some(std::cmp::Ordering::Equal),
            discord: Some("2.0.101989".into()),
            installed,
            problems: Vec::new(),
            phoenix_runs: false,
        }
    }

    fn run(&self, action: Action, say: &dyn Fn(&str)) -> Result<String, Problem> {
        let steps: &[&str] = match action {
            Action::Install => &["Copying Ruscord\u{2026}", "Updating Discord's shortcuts\u{2026}", OPENING],
            Action::Repair => &["Checking Ruscord's files and shortcuts\u{2026}", OPENING],
            Action::Uninstall(_) => &["Putting Discord's shortcuts back\u{2026}", "Removing Ruscord\u{2026}"],
        };
        for s in steps {
            say(s);
            std::thread::sleep(self.pause);
        }
        self.installed.store(!matches!(action, Action::Uninstall(_)), Ordering::Relaxed);
        Ok(match action {
            Action::Install => INSTALLED,
            Action::Repair => "Ruscord is working. Nothing needed fixing.",
            Action::Uninstall(_) => "Ruscord is removed. Discord starts as it did before.",
        }
        .into())
    }

    fn log(&self) -> Option<PathBuf> {
        None
    }
}
