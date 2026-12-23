//! `window-shots <folder>`: pictures of the installer window in its states,
//! drawn outside every screen. For looking at, not shipped.

use std::cmp::Ordering;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ruscord_setup::checks::Problem;
use ruscord_setup::fake::Fake;
use ruscord_setup::look::{Colors, BLUE};
use ruscord_setup::view::{Action, Found, Question, State, Step, INSTALLER};
use ruscord_setup::window::{Options, Window};
use ruscord_setup::work::INSTALLED;

fn main() -> Result<(), String> {
    let folder = std::env::args_os().nth(1).ok_or("usage: window-shots <folder>")?;
    let folder = Path::new(&folder);
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let state = |installed, problems: &[Problem], step| State {
        found: Found { discord: Some("2.0.101989".into()), installed, problems: problems.to_vec(), phoenix_runs: false, version: installed.then(|| INSTALLER.into()), compared: None },
        step,
        to_uninstall: false,
        closing: false,
    };
    let versions = |version: Option<&str>, compared| {
        let mut s = state(true, &[], Step::Ready);
        (s.found.version, s.found.compared) = (version.map(Into::into), Some(compared));
        s
    };
    let mut not_yet = versions(Some("0.0.9"), Ordering::Less);
    not_yet.found.problems = vec![Problem::Unsupported("2.0.101989".into())];
    let working = Step::Working(Action::Install, "Updating Discord's shortcuts\u{2026}".into());
    let states = [
        ("1-ready", state(false, &[], Step::Ready)),
        ("2-working", state(false, &[], working.clone())),
        ("3-done", state(true, &[], Step::Done(Action::Install, INSTALLED.into()))),
        ("4-phoenix-off", state(false, &[Problem::PhoenixOff], Step::Ready)),
        (
            "5-did-not-load",
            state(true, &[], Step::Failed(Action::Install, Problem::DidNotLoad("Windows blocked ruscord.dll.".into()))),
        ),
        ("7-quit-discord", state(true, &[], Step::Asking(Question::QuitDiscord))),
        ("8-keep-settings", state(true, &[], Step::Asking(Question::KeepSettings { quit_discord: false }))),
        ("6-close-while-working", State { closing: true, ..state(false, &[], working) }),
        ("9-same-version", versions(Some(INSTALLER), Ordering::Equal)),
        ("10-installer-newer", versions(Some("0.0.9"), Ordering::Less)),
        ("11-installer-older", versions(Some("0.1.1"), Ordering::Greater)),
        ("12-unknown-version", versions(None, Ordering::Equal)),
        ("13-long-version", versions(Some("10.20.300 (a very long version text that does not fit)"), Ordering::Greater)),
        ("14-newer-not-supported", not_yet),
    ];
    for dark in [false, true] {
        for percent in [100, 150, 200] {
            let work = Arc::new(Fake { installed: false.into(), pause: Duration::ZERO });
            let options = Options {
                title: "Ruscord installer".into(),
                colors: Some(Colors::new(dark, BLUE)),
                scale: Some(percent as f32 / 100.0),
                ..Options::default()
            };
            let w = Window::create(work, options)?;
            for (name, s) in &states {
                let mode = if dark { "dark" } else { "light" };
                w.picture(s.clone(), &folder.join(format!("{name}-{mode}-{percent}.png")))?;
            }
        }
    }
    Ok(())
}
