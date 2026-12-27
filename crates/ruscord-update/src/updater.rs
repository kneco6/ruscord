//! Looking for updates, getting them, putting them in use, and going back.
//!
//! One run of `ruscord.exe`:
//! 1. `start_ruscord`. `Some`: its own files are new now, so it starts the new
//!    `ruscord.exe` with the same arguments and ends.
//! 2. `start_plugins` gives the pack for this start of Discord, if any.
//! 3. While a Discord runs, from the `ruscord.exe` in the background: `look`, which lets
//!    one program at a time through, every 6 hours. In it `update_plugins`, if the
//!    person has not switched that off, and `check_ruscord`, whose offer goes
//!    into the pop-up. `download_ruscord` only after a click on Update.
//! 4. From the watcher: `healthy` when Discord got through its first minute
//!    with Ruscord in it, or `plugins_crashed` and `ruscord_crashed`.
//!
//! Any error means: go on without the update, and log it. Only after
//! `HalfDone` Discord must be started without Ruscord.

use std::fs;
use std::io::{ErrorKind, Write};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::error::{refused, Error};
use crate::github::{self, Repo};
use crate::hash::Hasher;
use crate::http::{Http, Limits};
use crate::keys::Keys;
use crate::manifest::{Channel, File, Signed, MANIFEST, MAX_FILE, MAX_MANIFEST, PLUGIN_PACK, SIGNATURE};
use crate::store::{State, Store};
use crate::swap;
use crate::version::Version;

const fn limits(bytes: u64, seconds: u64) -> Limits {
    Limits { bytes, time: Duration::from_secs(seconds) }
}

const LIST: Limits = limits(4 << 20, 30);
const FILE_TIME: u64 = 10 * 60;
/// Longer than any work under the lock. A start of Discord may wait for it.
const PATIENCE: Duration = Duration::from_secs(2);
/// Between two looks for updates, and after one that failed.
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const AGAIN: Duration = Duration::from_secs(60 * 60);
/// The lock around `state.json` and the folders it names.
const STATE: &str = "state";

pub struct Updater {
    keys: Keys,
    repo: Repo,
    http: Http,
    home: PathBuf,
}

/// A newer Ruscord, signed by us. For the pop-up.
#[derive(Debug)]
pub struct Offer {
    signed: Signed,
    /// Of the version that is installed already.
    repair: bool,
    /// The page that says what's new.
    pub page: String,
}

impl Offer {
    pub fn version(&self) -> Version {
        self.signed.manifest().version
    }

    /// The person clicked Update, Install or Repair. Call this only there.
    pub fn agreed(self) -> Agreed {
        Agreed(self)
    }
}

/// An offer that the person said yes to. The download takes nothing else:
///
/// ```compile_fail,E0308
/// fn no(u: &ruscord_update::Updater, offer: ruscord_update::Offer) {
///     let _ = u.download_ruscord(&offer);
/// }
/// ```
///
/// ```no_run
/// fn yes(u: &ruscord_update::Updater, offer: ruscord_update::Offer) {
///     let _ = u.download_ruscord(&offer.agreed());
/// }
/// ```
#[derive(Debug)]
pub struct Agreed(Offer);

impl Agreed {
    /// For another try, after `Error::Busy`. The yes still stands.
    pub fn again(self) -> Offer {
        self.0
    }
}

/// How the look for a new plugin pack went.
#[derive(Debug, PartialEq)]
pub enum Plugins {
    UpToDate,
    /// In use from the next start of Discord.
    Ready(Version),
    /// The newest pack needs another Ruscord: offer that instead.
    NeedsRuscord(Version),
}

/// The plugin pack for this start of Discord.
#[derive(Debug, PartialEq)]
pub struct Pack {
    pub version: Version,
    pub dll: PathBuf,
}

/// A new version crashed, and is not used again.
#[derive(Debug, PartialEq)]
pub struct WentBack {
    pub from: Version,
    /// `None`: there was no pack before this one.
    pub to: Option<Version>,
}

impl Updater {
    /// `home` is Ruscord's data folder. Refuses with keys that are no good.
    pub fn new(home: &Path, repo: Repo) -> Result<Updater, Error> {
        Ok(Updater { keys: Keys::built_in()?, repo, http: Http::new()?, home: home.into() })
    }

    /// Does `work`, which asks GitHub, if it is time to look for updates.
    ///
    /// Several `ruscord.exe` can run, and each start of Discord brings another
    /// one, so all of them share one clock.
    pub fn look(&self, work: impl FnOnce(&Updater) -> Result<(), Error>) -> Result<(), Error> {
        let store = self.store(Channel::Ruscord);
        let _one = match store.lock("look", Duration::ZERO) {
            Err(Error::Busy) => return Ok(()),
            l => l?,
        };
        let next = |wait: Option<Duration>| {
            let _lock = store.lock(STATE, PATIENCE)?;
            let (s, now) = (store.load()?, now().unwrap_or(0));
            // Further away: the clock was wrong when that was noted.
            let due = !s.next_look.is_some_and(|at| at > now && at <= now + EVERY.as_secs());
            if let Some(wait) = wait.or(due.then_some(AGAIN)) {
                store.save(&State { next_look: Some(now + wait.as_secs()), ..s })?;
            }
            Ok(due)
        };
        // Noted before the look, for the case that it fails or never ends.
        if next(None)? {
            work(self)?;
            next(Some(EVERY))?;
        }
        Ok(())
    }

    /// Is there a Ruscord newer than this one, and than one that waits already? Downloads only its manifest.
    /// The installer gives `Version::NONE` where none is installed.
    pub fn check_ruscord(&self, running: Version) -> Result<Option<Offer>, Error> {
        let store = self.store(Channel::Ruscord);
        let s = store.load()?;
        // It is used from the next start on, unless it was damaged since.
        let ready = s.ready.filter(|v| store.open(&self.keys, *v).is_ok());
        let floor = Some(running).max(s.skipped).max(ready).unwrap_or(running);
        match next(&self.listed(Channel::Ruscord)?, floor) {
            Some(v) => {
                let signed = self.manifest(Channel::Ruscord, v)?;
                Ok(Some(Offer { signed, repair: false, page: self.repo.page(Channel::Ruscord, v) }))
            }
            None => Ok(None),
        }
    }

    /// The version that is downloaded and put in place at the next start, if
    /// it is newer than this one and still whole. Asks nobody, but reads whole
    /// files.
    pub fn waiting(&self, running: Version) -> Result<Option<Version>, Error> {
        let store = self.store(Channel::Ruscord);
        let s = store.load()?;
        let newer = |v: &Version| Some(*v) > s.skipped.max(Some(running));
        Ok(s.ready.filter(newer).filter(|v| store.open(&self.keys, *v).is_ok()))
    }

