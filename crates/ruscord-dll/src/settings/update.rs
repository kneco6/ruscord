//! Updating Ruscord from the About page.
//!
//! The work is that of `ruscord-update`, as in `ruscord.exe`: only signed files
//! count, and both share the same folder and locks. Nothing is downloaded before
//! a click on Update, and the files are put in place by `ruscord.exe` at the
//! next start of Discord.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ruscord_update::{Error, Offer, Repo, Updater, Version};

use super::draw::{Button, Shown};
use super::list::{kept, CanRestart};
use super::message::Action;
use crate::log;

/// Where updates come from: GitHub, except in tests.
pub trait Source: Send + Sync {
    /// Only then an update can be put in place.
    fn is_installed(&self) -> bool;
    /// What is downloaded already. Reads whole files.
    fn waiting(&self) -> Option<String>;
    /// A newer version than this and than what waits, and the page about it.
    fn look(&self) -> Result<Option<(String, String)>, Error>;
    /// Downloads what `look` found last. The person has clicked Update.
    fn get(&self) -> Result<(), Error>;
    /// Shows a page in the browser. May take long.
    fn show(&self, page: &str);
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    /// Nobody asked yet.
    Idle,
    /// The same, while it is found out if something waits already.
    Glancing,
    Looking,
    Newest,
    Found { version: String, page: String },
    Loading(String),
    Ready(String),
    /// What to tell, and whether a new try makes sense.
    Failed(&'static str, bool),
}

pub struct Updates {
    running: &'static str,
    source: Box<dyn Source>,
    state: Mutex<State>,
    /// Between two tries while `ruscord.exe` downloads the same.
    pause: Duration,
}

/// As long as `ruscord-update` gives one file.
const PATIENCE: Duration = Duration::from_secs(10 * 60);

impl Updates {
    pub fn new(running: &'static str, source: Box<dyn Source>) -> Updates {
        Updates { running, source, state: Mutex::new(State::Idle), pause: Duration::from_secs(1) }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The page will have something new to say, without a click.
    pub fn is_busy(&self) -> bool {
        matches!(*self.state(), State::Glancing | State::Looking | State::Loading(_))
    }

    /// A new version is on its way. A restart now would lose it.
    pub fn is_loading(&self) -> bool {
        matches!(*self.state(), State::Loading(_))
    }

    /// The About page was opened. Asks nobody.
    pub fn opened(&'static self) {
        if self.go(|s| (*s == State::Idle).then_some(State::Glancing)) {
            self.work(State::Glancing, || match self.waiting() {
                Some(version) => State::Ready(version),
                None => State::Idle,
            });
        }
    }

    /// The person clicked the button that looks for a new version.
    pub fn look(&'static self) {
        let may = |s: &State| matches!(s, State::Idle | State::Glancing | State::Newest | State::Found { .. } | State::Failed(_, true));
        if self.go(|s| may(s).then_some(State::Looking)) {
            self.work(State::Looking, || self.found());
        }
    }

    /// The person clicked Update.
    pub fn get(&'static self) {
        let mut wanted = String::new();
        let go = self.go(|s| {
            let State::Found { version, .. } = s else { return None };
            wanted.clone_from(version);
            Some(State::Loading(version.clone()))
        });
        if go {
            log::append(&format!("update: downloading {wanted}, as asked in the settings"));
            self.work(State::Loading(wanted.clone()), move || self.got(wanted));
        }
    }

    /// The person wants to read what is new.
    pub fn show_news(&'static self) {
        if let State::Found { page, .. } = self.state().clone() {
            let _ = std::thread::Builder::new().spawn(move || self.source.show(&page));
        }
    }

    /// Changes the state, if `to` wants to.
    fn go(&self, to: impl FnOnce(&State) -> Option<State>) -> bool {
        let mut state = self.state();
        let new = to(&state);
        let goes = new.is_some();
        *state = new.unwrap_or_else(|| state.clone());
        goes
    }

    /// Off Discord's UI thread. What comes out counts only if nothing else
    /// was started meanwhile.
    fn work(&'static self, during: State, work: impl FnOnce() -> State + Send + 'static) {
        let end = move |new: State| _ = self.go(|s| (*s == during).then_some(new));
        let failed = State::Failed("Something went wrong. The log may say more.", true);
        let run = {
            let (end, failed) = (end.clone(), failed.clone());
            move || {
                let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
                end(done.unwrap_or(failed));
            }
        };
        if std::thread::Builder::new().spawn(run).is_err() {
            end(failed);
        }
    }

    fn waiting(&self) -> Option<String> {
        self.source.is_installed().then(|| self.source.waiting()).flatten()
    }

    fn found(&self) -> State {
        if !self.source.is_installed() {
            return State::Failed("This copy of Ruscord isn't installed, so it can't update itself.", false);
        }
        match (self.source.look(), self.source.waiting()) {
            (Ok(Some((version, page))), _) => State::Found { version, page },
            (_, Some(version)) => State::Ready(version),
            (Ok(None), None) => State::Newest,
            (Err(e), None) => {
                log::append(&format!("update: could not look: {e}"));
                State::Failed(
                    match e {
                        Error::Connection(_) => "Couldn't look for updates. Check your connection, or try again later.",
                        Error::Refused(_) => "The new version isn't signed as it should be, so it isn't offered.",
                        e => e.message(),
                    },
                    true,
                )
            }
        }
    }

    fn got(&self, version: String) -> State {
        let began = Instant::now();
        let result = loop {
            match self.source.get() {
                // `ruscord.exe` downloads it, after a click in its own window.
                Err(Error::Busy) if began.elapsed() < PATIENCE => std::thread::sleep(self.pause),
                r => break r,
            }
        };
        match result {
            Ok(()) => {
                log::append(&format!("update: {version} waits for the next start"));
                State::Ready(version)
            }
            Err(e) => {
                log::append(&format!("update: {version} was not downloaded: {e}"));
                State::Failed(e.message(), true)
            }
        }
    }

    /// The card on the About page. Without `clicks` it has no buttons.
    pub fn says(&self, restart: CanRestart, clicks: bool) -> Shown {
        let look = |text| Button { text, icon: None, action: Action::LookForUpdate, id: "ruscord-look-for-update", main: false };
        let (title, text, news, button) = match &*self.state() {
            _ if restart == CanRestart::Now => ("Discord restarts", "It comes back in a moment.".into(), false, None),
            State::Idle | State::Glancing => {
                ("Updates", format!("You have Ruscord {}. It looks for new versions by itself while Discord runs.", self.running), false, Some(look("Check for updates")))
            }
            State::Looking => ("Looking for updates...", "This takes a moment.".into(), false, None),
            State::Newest => ("Ruscord is up to date", format!("You have the newest version, {}.", self.running), false, Some(look("Check for updates"))),
            State::Found { version, .. } => {
                let update = Button { text: "Update", icon: None, action: Action::Update, id: "ruscord-update", main: true };
                (kept(format!("New version found: Ruscord {version}")), "Do you want to update?".into(), true, Some(update))
            }
            State::Loading(version) => (kept(format!("Downloading Ruscord {version}...")), "You can go on using Discord.".into(), false, None),
            State::Ready(version) => {
                let again = Button { text: "Restart Discord", icon: None, action: Action::Restart, id: "ruscord-restart-update", main: true };
                (kept(format!("Ruscord {version} is ready")), "Restart Discord to use it.".into(), false, Some(again).filter(|_| restart == CanRestart::Yes))
            }
            State::Failed(why, again) => ("The update didn't work", why.to_string(), false, again.then(|| look("Try again"))),
        };
        Shown::Update { title, text: kept(text), news: news && clicks, button: button.filter(|_| clicks) }
    }
}

/// The releases of Ruscord on GitHub.
pub struct GitHub {
    home: PathBuf,
    /// The folder of our DLL.
    program: Option<PathBuf>,
    running: Version,
    /// What was found last.
    offer: Mutex<Option<Offer>>,
}

impl GitHub {
    pub fn new(home: &Path, program: Option<PathBuf>, running: &str) -> GitHub {
        GitHub { home: home.into(), program, running: running.parse().unwrap_or(Version::NONE), offer: Mutex::default() }
    }

