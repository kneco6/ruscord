//! What is on this PC: one folder per channel, `<home>/update/<channel>/`,
//! with a folder per version and `state.json`, which says which of them count.
//! Putting a version in use changes only that small file.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::{refused, Error};
use crate::hash;
use crate::keys::Keys;
use crate::manifest::{Channel, Signed, MANIFEST, MAX_MANIFEST, SIGNATURE};
use crate::swap;
use crate::version::Version;

const STATE: &str = "state.json";

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// Downloaded and checked, for the next start of Discord.
    pub ready: Option<Version>,
    /// In use since the last start.
    pub current: Option<Version>,
    /// What to go back to.
    pub previous: Option<Version>,
    /// Crashed here. Only a newer version than this is used again.
    pub skipped: Option<Version>,
    /// `current` has not yet run for long enough.
    pub trial: bool,
    /// Ruscord's own files are being replaced with this version. Still set at
    /// a start if that was interrupted.
    pub placing: Option<Version>,
    /// Seconds since 1970 of the last look at the release page.
    pub checked: Option<u64>,
    /// Not before this, in seconds since 1970, the next look for any update.
    /// Only in the state of Ruscord itself.
    pub next_look: Option<u64>,
}

/// For the Plugins page and About: needs no keys, changes nothing.
pub fn state(home: &Path, channel: Channel) -> State {
    Store::new(home, channel).load().unwrap_or_default()
}

pub(crate) struct Store {
    pub channel: Channel,
    dir: PathBuf,
}

