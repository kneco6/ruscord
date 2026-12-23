//! Makes everything that starts Discord start Ruscord instead, and undoes it.
//!
//! The originals are saved in `<home>\install.json` before anything changes.

use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ruscord_launcher::discord::DiscordRoot;
use ruscord_launcher::hook::WITHOUT_ARGS;
use ruscord_launcher::procs::{final_path, in_folder};
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;

use crate::reg::{self, Text};
use crate::shortcut::{self, expand, same_path, starts_discord, Link};

pub(crate) const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub(crate) const LINKS_KEY: &str = r"Software\Classes\Discord\shell\open\command";

/// The way into Discord that never goes through Ruscord.
pub const WITHOUT: &str = "Discord (without Ruscord)";
/// Its own, or the taskbar takes it for the shortcut of a running Discord and
/// pins it in place of that.
pub(crate) const WITHOUT_APP: &str = "Ruscord.DiscordWithoutRuscord";
/// What Discord's shortcuts and windows have.
pub(crate) const DISCORD_APP: &str = "com.squirrel.Discord.Discord";

/// Where Discord's start entries are.
#[derive(Clone, Debug)]
pub struct Places {
    /// The Start menu comes first, then the desktop and what is pinned.
    pub folders: Vec<PathBuf>,
    /// Put before every registry key; empty for the real ones.
    pub hkcu: String,
}

impl Places {
    pub fn real() -> Places {
        Places { folders: shortcut::link_folders(), hkcu: String::new() }
    }

    pub(crate) fn key(&self, key: &str) -> String {
        if self.hkcu.is_empty() { key.into() } else { format!("{}\\{key}", self.hkcu) }
    }
}

/// One place that started Discord, as it was.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Entry {
    Shortcut {
        path: PathBuf,
        was: Link,
    },
    Registry {
        key: String,
        name: String,
        was: String,
        /// The value was a `REG_EXPAND_SZ`.
        #[serde(default)]
        expand: bool,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub version: u32,
    /// Discord's folder, for entries that turn up later.
    #[serde(default)]
    pub root: Option<PathBuf>,
    pub entries: Vec<Entry>,
}

impl Entry {
    /// For the person to read.
    fn name(&self) -> String {
        match self {
            Entry::Shortcut { path, .. } => shortcut_name(path),
            Entry::Registry { name, .. } if name.is_empty() => "Discord links".into(),
            Entry::Registry { .. } => "Start with Windows".into(),
        }
    }

    fn same_place(&self, other: &Entry) -> bool {
        match (self, other) {
            (Entry::Shortcut { path: a, .. }, Entry::Shortcut { path: b, .. }) => is_at(a, b),
            (Entry::Registry { key: a, name: n, .. }, Entry::Registry { key: b, name: m, .. }) => a == b && n == m,
            _ => false,
        }
    }
}

fn shortcut_name(path: &Path) -> String {
    format!("Shortcut {}", path.display())
}

fn is_at(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

impl Record {
    fn file(home: &Path) -> PathBuf {
        home.join("install.json")
    }

    /// `None` if Ruscord isn't installed. A damaged file counts as none and is
    /// kept as `install.json.bad`; one that cannot be read right now is an
    /// error, because the originals in it must not be overwritten.
    pub fn load(home: &Path) -> Result<Option<Record>, String> {
        let file = Record::file(home);
        let failed = |e: std::io::Error| format!("{}: {e}", file.display());
        let bytes = match std::fs::read(&file) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(failed(e)),
        };
        match serde_json::from_slice(&bytes) {
            Ok(record) => Ok(Some(record)),
            Err(_) => std::fs::rename(&file, home.join("install.json.bad")).map(|_| None).map_err(failed),
        }
    }

    /// Through a second file, so that a crash never leaves half a file.
    pub fn save(&self, home: &Path) -> Result<(), String> {
        let (file, new) = (Record::file(home), home.join("install.json.new"));
        let write = || {
            std::fs::create_dir_all(home)?;
            let mut f = std::fs::File::create(&new)?;
            f.write_all(&serde_json::to_vec_pretty(self)?)?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&new, &file)
        };
        write().map_err(|e| format!("{}: {e}", file.display()))
    }

    pub(crate) fn delete(home: &Path) -> Result<(), String> {
        for name in ["install.json.new", "install.json.bad", "install.json"] {
            let file = home.join(name);
            match std::fs::remove_file(&file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("{}: {e}", file.display())),
                _ => {}
            }
        }
        Ok(())
    }

    fn find(&self, entry: &Entry) -> Option<usize> {
        self.entries.iter().position(|e| e.same_place(entry))
    }
}