    /// The installed version once more, for Repair: exactly that one, and
    /// checked like any other.
    pub fn check_repair(&self, installed: Version) -> Result<Offer, Error> {
        if installed == Version::NONE {
            return refused("nothing is installed");
        }
        let signed = self.manifest(Channel::Ruscord, installed)?;
        Ok(Offer { signed, repair: true, page: self.repo.page(Channel::Ruscord, installed) })
    }

    /// Gives the folder with the checked files. An update is put in place at
    /// the next start; for Repair and Install the caller copies them.
    pub fn download_ruscord(&self, yes: &Agreed) -> Result<PathBuf, Error> {
        self.download(&yes.0.signed, yes.0.repair)
    }

    /// Gets a newer plugin pack if there is one. `interfaces` are those that
    /// this Ruscord can talk to.
    pub fn update_plugins(&self, interfaces: RangeInclusive<u32>) -> Result<Plugins, Error> {
        let store = self.store(Channel::Plugins);
        let listed = self.listed(Channel::Plugins)?;
        let s = {
            let _lock = store.lock(STATE, PATIENCE)?;
            let s = State { checked: now(), ..store.load()? };
            store.save(&s)?;
            s
        };
        let usable = |m: &Signed| m.manifest().interface.is_some_and(|i| interfaces.contains(&i));
        let waiting = s.ready.and_then(|v| store.open(&self.keys, v).ok());
        let ready = waiting.as_ref().map(|m| m.manifest().version);
        let floor = [s.current, s.skipped, ready].into_iter().flatten().max().unwrap_or(Version::NONE);
        let Some(v) = next(&listed, floor) else {
            return Ok(match waiting {
                Some(m) if usable(&m) => Plugins::Ready(m.manifest().version),
                Some(m) => Plugins::NeedsRuscord(m.manifest().version),
                None => Plugins::UpToDate,
            });
        };
        let signed = self.manifest(Channel::Plugins, v)?;
        if !usable(&signed) {
            return Ok(Plugins::NeedsRuscord(v));
        }
        self.download(&signed, false)?;
        Ok(Plugins::Ready(v))
    }

    /// The versions on the release page. Not to be trusted.
    fn listed(&self, channel: Channel) -> Result<Vec<Version>, Error> {
        github::versions(&self.http.get_all(&self.repo.list(), LIST)?, channel)
    }

    /// The signed manifest of the release `v`.
    fn manifest(&self, channel: Channel, v: Version) -> Result<Signed, Error> {
        let get = |name, max| self.http.get_all(&self.repo.file(channel, v, name), limits(max, 30));
        let signed = Signed::open(&self.keys, channel, get(MANIFEST, MAX_MANIFEST)?, get(SIGNATURE, 64)?)?;
        match signed.manifest().version {
            m if m == v => Ok(signed),
            m => refused(format!("the release {} holds version {m}", github::tag(channel, v))),
        }
    }

