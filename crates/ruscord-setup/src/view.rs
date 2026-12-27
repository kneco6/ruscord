//! What the installer window shows, worked out from what is known. Pure.

use std::cmp::Ordering;

use crate::checks::Problem;
use crate::steps::Agreed;

/// The version that this installer brings.
pub const INSTALLER: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Install,
    Repair,
    Uninstall(Agreed),
}

/// What the checks found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    /// Phoenix's version, if there is one.
    pub discord: Option<String>,
    pub installed: bool,
    /// Of the installed ruscord.exe, if it can be read.
    pub version: Option<String>,
    /// From `steps::compared`: `Greater` means Repair keeps the installed files.
    pub compared: Option<Ordering>,
    /// From `checks::before`, the most important one first.
    pub problems: Vec<Problem>,
    /// Uninstalling has to quit it.
    pub phoenix_runs: bool,
}

/// Asked in the window before uninstalling, one after the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Question {
    QuitDiscord,
    KeepSettings { quit_discord: bool },
}

/// What the buttons at the bottom say while a question is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Cancel,
    Quit,
    Keep,
    Delete,
}

impl Question {
    pub fn text(self) -> &'static str {
        match self {
            Question::QuitDiscord => "Discord is running. Quit it to uninstall Ruscord? This also ends a call.",
            Question::KeepSettings { .. } => "Keep my Ruscord settings and DM categories?",
        }
    }

    /// From left to right; the last one is what Enter does.
    pub fn answers(self) -> [Option<Answer>; 3] {
        match self {
            Question::QuitDiscord => [None, Some(Answer::Cancel), Some(Answer::Quit)],
            Question::KeepSettings { .. } => [Some(Answer::Cancel), Some(Answer::Delete), Some(Answer::Keep)],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Checking,
    Ready,
    Asking(Question),
    /// With the line that says what is happening.
    Working(Action, String),
    Done(Action, String),
    Failed(Action, Problem),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    pub found: Found,
    pub step: Step,
    /// Opened by Windows' installed apps to uninstall.
    pub to_uninstall: bool,
    /// The person tried to close the window while something is being done.
    pub closing: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Good,
    Attention,
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub name: String,
    pub state: &'static str,
    pub tone: Tone,
}

/// The fourth button, which is only there when the line asks for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extra {
    Retry,
    OpenLog,
    CloseAnyway,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub discord: Row,
    pub ruscord: Row,
    pub line: String,
    pub install: bool,
    pub repair: bool,
    /// Repair brings a higher version, and its button says so.
    pub updates: bool,
    pub uninstall: bool,
    pub extra: Option<Extra>,
    pub busy: bool,
    /// Its answers take the place of Install, Repair and Uninstall.
    pub question: Option<Question>,
}

impl State {
    /// What a click on Uninstall leads to.
    pub fn first_question(&self) -> Question {
        if self.found.phoenix_runs {
            Question::QuitDiscord
        } else {
            Question::KeepSettings { quit_discord: false }
        }
    }

    /// The problem that keeps Install and Repair from starting, if any.
    fn blocked(&self) -> Option<&Problem> {
        // Discord runs because the last step opened it.
        let opened = matches!(
            self.step,
            Step::Done(..) | Step::Failed(_, Problem::DidNotLoad(_) | Problem::NotVisible | Problem::Unsupported(_))
        );
        self.found.problems.iter().find(|p| match p {
            Problem::Unsupported(_) => false,
            Problem::DiscordRunning => !opened,
            _ => true,
        })
    }

    /// The installed Ruscord is older than this installer.
    fn updates(&self) -> bool {
        self.found.installed && self.found.compared == Some(Ordering::Less)
    }

    /// What Repair does if the installed Ruscord has another version.
    fn other_version(&self) -> Option<String> {
        match self.found.compared.filter(|_| self.found.installed)? {
            Ordering::Less => Some(format!("Update brings Ruscord to {INSTALLER}.")),
            Ordering::Greater => Some("The installed Ruscord is newer; Repair keeps it.".into()),
            Ordering::Equal => None,
        }
    }

    fn unsupported(&self) -> Option<&Problem> {
        self.found.problems.iter().find(|p| matches!(p, Problem::Unsupported(_)))
    }
}