/// A registry value that holds a command starting Discord.
struct Command {
    key: &'static str,
    name: &'static str,
    /// Put between `ruscord.exe` and Discord's own arguments.
    start: &'static str,
    /// What Discord itself writes there, for when the original is not known.
    program: &'static str,
    args: &'static str,
}

const COMMANDS: [Command; 2] = [
    Command {
        key: RUN_KEY,
        name: "Discord",
        start: "start --autostart --",
        program: "Discord.exe",
        args: "--processStart Discord.exe",
    },
    Command { key: LINKS_KEY, name: "", start: "start --", program: "Discord.exe", args: "--url -- \"%1\"" },
];

const LINK_START: &str = "start --";

/// Program and arguments of a command line. Without quotes the program ends
/// at its `.exe`, because the path can have spaces.
fn split(command: &str) -> (&Path, &str) {
    let command = command.trim_start();
    let (program, args) = match command.strip_prefix('"') {
        Some(rest) => rest.split_once('"').unwrap_or((rest, "")),
        // ASCII only, so that positions in it are positions in `command`.
        None => match command.to_ascii_lowercase().find(".exe") {
            Some(at) => command.split_at(at + 4),
            None => (command, ""),
        },
    };
    (Path::new(program), args.trim())
}

fn quoted(program: &Path, args: &str) -> String {
    format!("\"{}\" {args}", program.display()).trim_end().into()
}

fn with_start(start: &str, args: &str) -> String {
    format!("{start} {args}").trim_end().into()
}

/// Discord's arguments in ours; `None` if someone changed how they begin.
fn without_start<'a>(start: &str, args: &'a str) -> Option<&'a str> {
    let rest = args.strip_prefix(start)?;
    (rest.is_empty() || rest.starts_with(' ')).then(|| rest.trim())
}

/// The original of a command of ours that isn't in the record.
fn command_from_ours(c: &Command, ours: &str, root: &Path) -> String {
    let args = without_start(c.start, split(ours).1).filter(|a| !a.is_empty()).unwrap_or(c.args);
    quoted(&root.join(c.program), args)
}

/// The original of a shortcut of ours that isn't in the record.
fn link_from_ours(ours: &Link, root: &Path) -> Link {
    let args = without_start(LINK_START, &ours.args).unwrap_or_default().into();
    Link { target: root.join("Discord.exe"), args, ..ours.clone() }
}

fn our_link(was: &Link, root: &Path, ruscord: &Path) -> Link {
    // Those mean nothing any more.
    let args = if was.args == WITHOUT_ARGS { "" } else { &was.args };
    let mut link = Link { target: ruscord.into(), args: with_start(LINK_START, args), ..was.clone() };
    if link.icon.0.as_os_str().is_empty() {
        link.icon = (root.join("Discord.exe"), 0);
    }
    link
}

fn is_around(path: &Path) -> bool {
    // Windows numbers copies: "Discord (without Ruscord) (2).lnk".
    path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(WITHOUT))
}

fn is_pinned(places: &Places, path: &Path) -> bool {
    places.folders.get(2).is_some_and(|pinned| in_folder(path, pinned))
}

#[cfg(test)]
thread_local!(pub(crate) static SURVEYS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });

