//! Discord's own count of failed starts, `<root>\phoenix\boot-state`. Each
//! start of Phoenix adds an attempt, and half a minute later it takes that
//! back. At the fourth in a row Discord turns Phoenix off. An end that was no
//! failure counts too, so for those the attempt is taken back here, as
//! Discord does itself at some ends. That is the only file of Discord's that
//! Ruscord ever writes. A crash stays counted.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::discord::DiscordRoot;
use crate::log;
use crate::procs::Life;
use crate::start::Lock;
use crate::winver::file_version;

/// At this attempt Discord gives Phoenix up.
pub(crate) const LAST: u64 = 4;

/// From the start of the process until Discord has noted it, at most.
const NOTED: Duration = Duration::from_secs(60);

/// The clock of the process and the one in the file can be a tick apart.
const TICK: u64 = 50;

/// Discord reads no more than this either.
const LIMIT: usize = 1024;

/// Which attempt was taken back last. In `guard`, which goes with Ruscord.
const TAKEN: &str = "boot-taken";

/// Which attempt, by its `started_at`, is of a Discord that showed a window.
const SHOWN: &str = "boot-shown";

/// Which attempt ended well, by its `started_at`, and the program. Written at
/// once, for a next start that is quicker than whoever watched that one.
const ENDED: &str = "boot-ended";

/// How long a start waits for that note, if an attempt is open.
const NOTE_LIMIT: Duration = Duration::from_secs(1);

/// Discord needs less than this to write its file.
const WRITTEN: Duration = Duration::from_millis(200);

/// How many ends in a row, within the first minute and without an error, were
/// taken back.
const QUICK: &str = "boot-quick";

/// One that is quit more often than this in a row is taken for a crashing one.
const QUICK_LIMIT: u32 = 7;

struct State {
    text: String,
    version: String,
    attempts: u64,
    /// In milliseconds since 1970.
    started: u64,
    stable: bool,
    fell_back: bool,
}

fn file(root: &DiscordRoot) -> PathBuf {
    root.dir.join("phoenix").join("boot-state")
}

/// `None` unless everything in it is known.
fn parse(text: String) -> Option<State> {
    let all: Map<String, Value> = serde_json::from_str(&text).ok().filter(|_| text.len() <= LIMIT)?;
    let known = ["schema", "version", "attempts", "started_at", "stable", "fell_back_after"];
    if all.keys().any(|k| !known.contains(&&**k)) || all.get("schema")?.as_u64() != Some(1) {
        return None;
    }
    Some(State {
        version: all.get("version")?.as_str()?.to_owned(),
        attempts: all.get("attempts")?.as_u64()?,
        started: all.get("started_at")?.as_u64()?,
        stable: all.get("stable").map_or(Some(false), Value::as_bool)?,
        fell_back: all.contains_key("fell_back_after"),
        text,
    })
}

