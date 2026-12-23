//! What `ruscord.exe` does beside starting Discord: it looks after Discord's
//! entries, and gets updates.

use std::ffi::OsString;
use std::ops::RangeInclusive;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ruscord_launcher::discord::DiscordRoot;
use ruscord_launcher::log;
use ruscord_launcher::restart::go_on;
use ruscord_launcher::start::{bring_keeper, Extras, Next};
use ruscord_update::{Error, Offer, Repo, Updater, Version, WentBack};

use crate::popup;
use crate::steps::{is_in_place, keep, Target};

/// The plugin packs this Ruscord can talk to: none, until `ruscord.dll` can
/// load one. As long as this is empty, no pack is looked for or put in use.
#[allow(clippy::reversed_empty_ranges)]
const PACKS: RangeInclusive<u32> = 1..=0;

fn running() -> Version {
    env!("CARGO_PKG_VERSION").parse().unwrap_or(Version::NONE)
}

/// Which Discord runs: its process, and when that began.
type Which = (u32, u64);

/// What the thread that looks for updates shares with the rest.
struct Looks {
    home: PathBuf,
    /// There is such a thread.
    busy: AtomicBool,
    /// The person clicked Update, and it isn't downloaded yet.
    getting: AtomicBool,
    /// Once for each Discord is enough.
    offered: Mutex<Option<(Version, Which)>>,
    /// Without a connection the log would get the same line again and again.
    last: Mutex<Option<String>>,
}

pub struct Beside {

    target: Target,
    /// This program's, for a new one that goes on in its place.
    args: Vec<OsString>,
    updater: Option<Updater>,
    looks: Arc<Looks>,
    /// `look`, except in tests.
    look: Arc<dyn Fn(&Looks, Which) + Send + Sync>,
    /// Whether a start makes sure that one runs in the background.
    keeper: bool,
    last: Result<Vec<String>, String>,
}

impl Beside {
    pub fn new(target: Target, args: &[OsString]) -> Beside {
        let looks = Looks { home: target.home.clone(), busy: AtomicBool::new(false), getting: AtomicBool::new(false), offered: Mutex::default(), last: Mutex::default() };
        Beside { target, args: args.into(), updater: None, looks: Arc::new(looks), look: Arc::new(look), keeper: false, last: Ok(Vec::new()) }
    }

    fn log(&self, line: &str) {
        log::append(&self.target.home, line);
    }

    /// Without this, or if it fails, all goes on as if there were no updates.
    /// So does a program that isn't the installed one: the installed files are
    /// not its to replace.
    pub fn set_up_updates(&mut self) {
        if !self.wanted() {
            return;
        }
        match catch_unwind(AssertUnwindSafe(|| Updater::new(&self.target.home, Repo::default()))) {
            Ok(Ok(u)) => self.updater = Some(u),
            Ok(Err(e)) => self.log(&format!("no updates: {e}")),
            Err(_) => self.log("no updates: setting them up failed inside"),
        }
    }

    /// Only for the installed program: it knows only the real one of those.
    pub fn bring_keeper(&mut self) {
        self.keeper = true;
    }

    /// Before the one in the background ends, to make way for a new one. That
    /// must not end a download the person clicked on, but an uninstall does.
    pub fn finish(&self) {
        while self.wanted() && self.looks.getting.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// What `start_ruscord` answered.
    fn go_on(&self, placed: Result<Option<Version>, Error>) -> Result<Next, String> {
        match placed {
            Ok(None) => Ok(Next::Here),
            Ok(Some(v)) => {
                self.log(&format!("Ruscord {v} is in place"));
                // This one is still the old program, but beside the new files.
                let new = std::process::Command::new(self.target.program.join("ruscord.exe")).args(go_on(&self.args)).spawn();
                new.map(|_| Next::Elsewhere).map_err(|e| format!("the new Ruscord did not start: {e}"))
            }
            Err(Error::HalfDone(e)) => Err(format!("an update is only half in place: {e}")),
            Err(e) => {
                self.log(&format!("could not put the update in place: {e}"));
                Ok(Next::Here)
            }
        }
    }

    /// What `plugins_crashed`, then `ruscord_crashed` answered.
    fn taken_back(&self, what: &str, back: Result<Option<WentBack>, Error>) -> Option<String> {
        match back {
            Ok(None) => None,
            Ok(Some(w)) => {
                self.log(&format!("{} of {what} crashed, so it is not used again", w.from));
                Some(format!(
                    "Discord closed unexpectedly after an update of {what}, so it was started again without Ruscord.\n\n\
                     The update was taken back. Ruscord is there again the next time you start Discord."
                ))
            }
            Err(e) => {
                self.log(&format!("could not take back the update of {what}: {e}"));
                None
            }
        }
    }
}

impl Extras for Beside {
    fn before(&mut self) -> Result<Next, String> {
        let Some(u) = &self.updater else { return Ok(Next::Here) };
        let next = self.go_on(u.start_ruscord(&self.target.program, running()))?;
        if next == Next::Here && !PACKS.is_empty() {
            if let Err(e) = u.start_plugins(PACKS) {
                self.log(&format!("no plugin pack: {e}"));
            }
        }
        Ok(next)
    }