/// Everything that starts this Discord: its original, and whether the entry
/// already leads to Ruscord.
fn survey(places: &Places, root: &DiscordRoot, ruscord: &Path) -> Vec<(Entry, bool)> {
    #[cfg(test)]
    SURVEYS.set(SURVEYS.get() + 1);
    let mut out = Vec::new();
    // A pinned one is no way around: the taskbar can have put it there itself,
    // and it is what the person clicks to open Discord. Nor is one without the
    // arguments, from the first Ruscord.
    let around = |path: &Path, link: &Link| is_around(path) && link.args == WITHOUT_ARGS && !is_pinned(places, path);
    let ours = |l: &Link| same_path(&l.target, ruscord);
    for (path, link) in shortcut::find(&places.folders, shortcut::DEPTH, |l| ours(l) || starts_discord(l, &root.dir)) {
        if ours(&link) {
            out.push((Entry::Shortcut { path, was: link_from_ours(&link, &root.dir) }, true));
        } else if !around(&path, &link) {
            out.push((Entry::Shortcut { path, was: link }, false));
        }
    }
    for c in &COMMANDS {
        let key = places.key(c.key);
        let Ok(Some(value)) = reg::get(&key, c.name) else { continue };
        let program = expand(split(&value.text).0);
        let ours = same_path(&program, ruscord);
        let was = if ours { command_from_ours(c, &value.text, &root.dir) } else { value.text.clone() };
        // Another client can be set as the one that opens Discord's links.
        let theirs = program.file_name().is_some_and(|n| {
            n.eq_ignore_ascii_case("Discord.exe") || n.eq_ignore_ascii_case("Update.exe")
        }) && in_folder(&final_path(&program), &final_path(&root.dir));
        if ours || theirs {
            out.push((Entry::Registry { key, name: c.name.into(), was, expand: value.expand }, ours));
        }
    }
    out
}

/// Puts the originals into the record without changing anything else. An
/// entry of ours never replaces an original. A value Discord or the person
/// wrote since does: it is what would be there without Ruscord.
fn note(found: &[(Entry, bool)], root: &DiscordRoot, record: &mut Record) {
    record.version = 1;
    record.root = Some(root.dir.clone());
    for (entry, ours) in found {
        match record.find(entry) {
            Some(_) if *ours => {}
            Some(i) => record.entries[i] = entry.clone(),
            None => record.entries.push(entry.clone()),
        }
    }
}

fn rewrite(entry: &Entry, root: &DiscordRoot, ruscord: &Path) -> Result<(), String> {
    match entry {
        Entry::Shortcut { path, was } => {
            shortcut::write(path, &our_link(was, &root.dir, ruscord))?;
            // Then its button and that of Discord's window are one.
            if is_around(path) { shortcut::set_app(path, DISCORD_APP, true) } else { Ok(()) }
        }
        Entry::Registry { key, name, was, expand } => {
            let c = command(key, name).ok_or("unknown entry")?;
            let text = quoted(ruscord, &with_start(c.start, split(was).1));
            reg::set(key, name, &Text { text, expand: *expand })
        }
    }
}

fn command(key: &str, name: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|c| key.ends_with(c.key) && name == c.name)
}

/// Rewrites every entry that starts Discord and isn't ours yet, after noting
/// the original in `record`. Returns what it changed; an entry that could not
/// be changed is in `missed`. Save the record *before* calling this for real:
/// `take_over` does.
pub fn apply(places: &Places, root: &DiscordRoot, ruscord: &Path, record: &mut Record) -> Vec<String> {
    let found = survey(places, root, ruscord);
    note(&found, root, record);
    found.iter().filter(|(e, ours)| !ours && rewrite(e, root, ruscord).is_ok()).map(|(e, _)| e.name()).collect()
}

/// The entries that start Discord without Ruscord.
pub fn missed(places: &Places, root: &DiscordRoot, ruscord: &Path) -> Vec<String> {
    survey(places, root, ruscord).iter().filter(|(_, ours)| !ours).map(|(e, _)| e.name()).collect()
}

/// `apply` with the originals saved to `<home>\install.json` first. Without
/// that file nothing is changed. Hold a `Lock`.
pub(crate) fn take_over(places: &Places, root: &DiscordRoot, ruscord: &Path, home: &Path) -> Result<Vec<String>, String> {
    let saved = Record::load(home)?;
    let mut record = saved.clone().unwrap_or_default();
    let found = survey(places, root, ruscord);
    note(&found, root, &mut record);
    if saved.as_ref() != Some(&record) {
        record.save(home)?;
    }
    // Mostly so, and a look takes a while.
    if found.iter().all(|(_, ours)| *ours) {
        return Ok(Vec::new());
    }
    let noted = record.clone();
    let changed = apply(places, root, ruscord, &mut record);
    // Something changed between the two looks.
    if record != noted {
        record.save(home)?;
    }
    Ok(changed)
}

/// What `give_back` could not restore.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Kept {
    /// No longer ours: changed or deleted since. Nothing to do.
    pub changed: Vec<String>,
    /// Still leads to Ruscord, because writing it failed.
    pub failed: Vec<String>,
}