/// `None` if it isn't there or isn't understood. Discord may be writing it.
fn read(root: &DiscordRoot) -> Option<State> {
    let asked = Instant::now();
    loop {
        let found = std::fs::read(file(root));
        if found.as_ref().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            return None;
        }
        // What is whole but unknown stays so.
        let whole = found.ok().and_then(|b| String::from_utf8(b).ok()).filter(|t| serde_json::from_str::<Value>(t).is_ok());
        if whole.is_some() || asked.elapsed() >= WRITTEN {
            return parse(whole?);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}


/// The same text with one attempt less.
fn one_less(s: &State) -> Option<String> {
    let old = format!("\"attempts\":{}", s.attempts);
    let new = s.text.replacen(&old, &format!("\"attempts\":{}", s.attempts.checked_sub(1)?), 1);
    let n = parse(new)?;
    let same = (&n.version, n.started, n.stable, n.fell_back) == (&s.version, s.started, s.stable, s.fell_back);
    (same && n.attempts + 1 == s.attempts).then_some(n.text)
}

/// Whether this attempt is of that process, and not of one that began since.
fn is_of(s: &State, life: Life) -> bool {
    let ms = |d: Duration| d.as_millis() as u64;
    let until = life.ended.map_or(u64::MAX, ms).min(ms(life.began + NOTED));
    s.started + TICK >= ms(life.began) && s.started <= until
}

/// Counted, and not taken back by Discord.
fn is_open(s: &State) -> bool {
    s.attempts > 0 && !s.stable && !s.fell_back
}

fn is_noted(home: &Path, note: &str, s: &State) -> bool {
    std::fs::read_to_string(home.join("guard").join(note)).is_ok_and(|t| t == s.started.to_string())
}

fn note(home: &Path, note: &str, text: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(home.join("guard"))?;
    // Not flushed: without a note the start counts, as Discord has it.
    let file = home.join("guard").join(note);
    let part = file.with_extension("new");
    std::fs::write(&part, text)?;
    std::fs::rename(&part, file)
}

/// All of it or nothing, even if the PC goes off right then. That takes long if
/// the disk is busy, so it is only for Discord's own file.
fn replace(file: &Path, part: &Path, text: &str) -> std::io::Result<()> {
    let write = || {
        let mut f = std::fs::File::create(part)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(part, file)
    };
    write().inspect_err(|_| drop(std::fs::remove_file(part)))
}

/// The Phoenix `exe` that ran then was closed by Ruscord, so that was no
/// failure. In any doubt the file stays as it is. The start lock is held, so
/// that no Discord begins meanwhile.
pub(crate) fn take_back(lock: &Lock, root: &DiscordRoot, home: &Path, exe: &Path, life: Life) {
    if let Some(s) = read(root).filter(|s| is_of(s, life)) {
        take(lock, root, home, exe, &s, false);
    }
}

/// `alone`: it ended by itself.
fn take(_: &Lock, root: &DiscordRoot, home: &Path, exe: &Path, s: &State, alone: bool) {
    if !is_open(s) || file_version(exe).is_some_and(|v| v != s.version) || is_noted(home, TAKEN, s) || !root.running().is_empty() {
        return;
    }
    let Some(text) = one_less(s) else { return };
    // Noted first, or a second look could take back another one.
    let noted = note(home, TAKEN, &s.started.to_string());
    let row = if alone { quick(home) + 1 } else { 0 };
    if row > QUICK_LIMIT {
        log::append(home, &format!("Discord ended soon after its start more than {QUICK_LIMIT} times in a row, so this one stays counted"));
        return;
    }
    let counted = noted.and_then(|()| if alone { note(home, QUICK, &row.to_string()) } else { Ok(()) });
    let done = counted.and_then(|()| replace(&file(root), &file(root).with_extension("ruscord"), &text));
    log::append(home, &match done {
        Ok(()) => format!("Discord's failed starts: {} -> {}, as this was none", s.attempts, s.attempts - 1),
        Err(e) => format!("could not take back a start that Discord counts as failed: {e}"),
    });
}

/// How many there were in a row. The most, if that can't be read.
fn quick(home: &Path) -> u32 {
    match std::fs::read_to_string(home.join("guard").join(QUICK)) {
        Ok(t) => t.parse().unwrap_or(QUICK_LIMIT).min(QUICK_LIMIT),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
        Err(_) => QUICK_LIMIT,
    }
}

/// A Discord got through its first minute.
pub(crate) fn not_quick(home: &Path) {
    let _ = std::fs::remove_file(home.join("guard").join(QUICK));
}

/// This Phoenix, which runs, shows a window. False if that can't be noted yet.
pub(crate) fn note_shown(root: &DiscordRoot, home: &Path, life: Life) -> bool {
    match read(root).filter(|s| is_of(s, life)) {
        Some(s) => !is_open(&s) || note(home, SHOWN, &s.started.to_string()).is_ok(),
        None => false,
    }
}

/// The attempt of a Phoenix that ended by itself, without an error. That can
/// still be a crash, so it is `None` unless that one had shown a window.
fn ended_well(root: &DiscordRoot, home: &Path, life: Life) -> Option<State> {
    read(root).filter(|s| is_open(s) && is_of(s, life) && is_noted(home, SHOWN, s))
}

/// This Phoenix has ended by itself, without an error. For `take_back_noted`.
pub(crate) fn note_end(root: &DiscordRoot, home: &Path, exe: &Path, life: Life) {
    if let Some(s) = ended_well(root, home, life) {
        let _ = note(home, ENDED, &format!("{}\n{}", s.started, exe.display()));
    }
}

/// `take_back` for one that has ended by itself, without an error.
pub(crate) fn take_back_ended(lock: &Lock, root: &DiscordRoot, home: &Path, exe: &Path, life: Life) {
    if let Some(s) = ended_well(root, home, life) {
        take(lock, root, home, exe, &s, true);
    }
}

/// The same for the last Discord, if whoever watched it says so. It may be
/// about to.
pub(crate) fn take_back_noted(lock: &Lock, root: &DiscordRoot, home: &Path) {
    // Nobody will say so of one that was never seen.
    let Some(s) = read(root).filter(|s| is_open(s) && !is_noted(home, TAKEN, s) && is_noted(home, SHOWN, s)) else { return };
    let asked = Instant::now();
    loop {
        let note = std::fs::read_to_string(home.join("guard").join(ENDED)).unwrap_or_default();
        if let Some((_, exe)) = note.split_once('\n').filter(|(started, _)| *started == s.started.to_string()) {
            return take(lock, root, home, Path::new(exe), &s, true);
        }
        if asked.elapsed() >= NOTE_LIMIT {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Which attempt in a row the running Phoenix is that began then.
pub(crate) fn attempt(root: &DiscordRoot, exe: &Path, began: Duration) -> u64 {
    match read(root) {
        Some(s) if is_of(&s, Life { began, ended: None }) => s.attempts,
        // It has not noted itself yet.
        Some(s) if file_version(exe).is_none_or(|v| v == s.version) => s.attempts + 1,
        _ => 1,
    }
}

/// Whether Discord has given Phoenix up and gone back to its old app, and
/// Phoenix hasn't been started since.
pub(crate) fn fell_back(root: &DiscordRoot) -> bool {
    read(root).is_some_and(|s| s.fell_back)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::{tempdir, TestDir};

    const BEGAN: Duration = Duration::from_millis(1_797_998_061_700);
    /// As Discord 2.0.101989 writes it.
    const TWO: &str = r#"{"schema":1,"version":"2.0.101989","attempts":2,"started_at":1797998061831,"stable":false}"#;

    fn with(text: &str) -> (TestDir, DiscordRoot) {
        let d = tempdir();
        let root = DiscordRoot { dir: d.path().to_path_buf() };
        std::fs::create_dir_all(d.path().join("phoenix")).unwrap();
        std::fs::write(file(&root), text).unwrap();
        (d, root)
    }

    /// One that began then and ran for 20 seconds.
    fn life(began: Duration) -> Life {
        Life { began, ended: Some(began + Duration::from_secs(20)) }
    }

    fn take(d: &TestDir, root: &DiscordRoot, began: Duration) -> String {
        let lock = Lock::take(&format!(r"Local\RuscordTest-boot-{:?}", std::thread::current().id()), NOTED).unwrap();
        take_back(&lock, root, &d.path().join("home"), Path::new("none.exe"), life(began));
        assert_eq!(std::fs::read_dir(d.path().join("phoenix")).unwrap().count(), 1, "nothing else is left there");
        std::fs::read_to_string(file(root)).unwrap()
    }

    #[test]
    fn one_attempt_is_taken_back_once() {
        let (d, root) = with(TWO);
        let one = TWO.replace("\"attempts\":2", "\"attempts\":1");
        assert_eq!(take(&d, &root, BEGAN), one);
        assert_eq!(take(&d, &root, BEGAN), one, "two may see the same end");
        // The next start.
        let next = TWO.replace("61831", "99999");
        std::fs::write(file(&root), &next).unwrap();
        assert_eq!(take(&d, &root, BEGAN + Duration::from_secs(38)), next.replace("\"attempts\":2", "\"attempts\":1"));
    }

    #[test]
    fn a_quick_start_hears_that_the_last_one_ended_well() {
        let (d, root) = with(TWO);
        let (home, lock) = (d.path().join("home"), Lock::take(r"Local\RuscordTest-boot-noted", NOTED).unwrap());
        let now = || std::fs::read_to_string(file(&root)).unwrap();
        assert!(note_shown(&root, &home, Life { began: BEGAN, ended: None }));
        // Nobody says so, or only of an earlier one.
        note_end(&root, &home, Path::new("none.exe"), life(BEGAN - Duration::from_secs(70)));
        take_back_noted(&lock, &root, &home);
        assert_eq!(now(), TWO);
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(200));
                note_end(&root, &home, Path::new("none.exe"), life(BEGAN));
            });
            take_back_noted(&lock, &root, &home);
        });
        let one = TWO.replace("\"attempts\":2", "\"attempts\":1");
        assert_eq!(now(), one);
        let asked = Instant::now();
        take_back_noted(&lock, &root, &home);
        assert!(now() == one && asked.elapsed() < NOTE_LIMIT / 2, "it is known already");
    }

    /// The first ends well, the second begins soon after and crashes.
    #[test]
    fn a_note_is_only_for_the_start_it_was_written_for() {
        let (d, root) = with(TWO);
        let (home, lock) = (d.path().join("home"), Lock::take(r"Local\RuscordTest-boot-second", NOTED).unwrap());
        assert!(note_shown(&root, &home, life(BEGAN)));
        note_end(&root, &home, Path::new("none.exe"), life(BEGAN));
        let second = TWO.replace("1797998061831", "1797998081831");
        std::fs::write(file(&root), &second).unwrap();
        take_back_noted(&lock, &root, &home);
        assert_eq!(std::fs::read_to_string(file(&root)).unwrap(), second);
        // Nor if whoever watched the first one looks only now, and the second
        // one was seen too.
        assert!(!note_shown(&root, &home, life(BEGAN)));
        assert!(note_shown(&root, &home, life(BEGAN + Duration::from_secs(20))));
        note_end(&root, &home, Path::new("none.exe"), life(BEGAN));
        take_back_ended(&lock, &root, &home, Path::new("none.exe"), life(BEGAN));
        take_back(&lock, &root, &home, Path::new("none.exe"), life(BEGAN));
        take_back_noted(&lock, &root, &home);
        assert_eq!(std::fs::read_to_string(file(&root)).unwrap(), second);
    }

    #[test]
    fn an_end_counts_as_a_good_one_only_if_a_window_was_there() {
        let (d, root) = with(TWO);
        let (home, lock) = (d.path().join("home"), Lock::take(r"Local\RuscordTest-boot-shown", NOTED).unwrap());
        let ended = || {
            note_end(&root, &home, Path::new("none.exe"), life(BEGAN));
            take_back_noted(&lock, &root, &home);
            take_back_ended(&lock, &root, &home, Path::new("none.exe"), life(BEGAN));
            std::fs::read_to_string(file(&root)).unwrap()
        };
        assert_eq!(ended(), TWO);
        assert!(!home.exists(), "nothing to note");
        assert!(note_shown(&root, &home, life(BEGAN)));
        assert_eq!(ended(), TWO.replace("\"attempts\":2", "\"attempts\":1"));
    }

    /// A Discord that shows its window and then crashes without an error looks
    /// just like one that was quit.
    #[test]
    fn quick_ends_are_taken_back_seven_times_in_a_row() {
        let (d, root) = with(TWO);
        let (home, lock) = (d.path().join("home"), Lock::take(r"Local\RuscordTest-boot-row", NOTED).unwrap());
        let mut began = BEGAN;
        let mut end = || {
            began += Duration::from_secs(30);
            let text = TWO.replace("1797998061831", &(began.as_millis() + 100).to_string());
            std::fs::write(file(&root), &text).unwrap();
            assert!(note_shown(&root, &home, life(began)));
            // Two may see the same end.
            for _ in 0..2 {
                take_back_ended(&lock, &root, &home, Path::new("none.exe"), life(began));
            }
            note_end(&root, &home, Path::new("none.exe"), life(began));
            take_back_noted(&lock, &root, &home);
            std::fs::read_to_string(file(&root)).unwrap() != text
        };
        assert_eq!([(); 10].map(|()| end()), [true, true, true, true, true, true, true, false, false, false]);
        // One stayed for a minute.
        not_quick(&home);
        assert!(end());
        std::fs::write(home.join("guard").join(QUICK), "?").unwrap();
        assert!(!end(), "in doubt it stays counted");
        // Closed by Ruscord: that is no doubt.
        not_quick(&home);
        std::fs::write(file(&root), TWO).unwrap();
        for _ in 0..9 {
            take_back(&lock, &root, &home, Path::new("none.exe"), life(BEGAN));
            std::fs::write(file(&root), TWO).unwrap();
        }
        assert!(!home.join("guard").join(QUICK).exists());
    }

    #[test]
    fn an_unknown_file_costs_no_time() {
        for text in ["[]", &TWO.replace("\"schema\":1", "\"schema\":2")] {
            let (_d, root) = with(text);
            let asked = Instant::now();
            assert!((0..20).all(|_| read(&root).is_none()));
            assert!(asked.elapsed() < 5 * WRITTEN, "{text}: {:?}", asked.elapsed());
        }
    }

    #[test]
    fn in_doubt_the_file_stays_as_it_is() {
        for text in [
            &TWO.replace("\"schema\":1", "\"schema\":2"),
            &TWO.replace("}", ",\"more\":1}"),
            &TWO.replace("}", ",\"fell_back_after\":3}"),
            &TWO.replace("false", "true"),
            &TWO.replace("false", "0"),
            &TWO.replace(":2,", ":0,"),
            &TWO.replace(":2,", ":\"2\","),
            &TWO.replace(":2,", ": 2,"),
            &TWO.replace("\"version\":\"2.0.101989\",", ""),
            &format!("{TWO}{}", " ".repeat(LIMIT)),
            "",
            "[]",
        ] {
            let (d, root) = with(text);
            assert_eq!(take(&d, &root, BEGAN), *text);
        }
        // Another start than that one.
        for began in [BEGAN + Duration::from_secs(1), BEGAN - Duration::from_secs(61)] {
            let (d, root) = with(TWO);
            assert_eq!(take(&d, &root, began), TWO);
        }
        // The version of a real program, which is not this one.
        let (d, root) = with(TWO);
        let lock = Lock::take(r"Local\RuscordTest-boot-version", NOTED).unwrap();
        take_back(&lock, &root, d.path(), Path::new(r"C:\Windows\System32\cmd.exe"), life(BEGAN));
        assert_eq!(std::fs::read_to_string(file(&root)).unwrap(), TWO);
        // And none at all is nothing to worry about.
        std::fs::remove_file(file(&root)).unwrap();
        take_back(&lock, &root, d.path(), Path::new("none.exe"), life(BEGAN));
        assert!(!file(&root).exists() && attempt(&root, Path::new("none.exe"), BEGAN) == 1);
    }

    /// Or a third attempt would look like a first one, and be closed.
    #[test]
    fn a_file_that_is_just_being_written_is_read_again() {
        let (_d, root) = with(&TWO[..30]);
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(60));
                std::fs::write(file(&root), TWO).unwrap();
            });
            assert_eq!(attempt(&root, Path::new("none.exe"), BEGAN), 2);
        });
    }

    #[test]
    fn attempts_and_a_fallback_are_told() {
        let (_d, root) = with(TWO);
        let none = Path::new("none.exe");
        assert_eq!(attempt(&root, none, BEGAN), 2);
        assert_eq!(attempt(&root, none, BEGAN + Duration::from_secs(9)), 3, "it will be the third");
        assert_eq!(attempt(&root, Path::new(r"C:\Windows\System32\cmd.exe"), BEGAN + Duration::from_secs(9)), 1, "a new version");
        assert!(!fell_back(&root));
        std::fs::write(file(&root), TWO.replace(":2,", ":0,").replace("}", ",\"fell_back_after\":3}")).unwrap();
        assert!(fell_back(&root));
    }
}