    fn wanted(&self) -> bool {
        is_in_place(&self.target)
    }

    fn started(&mut self) {
        if self.keeper && self.wanted() {
            if let Err(e) = bring_keeper(&self.target.ruscord(), &self.target.discord) {
                self.log(&format!("nothing looks after Discord in the background: {e}"));
            }
        }
    }

    fn tick(&mut self, root: &DiscordRoot) {
        let now = keep(&self.target, root);
        // Every minute the same line would fill the log.
        if now != self.last {
            match &now {
                Ok(again) if again.is_empty() => {}
                Ok(again) => self.log(&format!("taken over again: {}", again.join(", "))),
                Err(e) => self.log(&format!("could not look after Discord's shortcuts: {e}")),
            }
        }
        self.last = now;
    }

    fn runs(&mut self, which: Which) {
        if self.updater.is_none() || self.looks.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let (looks, look) = (self.looks.clone(), self.look.clone());
        // Its own, because the person may take hours to answer.
        let thread = std::thread::Builder::new().spawn(move || {
            let _done = Done(&looks.busy);
            look(&looks, which);
        });
        if thread.is_err() {
            self.looks.busy.store(false, Ordering::SeqCst);
        }
    }

    fn healthy(&mut self) {
        if let Some(Err(e)) = self.updater.as_ref().map(Updater::healthy) {
            self.log(&format!("could not note that the update works: {e}"));
        }
    }

    fn crashed(&mut self) -> Option<String> {
        let u = self.updater.as_ref()?;
        // One at a time: the pack first, Ruscord if it happens again.
        self.taken_back("its plugins", u.plugins_crashed())
            .or_else(|| self.taken_back("Ruscord", u.ruscord_crashed(&self.target.program, running())))
    }
}

/// Looks for updates if it is time to. That is on the disk, for all programs.
fn look(l: &Looks, which: Which) {
    let log = |line: String| log::append(&l.home, &line);
    let Ok(u) = Updater::new(&l.home, Repo::default()) else { return };
    let done = u.look(|u| {
        if !PACKS.is_empty() {
            match u.update_plugins(PACKS) {
                Ok(found) => log(format!("plugin pack: {found:?}")),
                Err(e) => log(format!("could not look for plugins: {e}")),
            }
        }
        match u.check_ruscord(running())? {
            Some(offer) if l.is_new(offer.version(), which) => put_to_person(u, offer, &l.getting),
            _ => Ok(()),
        }
    });
    if let Err(e) = done {
        let line = Some(format!("could not look for updates: {e}"));
        let mut last = l.last.lock().unwrap_or_else(|e| e.into_inner());
        if *last != line {
            log(line.clone().unwrap_or_default());
        }
        *last = line;
    }
}

impl Looks {
    /// Whether this version was not offered yet while this Discord ran.
    fn is_new(&self, v: Version, which: Which) -> bool {
        self.offered.lock().unwrap_or_else(|e| e.into_inner()).replace((v, which)) != Some((v, which))
    }
}

/// Downloads it only after a click on Update.
fn put_to_person(u: &Updater, offer: Offer, getting: &AtomicBool) -> Result<(), Error> {
    let version = offer.version();
    if !popup::update(&version.to_string(), &offer.page) {
        return Ok(());
    }
    let got = {
        getting.store(true, Ordering::SeqCst);
        let _done = Done(getting);
        u.download_ruscord(&offer.agreed())
    };
    // Nothing waits for this one: if the new Ruscord comes first, it may go.
    popup::tell(&match &got {
        Ok(_) => format!("Ruscord {version} is ready. Restart Discord to use it."),
        Err(e) => e.message().into(),
    });
    got.map(|_| ())
}

/// Also after a panic, or the program would wait for ever.
struct Done<'a>(&'a AtomicBool);