pub fn view(state: &State) -> View {
    let busy = matches!(state.step, Step::Checking | Step::Working(..));
    let installed = state.found.installed;
    let question = match state.step {
        Step::Asking(q) => Some(q),
        _ => None,
    };
    let still = !busy && question.is_none();
    let free = still && state.blocked().is_none();
    let (line, extra) = line(state);
    View {
        discord: discord_row(state),
        ruscord: ruscord_row(state),
        line,
        install: free && !installed,
        repair: free && installed,
        updates: state.updates(),
        uninstall: still && installed,
        extra,
        busy,
        question,
    }
}

fn line(state: &State) -> (String, Option<Extra>) {
    match &state.step {
        Step::Checking => ("Looking for Discord\u{2026}".into(), None),
        Step::Asking(q) => (q.text().into(), None),
        Step::Working(..) if state.closing => (
            "This isn't finished yet. If you close it now, open the installer again to finish it.".into(),
            Some(Extra::CloseAnyway),
        ),
        Step::Working(_, what) => (what.clone(), None),
        Step::Done(_, result) => (result.clone(), None),
        Step::Failed(_, p) => (p.message(), way_on(p)),
        Step::Ready if state.to_uninstall && state.found.installed => {
            ("Uninstall removes Ruscord and puts everything back as it was.".into(), None)
        }
        Step::Ready => match (state.blocked(), state.unsupported(), state.other_version()) {
            (Some(p), ..) | (None, Some(p), None) => (p.message(), way_on(p)),
            (None, Some(p), Some(other)) => (format!("{} {other}", p.message()), way_on(p)),
            (None, None, Some(other)) => {
                (format!("{other} It puts everything else back in place, then opens Discord to check it."), None)
            }
            _ if state.found.installed => {
                ("Repair puts everything Ruscord needs back in place, then opens Discord to check it.".into(), None)
            }
            _ => ("Install adds Ruscord to Discord, then opens Discord to check that it works.".into(), None),
        },
    }
}

fn way_on(p: &Problem) -> Option<Extra> {
    match p {
        Problem::DidNotLoad(_) => Some(Extra::OpenLog),
        Problem::NotVisible | Problem::Unsupported(_) => None,
        _ => Some(Extra::Retry),
    }
}

fn discord_row(state: &State) -> Row {
    let name = match &state.found.discord {
        Some(v) => format!("Discord (Phoenix {v})"),
        None => "Discord".into(),
    };
    let (text, tone) = match state.blocked().or(state.unsupported()) {
        _ if state.step == Step::Checking => ("checking", Tone::Off),
        None => ("ready", Tone::Good),
        Some(p) => {
            let text = match p {
                Problem::NoDiscord => "not installed",
                Problem::PhoenixOff => "Phoenix is off",
                Problem::ModifiedDiscord => "changed",
                Problem::DiscordRunning => "running",
                Problem::Unsupported(_) => "not supported yet",
                _ => "not ready",
            };
            (text, Tone::Attention)
        }
    };
    Row { name, state: text, tone }
}