/// Restores every entry that still leads to Ruscord. Returns the ones it left
/// alone, because they were changed since or could not be written.
pub fn undo(places: &Places, ruscord: &Path, record: &Record) -> Vec<String> {
    let kept = give_back(places, ruscord, record);
    kept.changed.into_iter().chain(kept.failed).collect()
}

pub(crate) fn give_back(places: &Places, ruscord: &Path, record: &Record) -> Kept {
    let mut kept = Kept::default();
    for entry in &record.entries {
        let result = match entry {
            Entry::Shortcut { path, was } => restore_link(path, was, record, ruscord),
            Entry::Registry { key, name, was, expand } => restore_command(key, name, was, *expand, ruscord),
        };
        match result {
            Ok(true) => {}
            Ok(false) => kept.changed.push(entry.name()),
            Err(_) => kept.failed.push(entry.name()),
        }
    }
    // Copies of our shortcuts, for example pinned after the install.
    if let Some(root) = &record.root {
        for (path, link) in shortcut::find(&places.folders, usize::MAX, |l| same_path(&l.target, ruscord)) {
            let recorded = record.entries.iter().any(|e| matches!(e, Entry::Shortcut { path: p, .. } if is_at(p, &path)));
            if !recorded && shortcut::write(&path, &link_from_ours(&link, root)).is_err() {
                kept.failed.push(shortcut_name(&path));
            }
        }
        for c in &COMMANDS {
            let key = places.key(c.key);
            let recorded = record.entries.iter().any(|e| matches!(e, Entry::Registry { key: k, .. } if *k == key));
            let Ok(Some(value)) = reg::get(&key, c.name) else { continue };
            if recorded || !same_path(split(&value.text).0, ruscord) {
                continue;
            }
            let was = command_from_ours(c, &value.text, root);
            if reg::set(&key, c.name, &Text { text: was, ..value }).is_err() {
                kept.failed.push(Entry::Registry { key, name: c.name.into(), was: String::new(), expand: false }.name());
            }
        }
    }
    kept
}

/// True if it is as it was, false if it was changed since.
fn restore_link(path: &Path, was: &Link, record: &Record, ruscord: &Path) -> Result<bool, String> {
    if !path.exists() {
        return Ok(false);
    }
    let now = match shortcut::read(path) {
        Ok(now) => now,
        // Replaced by something that is no shortcut: not ours any more. But a
        // file that is only in use may still be.
        Err(e) => return if std::fs::read(path).is_ok() { Ok(false) } else { Err(e) },
    };
    if !same_path(&now.target, ruscord) {
        return Ok(now == *was);
    }
    let root = record.root.clone().or_else(|| was.target.parent().map(Path::to_path_buf)).unwrap_or_default();
    let ours = our_link(was, &root, ruscord);
    let mut back = Link { target: was.target.clone(), args: was.args.clone(), dir: now.dir.clone(), icon: now.icon.clone() };
    if now.icon == ours.icon {
        back.icon = was.icon.clone();
    }
    // The person added arguments: Discord gets them from now on.
    if let Some(args) = without_start(LINK_START, &now.args).filter(|a| *a != was.args.trim() && now.args != ours.args) {
        back.args = args.into();
        if !args.starts_with(&was.args) {
            back.target = root.join("Discord.exe");
        }
    }
    shortcut::write(path, &back).map(|_| true)
}

fn restore_command(key: &str, name: &str, was: &str, expand: bool, ruscord: &Path) -> Result<bool, String> {
    let Some(now) = reg::get(key, name).unwrap_or(None) else { return Ok(false) };
    let (program, args) = split(&now.text);
    if !same_path(program, ruscord) {
        return Ok(now.text == was);
    }
    let own = split(was).1;
    let text = match command(key, name).and_then(|c| without_start(c.start, args)) {
        // Added by the person, as with the shortcuts.
        Some(args) if args != own && args.starts_with(own) => format!("{was}{}", &args[own.len()..]),
        _ => was.into(),
    };
    reg::set(key, name, &Text { text, expand }).map(|_| true)
}