    /// Downloads into `part`, which becomes the version's folder only when
    /// everything in it is as signed.
    fn download(&self, signed: &Signed, repair: bool) -> Result<PathBuf, Error> {
        let m = signed.manifest();
        let store = self.store(m.channel);
        let _busy = store.lock("download", Duration::ZERO)?;
        let (part, folder) = (store.part(), store.folder(m.version));
        if (repair || store.load()?.ready == Some(m.version)) && store.open(&self.keys, m.version).is_ok() {
            return Ok(folder);
        }
        let clear = |dir: &Path| match fs::remove_dir_all(dir) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(Error::io(dir.display())(e)),
            _ => Ok(()),
        };
        let work = || {
            clear(&part)?;
            fs::create_dir_all(&part).map_err(Error::io(part.display()))?;
            m.files.iter().try_for_each(|f| self.file(m.channel, m.version, f, &part.join(&f.name)))?;
            for (name, bytes) in [(MANIFEST, signed.text()), (SIGNATURE, signed.signature())] {
                swap::write(&part.join(name), bytes).map_err(Error::io(name))?;
            }
            let _lock = store.lock(STATE, PATIENCE)?;
            let s = store.load()?;
            if !repair && s.skipped.is_some_and(|bad| m.version <= bad) {
                return refused(format!("{} crashed here", m.version));
            }
            clear(&folder)?;
            swap::rename(&part, &folder).map_err(Error::io(folder.display()))?;
            if repair {
                return Ok(());
            }
            let s = State { ready: Some(m.version), ..s };
            store.save(&s)?;
            store.tidy(&s);
            Ok(())
        };
        let result = work();
        let _ = clear(&part);
        result.map(|_| folder)
    }

    /// One file of a release.
    fn file(&self, channel: Channel, v: Version, f: &File, path: &Path) -> Result<(), Error> {
        let mut out = fs::File::create_new(path).map_err(Error::io(path.display()))?;
        let (mut hasher, mut size) = (Hasher::new()?, 0);
        self.http.get(&self.repo.file(channel, v, &f.name), limits(MAX_FILE, FILE_TIME), &mut |bytes| {
            size += bytes.len() as u64;
            if size > f.size {
                return refused(format!("{} is bigger than it was signed", f.name));
            }
            hasher.add(bytes)?;
            out.write_all(bytes).map_err(Error::io(path.display()))
        })?;
        if (size, hasher.finish()?) != (f.size, f.sha256) {
            return refused(format!("{} is not the file that was signed", f.name));
        }
        out.sync_all().map_err(Error::io(path.display()))
    }

    /// Before Discord starts. Puts a waiting pack in use.
    pub fn start_plugins(&self, interfaces: RangeInclusive<u32>) -> Result<Option<Pack>, Error> {
        let store = self.store(Channel::Plugins);
        let _lock = store.lock(STATE, PATIENCE)?;
        let mut s = store.load()?;
        let before = s.clone();
        // `Ok(None)`: a good pack, for another Ruscord.
        let open = |v| {
            let interface = store.open(&self.keys, v)?.manifest().interface;
            Ok(interface.is_some_and(|i| interfaces.contains(&i)).then(|| Pack { version: v, dll: store.folder(v).join(PLUGIN_PACK) }))
        };
        if let Some(v) = s.ready {
            match open(v) {
                _ if s.current.max(s.skipped) >= Some(v) => s.ready = None,
                Ok(Some(_)) => {
                    // Rather back to one that proved itself.
                    let previous = if s.trial { s.previous.or(s.current) } else { s.current };
                    s = State { ready: None, current: Some(v), previous, trial: true, ..s };
                }
                Ok(None) => {}
                Err(Error::Refused(_)) => s.ready = None,
                Err(e) => return Err(e),
            }
        }
        let back = |s: State| State { current: s.previous, previous: None, trial: false, ..s };
        let mut pack = None;
        if let Some(v) = s.current {
            match open(v) {
                Ok(Some(p)) => pack = Some(p),
                // Ruscord went back, so its pack does too. The newer one waits.
                Ok(None) => {
                    if let Some(Ok(Some(p))) = s.previous.map(open) {
                        s = State { ready: s.ready.max(Some(v)), ..back(s) };
                        pack = Some(p);
                    }
                }
                Err(Error::Refused(_)) => {
                    s = back(s);
                    pack = s.current.and_then(|v| open(v).ok().flatten());
                    if pack.is_none() {
                        s.current = None;
                    }
                }
                Err(e) => return Err(e),
            }
        }
        if s != before {
            store.save(&s)?;
            store.tidy(&s);
        }
        Ok(pack)
    }

    /// Before Discord starts, while none runs. Puts a waiting Ruscord into
    /// `program`, its folder. `Some`: the files there are of that version now.
    pub fn start_ruscord(&self, program: &Path, running: Version) -> Result<Option<Version>, Error> {
        let store = self.store(Channel::Ruscord);
        let _lock = store.lock(STATE, PATIENCE)?;
        swap::tidy(program);
        let s = store.load()?;
        if let Some(v) = s.placing {
            return self.finish(&store, s, v, program).map(Some);
        }
        let Some(v) = s.ready else { return Ok(None) };
        let signed = match store.open(&self.keys, v) {
            Ok(signed) if Some(v) > s.skipped.max(Some(running)) => signed,
            Ok(_) | Err(Error::Refused(_)) => {
                let s = State { ready: None, ..s };
                store.save(&s)?;
                store.tidy(&s);
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        backup(&store, program, running, &signed)?;
        let new = State { ready: None, current: Some(v), previous: Some(running), trial: true, placing: Some(v), ..s.clone() };
        store.save(&new)?;
        if let Err(e) = self.place(&store, v, program) {
            let undo = self.place(&store, running, program).and_then(|_| store.save(&s));
            return Err(undo.err().map_or(e, half));
        }
        let new = State { placing: None, ..new };
        store.save(&new).map_err(half)?;
        store.tidy(&new);
        Ok(Some(v))
    }

    /// The files are a mix since a swap was interrupted: finishes it, or goes
    /// back if the new version is not whole.
    fn finish(&self, store: &Store, s: State, v: Version, program: &Path) -> Result<Version, Error> {
        for v in [Some(v), s.previous.filter(|p| *p != v)].into_iter().flatten() {
            match self.place(store, v, program) {
                Ok(()) => {
                    let s = match s.current == Some(v) {
                        true => State { placing: None, ..s },
                        false => State { placing: None, current: Some(v), previous: None, trial: false, ..s },
                    };
                    store.save(&s).map_err(half)?;
                    return Ok(v);
                }
                Err(Error::Refused(_)) => {}
                Err(e) => return Err(half(e)),
            }
        }
        Err(Error::HalfDone("no whole version of Ruscord is left".into()))
    }

    /// Puts the files of version `v` into `program`.
    fn place(&self, store: &Store, v: Version, program: &Path) -> Result<(), Error> {
        let dir = store.folder(v);
        let names: Vec<_> = match dir.join(MANIFEST).exists() {
            true => store.open(&self.keys, v)?.manifest().files.iter().map(|f| f.name.clone().into()).collect(),
            // Our own copy of what was there.
            false => fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.file_name()).collect(),
        };
        if names.is_empty() {
            return refused(format!("nothing in {}", dir.display()));
        }
        names.iter().try_for_each(|n| swap::replace(&dir.join(n), &program.join(n)).map_err(Error::io(n.to_string_lossy())))
    }

    /// Discord ran for its first minute with Ruscord and the pack in it.
    pub fn healthy(&self) -> Result<(), Error> {
        for channel in [Channel::Ruscord, Channel::Plugins] {
            let store = self.store(channel);
            if !store.load()?.trial {
                continue;
            }
            let _lock = store.lock(STATE, PATIENCE)?;
            let s = State { trial: false, ..store.load()? };
            store.save(&s)?;
            store.tidy(&s);
        }
        Ok(())
    }

    /// Discord crashed in its first minute. `Some` if the pack was new.
    pub fn plugins_crashed(&self) -> Result<Option<WentBack>, Error> {
        let store = self.store(Channel::Plugins);
        let _lock = store.lock(STATE, PATIENCE)?;
        let s = store.load()?;
        let Some(from) = s.current.filter(|_| s.trial) else { return Ok(None) };
        let s = State { current: s.previous, previous: None, trial: false, skipped: s.skipped.max(Some(from)), ..s };
        store.save(&s)?;
        store.tidy(&s);
        Ok(Some(WentBack { from, to: s.current }))
    }

    /// The same for Ruscord itself. After `Some` the files in `program` are
    /// the previous ones.
    pub fn ruscord_crashed(&self, program: &Path, running: Version) -> Result<Option<WentBack>, Error> {
        let store = self.store(Channel::Ruscord);
        let _lock = store.lock(STATE, PATIENCE)?;
        let s = store.load()?;
        let Some(to) = s.previous.filter(|_| s.trial && s.current == Some(running)) else { return Ok(None) };
        let s = State { current: Some(to), previous: None, trial: false, skipped: s.skipped.max(Some(running)), placing: Some(to), ..s };
        store.save(&s)?;
        self.place(&store, to, program).map_err(half)?;
        let s = State { placing: None, ..s };
        store.save(&s).map_err(half)?;
        store.tidy(&s);
        Ok(Some(WentBack { from: running, to: Some(to) }))
    }

    fn store(&self, channel: Channel) -> Store {
        Store::new(&self.home, channel)
    }
}

/// The installer has put its own files in place. What an update still wanted to
/// do there would undo that.
pub fn installer_was_here(home: &Path) -> Result<(), Error> {
    let store = Store::new(home, Channel::Ruscord);
    // Also so that no folder appears where nothing was ever updated.
    if store.load()? == State::default() {
        return Ok(());
    }
    let _lock = store.lock(STATE, PATIENCE)?;
    let s = store.load()?;
    store.save(&State { placing: None, ready: None, trial: false, ..s })
}