fn ruscord_row(state: &State) -> Row {
    let (text, tone) = match &state.step {
        Step::Checking => ("checking", Tone::Off),
        _ if !state.found.installed => ("not installed", Tone::Off),
        Step::Failed(_, Problem::DidNotLoad(_) | Problem::Blocked(_)) => ("not working", Tone::Attention),
        Step::Failed(_, Problem::NotVisible) => ("not visible yet", Tone::Attention),
        _ if state.unsupported().is_some() => ("installed, inactive", Tone::Off),
        Step::Done(Action::Install | Action::Repair, _) => ("working", Tone::Good),
        _ => ("installed", Tone::Good),
    };
    let name = match &state.found.version {
        _ if !state.found.installed => "Ruscord".into(),
        Some(v) => format!("Ruscord ({v})"),
        None => "Ruscord (unknown version)".into(),
    };
    Row { name, state: text, tone }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(installed: bool, problems: &[Problem], step: Step) -> State {
        let found = Found { discord: Some("2.0.101989".into()), installed, problems: problems.to_vec(), phoenix_runs: false, version: installed.then(|| INSTALLER.into()), compared: installed.then_some(Ordering::Equal) };
        State { found, step, to_uninstall: false, closing: false }
    }

    fn buttons(v: &View) -> (bool, bool, bool) {
        (v.install, v.repair, v.uninstall)
    }

    #[test]
    fn not_installed_offers_install_only() {
        let v = view(&state(false, &[], Step::Ready));
        assert_eq!(buttons(&v), (true, false, false));
        assert_eq!((v.discord.name.as_str(), v.discord.state), ("Discord (Phoenix 2.0.101989)", "ready"));
        assert_eq!((v.ruscord.name.as_str(), v.ruscord.state), ("Ruscord", "not installed"));
        assert!(v.line.contains("opens Discord"), "said before the click: {}", v.line);
        assert_eq!((v.extra, v.busy), (None, false));
    }

    #[test]
    fn installed_offers_repair_and_uninstall() {
        let v = view(&state(true, &[], Step::Ready));
        assert_eq!(buttons(&v), (false, true, true));
        assert_eq!(v.ruscord.state, "installed");
        assert!(v.line.contains("opens Discord"), "said before the click: {}", v.line);
    }

    fn with(version: Option<&str>, compared: Option<Ordering>, step: Step) -> State {
        let mut s = state(true, &[], step);
        (s.found.version, s.found.compared) = (version.map(Into::into), compared);
        s
    }

    #[test]
    fn the_row_names_the_installed_version() {
        let name = |s: &State| view(s).ruscord.name;
        assert_eq!(name(&state(false, &[], Step::Ready)), "Ruscord");
        assert_eq!(name(&State { found: Found::default(), ..state(false, &[], Step::Checking) }), "Ruscord");
        assert_eq!(name(&with(None, None, Step::Ready)), "Ruscord (unknown version)");
        let done = Step::Done(Action::Repair, "Ruscord is working.".into());
        for step in [Step::Ready, Step::Checking, Step::Asking(Question::QuitDiscord), done] {
            assert_eq!(name(&with(Some("0.1.1"), Some(Ordering::Greater), step)), "Ruscord (0.1.1)");
        }
    }

    #[test]
    fn another_version_is_said_with_what_repair_does() {
        let line = |s: &State| view(s).line;
        let same = line(&state(true, &[], Step::Ready));
        assert_eq!(same, "Repair puts everything Ruscord needs back in place, then opens Discord to check it.");
        assert_eq!(line(&with(None, None, Step::Ready)), same, "nothing is known, so nothing is said");
        let older = with(Some("0.0.9"), Some(Ordering::Less), Step::Ready);
        let newer = with(Some("9.0.0"), Some(Ordering::Greater), Step::Ready);
        let update = format!("Update brings Ruscord to {INSTALLER}.");
        const KEEP: &str = "The installed Ruscord is newer; Repair keeps it.";
        assert_eq!(line(&older), format!("{update} It puts everything else back in place, then opens Discord to check it."));
        assert_eq!(line(&newer), format!("{KEEP} It puts everything else back in place, then opens Discord to check it."));

        assert!(view(&older).updates && view(&older).repair, "the button says Update");
        for s in [&newer, &state(true, &[], Step::Ready), &with(None, None, Step::Ready), &state(false, &[], Step::Ready)] {
            assert!(!view(s).updates, "Repair, or Install: {s:?}");
        }

        // The button can be clicked here too, and an update may be what helps.
        let p = Problem::Unsupported("2.0.1".into());
        for (s, said) in [(&older, update.as_str()), (&newer, KEEP)] {
            let mut s = s.clone();
            s.found.problems = vec![p.clone()];
            assert_eq!(line(&s), format!("{} {said}", p.message()));
            // But not where it can't, or for an uninstall.
            s.found.problems = vec![Problem::DiscordRunning];
            assert_eq!(line(&s), Problem::DiscordRunning.message());
            s.to_uninstall = true;
            assert!(!line(&s).contains(said));
        }
    }

    #[test]
    fn problem_shows_its_message() {
        for (p, discord) in [
            (Problem::NoDiscord, "not installed"),
            (Problem::PhoenixOff, "Phoenix is off"),
            (Problem::ModifiedDiscord, "changed"),
            (Problem::DiscordRunning, "running"),
        ] {
            let v = view(&state(false, std::slice::from_ref(&p), Step::Ready));
            assert_eq!(v.line, p.message());
            assert_eq!((v.discord.state, v.discord.tone), (discord, Tone::Attention));
            assert_eq!(buttons(&v), (false, false, false), "{p:?}");
            assert_eq!(v.extra, Some(Extra::Retry), "{p:?}");
        }
        let v = view(&State { found: Found::default(), ..state(false, &[], Step::Ready) });
        assert_eq!(v.discord.name, "Discord", "no version known");
    }

    #[test]
    fn a_failed_action_shows_why_and_a_way_on() {
        let log = Problem::DidNotLoad("The file was blocked.".into());
        let v = view(&state(true, &[], Step::Failed(Action::Install, log.clone())));
        assert_eq!((v.line.as_str(), v.extra), (log.message().as_str(), Some(Extra::OpenLog)));
        assert_eq!((v.ruscord.state, v.ruscord.tone), ("not working", Tone::Attention));
        assert_eq!(buttons(&v), (false, true, true));

        let v = view(&state(false, &[], Step::Failed(Action::Install, Problem::DiscordRunning)));
        assert_eq!(v.extra, Some(Extra::Retry));
        let v = view(&state(true, &[], Step::Failed(Action::Repair, Problem::NotVisible)));
        assert_eq!((v.line, v.extra), (Problem::NotVisible.message(), None), "nothing to do about it");
    }

    #[test]
    fn unsupported_discord_is_a_note_not_a_stop() {
        let p = Problem::Unsupported("2.0.101989".into());
        let v = view(&state(false, std::slice::from_ref(&p), Step::Ready));
        assert_eq!((v.line.as_str(), v.install, v.extra), (p.message().as_str(), true, None));
        assert_eq!(v.discord.state, "not supported yet");
        let v = view(&state(true, &[p], Step::Ready));
        assert_eq!((v.ruscord.state, v.repair, v.uninstall), ("installed, inactive", true, true));
    }

    #[test]
    fn working_disables_buttons() {
        for step in [Step::Checking, Step::Working(Action::Repair, "Copying Ruscord\u{2026}".into())] {
            let v = view(&state(true, &[], step));
            assert_eq!(buttons(&v), (false, false, false));
            assert!(v.busy && v.extra.is_none());
            assert!(!v.line.is_empty());
        }
    }

    #[test]
    fn closing_while_working_asks_first() {
        let working = State { closing: true, ..state(true, &[], Step::Working(Action::Install, "Copying Ruscord\u{2026}".into())) };
        let v = view(&working);
        assert_eq!(v.extra, Some(Extra::CloseAnyway));
        assert!(v.line.contains("isn't finished") && v.busy);
        // The question goes away with the work.
        let done = State { step: Step::Done(Action::Install, "Ruscord is working.".into()), ..working };
        assert_eq!((view(&done).line.as_str(), view(&done).extra), ("Ruscord is working.", None));
    }

    #[test]
    fn done_does_not_complain_about_the_discord_it_opened() {
        let done = Step::Done(Action::Install, "Ruscord is working.".into());
        let v = view(&state(true, &[Problem::DiscordRunning], done));
        assert_eq!((v.line.as_str(), v.extra), ("Ruscord is working.", None));
        assert_eq!((v.discord.state, v.discord.tone), ("ready", Tone::Good));
        assert_eq!((v.ruscord.state, buttons(&v)), ("working", (false, true, true)));
        // The same when it opened, but Ruscord didn't load.
        let failed = Step::Failed(Action::Install, Problem::DidNotLoad(String::new()));
        assert!(view(&state(true, &[Problem::DiscordRunning], failed)).repair);
    }

    #[test]
    fn uninstalling_asks_about_a_running_discord_and_the_settings() {
        let mut s = state(true, &[Problem::DiscordRunning], Step::Ready);
        assert_eq!(s.first_question(), Question::KeepSettings { quit_discord: false }, "only the Electron client runs");
        s.found.phoenix_runs = true;
        assert_eq!(s.first_question(), Question::QuitDiscord);
        for q in [Question::QuitDiscord, Question::KeepSettings { quit_discord: true }] {
            s.step = Step::Asking(q);
            let v = view(&s);
            assert_eq!((v.line.as_str(), v.question, v.extra, v.busy), (q.text(), Some(q), None, false));
            assert_eq!(buttons(&v), (false, false, false));
            assert!(q.answers().contains(&Some(Answer::Cancel)));
        }
    }

    #[test]
    fn uninstall_is_offered_whatever_discord_does() {
        for p in [Problem::NoDiscord, Problem::DiscordRunning, Problem::PhoenixOff] {
            assert!(view(&state(true, std::slice::from_ref(&p), Step::Ready)).uninstall, "{p:?}");
            let v = view(&State { to_uninstall: true, ..state(true, &[p], Step::Ready) });
            assert!(v.line.starts_with("Uninstall") && v.uninstall, "{}", v.line);
        }
    }
}