/// Held as long as this lives, by one process at a time. Windows lets go of
/// it if that process dies.
pub(crate) struct Lock(#[allow(dead_code)] fs::File);

impl Store {
    pub fn new(home: &Path, channel: Channel) -> Store {
        Store { channel, dir: home.join("update").join(channel.name()) }
    }

    pub fn folder(&self, v: Version) -> PathBuf {
        self.dir.join(v.to_string())
    }

    /// Where a download is put together.
    pub fn part(&self) -> PathBuf {
        self.dir.join("part")
    }

    pub fn lock(&self, name: &str, wait: Duration) -> Result<Lock, Error> {
        // Another process has the file open for itself.
        const IN_USE: i32 = 32;
        fs::create_dir_all(&self.dir).map_err(Error::io(self.dir.display()))?;
        let file = self.dir.join(format!("{name}.lock"));
        let end = Instant::now() + wait;
        loop {
            match OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(&file) {
                Ok(f) => return Ok(Lock(f)),
                Err(e) if e.raw_os_error() != Some(IN_USE) => return Err(Error::io(file.display())(e)),
                Err(_) if Instant::now() >= end => return Err(Error::Busy),
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }

    /// A file that cannot be understood counts as none.
    pub fn load(&self) -> Result<State, Error> {
        let file = self.dir.join(STATE);
        match fs::read(&file) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(State::default()),
            Err(e) => Err(Error::io(file.display())(e)),
        }
    }

    pub fn save(&self, s: &State) -> Result<(), Error> {
        let file = self.dir.join(STATE);
        let bytes = serde_json::to_vec_pretty(s).map_err(|e| Error::Io(e.to_string()))?;
        fs::create_dir_all(&self.dir).and_then(|_| swap::write(&file, &bytes)).map_err(Error::io(file.display()))
    }

    /// The version's folder holds exactly what was signed. Read anew at each
    /// use: a disk or a virus scanner may have damaged it since.
    pub fn open(&self, keys: &Keys, v: Version) -> Result<Signed, Error> {
        let dir = self.folder(v);
        let file = |name: &str| match dir.join(name) {
            p if p.is_file() => Ok(p),
            _ => refused(format!("{name} is missing from {}", dir.display())),
        };
        let read = |name| {
            let path = file(name)?;
            let mut bytes = Vec::new();
            let r = fs::File::open(&path).and_then(|f| f.take(MAX_MANIFEST + 1).read_to_end(&mut bytes));
            r.map_err(Error::io(path.display())).map(|_| bytes)
        };
        let signed = Signed::open(keys, self.channel, read(MANIFEST)?, read(SIGNATURE)?)?;
        if signed.manifest().version != v {
            return refused(format!("{} holds version {}", dir.display(), signed.manifest().version));
        }
        for f in &signed.manifest().files {
            if hash::of_file(&file(&f.name)?, f.size)? != (f.size, f.sha256) {
                return refused(format!("{} in {} was changed", f.name, dir.display()));
            }
        }
        Ok(signed)
    }

    /// Removes the folders of all versions that `s` does not name. A file in
    /// use stays until another time.
    pub fn tidy(&self, s: &State) {
        let named = [s.ready, s.current, s.previous, s.placing];
        for e in fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let version = e.file_name().to_str().and_then(|n| n.parse::<Version>().ok());
            if version.is_some_and(|v| !named.contains(&Some(v))) {
                let _ = fs::remove_dir_all(e.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{keys, put, tempdir};

    const V: Version = Version(1, 0, 0);
    const PACK: &[(&str, &[u8])] = &[("ruscord-plugins.dll", b"code")];

    #[test]
    fn state_survives_and_damage_counts_as_none() {
        let d = tempdir();
        let s = Store::new(d.path(), Channel::Plugins);
        assert_eq!(s.load().unwrap(), State::default());
        let state = State { ready: Some(V), skipped: Some(V), trial: true, checked: Some(5), ..State::default() };
        s.save(&state).unwrap();
        assert_eq!(s.load().unwrap(), state);
        assert_eq!(super::state(d.path(), Channel::Plugins), state);
        assert_eq!(super::state(d.path(), Channel::Ruscord), State::default());
        let file = d.path().join("update/plugins/state.json");
        // A field of a later Ruscord, which went back to this one.
        fs::write(&file, r#"{"current":"1.0.0","later":1}"#).unwrap();
        assert_eq!(s.load().unwrap().current, Some(V));
        fs::write(&file, "{").unwrap();
        assert_eq!(s.load().unwrap(), State::default());
    }

    #[test]
    fn one_lock_at_a_time() {
        let d = tempdir();
        let s = Store::new(d.path(), Channel::Plugins);
        let held = s.lock("state", Duration::ZERO).unwrap();
        let t = Instant::now();
        assert_eq!(s.lock("state", Duration::from_millis(200)).err(), Some(Error::Busy));
        assert!(t.elapsed() >= Duration::from_millis(200));
        assert!(s.lock("download", Duration::ZERO).is_ok());
        drop(held);
        assert!(s.lock("state", Duration::ZERO).is_ok());
    }

    #[test]
    fn only_a_whole_folder_opens() {
        let d = tempdir();
        let s = Store::new(d.path(), Channel::Plugins);
        let dir = s.folder(V);
        let fresh = || put(&dir, "plugins", "1.0.0", PACK, 1);
        let refused = |what: &str| assert!(matches!(s.open(&keys(), V), Err(Error::Refused(_))), "{what}");
        refused("no folder");
        fresh();
        assert_eq!(s.open(&keys(), V).unwrap().manifest().version, V);
        for (name, bytes) in [("ruscord-plugins.dll", &b"Code"[..]), ("ruscord-plugins.dll", b"code+"), ("ruscord-plugins.dll", b"cod"), (MANIFEST, b"{}"), (SIGNATURE, &[0; 64])] {
            fresh();
            fs::write(dir.join(name), bytes).unwrap();
            refused(name);
        }
        for name in ["ruscord-plugins.dll", MANIFEST, SIGNATURE] {
            fresh();
            fs::remove_file(dir.join(name)).unwrap();
            refused(name);
        }
        put(&dir, "plugins", "1.0.0", PACK, 3);
        refused("a stranger's key");
        put(&dir, "plugins", "2.0.0", PACK, 1);
        refused("another version than its folder says");
    }

    #[test]
    fn tidy_keeps_named_versions() {
        let d = tempdir();
        let s = Store::new(d.path(), Channel::Plugins);
        for v in 1..=5 {
            fs::create_dir_all(s.folder(Version(v, 0, 0))).unwrap();
        }
        let v = |n| Some(Version(n, 0, 0));
        s.save(&State::default()).unwrap();
        s.tidy(&State { ready: v(1), current: v(2), previous: v(3), placing: v(4), skipped: v(5), ..State::default() });
        let there: Vec<_> = (1..=5).filter(|&v| s.folder(Version(v, 0, 0)).exists()).collect();
        assert_eq!(there, [1, 2, 3, 4]);
        assert!(d.path().join("update/plugins/state.json").exists());
    }
}
