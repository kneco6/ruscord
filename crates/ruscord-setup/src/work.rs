//! What the installer window's buttons really do.

use std::path::PathBuf;

use ruscord_launcher::discord::DiscordRoot;
use ruscord_launcher::start::bring_keeper;
use ruscord_launcher::winver::file_version;

use crate::checks::{before, Problem};
use crate::steps::{self, Files, Target};
use crate::view::{Action, Found, INSTALLER};
use crate::window::Work;

pub(crate) const OPENING: &str = "Opening Discord to check that Ruscord works\u{2026}";
/// Shown only after an install.
pub const INSTALLED: &str = "Ruscord is working. Windows now lists \u{201C}Ruscord\u{201D} under startup apps; leave it on: a small program in the background keeps Ruscord in Discord, however you open it. If Discord ever doesn't open, use \u{201C}Discord (without Ruscord)\u{201D} in the Start menu.";

pub struct Real {
    target: Target,
    files: Box<dyn Files + Send + Sync>,
    find: fn(&Target) -> Option<DiscordRoot>,
}

impl Real {
    /// For this PC and this person.
    pub fn new(files: impl Files + Send + Sync + 'static) -> Real {
        Real { target: Target::real(), files: Box::new(files), find: |_| DiscordRoot::find() }
    }

    fn root(&self) -> Option<DiscordRoot> {
        (self.find)(&self.target)
    }

    /// For uninstalling, which must also work without Discord's launcher.
    fn folder(&self) -> DiscordRoot {
        DiscordRoot { dir: self.target.discord.clone() }
    }

    /// Also after a start that failed: Ruscord is installed then too. The next
    /// start tries it again.
    fn keep(&self) {
        let _ = bring_keeper(&self.target.ruscord(), &self.target.discord);
    }

    /// Looks again: Discord may have been started since the window did.
    fn ready(&self) -> Result<DiscordRoot, Problem> {
        let root = self.root();
        match before(root.as_ref(), &self.target.home).into_iter().find(|p| !matches!(p, Problem::Unsupported(_))) {
            Some(p) => Err(p),
            None => root.ok_or(Problem::NoDiscord),
        }
    }
}

impl Work for Real {
    fn check(&self) -> Found {
        let root = self.root();
        let version = steps::version(&self.target);
        Found {
            version,
            compared: steps::compared(&self.target),
            discord: root.as_ref().and_then(DiscordRoot::phoenix).and_then(|p| file_version(&p.exe)),
            installed: steps::installed(&self.target),
            problems: before(root.as_ref(), &self.target.home),
            phoenix_runs: steps::discord_in_the_way(Some(&self.folder())),
        }
    }

    fn run(&self, action: Action, say: &dyn Fn(&str)) -> Result<String, Problem> {
        let t = &self.target;
        match action {
            Action::Install => {
                let root = self.ready()?;
                say("Copying Ruscord and updating Discord's shortcuts\u{2026}");
                steps::install(&*self.files, &root, t)?;
                say(OPENING);
                let works = steps::verify(t, &root);
                self.keep();
                works?;
                Ok(INSTALLED.into())
            }
            Action::Repair => {
                let root = self.ready()?;
                let updates = steps::compared(t) == Some(std::cmp::Ordering::Less);
                say(if updates { "Updating Ruscord\u{2026}" } else { "Checking Ruscord's files and shortcuts\u{2026}" });
                let fixed = steps::repair(&*self.files, &root, t)?;
                say(OPENING);
                let works = steps::verify(t, &root);
                self.keep();
                works?;
                Ok(if updates {
                    format!("Ruscord is updated to {INSTALLER} and working.")
                } else if fixed.is_empty() {
                    "Ruscord is working. Nothing needed fixing.".into()
                } else {
                    format!("Ruscord is working. Fixed: {}.", fixed.join(", "))
                })
            }
            Action::Uninstall(agreed) => {
                say("Putting Discord's shortcuts back and removing Ruscord\u{2026}");
                let left = steps::uninstall_from(t, Some(self.folder()), agreed)?;
                let done = "Ruscord is removed. Discord starts as it did before.";
                Ok(if left.is_empty() { done.into() } else { format!("{done} Left alone: {}.", left.join("; ")) })
            }
        }
    }

    fn log(&self) -> Option<PathBuf> {
        let log = steps::log_file(&self.target.home);
        log.is_file().then_some(log)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::steps::{tests::ready, Agreed};
    use crate::view::{view, State, Step};

    /// With the made-up PC's Discord in place of the real one.
    pub fn work(target: Target, source: PathBuf) -> Real {
        Real { target, files: Box::new(source), find: |t| DiscordRoot::at(&t.home.with_file_name("Discord")) }
    }

    #[test]
    fn install_and_repair_stop_at_a_problem_and_change_nothing() {
        let (pc, source, t) = ready();
        let w = work(t, source);
        assert_eq!(w.check().problems, [Problem::PhoenixOff, Problem::ModifiedDiscord]);
        assert!(!w.check().installed);
        let before = pc.state();
        for a in [Action::Install, Action::Repair] {
            assert_eq!(w.run(a, &|_| {}), Err(Problem::PhoenixOff));
        }
        assert_eq!(pc.state(), before);
        assert_eq!(w.log(), None);
    }

    #[test]
    fn uninstall_passes_the_answers_on_and_says_what_is_left() {
        let (pc, source, t) = ready();
        let before = pc.state();
        steps::install(&source, &pc.root, &t).unwrap();
        std::fs::write(t.home.join("ruscord.json"), "{}").unwrap();
        let w = work(t.clone(), source.clone());
        assert!(w.check().installed && !w.check().phoenix_runs);
        let row = || view(&State { found: w.check(), step: Step::Ready, to_uninstall: false, closing: false }).ruscord.name;
        assert_eq!(row(), "Ruscord (unknown version)");
        std::fs::write(t.ruscord(), steps::tests::program("9.0.0")).unwrap();
        assert_eq!((row().as_str(), w.check().compared), ("Ruscord (9.0.0)", Some(std::cmp::Ordering::Greater)));
        let agreed = Agreed { quit_discord: false, keep_settings: false };
        assert_eq!(w.run(Action::Uninstall(agreed), &|_| {}).unwrap(), "Ruscord is removed. Discord starts as it did before.");
        assert_eq!(row(), "Ruscord");
        assert_eq!(pc.state(), before);

        steps::install(&source, &pc.root, &t).unwrap();
        std::fs::write(t.home.join("mine.txt"), "").unwrap();
        let said = w.run(Action::Uninstall(agreed), &|_| {}).unwrap();
        assert!(said.contains("Left alone: ") && said.contains("mine.txt"), "{said}");
    }
}