    fn updater(&self) -> Result<Updater, Error> {
        Updater::new(&self.home, Repo::default())
    }

    fn offer(&self) -> MutexGuard<'_, Option<Offer>> {
        self.offer.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Where the installer puts Ruscord: only there `ruscord.exe` puts updates in
/// place.
fn is_installed(program: &Path, home: &Path, local: &Path) -> bool {
    let plain = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
    plain(program) == plain(&local.join("Programs").join("Ruscord")) && program.join("ruscord.exe").is_file() && home.join("install.json").is_file()
}

impl Source for GitHub {
    fn is_installed(&self) -> bool {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        self.program.as_ref().zip(local).is_some_and(|(program, local)| is_installed(program, &self.home, &local))
    }

    fn waiting(&self) -> Option<String> {
        let found = self.updater().and_then(|u| u.waiting(self.running));
        found.unwrap_or_else(|e| {
            log::append(&format!("update: could not see what waits: {e}"));
            None
        })
        .map(|v| v.to_string())
    }

    fn look(&self) -> Result<Option<(String, String)>, Error> {
        let offer = self.updater()?.check_ruscord(self.running)?;
        let found = offer.as_ref().map(|o| (o.version().to_string(), o.page.clone()));
        *self.offer() = offer;
        Ok(found)
    }