/// Held while entries are changed, so that the running `ruscord.exe` doesn't
/// take over again what an uninstall is just giving back.
pub(crate) struct Lock(#[allow(dead_code)] std::fs::File);

impl Lock {
    /// Waits up to `wait` for whoever holds it.
    pub fn take(home: &Path, wait: Duration) -> Result<Lock, String> {
        let file = home.join("install.lock");
        let end = Instant::now() + wait;
        loop {
            let opened = std::fs::create_dir_all(home).and_then(|_| {
                let mut o = std::fs::OpenOptions::new();
                o.write(true).create(true).share_mode(0).custom_flags(FILE_FLAG_DELETE_ON_CLOSE).open(&file)
            });
            match opened {
                Ok(f) => return Ok(Lock(f)),
                Err(e) if Instant::now() >= end => return Err(format!("{}: {e}", file.display())),
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testpc::{text, Pc};

    fn applied(pc: &Pc) -> Record {
        let mut record = Record::default();
        assert_eq!(apply(&pc.places, &pc.root, &pc.ruscord, &mut record).len(), 5);
        record
    }

    fn undone(pc: &Pc, record: &Record) -> Vec<String> {
        undo(&pc.places, &pc.ruscord, record)
    }

    #[test]
    fn apply_writes_the_planned_forms() {
        let pc = Pc::new();
        let was = shortcut::read(&pc.start_link()).unwrap();
        let record = applied(&pc);
        let r = pc.ruscord.display();
        assert_eq!(pc.get(RUN_KEY, "Discord").unwrap(), format!("\"{r}\" start --autostart -- --processStart Discord.exe"));
        assert_eq!(pc.get(LINKS_KEY, "").unwrap(), format!("\"{r}\" start -- --url -- \"%1\""));
        let now = shortcut::read(&pc.start_link()).unwrap();
        assert_eq!(now, Link { target: pc.ruscord.clone(), args: "start -- --processStart Discord.exe".into(), ..was });
        let pinned = shortcut::read(&pc.pinned_link()).unwrap();
        assert_eq!((pinned.args.as_str(), pinned.icon), ("start --", (pc.root.launcher(), 0)), "had no icon of its own");
        assert_eq!(record.entries.len(), 5);
        assert_eq!(pc.get(RUN_KEY, "Other").unwrap(), "\"C:\\other.exe\"");
    }

    #[test]
    fn apply_then_undo_restores_everything() {
        let pc = Pc::new();
        let before = pc.state();
        let record = applied(&pc);
        assert_ne!(pc.state(), before);
        assert_eq!(undone(&pc, &record), [""; 0]);
        assert_eq!(pc.state(), before);
        assert_eq!(undone(&pc, &record), [""; 0], "a second undo has nothing to do");
        assert_eq!(pc.state(), before);
    }

    #[test]
    fn second_apply_keeps_first_originals() {
        let pc = Pc::new();
        let before = pc.state();
        let mut record = applied(&pc);
        let (first, taken) = (record.clone(), pc.state());
        assert_eq!(apply(&pc.places, &pc.root, &pc.ruscord, &mut record), [""; 0]);
        assert_eq!((&record, pc.state()), (&first, taken));
        undone(&pc, &record);
        assert_eq!(pc.state(), before);
    }

    #[test]
    fn apply_after_discord_reset_reapplies() {
        let pc = Pc::new();
        let before = pc.state();
        let mut record = applied(&pc);
        let (first, taken) = (record.clone(), pc.state());
        pc.set(RUN_KEY, "Discord", &pc.run_value());
        let Some(Entry::Shortcut { was, .. }) = record.entries.iter().find(|e| matches!(e, Entry::Shortcut { path, .. } if *path == pc.start_link())) else {
            panic!("{record:?}")
        };
        shortcut::write(&pc.start_link(), was).unwrap();
        let changed = apply(&pc.places, &pc.root, &pc.ruscord, &mut record);
        assert_eq!(changed.len(), 2, "{changed:?}");
        assert_eq!((&record, pc.state()), (&first, taken));
        undone(&pc, &record);
        assert_eq!(pc.state(), before);
    }

    #[test]
    fn a_setting_changed_in_discord_is_what_comes_back() {
        // "Start minimised", turned on in Discord while Ruscord is installed.
        let pc = Pc::new();
        let mut record = applied(&pc);
        let newer = format!("{} --process-start-args --start-minimized", pc.run_value());
        pc.set(RUN_KEY, "Discord", &newer);
        apply(&pc.places, &pc.root, &pc.ruscord, &mut record);
        let ours = pc.get(RUN_KEY, "Discord").unwrap();
        assert!(ours.ends_with("start --autostart -- --processStart Discord.exe --process-start-args --start-minimized"), "{ours}");
        undone(&pc, &record);
        assert_eq!(pc.get(RUN_KEY, "Discord").unwrap(), newer);
    }

    #[test]
    fn undo_leaves_changed_entries_alone() {
        let pc = Pc::new();
        let record = applied(&pc);
        let theirs = Link { target: r"C:\My\Discord.exe".into(), args: "--mine".into(), dir: r"C:\My".into(), icon: (PathBuf::new(), 0) };
        shortcut::write(&pc.desktop_link(), &theirs).unwrap();
        std::fs::remove_file(pc.pinned_link()).unwrap();
        pc.set(LINKS_KEY, "", "\"C:\\other client.exe\" \"%1\"");
        let left = undone(&pc, &record);
        assert_eq!(left.len(), 3, "{left:?}");
        assert!(left.iter().any(|l| l.contains(&pc.desktop_link().display().to_string())), "{left:?}");
        assert_eq!(shortcut::read(&pc.desktop_link()).unwrap(), theirs);
        assert!(!pc.pinned_link().exists(), "a deleted shortcut does not come back");
        assert_eq!(pc.get(LINKS_KEY, "").unwrap(), "\"C:\\other client.exe\" \"%1\"");
        assert_eq!(pc.get(RUN_KEY, "Discord").unwrap(), pc.run_value(), "the others are restored");
        assert_eq!(shortcut::read(&pc.start_link()).unwrap().target, pc.root.launcher());
    }

    #[test]
    fn undo_keeps_what_the_person_changed_on_our_entries() {
        // These still lead to ruscord.exe, so they cannot stay as they are.
        let pc = Pc::new();
        let record = applied(&pc);
        let mut link = shortcut::read(&pc.start_link()).unwrap();
        link.args += " --mine";
        link.icon = (r"C:\my.ico".into(), 2);
        shortcut::write(&pc.start_link(), &link).unwrap();
        let ours = pc.get(RUN_KEY, "Discord").unwrap();
        pc.set(RUN_KEY, "Discord", &format!("{ours} --mine"));
        assert_eq!(undone(&pc, &record), [""; 0]);
        let now = shortcut::read(&pc.start_link()).unwrap();
        assert_eq!((now.target, now.args.as_str()), (pc.root.launcher(), "--processStart Discord.exe --mine"));
        assert_eq!(now.icon, (PathBuf::from(r"C:\my.ico"), 2));
        assert_eq!(pc.get(RUN_KEY, "Discord").unwrap(), format!("{} --mine", pc.run_value()));
    }

    #[test]
    fn undo_frees_copies_and_moved_shortcuts() {
        // Pinning Discord after the install copies our shortcut.
        let pc = Pc::new();
        let record = applied(&pc);
        let copy = pc.places.folders[2].join("TaskBar").join("Discord (2).lnk");
        std::fs::copy(pc.start_link(), &copy).unwrap();
        let moved = pc.places.folders[1].join("a/b/c/d/e/f/g").join("Discord.lnk");
        std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
        std::fs::rename(pc.desktop_link(), &moved).unwrap();
        undone(&pc, &record);
        for l in [copy, moved] {
            let l = shortcut::read(&l).unwrap();
            assert_eq!((l.target, l.args.as_str()), (pc.root.launcher(), "--processStart Discord.exe"));
        }
        assert!(!pc.desktop_link().exists());
    }

    #[test]
    fn a_lost_record_is_made_again_without_our_own_values() {
        let pc = Pc::new();
        applied(&pc);
        let mut record = Record::default();
        assert_eq!(apply(&pc.places, &pc.root, &pc.ruscord, &mut record), [""; 0]);
        assert_eq!(record.entries.len(), 5);
        assert!(!format!("{record:?}").contains("ruscord.exe"), "{record:?}");
        assert_eq!(undone(&pc, &record), [""; 0]);
        assert_eq!(pc.get(RUN_KEY, "Discord").unwrap(), pc.run_value().replace("Update.exe", "Discord.exe"));
        assert_eq!(pc.get(LINKS_KEY, "").unwrap(), pc.links_value());
        assert_eq!(shortcut::read(&pc.pinned_link()).unwrap().target, pc.root.launcher());
    }

    #[test]
    fn missing_autostart_stays_missing() {
        let pc = Pc::new();
        reg::delete_value(&pc.places.key(RUN_KEY), "Discord").unwrap();
        let mut record = Record::default();
        assert_eq!(apply(&pc.places, &pc.root, &pc.ruscord, &mut record).len(), 4);
        assert_eq!(pc.get(RUN_KEY, "Discord"), None);
        undone(&pc, &record);
        assert_eq!(pc.get(RUN_KEY, "Discord"), None);

        // Turned off in Discord after the install.
        let pc = Pc::new();
        let mut record = applied(&pc);
        reg::delete_value(&pc.places.key(RUN_KEY), "Discord").unwrap();
        apply(&pc.places, &pc.root, &pc.ruscord, &mut record);
        undone(&pc, &record);
        assert_eq!(pc.get(RUN_KEY, "Discord"), None);
    }

    #[test]
    fn other_programs_and_the_way_around_ruscord_are_not_taken_over() {
        let pc = Pc::new();
        let without = pc.places.folders[0].join("Programs").join(format!("{WITHOUT}.lnk"));
        let link = Link { target: pc.root.launcher(), args: WITHOUT_ARGS.into(), dir: pc.root.dir.clone(), icon: (PathBuf::new(), 0) };
        shortcut::write(&without, &link).unwrap();
        pc.set(LINKS_KEY, "", "\"C:\\other client\\Discord.exe\" \"%1\"");
        pc.set(RUN_KEY, "Discord", "\"C:\\Discord PTB\\Update.exe\" --processStart Discord.exe");
        let mut record = Record::default();
        assert_eq!(apply(&pc.places, &pc.root, &pc.ruscord, &mut record).len(), 3);
        assert_eq!(shortcut::read(&without).unwrap(), link);
        assert_eq!(pc.get(LINKS_KEY, "").unwrap(), "\"C:\\other client\\Discord.exe\" \"%1\"");
        assert!(pc.get(RUN_KEY, "Discord").unwrap().starts_with("\"C:\\Discord PTB\\"));
    }

    /// So it was on the first PC: the taskbar held a copy of the way around,
    /// and a click on Discord's icon went past Ruscord.
    #[test]
    fn a_pinned_way_around_opens_discord_with_ruscord() {
        let pc = Pc::new();
        let pinned = pc.pinned_link().with_file_name(format!("{WITHOUT}.lnk"));
        std::fs::remove_file(pc.pinned_link()).unwrap();
        for args in ["", WITHOUT_ARGS] {
            let link = Link { target: pc.root.launcher(), args: args.into(), dir: pc.root.dir.clone(), icon: (pc.root.launcher(), 0) };
            shortcut::write(&pinned, &link).unwrap();
            shortcut::set_app(&pinned, WITHOUT_APP, false).unwrap();
            let mut record = Record::default();
            assert_eq!(apply(&pc.places, &pc.root, &pc.ruscord, &mut record).len(), 5);
            let now = shortcut::read(&pinned).unwrap();
            assert_eq!((now.target, now.args.as_str()), (pc.ruscord.clone(), "start --"));
            assert_eq!(shortcut::tests::app(&pinned), DISCORD_APP);
            assert!(shortcut::can_be_pinned(&pinned), "or the taskbar could drop it");
            assert_eq!(undone(&pc, &record), [""; 0]);
            assert_eq!(shortcut::read(&pinned).unwrap(), link);
        }
        // From the first Ruscord, and copied to the desktop.
        let copy = pc.places.folders[1].join(format!("{WITHOUT}.lnk"));
        let link = Link { target: pc.root.launcher(), args: String::new(), dir: pc.root.dir.clone(), icon: (PathBuf::new(), 0) };
        shortcut::write(&copy, &link).unwrap();
        apply(&pc.places, &pc.root, &pc.ruscord, &mut Record::default());
        assert_eq!(shortcut::read(&copy).unwrap().target, pc.ruscord);
    }

    #[test]
    fn run_value_round_trips_non_ascii() {
        let pc = Pc::new();
        let key = pc.places.key(RUN_KEY);
        // Without quotes, and with a variable in it.
        for was in [
            Text { text: format!("{} --processStart Discord.exe", pc.root.dir.join("Update.exe").display()), expand: false },
            Text { text: format!("{} \"%RUSCORD_ä%\"", pc.run_value()), expand: true },
        ] {
            reg::set(&key, "Discord", &was).unwrap();
            let mut record = Record::default();
            apply(&pc.places, &pc.root, &pc.ruscord, &mut record);
            let ours = reg::get(&key, "Discord").unwrap().unwrap();
            assert!(ours.text.starts_with(&format!("\"{}\" start", pc.ruscord.display())) && ours.expand == was.expand, "{ours:?}");
            record.save(&pc.home).unwrap();
            assert_eq!(undone(&pc, &Record::load(&pc.home).unwrap().unwrap()), [""; 0]);
            assert_eq!(reg::get(&key, "Discord").unwrap(), Some(was));
        }
        assert_ne!(reg::get(&key, "Discord").unwrap(), Some(text("")));
    }

    #[test]
    fn record_survives_interrupted_write() {
        let pc = Pc::new();
        assert_eq!(Record::load(&pc.home), Ok(None));
        let record = applied(&pc);
        record.save(&pc.home).unwrap();
        // Stopped halfway through the next write.
        std::fs::write(pc.home.join("install.json.new"), b"{\"version\":1,\"ent").unwrap();
        assert_eq!(Record::load(&pc.home).unwrap().as_ref(), Some(&record));
        record.save(&pc.home).unwrap();
        assert!(!pc.home.join("install.json.new").exists());
        // The new file cannot be written at all.
        std::fs::create_dir(pc.home.join("install.json.new")).unwrap();
        assert!(Record::default().save(&pc.home).is_err());
        assert_eq!(Record::load(&pc.home).unwrap(), Some(record));
    }

    #[test]
    fn an_unreadable_record_is_no_empty_record() {
        let pc = Pc::new();
        std::fs::create_dir_all(&pc.home).unwrap();
        let file = pc.home.join("install.json");
        std::fs::write(&file, b"{}").unwrap();
        {
            let _lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap();
            assert!(Record::load(&pc.home).is_err(), "in use, so nothing may be overwritten");
        }
        std::fs::write(&file, b"damaged").unwrap();
        assert_eq!(Record::load(&pc.home), Ok(None));
        assert_eq!(std::fs::read(pc.home.join("install.json.bad")).unwrap(), b"damaged");
    }

    #[test]
    fn nothing_is_changed_unless_the_originals_are_saved() {
        let pc = Pc::new();
        std::fs::create_dir_all(pc.home.join("install.json.new")).unwrap();
        let before = pc.state();
        assert!(take_over(&pc.places, &pc.root, &pc.ruscord, &pc.home).is_err());
        assert_eq!(pc.state(), before);
        std::fs::remove_dir(pc.home.join("install.json.new")).unwrap();
        assert_eq!(take_over(&pc.places, &pc.root, &pc.ruscord, &pc.home).unwrap().len(), 5);
        assert_eq!(missed(&pc.places, &pc.root, &pc.ruscord), [""; 0]);
        let saved = Record::load(&pc.home).unwrap().unwrap();
        assert_eq!((saved.version, saved.entries.len()), (1, 5));
    }

    #[test]
    fn a_shortcut_in_use_is_reported_and_not_forgotten() {
        let pc = Pc::new();
        let record = applied(&pc);
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(pc.desktop_link()).unwrap();
        let kept = give_back(&pc.places, &pc.ruscord, &record);
        assert_eq!((kept.changed.len(), kept.failed.len()), (0, 1), "{kept:?}");
        drop(lock);
        assert_eq!(give_back(&pc.places, &pc.ruscord, &record), Kept::default());
    }

    #[test]
    fn a_failed_restore_is_reported() {
        let pc = Pc::new();
        let record = applied(&pc);
        let set_read_only = |on: bool| {
            let mut p = std::fs::metadata(pc.desktop_link()).unwrap().permissions();
            p.set_readonly(on);
            std::fs::set_permissions(pc.desktop_link(), p).unwrap();
        };
        set_read_only(true);
        let left = undone(&pc, &record);
        set_read_only(false);
        assert_eq!(left.len(), 1, "{left:?}");
        assert_eq!(undone(&pc, &record), [""; 0], "trying again works");
        assert_eq!(shortcut::read(&pc.desktop_link()).unwrap().target, pc.root.dir.join("Update.exe"));
    }
}