/// The highest version that may follow `floor`. A bogus one on the page is
/// passed over, so it hides none.
fn next(listed: &[Version], floor: Version) -> Option<Version> {
    listed.iter().copied().filter(|v| v.may_follow(floor).is_ok()).max()
}

fn half(e: Error) -> Error {
    Error::HalfDone(e.to_string())
}

/// Keeps a copy of the files in `program` that `new` will replace, as the
/// folder of version `running`.
fn backup(store: &Store, program: &Path, running: Version, new: &Signed) -> Result<(), Error> {
    let (part, folder) = (store.part().with_file_name("copy"), store.folder(running));
    let copy = || {
        let _ = fs::remove_dir_all(&part);
        fs::create_dir_all(&part)?;
        for f in &new.manifest().files {
            let from = program.join(&f.name);
            if from.is_file() {
                fs::copy(&from, part.join(&f.name))?;
            }
        }
        if folder.exists() {
            fs::remove_dir_all(&folder)?;
        }
        swap::rename(&part, &folder)
    };
    copy().map_err(Error::io("keeping the old version"))
}

fn now() -> Option<u64> {
    SystemTime::now().duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{key, keys, manifest, running, tempdir, Answer, Server, TestDir};

    /// GitHub, a PC, and the updater between them.
    struct World {
        server: Server,
        dir: TestDir,
        updater: Updater,
        tags: Vec<String>,
    }

    const PACK: &str = PLUGIN_PACK;

    fn v(n: u32) -> Version {
        Version(1, n, 0)
    }

    impl World {
        fn new() -> World {
            let (server, dir) = (Server::start(), tempdir());
            let updater = Updater { keys: keys(), repo: Repo::default(), http: Http::local(server.port), home: dir.path().join("home") };
            let mut w = World { server, dir, updater, tags: vec![] };
            w.list();
            fs::create_dir_all(w.program()).unwrap();
            w.put_program(1);
            w
        }

        fn list(&mut self) {
            let list: Vec<_> = self.tags.iter().map(|t| serde_json::json!({ "tag_name": t })).collect();
            self.server.set(&self.updater.repo.list(), Answer::ok(serde_json::to_vec(&list).unwrap()));
        }

        fn url(&self, c: Channel, version: u32, name: &str) -> String {
            self.updater.repo.file(c, v(version), name)
        }

        fn release_as(&mut self, c: Channel, version: u32, m: serde_json::Value, files: &[(&str, &[u8])], by: u8) {
            let text = m.to_string();
            self.server.set(&self.url(c, version, SIGNATURE), Answer::ok(key(by).sk.sign(&text, None).to_vec()));
            self.server.set(&self.url(c, version, MANIFEST), Answer::ok(text));
            for (name, bytes) in files {
                // As GitHub does it.
                let there = format!("https://release-assets.githubusercontent.com/{}/{version}/{name}", c.name());
                self.server.set(&self.url(c, version, name), Answer::to(&there));
                self.server.set(&there, Answer::ok(*bytes));
            }
            self.tags.push(github::tag(c, v(version)));
            self.list();
        }

        fn release(&mut self, c: Channel, version: u32) {
            let text = |what: &str| format!("{what} {version}").into_bytes();
            let (a, b) = (text("exe"), text("dll"));
            let files: &[(&str, &[u8])] = match c {
                Channel::Ruscord => &[("ruscord.exe", &a), ("ruscord.dll", &b)],
                Channel::Plugins => &[(PACK, &b)],
            };
            self.release_as(c, version, manifest(c.name(), &v(version).to_string(), files), files, 1);
        }

        fn program(&self) -> PathBuf {
            self.dir.path().join("program")
        }

        fn put_program(&self, version: u32) {
            for (name, what) in [("ruscord.exe", "exe"), ("ruscord.dll", "dll")] {
                fs::write(self.program().join(name), format!("{what} {version}")).unwrap();
            }
        }

        fn programs(&self) -> [String; 2] {
            ["ruscord.exe", "ruscord.dll"].map(|n| fs::read_to_string(self.program().join(n)).unwrap())
        }

        fn is_program(&self, version: u32) {
            assert_eq!(self.programs(), [format!("exe {version}"), format!("dll {version}")]);
        }

        fn state(&self, c: Channel) -> State {
            crate::store::state(&self.updater.home, c)
        }

        fn started(&self) -> Option<u32> {
            let pack = self.updater.start_plugins(1..=1).unwrap()?;
            assert_eq!(fs::read_to_string(&pack.dll).unwrap(), format!("dll {}", pack.version.1));
            Some(pack.version.1)
        }

        fn plugins(&self) -> Result<Plugins, Error> {
            self.updater.update_plugins(1..=1)
        }

        /// Release, download, and put in place.
        fn update_ruscord(&mut self, from: u32, to: u32) {
            self.release(Channel::Ruscord, to);
            let offer = self.updater.check_ruscord(v(from)).unwrap().unwrap();
            self.updater.download_ruscord(&offer.agreed()).unwrap();
            assert_eq!(self.updater.start_ruscord(&self.program(), v(from)), Ok(Some(v(to))));
        }
    }

    /// Looks as `ruscord.exe` does. How often it asked GitHub, whether there
    /// was an offer, and the result.
    fn look(w: &World, running: u32) -> (usize, bool, Result<(), Error>) {
        w.server.seen();
        let mut offered = false;
        let r = w.updater.look(|u| {
            offered = u.check_ruscord(v(running))?.is_some();
            Ok(())
        });
        (w.server.seen().len(), offered, r)
    }

    fn next_look(w: &World) -> u64 {
        w.state(Channel::Ruscord).next_look.unwrap_or(0).saturating_sub(now().unwrap())
    }

    fn set_next_look(w: &World, at: Option<u64>) {
        let store = w.updater.store(Channel::Ruscord);
        store.save(&State { next_look: at, ..store.load().unwrap() }).unwrap();
    }

    const HOUR: u64 = 60 * 60;

    #[test]
    fn a_downloaded_version_waits_until_it_is_in_place() {
        let mut w = World::new();
        assert_eq!(w.updater.waiting(v(1)), Ok(None));
        w.release(Channel::Ruscord, 2);
        let offer = w.updater.check_ruscord(v(1)).unwrap().unwrap();
        assert_eq!(w.updater.waiting(v(1)), Ok(None), "only offered");
        let folder = w.updater.download_ruscord(&offer.agreed()).unwrap();
        w.server.seen();
        assert_eq!(w.updater.waiting(v(1)), Ok(Some(v(2))));
        assert_eq!(w.updater.waiting(v(2)), Ok(None), "it runs already");
        assert_eq!(w.server.seen().len(), 0, "asks nobody");
        let dll = fs::read(folder.join("ruscord.dll")).unwrap();
        fs::write(folder.join("ruscord.dll"), "damaged").unwrap();
        assert_eq!(w.updater.waiting(v(1)), Ok(None), "it would not be used");
        fs::write(folder.join("ruscord.dll"), dll).unwrap();
        w.updater.start_ruscord(&w.program(), v(1)).unwrap();
        assert_eq!(w.updater.waiting(v(2)), Ok(None));
    }

    #[test]
    fn all_programs_together_look_every_six_hours() {
        let mut w = World::new();
        w.release(Channel::Ruscord, 1);
        // The version that runs is no update.
        assert_eq!(look(&w, 1), (1, false, Ok(())));
        w.release(Channel::Ruscord, 2);
        for _ in 0..3 {
            assert_eq!(look(&w, 1), (0, false, Ok(())), "too soon");
        }
        assert!((6 * HOUR - 60..=6 * HOUR).contains(&next_look(&w)));
        set_next_look(&w, now());
        assert_eq!(look(&w, 1), (3, true, Ok(())));
        assert_eq!(look(&w, 1).0, 0);
        // The clock of the PC was wrong for a while.
        set_next_look(&w, now().map(|n| n + 7 * HOUR));
        assert!(look(&w, 1).1);
    }

    /// The updater as `Updater::new` makes it, but for `repo`.
    fn real(home: &Path, repo: Repo) -> Updater {
        let http = Http::new().unwrap();
        Updater { keys: keys(), repo, http, home: home.into() }
    }

    /// Needs the internet: cargo test -p ruscord-update -- --ignored github
    /// The whole look, at someone else's releases, which have no manifest.
    #[test]
    #[ignore]
    fn github_lists_releases_and_a_foreign_one_is_refused() {
        let d = tempdir();
        let u = real(d.path(), Repo::new("cli/cli").unwrap());
        let found = u.listed(Channel::Ruscord).unwrap();
        assert!(found.iter().any(|v| *v > Version(2, 0, 0)), "{found:?}");
        let mut offer = None;
        let r = u.look(|u| {
            offer = u.check_ruscord(Version(2, 0, 0))?;
            Ok(())
        });
        assert_eq!(r, Err(Error::Connection("status 404".into())), "the manifest is missing");
        assert!(offer.is_none());
        // The next one is in an hour.
        let again = u.look(|_| panic!("too soon"));
        assert_eq!(again, Ok(()));
    }

    #[test]
    fn many_programs_make_one_look() {
        let mut w = World::new();
        w.release(Channel::Ruscord, 2);
        w.server.seen();
        let windows = std::sync::atomic::AtomicU32::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    let one = Updater { keys: keys(), repo: Repo::default(), http: Http::local(w.server.port), home: w.updater.home.clone() };
                    let r = one.look(|u| {
                        if u.check_ruscord(v(1))?.is_some() {
                            windows.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        }
                        Ok(())
                    });
                    assert_eq!(r, Ok(()));
                });
            }
        });
        assert_eq!((windows.into_inner(), w.server.seen().len()), (1, 3));
    }

    #[test]
    fn what_is_downloaded_already_is_not_offered_again() {
        let mut w = World::new();
        w.release(Channel::Ruscord, 2);
        let offer = w.updater.check_ruscord(v(1)).unwrap().unwrap();
        w.updater.download_ruscord(&offer.agreed()).unwrap();
        assert!(w.updater.check_ruscord(v(1)).unwrap().is_none());
        // Damaged since, it would not be used at the next start.
        fs::write(w.updater.store(Channel::Ruscord).folder(v(2)).join("ruscord.dll"), "x").unwrap();
        assert_eq!(w.updater.check_ruscord(v(1)).unwrap().unwrap().version(), v(2));
        w.release(Channel::Ruscord, 3);
        assert_eq!(w.updater.check_ruscord(v(1)).unwrap().unwrap().version(), v(3));
    }

    #[test]
    fn while_one_looks_or_asks_the_person_no_other_does() {
        let w = World::new();
        let r = w.updater.look(|u| {
            // It may take the person hours to answer.
            set_next_look(&w, now());
            u.look(|_| panic!("a second one"))
        });
        assert_eq!(r, Ok(()));
        assert!(next_look(&w) > 5 * HOUR);
    }

    /// The repository is still private, GitHub has enough of us, the page is
    /// not GitHub's, or there is no connection.
    #[test]
    fn a_look_that_fails_offers_nothing_and_waits() {
        let refuse = |status| Answer::Send(status, String::new(), br#"{"message": "x"}"#.to_vec());
        for answer in [Some(refuse(404)), Some(refuse(403)), Some(refuse(429)), Some(refuse(500)), Some(Answer::ok("<html>")), None] {
            let mut w = World::new();
            match answer {
                Some(a) => w.server.set(&w.updater.repo.list(), a),
                None => {
                    let nobody = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
                    w.updater.http = Http::local(nobody);
                }
            }
            let (_, offered, r) = look(&w, 1);
            assert!(matches!(r, Err(Error::Connection(_))) && !offered, "{r:?}");
            assert!((HOUR - 60..=HOUR).contains(&next_look(&w)));
            assert_eq!(look(&w, 1), (0, false, Ok(())), "not at each start of Discord");
        }
    }

    #[test]
    fn a_new_pack_is_used_from_the_next_start() {
        let mut w = World::new();
        assert_eq!(w.plugins(), Ok(Plugins::UpToDate));
        assert!(w.state(Channel::Plugins).checked.is_some());
        assert_eq!(w.started(), None);
        w.release(Channel::Plugins, 1);
        assert_eq!(w.plugins(), Ok(Plugins::Ready(v(1))));
        assert_eq!(w.started(), Some(1));
        w.release(Channel::Plugins, 2);
        assert_eq!(w.plugins(), Ok(Plugins::Ready(v(2))));
        let s = w.state(Channel::Plugins);
        assert_eq!((s.current, s.ready), (Some(v(1)), Some(v(2))));
        assert_eq!((w.started(), w.started()), (Some(2), Some(2)));
        assert_eq!(w.plugins(), Ok(Plugins::UpToDate));
    }

    #[test]
    fn a_waiting_pack_is_not_downloaded_again() {
        let mut w = World::new();
        w.release(Channel::Plugins, 1);
        w.plugins().unwrap();
        w.server.seen();
        assert_eq!(w.plugins(), Ok(Plugins::Ready(v(1))));
        assert_eq!(w.server.seen().len(), 1, "only the list");
    }

    #[test]
    fn old_and_equal_versions_are_refused() {
        let mut w = World::new();
        w.release(Channel::Plugins, 5);
        w.plugins().unwrap();
        assert_eq!(w.started(), Some(5));
        // An attacker shows an old release as the newest one.
        let old = manifest("plugins", "4.0.0", &[(PACK, b"dll 4")]);
        w.release_as(Channel::Plugins, 9, old, &[(PACK, b"dll 4")], 1);
        assert!(matches!(w.plugins(), Err(Error::Refused(_))));
        assert_eq!(w.started(), Some(5));
        w.tags = vec!["plugins-v1.4.0".into(), "plugins-v1.5.0".into()];
        w.list();
        assert_eq!(w.plugins(), Ok(Plugins::UpToDate));
        w.release(Channel::Ruscord, 3);
        for running in [3, 4] {
            assert!(w.updater.check_ruscord(v(running)).unwrap().is_none());
        }
        assert_eq!(w.updater.check_ruscord(v(2)).unwrap().unwrap().version(), v(3));
    }

    #[test]
    fn a_strangers_release_leaves_nothing_behind() {
        let mut w = World::new();
        let files: &[(&str, &[u8])] = &[(PACK, b"evil")];
        w.release_as(Channel::Plugins, 1, manifest("plugins", "1.0.0", files), files, 3);
        w.server.seen();
        assert!(matches!(w.plugins(), Err(Error::Refused(_))));
        assert!(!w.server.seen().iter().any(|r| r.contains(PACK)), "its files are not even asked for");
        assert_eq!(w.started(), None);
        // A pack offered as Ruscord, signed by us.
        w.release_as(Channel::Ruscord, 7, manifest("plugins", "7.0.0", files), files, 1);
        assert!(matches!(w.updater.check_ruscord(v(1)), Err(Error::Refused(_))));
    }

    #[test]
    fn changed_files_are_deleted() {
        for body in [&b"dll 2"[..], b"dll 1 and more", b"dll", b""] {
            let mut w = World::new();
            w.release(Channel::Plugins, 1);
            let there = "https://release-assets.githubusercontent.com/plugins/1/ruscord-plugins.dll";
            w.server.set(there, Answer::ok(body));
            let r = w.plugins();
            assert!(r.is_err(), "{r:?}");
            let left: Vec<_> = fs::read_dir(w.updater.home.join("update/plugins")).unwrap().map(|e| e.unwrap().file_name()).collect();
            assert!(!left.iter().any(|n| n == "part" || n == "1.0.0"), "{left:?}");
            assert_eq!(w.started(), None);
            // The next look gets it again.
            w.release(Channel::Plugins, 1);
            assert_eq!(w.plugins(), Ok(Plugins::Ready(v(1))));
        }
    }

    #[test]
    fn a_pack_damaged_on_disk_is_not_loaded() {
        let mut w = World::new();
        w.release(Channel::Plugins, 1);
        w.plugins().unwrap();
        w.started();
        w.release(Channel::Plugins, 2);
        w.plugins().unwrap();
        let dll = |n| w.updater.store(Channel::Plugins).folder(v(n)).join(PACK);
        fs::write(dll(2), "dll X").unwrap();
        assert_eq!(w.started(), Some(1), "the waiting one is damaged");
        w.plugins().unwrap();
        assert_eq!(w.started(), Some(2), "downloaded again");
        fs::write(dll(2), "dll X").unwrap();
        assert_eq!(w.started(), Some(1), "the one in use is damaged");
        fs::write(dll(1), "dll X").unwrap();
        assert_eq!(w.started(), None);
        w.plugins().unwrap();
        assert_eq!(w.started(), Some(2));
    }

    #[test]
    fn a_pack_for_another_ruscord_waits() {
        let mut w = World::new();
        w.release(Channel::Plugins, 1);
        w.plugins().unwrap();
        w.started();
        let files: &[(&str, &[u8])] = &[(PACK, b"dll 2")];
        let mut m = manifest("plugins", "1.2.0", files);
        m["interface"] = 2.into();
        w.release_as(Channel::Plugins, 2, m, files, 1);
        assert_eq!(w.plugins(), Ok(Plugins::NeedsRuscord(v(2))));
        assert_eq!(w.started(), Some(1));
        assert_eq!(w.updater.update_plugins(1..=2), Ok(Plugins::Ready(v(2))));
        // Ruscord went back before the pack was used.
        assert_eq!(w.started(), Some(1));
        assert_eq!(w.updater.start_plugins(1..=2).unwrap().unwrap().version, v(2));
        // A Ruscord that can use neither.
        assert_eq!(w.updater.start_plugins(3..=3), Ok(None));
        assert_eq!(w.updater.start_plugins(2..=3).unwrap().unwrap().version, v(2));
        // One that can use the old one again: the new one waits.
        assert_eq!(w.started(), Some(1));
        assert_eq!(w.updater.start_plugins(1..=2).unwrap().unwrap().version, v(2));
    }

    #[test]
    fn a_crash_brings_the_previous_pack_back_for_good() {
        let mut w = World::new();
        w.release(Channel::Plugins, 1);
        w.plugins().unwrap();
        w.started();
        w.updater.healthy().unwrap();
        assert_eq!(w.updater.plugins_crashed(), Ok(None), "it has proved itself");
        w.release(Channel::Plugins, 3);
        w.plugins().unwrap();
        assert_eq!(w.started(), Some(3));
        assert_eq!(w.updater.plugins_crashed(), Ok(Some(WentBack { from: v(3), to: Some(v(1)) })));
        assert_eq!(w.updater.plugins_crashed(), Ok(None));
        assert_eq!(w.started(), Some(1));
        assert_eq!(w.plugins(), Ok(Plugins::UpToDate), "the bad one is skipped");
        w.tags = vec!["plugins-v1.2.0".into()];
        w.list();
        assert_eq!(w.plugins(), Ok(Plugins::UpToDate), "and so is what is older than it");
        w.release(Channel::Plugins, 4);
        assert_eq!(w.plugins(), Ok(Plugins::Ready(v(4))));
        assert_eq!(w.started(), Some(4));
    }

    #[test]
    fn the_first_pack_may_crash_too() {
        let mut w = World::new();
        w.release(Channel::Plugins, 1);
        w.plugins().unwrap();
        w.started();
        assert_eq!(w.updater.plugins_crashed(), Ok(Some(WentBack { from: v(1), to: None })));
        assert_eq!(w.started(), None);
    }

    #[test]
    fn going_back_skips_packs_that_never_proved_themselves() {
        let mut w = World::new();
        for n in 1..=3 {
            w.release(Channel::Plugins, n);
            w.plugins().unwrap();
            assert_eq!(w.started(), Some(n));
            if n == 1 {
                w.updater.healthy().unwrap();
            }
        }
        assert_eq!(w.updater.plugins_crashed().unwrap().unwrap().to, Some(v(1)));
        assert_eq!(w.started(), Some(1));
    }

    #[test]
    fn ruscord_changes_only_at_a_start_after_its_download() {
        let mut w = World::new();
        w.release(Channel::Ruscord, 2);
        let offer = w.updater.check_ruscord(v(1)).unwrap().unwrap();
        assert!(offer.page.ends_with("/releases/tag/v1.2.0"));
        assert!(!w.server.seen().iter().any(|r| r.contains(".exe") || r.contains(".dll")), "nothing before the click");
        assert_eq!(w.updater.start_ruscord(&w.program(), v(1)), Ok(None));
        let folder = w.updater.download_ruscord(&offer.agreed()).unwrap();
        assert_eq!(fs::read(folder.join("ruscord.exe")).unwrap(), b"exe 2");
        w.is_program(1);
        assert_eq!(w.updater.start_ruscord(&w.program(), v(1)), Ok(Some(v(2))));
        w.is_program(2);
        assert_eq!(w.updater.start_ruscord(&w.program(), v(2)), Ok(None), "no second restart");
    }

    #[test]
    fn repair_gets_the_installed_version_again_and_no_other() {
        let mut w = World::new();
        for n in 1..=3 {
            w.release(Channel::Ruscord, n);
        }
        let offer = w.updater.check_repair(v(2)).unwrap();
        assert_eq!(offer.version(), v(2));
        let folder = w.updater.download_ruscord(&offer.agreed()).unwrap();
        assert_eq!(fs::read(folder.join("ruscord.exe")).unwrap(), b"exe 2");
        let s = w.state(Channel::Ruscord);
        assert_eq!(s, State::default(), "nothing waits for the next start");
        // The release of that version holds an older one, signed by us.
        let files: &[(&str, &[u8])] = &[("ruscord.exe", b"exe 1"), ("ruscord.dll", b"dll 1")];
        w.release_as(Channel::Ruscord, 4, manifest("ruscord", "1.1.0", files), files, 1);
        assert!(matches!(w.updater.check_repair(v(4)), Err(Error::Refused(_))));
        w.release_as(Channel::Ruscord, 5, manifest("ruscord", "1.5.0", files), files, 3);
        assert!(matches!(w.updater.check_repair(v(5)), Err(Error::Refused(_))), "a stranger's");
        assert!(w.updater.check_repair(v(6)).is_err(), "never released");
        assert!(w.updater.check_repair(Version::NONE).is_err());
    }

    #[test]
    fn repair_works_after_going_back() {
        let mut w = World::new();
        w.release(Channel::Ruscord, 1);
        w.update_ruscord(1, 2);
        w.updater.ruscord_crashed(&w.program(), v(2)).unwrap().unwrap();
        let before = w.state(Channel::Ruscord);
        w.updater.download_ruscord(&w.updater.check_repair(v(1)).unwrap().agreed()).unwrap();
        assert_eq!(w.state(Channel::Ruscord), before);
        let update = Offer { repair: false, ..w.updater.check_repair(v(2)).unwrap() };
        assert!(w.updater.download_ruscord(&update.agreed()).is_err(), "the bad one stays out as an update");
    }

    #[test]
    fn a_huge_version_blocks_nothing() {
        let mut w = World::new();
        let files: &[(&str, &[u8])] = &[("ruscord.exe", b"exe"), ("ruscord.dll", b"dll")];
        w.release(Channel::Ruscord, 2);
        w.tags.extend(["v9999.0.0".into(), "v4294967295.0.0".into(), "v3.0.0".into()]);
        w.list();
        assert_eq!(w.updater.check_ruscord(v(1)).unwrap().unwrap().version(), v(2));
        // Major versions come one after the other, however long somebody waited.
        let two = Version(2, 7, 0);
        let text = manifest("ruscord", "2.7.0", files).to_string();
        w.server.set(&w.updater.repo.file(Channel::Ruscord, two, SIGNATURE), Answer::ok(key(1).sk.sign(&text, None).to_vec()));
        w.server.set(&w.updater.repo.file(Channel::Ruscord, two, MANIFEST), Answer::ok(text));
        w.tags.push("v2.7.0".into());
        w.list();
        assert_eq!(w.updater.check_ruscord(v(1)).unwrap().unwrap().version(), two);
    }

    #[test]
    fn a_crash_brings_the_previous_ruscord_back() {
        let mut w = World::new();
        let program = w.program();
        w.update_ruscord(1, 2);
        assert_eq!(w.updater.ruscord_crashed(&program, v(2)), Ok(Some(WentBack { from: v(2), to: Some(v(1)) })));
        w.is_program(1);
        assert_eq!(w.updater.ruscord_crashed(&program, v(1)), Ok(None));
        assert!(w.updater.check_ruscord(v(1)).unwrap().is_none(), "the bad one is skipped");
        assert_eq!(w.updater.start_ruscord(&program, v(1)), Ok(None));
        w.update_ruscord(1, 3);
        w.updater.healthy().unwrap();
        assert_eq!(w.updater.ruscord_crashed(&program, v(3)), Ok(None));
        w.is_program(3);
    }

    #[test]
    fn an_update_leaves_what_the_person_has_set() {
        let mut w = World::new();
        let home = w.updater.home.clone();
        fs::create_dir_all(&home).unwrap();
        let theirs = ["ruscord.json", "dm-categories.json", "friends.json"];
        for name in theirs {
            fs::write(home.join(name), name).unwrap();
        }
        w.update_ruscord(1, 2);
        w.is_program(2);
        w.release(Channel::Plugins, 1);
        w.plugins().unwrap();
        assert_eq!(w.started(), Some(1));
        assert!(w.updater.ruscord_crashed(&w.program(), v(2)).unwrap().is_some());
        for name in theirs {
            assert_eq!(fs::read_to_string(home.join(name)).unwrap(), name);
        }
        let mut now: Vec<_> = fs::read_dir(&home).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        now.sort();
        assert_eq!(now, ["dm-categories.json", "friends.json", "ruscord.json", "update"]);
    }

    #[test]
    fn a_ruscord_installed_by_hand_is_left_alone() {
        let mut w = World::new();
        w.release(Channel::Ruscord, 2);
        let offer = w.updater.check_ruscord(v(1)).unwrap().unwrap();
        w.updater.download_ruscord(&offer.agreed()).unwrap();
        w.put_program(5);
        assert_eq!(w.updater.start_ruscord(&w.program(), v(5)), Ok(None));
        assert_eq!(w.state(Channel::Ruscord).ready, None);
        w.update_ruscord(5, 6);
        w.put_program(7);
        assert_eq!(w.updater.ruscord_crashed(&w.program(), v(7)), Ok(None));
        w.is_program(7);
    }

    #[test]
    fn running_programs_are_replaced_and_brought_back() {
        let mut w = World::new();
        let exe = w.program().join("ruscord.exe");
        let mut child = running(&exe);
        let old = fs::read(&exe).unwrap();
        w.update_ruscord(1, 2);
        w.is_program(2);
        assert!(child.runs());
        w.updater.ruscord_crashed(&w.program(), v(2)).unwrap().unwrap();
        assert!(fs::read(&exe).unwrap() == old);
        drop(child);
    }

    #[test]
    fn a_failed_swap_puts_everything_back() {
        let mut w = World::new();
        w.release(Channel::Ruscord, 2);
        let offer = w.updater.check_ruscord(v(1)).unwrap().unwrap();
        w.updater.download_ruscord(&offer.agreed()).unwrap();
        // The second file cannot be replaced: a folder is in its place.
        let dll = w.program().join("ruscord.dll");
        fs::remove_file(&dll).unwrap();
        fs::create_dir(&dll).unwrap();
        assert!(matches!(w.updater.start_ruscord(&w.program(), v(1)), Err(Error::Io(_))));
        assert_eq!(fs::read(w.program().join("ruscord.exe")).unwrap(), b"exe 1");
        assert_eq!(w.state(Channel::Ruscord).ready, Some(v(2)), "tried again at the next start");
        fs::remove_dir(&dll).unwrap();
        fs::write(&dll, "dll 1").unwrap();
        assert_eq!(w.updater.start_ruscord(&w.program(), v(1)), Ok(Some(v(2))));
        w.is_program(2);
    }

    #[test]
    fn an_interrupted_swap_is_finished_at_the_next_start() {
        let mut w = World::new();
        w.update_ruscord(1, 2);
        let store = w.updater.store(Channel::Ruscord);
        // The power failed after the first file. Either program may run now.
        for running in [1, 2] {
            store.save(&State { placing: Some(v(2)), ..store.load().unwrap() }).unwrap();
            fs::write(w.program().join("ruscord.dll"), "dll 1").unwrap();
            let r = w.updater.start_ruscord(&w.program(), v(running));
            assert_eq!(r, Ok(Some(v(2))), "the DLL is new, so start anew");
            w.is_program(2);
            assert_eq!(w.state(Channel::Ruscord).placing, None);
        }
        // Now also the folder of the new version is damaged: go back.
        store.save(&State { placing: Some(v(2)), ..store.load().unwrap() }).unwrap();
        fs::write(store.folder(v(2)).join("ruscord.exe"), "bad").unwrap();
        assert_eq!(w.updater.start_ruscord(&w.program(), v(2)), Ok(Some(v(1))));
        w.is_program(1);
        // And if both are, Ruscord must stay out.
        store.save(&State { placing: Some(v(2)), previous: None, ..store.load().unwrap() }).unwrap();
        assert!(matches!(w.updater.start_ruscord(&w.program(), v(1)), Err(Error::HalfDone(_))));
    }

    /// The person repaired with an installer instead of waiting for that.
    #[test]
    fn an_interrupted_swap_ends_when_the_installer_put_its_files() {
        let mut w = World::new();
        w.update_ruscord(1, 2);
        let store = w.updater.store(Channel::Ruscord);
        let broken = State { placing: Some(v(2)), ready: Some(v(2)), skipped: Some(v(1)), next_look: Some(5), ..w.state(Channel::Ruscord) };
        store.save(&broken).unwrap();
        w.put_program(3);
        installer_was_here(&w.updater.home).unwrap();
        let after = State { placing: None, ready: None, trial: false, ..broken.clone() };
        assert_eq!(w.state(Channel::Ruscord), after);
        assert_eq!(w.updater.start_ruscord(&w.program(), v(3)), Ok(None), "not the older one over it");
        w.is_program(3);

        // The saved version is damaged, and there is no older one. Without
        // the installer that would be half done at every start.
        fs::write(store.folder(v(2)).join("ruscord.exe"), "bad").unwrap();
        store.save(&State { previous: None, ..broken }).unwrap();
        for _ in 0..2 {
            assert!(matches!(w.updater.start_ruscord(&w.program(), v(3)), Err(Error::HalfDone(_))));
        }
        installer_was_here(&w.updater.home).unwrap();
        assert_eq!(w.updater.start_ruscord(&w.program(), v(3)), Ok(None));
        w.is_program(3);
        // And the next update still comes.
        w.update_ruscord(3, 4);
        w.is_program(4);
    }

    #[test]
    fn the_installer_leaves_no_trace_where_nothing_was_updated() {
        let d = tempdir();
        installer_was_here(d.path()).unwrap();
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 0);
        // And it waits its turn.
        let store = Store::new(d.path(), Channel::Ruscord);
        store.save(&State { placing: Some(v(1)), ..State::default() }).unwrap();
        let _held = store.lock(STATE, Duration::ZERO).unwrap();
        assert_eq!(installer_was_here(d.path()), Err(Error::Busy));
        assert_eq!(store.load().unwrap().placing, Some(v(1)));
    }

    #[test]
    fn old_versions_do_not_pile_up() {
        let mut w = World::new();
        for n in 1..=4 {
            w.release(Channel::Plugins, n);
            w.plugins().unwrap();
            w.started();
            w.updater.healthy().unwrap();
            w.update_ruscord(n, n + 1);
            w.updater.healthy().unwrap();
        }
        for c in [Channel::Plugins, Channel::Ruscord] {
            let dirs = fs::read_dir(w.updater.home.join("update").join(c.name())).unwrap();
            let dirs = dirs.filter(|e| e.as_ref().unwrap().path().is_dir()).count();
            assert_eq!(dirs, 2, "{c:?}: this one and the one before");
        }
    }

    #[test]
    fn one_download_at_a_time() {
        let mut w = World::new();
        w.release(Channel::Plugins, 1);
        let held = w.updater.store(Channel::Plugins).lock("download", Duration::ZERO).unwrap();
        assert_eq!(w.plugins(), Err(Error::Busy));
        drop(held);
        assert_eq!(w.plugins(), Ok(Plugins::Ready(v(1))));
    }
}