    fn get(&self) -> Result<(), Error> {
        let updater = self.updater()?;
        // Kept if somebody else is busy with it, for the next try.
        let Some(agreed) = self.offer().take().map(Offer::agreed) else {
            return Err(Error::Io("nothing was offered".into()));
        };
        let result = updater.download_ruscord(&agreed).map(|_| ());
        if result == Err(Error::Busy) {
            *self.offer() = Some(agreed.again());
        }
        result
    }

    fn show(&self, page: &str) {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        // Ours always does. Anything else could be a program.
        if !page.starts_with("https://github.com/") {
            return;
        }
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (open, page) = (wide("open"), wide(page));
        let result = unsafe { ShellExecuteW(std::ptr::null_mut(), open.as_ptr(), page.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) };
        // Up to 32 are errors.
        if result as usize <= 32 {
            log::append(&format!("update: the browser did not open: {}", result as usize));
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    /// What the fake answers, one after the other, and what it was asked.
    #[derive(Default)]
    pub struct World {
        pub not_installed: AtomicBool,
        pub waits: Mutex<Option<String>>,
        pub looks: Mutex<Vec<Result<Option<(String, String)>, Error>>>,
        pub gets: Mutex<Vec<Result<(), Error>>>,
        pub shown: Mutex<Vec<String>>,
        pub asked: AtomicUsize,
        /// The fake answers only while this is not held.
        pub hold: Mutex<()>,
    }

    pub struct Fake(pub Arc<World>);

    impl Source for Fake {
        fn is_installed(&self) -> bool {
            !self.0.not_installed.load(Ordering::SeqCst)
        }
        fn waiting(&self) -> Option<String> {
            drop(self.0.hold.lock());
            self.0.waits.lock().unwrap().clone()
        }
        fn look(&self) -> Result<Option<(String, String)>, Error> {
            self.0.asked.fetch_add(1, Ordering::SeqCst);
            drop(self.0.hold.lock());
            self.0.looks.lock().unwrap().remove(0)
        }
        fn get(&self) -> Result<(), Error> {
            self.0.asked.fetch_add(1, Ordering::SeqCst);
            drop(self.0.hold.lock());
            self.0.gets.lock().unwrap().remove(0)
        }
        fn show(&self, page: &str) {
            self.0.shown.lock().unwrap().push(page.into());
        }
    }

    pub fn fake() -> (Arc<World>, Updates) {
        let world = Arc::new(World::default());
        (world.clone(), Updates { pause: Duration::from_millis(5), ..Updates::new("1.1.0", Box::new(Fake(world))) })
    }

    fn start() -> (Arc<World>, &'static Updates) {
        let (world, updates) = fake();
        (world, Box::leak(Box::new(updates)))
    }

    pub fn until(what: impl Fn() -> bool) {
        let began = Instant::now();
        while !what() {
            assert!(began.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Title, text, whether there is the link, and the button's text.
    fn card(u: &Updates, restart: CanRestart) -> (&'static str, &'static str, bool, Option<&'static str>) {
        let Shown::Update { title, text, news, button } = u.says(restart, true) else { panic!() };
        (title, text, news, button.map(|b| b.text))
    }

    fn done(u: &Updates) -> (&'static str, &'static str, bool, Option<&'static str>) {
        until(|| !u.is_busy());
        card(u, CanRestart::Yes)
    }

    const PAGE: &str = "https://github.com/kneco6/ruscord/releases/tag/v1.2.0";
    fn newer() -> Result<Option<(String, String)>, Error> {
        Ok(Some(("1.2.0".into(), PAGE.into())))
    }
    const IDLE: (&str, &str, bool, Option<&str>) =
        ("Updates", "You have Ruscord 1.1.0. It looks for new versions by itself while Discord runs.", false, Some("Check for updates"));
    const FOUND: (&str, &str, bool, Option<&str>) = ("New version found: Ruscord 1.2.0", "Do you want to update?", true, Some("Update"));
    const READY: (&str, &str, bool, Option<&str>) = ("Ruscord 1.2.0 is ready", "Restart Discord to use it.", false, Some("Restart Discord"));

    #[test]
    fn from_the_first_click_to_the_restart() {
        let (w, u) = start();
        assert_eq!(card(u, CanRestart::Yes), IDLE);
        u.opened();
        assert_eq!(done(u), IDLE);
        assert_eq!(w.asked.load(Ordering::SeqCst), 0, "opening the page asks nobody");

        w.looks.lock().unwrap().extend([Ok(None), newer()]);
        u.look();
        assert_eq!(done(u), ("Ruscord is up to date", "You have the newest version, 1.1.0.", false, Some("Check for updates")));
        let hold = w.hold.lock().unwrap();
        u.look();
        u.look();
        assert_eq!(card(u, CanRestart::Yes), ("Looking for updates...", "This takes a moment.", false, None));
        drop(hold);
        assert_eq!(done(u), FOUND);
        assert_eq!(w.asked.load(Ordering::SeqCst), 2, "a second click does nothing");

        u.show_news();
        until(|| *w.shown.lock().unwrap() == [PAGE]);
        assert_eq!(done(u), FOUND, "reading is no yes");

        w.gets.lock().unwrap().push(Ok(()));
        let hold = w.hold.lock().unwrap();
        u.get();
        u.get();
        u.look();
        assert_eq!(card(u, CanRestart::Yes), ("Downloading Ruscord 1.2.0...", "You can go on using Discord.", false, None));
        drop(hold);
        assert_eq!(done(u), READY);
        assert_eq!(w.asked.load(Ordering::SeqCst), 3);
        assert_eq!(card(u, CanRestart::No).3, None, "then the text asks for it");
        assert_eq!(card(u, CanRestart::Now), ("Discord restarts", "It comes back in a moment.", false, None));
        // Nothing is left to do but that.
        (u.look(), u.get(), u.opened(), u.show_news());
        assert_eq!(done(u), READY);
    }

    #[test]
    fn what_was_downloaded_before_waits_for_the_restart() {
        let (w, u) = start();
        *w.waits.lock().unwrap() = Some("1.2.0".into());
        u.opened();
        assert_eq!(done(u), READY);

        // Also if nobody can be asked, but not if there is a newer one.
        for (answer, says) in [(Ok(None), READY), (Err(Error::Connection("x".into())), READY), (newer(), FOUND)] {
            let (w, u) = start();
            *w.waits.lock().unwrap() = Some("1.2.0".into());
            w.looks.lock().unwrap().push(answer);
            u.look();
            assert_eq!(done(u), says);
        }
    }

    #[test]
    fn a_look_is_not_undone_by_what_the_open_page_found_out() {
        let (w, u) = start();
        w.looks.lock().unwrap().push(newer());
        let hold = w.hold.lock().unwrap();
        u.opened();
        u.look();
        drop(hold);
        assert_eq!(done(u), FOUND);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(done(u), FOUND);
    }

    #[test]
    fn a_failure_is_told_and_can_be_tried_again() {
        let (w, u) = start();
        w.looks.lock().unwrap().extend([Err(Error::Connection("status 403".into())), newer(), newer()]);
        u.look();
        let failed = |why| ("The update didn't work", why, false, Some("Try again"));
        assert_eq!(done(u), failed("Couldn't look for updates. Check your connection, or try again later."));
        u.get();
        assert!(!u.is_busy(), "nothing was offered");
        u.look();
        assert_eq!(done(u), FOUND);
        w.gets.lock().unwrap().push(Err(Error::Refused("x".into())));
        u.get();
        assert_eq!(done(u), failed("The download was damaged or changed, so it wasn't used."));
        u.look();
        assert_eq!(done(u), FOUND);
    }

    #[test]
    fn it_waits_while_ruscord_exe_downloads_the_same() {
        let (w, u) = start();
        w.looks.lock().unwrap().push(newer());
        u.look();
        assert_eq!(done(u), FOUND);
        w.gets.lock().unwrap().extend([Err(Error::Busy), Err(Error::Busy), Ok(())]);
        u.get();
        assert_eq!(done(u), READY);
    }

    #[test]
    fn a_copy_that_is_not_installed_offers_nothing() {
        let (w, u) = start();
        w.not_installed.store(true, Ordering::SeqCst);
        *w.waits.lock().unwrap() = Some("1.2.0".into());
        u.opened();
        assert_eq!(done(u), IDLE);
        u.look();
        assert_eq!(done(u), ("The update didn't work", "This copy of Ruscord isn't installed, so it can't update itself.", false, None));
        assert_eq!(w.asked.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_bug_in_the_work_does_not_block_the_page() {
        let (_w, u) = start();
        // The fake has no answer, and panics.
        u.look();
        assert_eq!(done(u).3, Some("Try again"));
    }

    #[test]
    fn without_clicks_there_are_no_buttons() {
        let (w, u) = start();
        w.looks.lock().unwrap().push(newer());
        u.look();
        done(u);
        assert!(matches!(u.says(CanRestart::Yes, false), Shown::Update { news: false, button: None, .. }));
    }

    #[test]
    fn installed_means_the_installers_folder() {
        let dir = std::env::temp_dir().join(format!("ruscord-update-page-{}", std::process::id()));
        let (local, home) = (dir.join("Local"), dir.join("home"));
        let program = local.join("Programs").join("Ruscord");
        for d in [&program, &home, &dir.join("copy")] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("ruscord.exe"), "").unwrap();
        }
        assert!(!is_installed(&program, &home, &local), "uninstalled");
        std::fs::write(home.join("install.json"), "").unwrap();
        assert!(is_installed(&program, &home, &local));
        assert!(!is_installed(&dir.join("copy"), &home, &local));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real GitHub: cargo test -p ruscord-dll -- --ignored real_releases
    #[test]
    #[ignore]
    fn the_real_releases_can_be_looked_at() {
        let home = std::env::temp_dir().join(format!("ruscord-update-real-{}", std::process::id()));
        let old = GitHub::new(&home, None, "0.0.1");
        let (version, page) = old.look().unwrap().expect("0.1.0 is out");
        assert_eq!(page, format!("https://github.com/kneco6/ruscord/releases/tag/v{version}"));
        assert_eq!(GitHub::new(&home, None, "9999.0.0").look(), Ok(None));
        old.get().unwrap();
        assert_eq!(old.waiting(), Some(version));
        let _ = std::fs::remove_dir_all(&home);
    }
}