impl Drop for Done<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::steps::{install, tests::ready};
    use crate::takeover::RUN_KEY;

    /// The real look, which the other tests replace. As long as our repo is
    /// private. Needs the internet: cargo test -p ruscord-setup -- --ignored github
    #[test]
    #[ignore]
    fn github_hides_our_repo_and_that_is_one_line_in_the_log() {
        let (_pc, _, t) = ready();
        let b = Beside::new(t.clone(), &[]);
        let lines = || std::fs::read_to_string(t.home.join("logs").join("ruscord.log")).unwrap_or_default();
        (b.look)(&b.looks, (1, 1));
        assert!(lines().contains("could not look for updates: connection: status 404"), "{}", lines());
        // The next one is in an hour.
        (b.look)(&b.looks, (1, 1));
        assert_eq!(lines().lines().count(), 1, "{}", lines());
        assert_eq!(*b.looks.offered.lock().unwrap(), None, "no window");
    }

    #[test]
    fn only_the_installed_ruscord_updates_itself() {
        let (pc, source, t) = ready();
        let mut b = Beside::new(t.clone(), &[]);
        b.set_up_updates();
        assert!(b.updater.is_none() && !t.home.join("update").exists());
        install(&source, &pc.root, &t).unwrap();
        let mut installed = Beside::new(t.clone(), &[]);
        installed.set_up_updates();
        assert!(installed.updater.is_some());
        assert_eq!(installed.before(), Ok(Next::Here));
        installed.healthy();
        assert_eq!(installed.crashed(), None, "there was no update to blame");
        installed.finish();
        // A stand-in, because the real one would ask GitHub.
        let (count, go) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicBool::new(false)));
        let (c, g) = (count.clone(), go.clone());
        let slow = Arc::new(move |_: &Looks, which| {
            c.lock().unwrap().push(which);
            while !g.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        b.look = slow.clone();
        installed.look = slow;
        b.runs((1, 1));
        for n in 2..5 {
            installed.runs((n, 1));
        }
        installed.finish();
        go.store(true, Ordering::SeqCst);
        while installed.looks.busy.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
        installed.runs((5, 1));
        while installed.looks.busy.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(*count.lock().unwrap(), [(2, 1), (5, 1)], "one at a time, and none by a program that isn't installed");
        let log = || std::fs::read_to_string(t.home.join("logs").join("ruscord.log")).unwrap_or_default();
        assert_eq!(log(), "");
        let before = pc.state();
        assert!(b.wanted());
        assert_eq!(b.before(), Ok(Next::Here));
        b.started();
        b.tick(&pc.root);
        b.healthy();
        assert_eq!(b.crashed(), None, "so Ruscord is paused as without updates");
        assert_eq!((pc.state(), log()), (before, String::new()), "no files, no lines");

        // The rest goes on.
        pc.set(RUN_KEY, "Discord", &pc.run_value());
        b.tick(&pc.root);
        b.tick(&pc.root);
        assert_eq!(log().matches("taken over again").count(), 1, "{}", log());
        std::fs::remove_file(t.home.join("install.json")).unwrap();
        assert!(!b.wanted(), "uninstalled");
    }

    #[test]
    fn each_answer_about_an_update_leads_to_a_start() {
        let (_pc, _source, t) = ready();
        let b = Beside::new(t.clone(), &["/?".into()]);
        assert_eq!(b.go_on(Ok(None)), Ok(Next::Here));
        assert_eq!(b.go_on(Err(Error::Busy)), Ok(Next::Here), "the old one still works");
        assert!(b.go_on(Err(Error::HalfDone("x".into()))).is_err(), "Discord starts without Ruscord");
        assert!(b.go_on(Ok(Some(Version(0, 2, 0)))).is_err(), "there is no new program to go on");
        std::fs::create_dir_all(&t.program).unwrap();
        std::fs::copy(r"C:\Windows\System32\where.exe", t.program.join("ruscord.exe")).unwrap();
        assert_eq!(b.go_on(Ok(Some(Version(0, 2, 0)))), Ok(Next::Elsewhere));

        assert_eq!(b.taken_back("Ruscord", Ok(None)), None);
        assert_eq!(b.taken_back("Ruscord", Err(Error::HalfDone("x".into()))), None);
        let w = WentBack { from: Version(0, 2, 0), to: Some(Version(0, 1, 0)) };
        assert!(b.taken_back("Ruscord", Ok(Some(w))).unwrap().contains("taken back"));
        std::thread::sleep(Duration::from_millis(300));
    }

    #[test]
    fn the_program_ends_after_a_download_and_not_before() {
        let (pc, source, t) = ready();
        install(&source, &pc.root, &t).unwrap();
        let b = Beside::new(t.clone(), &[]);
        let looks = b.looks.clone();
        looks.getting.store(true, Ordering::SeqCst);
        let began = std::time::Instant::now();
        std::thread::spawn(move || {
            let _done = Done(&looks.getting);
            std::thread::sleep(Duration::from_millis(300));
        });
        b.finish();
        assert!(began.elapsed() >= Duration::from_millis(300));
        // An uninstall is not held up.
        b.looks.getting.store(true, Ordering::SeqCst);
        std::fs::remove_file(t.home.join("install.json")).unwrap();
        b.finish();
    }

    #[test]
    fn a_version_is_offered_once_for_each_discord() {
        let b = Beside::new(ready().2, &[]);
        let (two, three) = (Version(0, 2, 0), Version(0, 3, 0));
        let new = [(two, (1, 1)), (two, (1, 1)), (three, (1, 1)), (three, (2, 1)), (three, (2, 1))].map(|(v, which)| b.looks.is_new(v, which));
        assert_eq!(new, [true, false, true, true, false]);
    }

    #[test]
    fn this_version_can_be_compared() {
        assert_ne!(running(), Version::NONE);
    }
}
