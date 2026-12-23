//! How much louder than 200 % somebody is to be: in `<home>/volume-boost.json`
//! only, never in Discord's settings.
//!
//! `{ "accounts": { "<account id>": { "voice": { "<person's id>": 350 },
//! "streams": { "<person's id>": 300 } } } }`, in percent. Ids are texts,
//! because many programs round such big numbers.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::plugins::pin_dms::store::keep_aside;

/// Discord keeps a volume for a person's voice and one for their streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Voice,
    Stream,
}

const KINDS: [(Kind, &str); 2] = [(Kind::Voice, "voice"), (Kind::Stream, "streams")];
const ACCOUNTS: &str = "accounts";
/// What the file may say, in percent.
const VALID: std::ops::RangeInclusive<u64> = 201..=500;

/// Whose boost: own account, kind, and person.
pub type Key = (u64, Kind, u64);

struct Boost {
    percent: u16,
    /// When Discord had stored its 200 for it. Until then, and for whoever
    /// asked before, another volume is only the old one.
    since: u64,
}

pub struct Boosts {
    file: PathBuf,
    all: BTreeMap<Key, Boost>,
    /// Counts how often Discord stored a volume.
    clock: u64,
}

impl Boosts {
    /// An error if there is a file that cannot be read now: to start empty
    /// would later overwrite it. A damaged one is copied to `.bad` first.
    pub fn load(home: &Path) -> Result<Boosts, String> {
        let file = home.join("volume-boost.json");
        let all = match std::fs::read(&file) {
            Ok(bytes) => {
                let (all, whole) = parse(&bytes);
                if !whole {
                    keep_aside("plugin volume-booster: the saved volumes", &file, &bytes)?;
                }
                all
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(format!("the saved volumes: {e}")),
        };
        Ok(Boosts { file, all, clock: 0 })
    }

    pub fn clock(&self) -> u64 {
        self.clock
    }

    /// Whether any account has one for this person.
    pub fn has(&self, kind: Kind, person: u64) -> bool {
        self.all.keys().any(|k| (k.1, k.2) == (kind, person))
    }

    /// Before Discord stores a volume. True if that is to be saved.
    pub fn set(&mut self, key: Key, percent: Option<u16>) -> bool {
        let before = match percent {
            Some(percent) => self.all.insert(key, Boost { percent, since: u64::MAX }),
            None => self.all.remove(&key),
        };
        before.map(|b| b.percent) != percent
    }

    /// Discord has stored the volume.
    pub fn stored(&mut self, key: Key) {
        self.clock += 1;
        if let Some(b) = self.all.get_mut(&key) {
            b.since = self.clock;
        }
    }

    /// The boost, if Discord's own volume, asked for at `asked`, is 200. Any
    /// other was chosen elsewhere: then the boost is forgotten, and the second
    /// is true.
    pub fn check(&mut self, key: Key, volume: f32, asked: u64) -> (Option<u16>, bool) {
        let Some(b) = self.all.get(&key) else { return (None, false) };
        if volume == super::MAX {
            return (Some(b.percent), false);
        }
        let old = b.since <= asked;
        if old {
            self.all.remove(&key);
        }
        (None, old)
    }

    /// The file's name, and what is to be in it now.
    pub fn contents(&self) -> (PathBuf, Vec<u8>) {
        let mut accounts = Map::new();
        for ((account, kind, person), boost) in &self.all {
            let name = KINDS.iter().find(|k| k.0 == *kind).map_or("", |k| k.1);
            let account = accounts.entry(account.to_string()).or_insert_with(|| json!({}));
            account[name][person.to_string()] = boost.percent.into();
        }
        (self.file.clone(), serde_json::to_vec_pretty(&json!({ ACCOUNTS: accounts })).unwrap_or_default())
    }
}

/// What can be understood, and whether that is all.
fn parse(bytes: &[u8]) -> (BTreeMap<Key, Boost>, bool) {
    let mut found = BTreeMap::new();
    let value: Value = serde_json::from_slice(bytes).unwrap_or_default();
    let Some(accounts) = value.get(ACCOUNTS).and_then(Value::as_object) else { return (found, false) };
    let mut whole = true;
    for (account, kinds) in accounts {
        let (Ok(account), Some(kinds)) = (account.parse(), kinds.as_object()) else {
            whole = false;
            continue;
        };
        for (name, people) in kinds {
            let (Some(kind), Some(people)) = (KINDS.iter().find(|k| k.1 == name), people.as_object()) else {
                whole = false;
                continue;
            };
            for (person, percent) in people {
                let percent = percent.as_u64().filter(|p| VALID.contains(p));
                match (person.parse(), percent) {
                    (Ok(person), Some(percent)) => _ = found.insert((account, kind.0, person), Boost { percent: percent as u16, since: 0 }),
                    _ => whole = false,
                }
            }
        }
    }
    (found, whole)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: u64 = 900_000_000_000_000_001;
    const A: u64 = 100_000_000_000_000_001;
    const VOICE: Key = (ME, Kind::Voice, A);
    const STREAM: Key = (ME, Kind::Stream, A);

    fn home(test: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ruscord-volume-boost-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn save(b: &Boosts) {
        let (file, contents) = b.contents();
        crate::plugins::pin_dms::store::write(&file, &contents).unwrap();
    }

    #[test]
    fn survive_a_restart_apart_by_account_and_kind() {
        let home = home("restart");
        let mut b = Boosts::load(&home).unwrap();
        assert!(b.set(VOICE, Some(350)) && b.set(STREAM, Some(300)) && b.set((7, Kind::Voice, A), Some(500)));
        assert!(!b.set(VOICE, Some(350)), "nothing new to save");
        save(&b);
        let mut b = Boosts::load(&home).unwrap();
        assert_eq!(b.check(VOICE, 200.0, 0).0, Some(350));
        assert_eq!(b.check(STREAM, 200.0, 0).0, Some(300));
        assert_eq!(b.check((7, Kind::Voice, A), 200.0, 0).0, Some(500));
        assert_eq!(b.check((7, Kind::Stream, A), 200.0, 0), (None, false));
        assert!(!home.join("volume-boost.json.bad").exists());
    }

    #[test]
    fn another_volume_forgets_only_that_boost() {
        let mut b = Boosts::load(&home("forget")).unwrap();
        b.set(VOICE, Some(350));
        b.stored(VOICE);
        b.set(STREAM, Some(300));
        b.stored(STREAM);
        let now = b.clock();
        assert_eq!(b.check(VOICE, 199.526, now), (None, true), "Discord's own end of the slider is not 200 either");
        assert_eq!(b.check(VOICE, 200.0, now), (None, false), "gone for good");
        assert_eq!(b.check(STREAM, 200.0, now), (Some(300), false));
    }

    #[test]
    fn an_old_volume_forgets_nothing() {
        let mut b = Boosts::load(&home("old")).unwrap();
        let before = b.clock();
        b.set(VOICE, Some(350));
        assert_eq!(b.check(VOICE, 100.0, b.clock()), (None, false), "Discord has not stored the 200 yet");
        b.stored(VOICE);
        assert_eq!(b.check(VOICE, 100.0, before), (None, false), "asked before that");
        assert_eq!(b.check(VOICE, 200.0, before), (Some(350), false));
    }

    #[test]
    fn a_damaged_file_is_set_aside_and_the_rest_is_used() {
        for (n, (text, left)) in [
            ("{", None),
            ("[]", None),
            (r#"{"accounts":{"900000000000000001":{"voice":{"100000000000000001":350,"x":300}}}}"#, Some(350)),
            (r#"{"accounts":{"900000000000000001":{"voice":{"100000000000000001":9000}}}}"#, None),
            (r#"{"accounts":{"900000000000000001":{"voice":{"100000000000000001":201}},"me":{}}}"#, Some(201)),
        ]
        .into_iter()
        .enumerate()
        {
            let home = home(&format!("damaged{n}"));
            std::fs::write(home.join("volume-boost.json"), text).unwrap();
            assert_eq!(Boosts::load(&home).unwrap().check(VOICE, 200.0, 0).0, left, "{text}");
            assert_eq!(std::fs::read_to_string(home.join("volume-boost.json.bad")).unwrap(), text);
        }
    }

    #[test]
    fn an_unreadable_file_is_never_overwritten() {
        let home = home("unreadable");
        std::fs::create_dir(home.join("volume-boost.json")).unwrap();
        assert!(Boosts::load(&home).is_err());
    }
}
