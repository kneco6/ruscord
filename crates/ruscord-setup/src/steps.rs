//! Install, repair, uninstall, and the check that it works.

use std::cmp::Ordering;
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ruscord_launcher::cache;
use ruscord_launcher::discord::DiscordRoot;
use ruscord_launcher::hook::{KEEP, WITHOUT_ARGS};
use ruscord_launcher::procs::{close_running, electron_running};
use ruscord_launcher::winver::file_version;
use ruscord_scan::status::Status;

use crate::checks::{self, Problem};
use crate::reg::{self, Text};
use crate::shortcut::{self, Link};
use crate::takeover::{self, Lock, Places, Record, RUN_KEY, WITHOUT, WITHOUT_APP};
use crate::view::INSTALLER;

/// Where Ruscord goes.
#[derive(Clone, Debug)]
pub struct Target {
    pub program: PathBuf,
    pub home: PathBuf,
    pub places: Places,
    /// Discord's folder, whether Discord is there or not.
    pub discord: PathBuf,
}

impl Target {
    pub fn real() -> Target {
        let local = std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from);
        Target {
            program: local.join("Programs").join("Ruscord"),
            home: cache::home(),
            places: Places::real(),
            discord: local.join("Discord"),
        }
    }

    pub(crate) fn ruscord(&self) -> PathBuf {
        self.program.join("ruscord.exe")
    }

    fn without(&self) -> PathBuf {
        let menu = self.places.folders.first().cloned().unwrap_or_default();
        let programs = menu.join("Programs");
        let folder = if programs.is_dir() { programs } else { menu };
        folder.join(format!("{WITHOUT}.lnk"))
    }
}

const FILES: [&str; 3] = ["ruscord.exe", "ruscord.dll", "RuscordInstaller.exe"];
const APPS_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Ruscord";
/// Starts Ruscord at sign-in, whatever became of Discord's own entries.
const SIGN_IN: &str = "Ruscord";
const ONCE_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
/// Longer than a running `ruscord.exe` needs to look after the shortcuts.
const LOCK_WAIT: Duration = Duration::from_secs(10);
const ONCE_NAME: &str = "RuscordCleanup";

/// Where the files to install come from.
pub trait Files {
    fn bytes(&self, name: &str) -> Option<Cow<'_, [u8]>>;
}

/// The installer brings them in itself. Whatever lies beside it in Downloads
/// could be anyone's.
pub struct Inside {
    pub exe: &'static [u8],
    pub dll: &'static [u8],
}

impl Files for Inside {
    fn bytes(&self, name: &str) -> Option<Cow<'_, [u8]>> {
        let own = match name {
            "ruscord.exe" => self.exe,
            "ruscord.dll" => self.dll,
            _ => return std::fs::read(std::env::current_exe().ok()?).ok().map(Cow::Owned),
        };
        // Built without them, see build.rs.
        (!own.is_empty()).then_some(Cow::Borrowed(own))
    }
}

fn io(what: impl std::fmt::Display) -> Problem {
    Problem::Io(what.to_string())
}

fn at<E: std::fmt::Display>(path: &Path) -> impl Fn(E) -> Problem + '_ {
    move |e| io(format!("{}: {e}", path.display()))
}

/// Windows' "contains a virus" and "was removed because of one".
const VIRUS: [i32; 2] = [225, 226];

/// `at` for a program file `f` that this installer has just written: if it is
/// gone, someone took it.
fn at_program<'a>(f: &'a str, path: &'a Path) -> impl Fn(std::io::Error) -> Problem + 'a {
    move |e| match e.raw_os_error() {
        Some(n) if VIRUS.contains(&n) => Problem::Blocked(f.into()),
        _ if e.kind() == std::io::ErrorKind::NotFound && path.parent().is_some_and(Path::exists) => Problem::Blocked(f.into()),
        _ => at(path)(e),
    }
}

/// Whether what Ruscord needs to run can still be opened.
fn all_there(t: &Target) -> Result<(), Problem> {
    ["ruscord.exe", "ruscord.dll"].iter().try_for_each(|f| {
        let file = t.program.join(f);
        std::fs::File::open(&file).map(|_| ()).map_err(at_program(f, &file))
    })
}

/// True as well for an install that has lost files, and for an uninstall that
/// was cut short, so that both can be repaired and uninstalled.
pub fn installed(t: &Target) -> bool {
    let listed = || matches!(reg::get(&t.places.key(APPS_KEY), "UninstallString"), Ok(Some(_)));
    t.ruscord().is_file() || t.home.join("install.json").is_file() || listed()
}

/// Takes back what a failed install did, last step first. A step returns
/// false if the ones before it must stay.
#[derive(Default)]
struct Rollback(Vec<Box<dyn FnOnce() -> bool>>);

impl Rollback {
    fn add(&mut self, step: impl FnOnce() -> bool + 'static) {
        self.0.push(Box::new(step));
    }

    fn run(mut self) {
        while let Some(step) = self.0.pop() {
            if !step() {
                return;
            }
        }
    }
}

/// Copies the files from `source` and takes over Discord's start. Returns
/// what it did. If it fails, everything is as it was before.
pub fn install(source: &dyn Files, root: &DiscordRoot, t: &Target) -> Result<Vec<String>, Problem> {
    let had_home = t.home.exists();
    let result = Lock::take(&t.home, LOCK_WAIT).map_err(io).and_then(|_lock| {
        let mut back = Rollback::default();
        let result = set_up(source, root, t, &mut back);
        if result.is_err() {
            back.run();
        }
        result
    });
    if result.is_err() && !had_home {
        let _ = std::fs::remove_dir(&t.home);
    }
    if let (Ok(_), Some(p)) = (&result, root.phoenix()) {
        // Takes seconds, which the first start then doesn't have to spend. If
        // it fails, that start finds out why.
        let _ = cache::cached_report_in(&t.home, &p.exe, file_version(&p.exe));
    }
    result
}

/// Like `install`, and gives Ruscord another try after a crash. Returns what
/// was wrong.
pub fn repair(source: &dyn Files, root: &DiscordRoot, t: &Target) -> Result<Vec<String>, Problem> {
    let mut fixed = install(source, root, t)?;
    let guard = t.home.join("guard");
    let any = std::fs::read_dir(&guard).is_ok_and(|mut d| d.any(|e| e.is_ok_and(|e| e.path().extension().is_some_and(|x| x == "off"))));
    if guard.exists() {
        std::fs::remove_dir_all(&guard).map_err(at(&guard))?;
    }
    if any {
        fixed.push("Ruscord was off after a crash".into());
    }
    Ok(fixed)
}

/// The takeover comes last: once Discord's shortcuts lead to Ruscord, the way
/// around it and the way to remove it are there already.
fn set_up(source: &dyn Files, root: &DiscordRoot, t: &Target, back: &mut Rollback) -> Result<Vec<String>, Problem> {
    let mut done = copy_files(source, t, back)?;
    let new_files = !done.is_empty();

    let without = t.without();
    let link = Link { target: root.launcher(), args: WITHOUT_ARGS.into(), dir: root.dir.clone(), icon: (root.launcher(), 0) };
    let old = shortcut::read(&without).ok();
    if old.as_ref() != Some(&link) || shortcut::can_be_pinned(&without) {
        // One that cannot be read is no use to anyone.
        if old.is_none() && without.exists() {
            std::fs::remove_file(&without).map_err(at(&without))?;
        }
        let path = without.clone();
        back.add(move || {
            let _ = match &old {
                Some(old) => shortcut::write(&path, old),
                None => std::fs::remove_file(&path).map_err(|e| e.to_string()),
            };
            true
        });
        shortcut::write(&without, &link).map_err(io)?;
        shortcut::set_app(&without, WITHOUT_APP, false).map_err(io)?;
        done.push(format!("Start menu entry {WITHOUT}"));
    }

    if add_to_apps(t, back)? {
        done.push("Entry in Windows' installed apps".into());
    }

    let run = t.places.key(RUN_KEY);
    let old = reg::get(&run, SIGN_IN).map_err(io)?;
    if at_sign_in(t).map_err(io)? {
        back.add(move || {
            let _ = match &old {
                Some(old) => reg::set(&run, SIGN_IN, old),
                None => reg::delete_value(&run, SIGN_IN),
            };
            true
        });
        done.push("Start of Ruscord when you sign in".into());
    }

    let before = Record::load(&t.home).map_err(io)?;
    if before.is_none() {
        let t = t.clone();
        back.add(move || {
            let record = Record::load(&t.home).ok().flatten().unwrap_or_default();
            // Whatever still leads to ruscord.exe needs it to stay.
            takeover::give_back(&t.places, &t.ruscord(), &record).failed.is_empty() && Record::delete(&t.home).is_ok()
        });
    }
    done.extend(takeover::take_over(&t.places, root, &t.ruscord(), &t.home).map_err(io)?);
    let missed = takeover::missed(&t.places, root, &t.ruscord());
    if !missed.is_empty() {
        return Err(io(format!("Couldn't change: {}. It may be write-protected or in use.", missed.join(", "))));
    }
    // Last, because this is not taken back: if the install fails, the files are
    // again those that the update left.
    if !is_newer(t) {
        ruscord_update::installer_was_here(&t.home).map_err(io)?;
    }
    // An old `ruscord.exe` may still look after things, each in its way. Only
    // while no Discord runs, or one that crashes would not be started again.
    if new_files && root.running().is_empty() {
        let _ = close_running(&t.program);
    }
    // Only now is the old version not needed any more.
    for f in FILES {
        clear_old(&t.program.join(f));
    }
    Ok(done)
}

/// False if it was there already. If the person switched it off in Windows'
/// settings, that is stored elsewhere and stays so.
fn at_sign_in(t: &Target) -> Result<bool, String> {
    let key = t.places.key(RUN_KEY);
    let value = Text { text: format!("\"{}\" {KEEP}", t.ruscord().display()), expand: false };
    if reg::get(&key, SIGN_IN)?.is_some_and(|now| now.text == value.text) {
        return Ok(false);
    }
    reg::set(&key, SIGN_IN, &value).map(|_| true)
}

const OLD_INSTALLER: &str = "This installer is older than your Ruscord. Download the current one and run that instead.";

/// The version of the installed program. Read from the file itself: Ruscord's
/// own updates and the way back from one replace nothing else.
pub fn version(t: &Target) -> Option<String> {
    file_version(&t.ruscord()).filter(|v| !v.is_empty())
}

/// The installed Ruscord against this installer. `Greater` only with both its
/// files there: half of it is replaced like any other.
pub fn compared(t: &Target) -> Option<Ordering> {
    let numbers = |v: &str| v.split(' ').next()?.split('.').map(|n| n.parse::<u32>().ok()).collect::<Option<Vec<_>>>();
    let order = numbers(&version(t)?)?.cmp(&numbers(INSTALLER)?);
    (order != Ordering::Greater || t.program.join("ruscord.dll").is_file()).then_some(order)
}

/// Whether a Ruscord above this version is there, with both its files.
fn is_newer(t: &Target) -> bool {
    compared(t) == Some(Ordering::Greater)
}

/// Copies every file under a new name first, so that a full disk or a broken
/// download is noticed before anything is replaced.
fn copy_files(source: &dyn Files, t: &Target, back: &mut Rollback) -> Result<Vec<String>, Problem> {
    let mut files = Vec::new();
    for f in FILES {
        files.push((f, source.bytes(f).ok_or_else(|| io(format!("{f} is missing. Download Ruscord again.")))?));
    }
    // An update brings no new installer. The old one must not undo it.
    if is_newer(t) {
        files.retain(|(f, _)| !t.program.join(f).exists());
    }
    if !t.program.exists() {
        std::fs::create_dir_all(&t.program).map_err(at(&t.program))?;
        let program = t.program.clone();
        back.add(move || std::fs::remove_dir(program).is_ok());
    }
    let mut new = Vec::new();
    for (f, bytes) in files {
        let to = t.program.join(f);
        if std::fs::read(&to).is_ok_and(|old| old == *bytes) {
            continue;
        }
        let part = with_suffix(&to, "new");
        let gone = part.clone();
        back.add(move || {
            let _ = std::fs::remove_file(gone);
            true
        });
        std::fs::write(&part, bytes).map_err(at_program(f, &part))?;
        new.push((f, part, to));
    }
    for (f, part, to) in &new {
        // A file in use cannot be replaced, but it can be renamed.
        let old = to.exists().then(|| free_old(to));
        if let Some(old) = &old {
            std::fs::rename(to, old).map_err(at(to))?;
        }
        let place = to.clone();
        back.add(move || {
            let _ = std::fs::remove_file(&place);
            old.is_none_or(|old| std::fs::rename(old, &place).is_ok())
        });
        std::fs::rename(part, to).map_err(at_program(f, to))?;
    }
    all_there(t)?;
    Ok(new.iter().map(|(f, ..)| format!("Program file {f}")).collect())
}

fn with_suffix(file: &Path, suffix: &str) -> PathBuf {
    let mut name = file.file_name().unwrap_or_default().to_owned();
    name.push(format!(".{suffix}"));
    file.with_file_name(name)
}

/// A name for the file that is being replaced. An earlier one can still be in
/// use by a running program.
fn free_old(file: &Path) -> PathBuf {
    let names = (0..).map(|n| with_suffix(file, &if n == 0 { "old".into() } else { format!("old{n}") }));
    names.into_iter().find(|p| !p.exists() || std::fs::remove_file(p).is_ok()).expect("endless")
}

fn clear_old(file: &Path) {
    let start = format!("{}.old", file.file_name().unwrap_or_default().to_string_lossy());
    for e in std::fs::read_dir(file.parent().unwrap_or(file)).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with(&start) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Lists Ruscord in Windows' installed apps. False if it was there already.
fn add_to_apps(t: &Target, back: &mut Rollback) -> Result<bool, Problem> {
    let key = t.places.key(APPS_KEY);
    let installer = t.program.join("RuscordInstaller.exe").display().to_string();
    let values = [
        ("DisplayName", "Ruscord".into()),
        ("DisplayVersion", env!("CARGO_PKG_VERSION").into()),
        ("Publisher", "Ruscord".into()),
        ("DisplayIcon", installer.clone()),
        ("InstallLocation", t.program.display().to_string()),
        ("UninstallString", format!("\"{installer}\" --uninstall")),
    ];
    let get = |name: &str| reg::get(&key, name).ok().flatten().map(|v| v.text);
    if values.iter().all(|(name, text)| get(name).as_ref() == Some(text)) {
        return Ok(false);
    }
    if get("UninstallString").is_none() {
        let key = key.clone();
        back.add(move || {
            let _ = reg::delete_key(&key);
            true
        });
    }
    for (name, text) in values {
        reg::set(&key, name, &Text { text, expand: false }).map_err(io)?;
    }
    for name in ["NoModify", "NoRepair"] {
        reg::set_number(&key, name, 1).map_err(io)?;
    }
    Ok(true)
}

/// What the person answered before uninstalling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Agreed {
    pub quit_discord: bool,
    /// Plugin choices, DM categories, and what plugins noted.
    pub keep_settings: bool,
}

/// Phoenix runs, so uninstalling has to quit it: Ruscord may be in it. The
/// Electron client never has Ruscord in it, and is never closed.
pub fn discord_in_the_way(root: Option<&DiscordRoot>) -> bool {
    root.is_some_and(|r| {
        let electron = electron_running(&r.dir.join("phoenix"));
        r.running().iter().any(|pid| !electron.contains(pid))
    })
}

fn quit_phoenix(root: &DiscordRoot) -> Result<(), Problem> {
    for e in std::fs::read_dir(&root.dir).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().to_lowercase().starts_with("phoenix-") {
            close_running(&e.path()).map_err(|_| Problem::DiscordRunning)?;
        }
    }
    Ok(())
}

/// Gives Discord's start back and removes Ruscord. Returns what it left alone
/// or behind, for the person to read.
///
/// Nothing is removed if Phoenix runs and may not be quit, or if an entry
/// cannot be given back: it would lead nowhere. Works without Discord.
pub fn uninstall(t: &Target, agreed: Agreed) -> Result<Vec<String>, Problem> {
    uninstall_from(t, DiscordRoot::find(), agreed)
}

pub(crate) fn uninstall_from(t: &Target, root: Option<DiscordRoot>, agreed: Agreed) -> Result<Vec<String>, Problem> {
    if discord_in_the_way(root.as_ref()) && !agreed.quit_discord {
        return Err(Problem::DiscordRunning);
    }
    let lock = Lock::take(&t.home, LOCK_WAIT).map_err(io)?;
    let mut record = Record::load(&t.home).map_err(io)?.unwrap_or_default();
    // First our own ruscord.exe: it would take the quitting for a crash, and
    // start Discord again. While the lock is held it is not changing anything.
    let _ = close_running(&t.program);
    if let Some(root) = &root {
        // Another look: it may have been started since.
        if discord_in_the_way(Some(root)) && !agreed.quit_discord {
            return Err(Problem::DiscordRunning);
        }
        quit_phoenix(root)?;
    }
    // Without it, entries that are not in the record would stay.
    record.root = record.root.or(Some(root.map_or_else(|| t.discord.clone(), |r| r.dir)));
    let kept = takeover::give_back(&t.places, &t.ruscord(), &record);
    if !kept.failed.is_empty() {
        let what = kept.failed.join(", ");
        return Err(io(format!("Couldn't restore: {what}. It may be write-protected or in use. Ruscord is still installed.")));
    }
    let mut left: Vec<String> = kept.changed.iter().map(|e| format!("{e} was changed since, so it stays as it is")).collect();
    // From here on a running ruscord.exe takes nothing over any more.
    Record::delete(&t.home).map_err(io)?;

    let mut stays = |path: &Path| left.push(format!("{} is still there", path.display()));
    let without = t.without();
    if without.exists() && std::fs::remove_file(&without).is_err() {
        stays(&without);
    }
    // Before the program that it starts.
    reg::delete_value(&t.places.key(RUN_KEY), SIGN_IN).map_err(io)?;
    remove_program(t, &mut stays)?;

    for e in std::fs::read_dir(&t.home).into_iter().flatten().flatten() {
        let (path, name) = (e.path(), e.file_name().to_string_lossy().to_lowercase());
        let gone = match name.as_str() {
            "cache" | "logs" | "guard" | "update" => std::fs::remove_dir_all(&path).is_ok(),
            // Custom plugins are the person's own. What only Ruscord put there
            // goes.
            "plugins" => agreed.keep_settings || only_the_readme(&path),
            "install.lock" => true,
            _ if name.starts_with("status.") => std::fs::remove_file(&path).is_ok(),
            _ if is_settings(&name) => agreed.keep_settings || std::fs::remove_file(&path).is_ok(),
            _ => false,
        };
        if !gone {
            stays(&path);
        }
    }
    // Last: as long as this is there, uninstalling can go on.
    reg::delete_key(&t.places.key(APPS_KEY)).map_err(io)?;
    drop(lock);
    let _ = std::fs::remove_dir(&t.home);
    Ok(left)
}

/// Removes the folder of the custom plugins if there are none.
fn only_the_readme(folder: &Path) -> bool {
    const README: &str = "README.txt";
    let others = std::fs::read_dir(folder).map(|all| all.flatten().any(|e| e.file_name() != README));
    if !matches!(others, Ok(false)) {
        return false;
    }
    let _ = std::fs::remove_file(folder.join(README));
    std::fs::remove_dir(folder).is_ok()
}

/// Files of the person in Ruscord's data folder, with their `.bad` and `.new`
/// copies. A plugin that keeps a new kind of file has to be added here.
pub(crate) fn is_settings(name: &str) -> bool {
    name.starts_with("ruscord.json")
        || name.starts_with("dm-categories.json")
        || name.starts_with("volume-boost.json")
        || name.starts_with("friends.json")
        || name.starts_with("collapsible-ui.json")
        || (name.starts_with("connections-") && name.contains(".json"))
}

/// The programs, and the texts that an update brings with them; also as a new or
/// replaced file of an update.
fn is_of_program(name: &str) -> bool {
    let is = |text: &str| name.strip_prefix(text).is_some_and(|rest| rest.is_empty() || rest == ".new" || rest.starts_with(".old"));
    name.starts_with("ruscord") || is("license") || is("credits.md") || is("allow-in-defender.ps1")
}

/// Removes Ruscord's files. One that is in use is moved out of the way and
/// deleted at the next sign-in. The program folder itself is gone at once, so
/// that this can never hit a Ruscord installed again before then.
///
/// If one cannot even be moved, the installer stays too, to try again.
fn remove_program(t: &Target, stays: &mut impl FnMut(&Path)) -> Result<(), Problem> {
    let trash = t.program.with_file_name("Ruscord-removed");
    let _ = std::fs::remove_dir_all(&trash);
    // A folder that some program is in cannot be removed.
    if std::env::current_dir().is_ok_and(|d| d.starts_with(&t.program)) {
        let _ = std::env::set_current_dir(std::env::temp_dir());
    }
    let mut files: Vec<_> = std::fs::read_dir(&t.program).into_iter().flatten().flatten().map(|e| e.path()).collect();
    let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    files.sort_by_key(|p| name(p).starts_with("ruscordinstaller"));
    for path in files {
        let removed = || if path.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
        if !is_of_program(&name(&path)) {
            stays(&path);
        } else if removed().is_err() && move_into(&path, &trash).is_err() {
            let what = path.display();
            return Err(io(format!("Couldn't remove {what}. It may be in use. Discord starts as it did before; click Uninstall again for the rest.")));
        }
    }
    let _ = std::fs::remove_dir(&t.program);

    let once = t.places.key(ONCE_KEY);
    if trash.exists() {
        let text = format!("cmd.exe /d /c rd /s /q \"{}\"", trash.display());
        if reg::set(&once, ONCE_NAME, &Text { text, expand: false }).is_err() {
            stays(&trash);
        }
    } else {
        let _ = reg::delete_value(&once, ONCE_NAME);
    }
    Ok(())
}

fn move_into(file: &Path, folder: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let free = (0..).map(|n| folder.join(format!("{n}-{name}"))).find(|p| !p.exists()).expect("endless");
    std::fs::rename(file, free)
}

/// Takes over again what Discord has reset. For `ruscord.exe`, while Discord
/// runs. Does nothing if Ruscord isn't installed (any more), or if the
/// installer is at work: this must not wait, and comes again in a minute.
pub fn keep(t: &Target, root: &DiscordRoot) -> Result<Vec<String>, String> {
    if !is_in_place(t) {
        return Ok(Vec::new());
    }
    let Ok(_lock) = Lock::take(&t.home, Duration::ZERO) else { return Ok(Vec::new()) };
    // An uninstall may have finished while this waited.
    if !is_in_place(t) {
        return Ok(Vec::new());
    }
    let mut again = takeover::take_over(&t.places, root, &t.ruscord(), &t.home)?;
    if at_sign_in(t)? {
        again.push("Start of Ruscord when you sign in".into());
    }
    Ok(again)
}

/// Whether Ruscord is installed as far as `ruscord.exe` is concerned.
pub(crate) fn is_in_place(t: &Target) -> bool {
    t.home.join("install.json").is_file() && t.ruscord().is_file()
}

/// Starts Discord the way its shortcuts now do, and waits up to 30 seconds
/// for Ruscord to report that it works in it.
pub fn verify(t: &Target, root: &DiscordRoot) -> Result<(), Problem> {
    let log_from = std::fs::metadata(log_file(&t.home)).map_or(0, |m| m.len());
    // The report to wait for is a new one.
    let old = Status::file(&t.home);
    if old.exists() {
        std::fs::remove_file(&old).map_err(at(&old))?;
    }
    let mut start = std::process::Command::new(t.ruscord());
    start.args(["start", "--"]).current_dir(&t.program);
    if t.home != cache::home() {
        start.env("RUSCORD_HOME", &t.home);
    }
    all_there(t)?;
    let mut child = start.spawn().map_err(|e| match at_program("ruscord.exe", &t.ruscord())(e) {
        Problem::Io(why) => Problem::DidNotLoad(why),
        blocked => blocked,
    })?;
    let result = wait_for_report(&t.home, log_from, Duration::from_secs(30), || {
        matches!(child.try_wait(), Ok(Some(_))) || !reason_in_log(&t.home, log_from).is_empty()
    });
    match result {
        Err(Problem::DidNotLoad(why)) => {
            // Some are only looked at, and taken, once they run.
            all_there(t)?;
            if VIRUS.iter().any(|n| why.contains(&format!("(os error {n})"))) {
                return Err(Problem::Blocked("ruscord.dll".into()));
            }
            let unsupported = root.phoenix().and_then(|p| checks::unsupported(&p, &t.home));
            let why = if is_newer(t) { format!("{why} {OLD_INSTALLER}").trim_start().into() } else { why };
            Err(unsupported.map_or(Problem::DidNotLoad(why), Problem::Unsupported))
        }
        other => other,
    }
}

pub(crate) fn log_file(home: &Path) -> PathBuf {
    home.join("logs").join("ruscord.log")
}

/// `ended`: `ruscord.exe` is gone or has started Discord without Ruscord, so
/// no report will come. `log_from` is where the log ended before.
pub(crate) fn wait_for_report(home: &Path, log_from: u64, limit: Duration, mut ended: impl FnMut() -> bool) -> Result<(), Problem> {
    let mut end = Instant::now() + limit;
    let mut over = false;
    loop {
        if let Some(status) = Status::read(home) {
            return match status {
                Status { loaded: true, category: true, .. } => Ok(()),
                Status { loaded: true, .. } => Err(Problem::NotVisible),
                Status { reason, .. } => Err(Problem::DidNotLoad(reason.unwrap_or_default())),
            };
        }
        if Instant::now() >= end {
            return Err(Problem::DidNotLoad(reason_in_log(home, log_from)));
        }
        if !over && ended() {
            over = true;
            end = end.min(Instant::now() + Duration::from_secs(1));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Why the start program left Ruscord out, if it says so in the new lines.
fn reason_in_log(home: &Path, from: u64) -> String {
    let bytes = std::fs::read(log_file(home)).unwrap_or_default();
    // A log that got shorter was begun anew.
    let new = bytes.get(from as usize..).unwrap_or(&bytes);
    let text = String::from_utf8_lossy(new);
    text.lines().rev().find_map(|l| l.split_once("without Ruscord: ")).map(|(_, why)| why.trim().into()).unwrap_or_default()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::takeover::LINKS_KEY;
    use crate::testpc::Pc;
    use std::os::windows::fs::OpenOptionsExt;

    /// Files in a folder, which a test can change.
    impl Files for PathBuf {
        fn bytes(&self, name: &str) -> Option<Cow<'_, [u8]>> {
            std::fs::read(self.join(name)).ok().map(Cow::Owned)
        }
    }

    #[test]
    fn the_installer_brings_its_files_with_it() {
        let inside = Inside { exe: b"exe", dll: b"dll" };
        assert_eq!(inside.bytes("ruscord.exe").unwrap(), &b"exe"[..]);
        assert_eq!(inside.bytes("ruscord.dll").unwrap(), &b"dll"[..]);
        assert_eq!(inside.bytes("RuscordInstaller.exe").unwrap(), std::fs::read(std::env::current_exe().unwrap()).unwrap());

        let (pc, _, t) = ready();
        let before = pc.state();
        let e = install(&Inside { exe: b"", dll: b"" }, &pc.root, &t);
        assert_eq!(e, Err(Problem::Io("ruscord.exe is missing. Download Ruscord again.".into())));
        assert_eq!(pc.state(), before);
    }

    /// A PC, the files of a release, and where they go.
    pub fn ready() -> (Pc, PathBuf, Target) {
        let pc = Pc::new();
        let source = pc.dir.path().join("Downloads");
        std::fs::create_dir_all(&source).unwrap();
        for f in FILES {
            std::fs::write(source.join(f), format!("{f} 1")).unwrap();
        }
        let program = pc.ruscord.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        // Windows' own keys, which are always there.
        for key in [APPS_KEY.trim_end_matches("\\Ruscord"), ONCE_KEY] {
            pc.set(key, "Other", "x");
        }
        let t = Target { program, home: pc.home.clone(), places: pc.places.clone(), discord: pc.root.dir.clone() };
        (pc, source, t)
    }

    const YES: Agreed = Agreed { quit_discord: true, keep_settings: true };

    fn remove(pc: &Pc, t: &Target) -> Result<Vec<String>, Problem> {
        uninstall_from(t, Some(pc.root.clone()), YES)
    }

    fn read_only(file: &Path, on: bool) {
        let mut p = std::fs::metadata(file).unwrap().permissions();
        p.set_readonly(on);
        std::fs::set_permissions(file, p).unwrap();
    }

    #[test]
    fn install_puts_everything_in_place() {
        let (pc, source, t) = ready();
        assert!(!installed(&t));
        install(&source, &pc.root, &t).unwrap();
        assert!(installed(&t));
        for f in FILES {
            assert_eq!(std::fs::read_to_string(t.program.join(f)).unwrap(), format!("{f} 1"));
        }
        assert_eq!(std::fs::read_dir(&t.program).unwrap().count(), 3, "nothing half-done is left");
        assert_eq!(takeover::missed(&t.places, &pc.root, &t.ruscord()), [""; 0]);
        let around = pc.places.folders[0].join("Programs").join("Discord (without Ruscord).lnk");
        let around = shortcut::read(&around).unwrap();
        assert_eq!((around.target, around.args.as_str()), (pc.root.launcher(), WITHOUT_ARGS));
        assert_eq!(shortcut::tests::app(&t.without()), WITHOUT_APP);
        // Only that one: Windows once pinned it in place of Discord's.
        assert!(!shortcut::can_be_pinned(&t.without()));
        for link in shortcut::find(&pc.places.folders, shortcut::DEPTH, |l| l.target == t.ruscord()) {
            assert!(shortcut::can_be_pinned(&link.0), "{link:?}");
        }
        // From a Ruscord that didn't say so yet.
        shortcut::set_app(&t.without(), WITHOUT_APP, true).unwrap();
        repair(&source, &pc.root, &t).unwrap();
        assert!(!shortcut::can_be_pinned(&t.without()));
        assert_eq!(pc.get(APPS_KEY, "DisplayName").unwrap(), "Ruscord");
        let installer = t.program.join("RuscordInstaller.exe");
        assert_eq!(pc.get(APPS_KEY, "UninstallString").unwrap(), format!("\"{}\" --uninstall", installer.display()));
    }

    /// The first Ruscord is still running, and its files are replaced.
    #[test]
    fn an_older_ruscord_that_runs_is_ended_by_a_new_one() {
        let (pc, source, t) = ready();
        install(&source, &pc.root, &t).unwrap();
        let mut old = running(&t.ruscord());
        // Or its version, which is that of Windows, would make it the newer one.
        std::fs::remove_file(t.program.join("ruscord.dll")).unwrap();
        // As the first Ruscord left it.
        let link = Link { target: pc.root.launcher(), args: String::new(), dir: pc.root.dir.clone(), icon: (pc.root.launcher(), 0) };
        shortcut::write(&t.without(), &link).unwrap();
        let pinned = pc.pinned_link().with_file_name(format!("{WITHOUT}.lnk"));
        std::fs::rename(pc.pinned_link(), &pinned).unwrap();
        shortcut::write(&pinned, &link).unwrap();

        let done = repair(&source, &pc.root, &t).unwrap();
        assert!(old.try_wait().unwrap().is_some(), "it has ended");
        assert_eq!(shortcut::read(&t.without()).unwrap().args, WITHOUT_ARGS);
        assert_eq!(shortcut::read(&pinned).unwrap().target, t.ruscord(), "{done:?}");
        assert_eq!(std::fs::read_dir(&t.program).unwrap().count(), 3, "nothing old is left");
        assert_eq!(shortcut::tests::app(&pinned), takeover::DISCORD_APP);
        // The same files again end nobody.
        std::fs::copy(r"C:\Windows\System32\PING.EXE", source.join("ruscord.exe")).unwrap();
        install(&source, &pc.root, &t).unwrap();
        std::fs::remove_file(t.ruscord()).unwrap();
        let mut new = running(&t.ruscord());
        repair(&source, &pc.root, &t).unwrap();
        assert!(new.try_wait().unwrap().is_none());
        // But an uninstall does.
        remove(&pc, &t).unwrap();
        assert!(new.try_wait().unwrap().is_some());
        assert!(!t.program.exists() && !t.without().exists());
        // The pin stays, and opens Discord.
        assert_eq!(shortcut::read(&pinned).unwrap(), link);
    }

    #[test]
    fn install_then_uninstall_leaves_nothing() {
        let (pc, source, t) = ready();
        let before = pc.state();
        install(&source, &pc.root, &t).unwrap();
        // What a used Ruscord leaves behind.
        for f in ["cache/2.0.1.json", "logs/ruscord.log", "guard/dll-2.0.1.off", "status.json", "status.phoenix", "status.7.tmp"] {
            std::fs::create_dir_all(t.home.join(f).parent().unwrap()).unwrap();
            std::fs::write(t.home.join(f), "x").unwrap();
        }
        assert_eq!(remove(&pc, &t).unwrap(), [""; 0]);
        assert_eq!(pc.state(), before);
        assert!(!installed(&t));
        assert_eq!(remove(&pc, &t).unwrap(), [""; 0], "a second time does no harm");
        assert_eq!(pc.state(), before);
    }

    #[test]
    fn failed_install_is_rolled_back() {
        let (pc, source, t) = ready();
        read_only(&pc.pinned_link(), true);
        let before = pc.state();
        let e = install(&source, &pc.root, &t).unwrap_err();
        let after = pc.state();
        read_only(&pc.pinned_link(), false);
        assert!(matches!(&e, Problem::Io(m) if m.contains(&pc.pinned_link().display().to_string())), "{e:?}");
        assert_eq!(after, before);
    }

    #[test]
    fn failed_repair_keeps_what_worked() {
        let (pc, source, t) = ready();
        install(&source, &pc.root, &t).unwrap();
        std::fs::write(source.join("ruscord.dll"), "ruscord.dll 2").unwrap();
        std::fs::write(source.join("ruscord.exe"), "ruscord.exe 2").unwrap();
        let before = pc.state();
        // In use, so it can neither be replaced nor moved.
        let lock = std::fs::OpenOptions::new().read(true).share_mode(1).open(t.program.join("ruscord.dll")).unwrap();
        let e = repair(&source, &pc.root, &t);
        drop(lock);
        assert!(matches!(e, Err(Problem::Io(_))), "{e:?}");
        assert_eq!(pc.state(), before);
    }

    #[test]
    fn a_missing_file_stops_before_anything_is_changed() {
        let (pc, source, t) = ready();
        std::fs::remove_file(source.join("ruscord.dll")).unwrap();
        let before = pc.state();
        let e = install(&source, &pc.root, &t).unwrap_err();
        assert!(e.message().contains("ruscord.dll"), "{e:?}");
        assert_eq!(pc.state(), before);
    }

    #[test]
    fn repair_reports_what_it_fixed() {
        let (pc, source, t) = ready();
        install(&source, &pc.root, &t).unwrap();
        std::fs::create_dir_all(t.home.join("guard")).unwrap();
        std::fs::write(t.home.join("guard/dll-2.0.1-0.1.0.once"), "").unwrap();
        assert_eq!(repair(&source, &pc.root, &t).unwrap(), [""; 0], "it was not off");
        let whole = pc.state();
        std::fs::remove_file(t.program.join("ruscord.dll")).unwrap();
        std::fs::remove_file(t.without()).unwrap();
        reg::delete_key(&t.places.key(APPS_KEY)).unwrap();
        pc.set(RUN_KEY, "Discord", &pc.run_value());
        std::fs::create_dir_all(t.home.join("guard")).unwrap();
        std::fs::write(t.home.join("guard/dll-2.0.1-0.1.0.off"), "").unwrap();
        let fixed = repair(&source, &pc.root, &t).unwrap();
        assert_eq!(fixed.len(), 5, "{fixed:?}");
        assert!(fixed[0].contains("ruscord.dll"), "{fixed:?}");
        assert_eq!(pc.state(), whole);
    }

    #[test]
    fn repair_works_from_the_installed_files() {
        let (pc, source, t) = ready();
        install(&source, &pc.root, &t).unwrap();
        pc.set(RUN_KEY, "Discord", &pc.run_value());
        assert_eq!(repair(&t.program.clone(), &pc.root, &t).unwrap().len(), 1);
    }

    #[test]
    fn install_and_repair_keep_plugin_choices() {
        let (pc, source, t) = ready();
        let choices = t.home.join("ruscord.json");
        install(&source, &pc.root, &t).unwrap();
        repair(&source, &pc.root, &t).unwrap();
        assert!(!choices.exists());
        let others = ["dm-categories.json", "volume-boost.json", "connections-123.json"];
        for f in others {
            std::fs::write(t.home.join(f), f).unwrap();
        }
        std::fs::write(&choices, "{ \"plugins\": { \"no-track\": true } }").unwrap();
        install(&source, &pc.root, &t).unwrap();
        repair(&source, &pc.root, &t).unwrap();
        assert_eq!(std::fs::read_to_string(&choices).unwrap(), "{ \"plugins\": { \"no-track\": true } }");
        for f in others {
            assert_eq!(std::fs::read_to_string(t.home.join(f)).unwrap(), f);
        }
    }

    #[test]
    fn uninstall_works_without_discord() {
        let (pc, source, t) = ready();
        let was = shortcut::read(&pc.start_link()).unwrap();
        install(&source, &pc.root, &t).unwrap();
        std::fs::remove_dir_all(&pc.root.dir).unwrap();
        assert_eq!(uninstall_from(&t, None, YES).unwrap(), [""; 0]);
        assert!(!t.program.exists() && !t.home.exists());
        assert_eq!(shortcut::read(&pc.start_link()).unwrap(), was);
        assert_eq!(pc.get(RUN_KEY, "Discord").unwrap(), pc.run_value());
    }

    #[test]
    fn uninstall_works_with_a_damaged_record() {
        let (pc, source, t) = ready();
        install(&source, &pc.root, &t).unwrap();
        std::fs::write(t.home.join("install.json"), "damaged").unwrap();
        remove(&pc, &t).unwrap();
        assert_eq!(pc.get(RUN_KEY, "Discord").unwrap(), pc.run_value().replace("Update.exe", "Discord.exe"));
        assert_eq!(shortcut::read(&pc.start_link()).unwrap().target, pc.root.launcher());
        assert!(!t.program.exists() && !t.home.exists());
    }

    #[test]
    fn uninstall_gives_back_a_damaged_record_without_discords_launcher() {
        let (pc, source, t) = ready();
        install(&source, &pc.root, &t).unwrap();
        std::fs::write(t.home.join("install.json"), "damaged").unwrap();
        std::fs::remove_file(pc.root.launcher()).unwrap();
        uninstall_from(&t, None, YES).unwrap();
        assert_eq!(pc.get(RUN_KEY, "Discord").unwrap(), pc.run_value().replace("Update.exe", "Discord.exe"));
        assert_eq!(shortcut::read(&pc.start_link()).unwrap().target, pc.root.launcher());
        assert!(!t.program.exists());
    }

    /// Nobody but the owner can change values in the key any more.
    fn deny(key: &str, sddl: &str) {
        use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
        use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
        use windows_sys::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, RegSetKeySecurity, HKEY_CURRENT_USER};
        let (key, sddl) = (shortcut::wide(key.as_ref()), shortcut::wide(sddl.as_ref()));
        unsafe {
            let (mut k, mut sd) = (std::ptr::null_mut(), std::ptr::null_mut());
            const WRITE_DAC: u32 = 0x4_0000;
            assert_eq!(RegOpenKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, WRITE_DAC, &mut k), 0);
            assert_ne!(ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()), 0);
            assert_eq!(RegSetKeySecurity(k, DACL_SECURITY_INFORMATION, sd), 0);
            RegCloseKey(k);
        }
    }

    #[test]
    fn the_start_at_sign_in_goes_before_the_program_it_starts() {
        let (pc, source, t) = ready();
        install(&source, &pc.root, &t).unwrap();
        let run = t.places.key(RUN_KEY);
        reg::delete_value(&run, "Discord").unwrap();
        // 2: writing and deleting values.
        deny(&run, "D:(D;;0x2;;;WD)(A;;KA;;;WD)");
        let e = remove(&pc, &t);
        deny(&run, "D:(A;;KA;;;WD)");
        assert!(matches!(e, Err(Problem::Io(_))), "{e:?}");
        assert!(t.ruscord().is_file() && installed(&t), "the entry leads here");
        remove(&pc, &t).unwrap();
        assert!(!installed(&t) && pc.get(RUN_KEY, "Ruscord").is_none());
    }

    #[test]
    fn uninstall_can_go_on_where_it_stopped() {
        // Cut short after the program files.
        let (pc, source, t) = ready();
        install(&source, &pc.root, &t).unwrap();
        std::fs::remove_dir_all(&t.program).unwrap();
        std::fs::remove_file(t.home.join("install.json")).unwrap();
        assert!(installed(&t), "Windows still lists it");
        remove(&pc, &t).unwrap();
        assert_eq!(pc.get(APPS_KEY, "UninstallString"), None);
        assert!(!installed(&t));

        // A file that cannot even be moved.
        install(&source, &pc.root, &t).unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(t.program.join("ruscord.dll")).unwrap();
        let e = remove(&pc, &t);
        assert!(matches!(&e, Err(Problem::Io(why)) if why.contains("ruscord.dll")), "{e:?}");
        assert!(installed(&t) && pc.get(APPS_KEY, "UninstallString").is_some());
        assert!(t.program.join("RuscordInstaller.exe").is_file(), "Windows' entry leads here");
        drop(held);
        remove(&pc, &t).unwrap();
        assert!(!installed(&t) && !t.program.exists());
    }

    /// A program with this version in it.
    pub fn program(version: &str) -> Vec<u8> {
        let wide = |s: &str| s.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
        let mut exe = std::fs::read(r"C:\Windows\System32\where.exe").unwrap();
        let key = wide("FileVersion\0");
        let at = exe.windows(key.len()).position(|w| w == key).unwrap();
        // After that, on 4 bytes, a text that ends with a zero.
        let start = (at..).skip(key.len()).find(|i| exe[*i] != 0).unwrap();
        let len = exe[start..].chunks(2).position(|c| c == [0, 0]).unwrap() * 2;
        let mut text = wide(version);
        assert!(text.len() <= len);
        text.resize(len, 0);
        exe[start..start + len].copy_from_slice(&text);
        exe
    }

    #[test]
    fn the_version_is_that_of_the_file_and_says_what_repair_does() {
        let (pc, source, t) = ready();
        assert_eq!((version(&t), compared(&t)), (None, None));
        install(&source, &pc.root, &t).unwrap();
        assert_eq!((version(&t), compared(&t)), (None, None), "the made-up files have none");

        let ours = env!("CARGO_PKG_VERSION");
        std::fs::write(source.join("ruscord.exe"), program(ours)).unwrap();
        repair(&source, &pc.root, &t).unwrap();
        assert_eq!((version(&t).as_deref(), compared(&t)), (Some(ours), Some(Ordering::Equal)));

        // Ruscord updates itself: only its files change. An older installer
        // keeps them, as the window says.
        let put = |n: &str| {
            let new = t.home.join("new.exe");
            std::fs::write(&new, program(n)).unwrap();
            ruscord_update::swap::replace(&new, &t.ruscord()).unwrap();
        };
        put("9.0.10");
        assert_eq!((version(&t).as_deref(), compared(&t)), (Some("9.0.10"), Some(Ordering::Greater)));
        repair(&source, &pc.root, &t).unwrap();
        assert_eq!(version(&t).as_deref(), Some("9.0.10"));
        // And goes back again, further than this installer, which updates it.
        put("0.0.9");
        assert_eq!((version(&t).as_deref(), compared(&t)), (Some("0.0.9"), Some(Ordering::Less)));
        repair(&source, &pc.root, &t).unwrap();
        assert_eq!(version(&t).as_deref(), Some(ours));

        // Half of a newer one is not kept, so nobody says so.
        put("9.0.10");
        std::fs::remove_file(t.program.join("ruscord.dll")).unwrap();
        assert_eq!((version(&t).as_deref(), compared(&t)), (Some("9.0.10"), None));
        repair(&source, &pc.root, &t).unwrap();
        assert_eq!(version(&t).as_deref(), Some(ours));
        remove(&pc, &t).unwrap();
        assert_eq!((version(&t), compared(&t)), (None, None));
    }

    #[test]
    fn an_older_installer_leaves_a_newer_ruscord_alone() {
        let (pc, source, t) = ready();
        install(&source, &pc.root, &t).unwrap();
        // An update: any program with a version above this one.
        std::fs::copy(r"C:\Windows\System32\where.exe", t.ruscord()).unwrap();
        std::fs::write(t.program.join("ruscord.dll"), "new").unwrap();
        repair(&source, &pc.root, &t).unwrap();
        assert_eq!(std::fs::read(t.program.join("ruscord.dll")).unwrap(), b"new");
        // It may be damaged all the same.
        assert_eq!(verify(&t, &pc.root), Err(Problem::DidNotLoad(OLD_INSTALLER.into())));
        // Half of it is no use.
        std::fs::remove_file(t.program.join("ruscord.dll")).unwrap();
        repair(&source, &pc.root, &t).unwrap();
        assert_eq!(std::fs::read(t.ruscord()).unwrap(), b"ruscord.exe 1");
        assert_eq!(std::fs::read(t.program.join("ruscord.dll")).unwrap(), b"ruscord.dll 1");
    }

    /// An update broke off halfway, and the person repairs with an installer.
    #[test]
    fn an_update_that_broke_off_does_not_undo_a_repair() {
        let (pc, source, t) = ready();
        install(&source, &pc.root, &t).unwrap();
        assert!(!t.home.join("update").exists());
        let file = t.home.join("update/ruscord/state.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let broken = r#"{"placing":"0.0.9","ready":"0.0.9","current":"0.0.9","trial":true,"skipped":"0.0.8","next_look":7}"#;
        let state = || {
            let s = ruscord_update::store::state(&t.home, ruscord_update::Channel::Ruscord);
            (s.placing.is_some(), s.ready.is_some(), s.trial, s.skipped.is_some(), s.next_look)
        };
        // Also where the files are the right ones already.
        for dll in ["half", "ruscord.dll 1"] {
            std::fs::write(&file, broken).unwrap();
            std::fs::write(t.program.join("ruscord.dll"), dll).unwrap();
            repair(&source, &pc.root, &t).unwrap();
            assert_eq!(state(), (false, false, false, true, Some(7)));
        }

        // The install fails, and puts back the half update: that one still has
        // to be finished.
        let (pc, source, t) = ready();
        let file = t.home.join("update/ruscord/state.json");
        for (file, text) in [(&file, broken), (&t.program.join("ruscord.dll"), "half")] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        read_only(&pc.pinned_link(), true);
        let e = install(&source, &pc.root, &t);
        read_only(&pc.pinned_link(), false);
        assert!(e.is_err());
        assert_eq!(std::fs::read_to_string(t.program.join("ruscord.dll")).unwrap(), "half");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), broken);
    }

    /// It keeps the newer files, so what belongs to them stays too.
    #[test]
    fn an_older_installer_leaves_the_update_to_go_on() {
        let (pc, source, t) = ready();
        install(&source, &pc.root, &t).unwrap();
        // Its version is that of Windows.
        std::fs::copy(r"C:\Windows\System32\PING.EXE", t.ruscord()).unwrap();
        let file = t.home.join("update/ruscord/state.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let broken = r#"{"placing":"10.0.0","trial":true}"#;
        std::fs::write(&file, broken).unwrap();
        repair(&source, &pc.root, &t).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), broken);
    }

    #[test]
    fn uninstall_removes_nothing_while_an_entry_still_needs_it() {
        let (pc, source, t) = ready();
        install(&source, &pc.root, &t).unwrap();
        read_only(&pc.pinned_link(), true);
        let e = remove(&pc, &t);
        read_only(&pc.pinned_link(), false);
        assert!(matches!(e, Err(Problem::Io(_))), "{e:?}");
        assert!(t.ruscord().is_file(), "the shortcut still leads here");
        assert!(installed(&t));
        assert_eq!(remove(&pc, &t).unwrap(), [""; 0]);
        assert_eq!(shortcut::read(&pc.pinned_link()).unwrap().target, pc.root.launcher());
        assert!(!t.program.exists());
    }

    #[test]
    fn uninstall_tells_what_it_left_alone() {
        let (pc, source, t) = ready();
        install(&source, &pc.root, &t).unwrap();
        pc.set(RUN_KEY, "Discord", "\"C:\\mine.exe\"");
        std::fs::write(t.home.join("mine.txt"), "{}").unwrap();
        std::fs::write(t.program.join("notes.txt"), "mine").unwrap();
        let left = remove(&pc, &t).unwrap();
        assert_eq!(left.len(), 3, "{left:?}");
        assert_eq!(pc.get(RUN_KEY, "Discord").unwrap(), "\"C:\\mine.exe\"");
        assert!(t.home.join("mine.txt").exists() && t.program.join("notes.txt").exists());
        assert!(!t.ruscord().exists() && !installed(&t));
    }

    #[test]
    fn settings_are_kept_or_deleted_as_asked() {
        let mine = ["ruscord.json", "ruscord.json.bad", "dm-categories.json", "volume-boost.json", "connections-123.json", "friends.json", "friends.json.new", "collapsible-ui.json"];
        for keep_settings in [true, false] {
            let (pc, source, t) = ready();
            install(&source, &pc.root, &t).unwrap();
            for f in mine.iter().chain(&["update/plugins/state.json", "unknown.txt"]) {
                std::fs::create_dir_all(t.home.join(f).parent().unwrap()).unwrap();
                std::fs::write(t.home.join(f), "{}").unwrap();
            }
            let left = uninstall_from(&t, Some(pc.root.clone()), Agreed { keep_settings, ..YES }).unwrap();
            assert!(left.len() == 1 && left[0].contains("unknown.txt"), "{left:?}");
            for f in mine {
                assert_eq!(t.home.join(f).exists(), keep_settings, "{f}");
            }
            assert!(t.home.join("unknown.txt").exists() && !t.home.join("update").exists());
        }
    }

    #[test]
    fn custom_plugins_are_never_deleted() {
        for (keep_settings, with_one, stays, told) in [(true, true, true, 0), (false, true, true, 1), (true, false, true, 0), (false, false, false, 0)] {
            let (pc, source, t) = ready();
            install(&source, &pc.root, &t).unwrap();
            let folder = t.home.join("plugins");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("README.txt"), "x").unwrap();
            if with_one {
                std::fs::create_dir(folder.join("mine")).unwrap();
            }
            let left = uninstall_from(&t, Some(pc.root.clone()), Agreed { keep_settings, ..YES }).unwrap();
            assert_eq!((folder.exists(), left.len()), (stays, told), "{left:?}");
            assert_eq!(folder.join("mine").exists(), with_one);
        }
    }

    /// Reads the code of `ruscord.dll`: whoever adds a file to a plugin there
    /// does not think of this program.
    #[test]
    fn every_file_of_the_plugins_is_known() {
        fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                match e.path() {
                    p if p.is_dir() => sources(&p, out),
                    p => out.push(p),
                }
            }
        }
        let mut files = Vec::new();
        sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../ruscord-dll/src"), &mut files);
        let mut names = std::collections::BTreeSet::new();
        for file in files {
            let all = std::fs::read_to_string(&file).unwrap().replace("\r\n", "\n");
            let code = all.split("\n#[cfg(test)]").next().unwrap();
            // What is put after the data folder, whatever its extension.
            for call in ["home.join(", "home().join("] {
                for after in code.split(call).skip(1) {
                    let text = after.strip_prefix("format!(").unwrap_or(after).strip_prefix('"');
                    let text = text.unwrap_or_else(|| panic!("{}: this test can't read the name of a file", file.display()));
                    names.insert(text.split('"').next().unwrap().to_owned());
                }
            }
            // And whatever else looks like such a file.
            for line in code.lines().filter(|l| !l.trim_start().starts_with("//")) {
                names.extend(line.split('"').skip(1).step_by(2).filter(|s| s.ends_with(".json")).map(String::from));
            }
        }
        assert!(names.contains("ruscord.json") && names.contains("connections-{account}.json"), "{names:?}");
        // Not settings: what uninstall removes anyway, the custom plugins, and a
        // file of Vencord.
        let others = ["logs", "guard", "plugins", "plugin.json", "install.json", "settings.json"];
        let unknown: Vec<_> = names.iter().filter(|n| !others.contains(&n.as_str()) && !is_settings(n)).collect();
        assert!(unknown.is_empty(), "uninstall has to know them: {unknown:?}");
    }

    /// An update brings all files of the package.
    #[test]
    fn uninstall_removes_the_texts_of_the_package() {
        let (pc, source, t) = ready();
        install(&source, &pc.root, &t).unwrap();
        for f in ["LICENSE", "LICENSE.new", "CREDITS.md", "CREDITS.md.old0", "allow-in-defender.ps1"] {
            std::fs::write(t.program.join(f), "text").unwrap();
        }
        let left = remove(&pc, &t).unwrap();
        assert!(left.is_empty() && !t.program.exists(), "{left:?}");

        // Others with such a name are not ours.
        install(&source, &pc.root, &t).unwrap();
        std::fs::write(t.program.join("LICENSE.txt"), "text").unwrap();
        assert_eq!(remove(&pc, &t).unwrap().len(), 1);
        assert!(t.program.join("LICENSE.txt").exists());
    }

    /// Something harmless that runs for a while, in place of a program.
    fn running(at: &Path) -> std::process::Child {
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        let _ = std::fs::remove_file(at);
        std::fs::copy(r"C:\Windows\System32\PING.EXE", at).unwrap();
        let mut start = std::process::Command::new(at);
        start.args(["-n", "600", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap()
    }

    #[test]
    fn a_running_discord_is_only_quit_if_the_person_agrees() {
        let (pc, source, t) = ready();
        install(&source, &pc.root, &t).unwrap();
        let mut phoenix = running(&pc.root.dir.join("phoenix-2.0.1").join("Discord.exe"));
        let mut electron = running(&pc.root.dir.join("app-1.0.1").join("Discord.exe"));
        let mut watcher = running(&t.ruscord());
        let whole = pc.state();
        let no = uninstall_from(&t, Some(pc.root.clone()), Agreed { quit_discord: false, ..YES });
        let untouched = pc.state() == whole && [&mut phoenix, &mut electron, &mut watcher].iter_mut().all(|c| c.try_wait().unwrap().is_none());
        let yes = remove(&pc, &t);
        let ended = [&mut phoenix, &mut watcher].iter_mut().all(|c| c.try_wait().unwrap().is_some());
        let electron_runs = electron.try_wait().unwrap().is_none();
        let asks = discord_in_the_way(Some(&pc.root));
        for c in [&mut phoenix, &mut electron, &mut watcher] {
            let _ = c.kill();
            let _ = c.wait();
        }
        assert_eq!(no, Err(Problem::DiscordRunning));
        assert!(untouched);
        assert_eq!(yes, Ok(Vec::new()));
        assert!(ended && electron_runs && !asks);
        assert!(!t.program.exists() && !t.home.exists());
        assert_eq!(pc.get(RUN_KEY, "Discord").unwrap(), pc.run_value());
    }

    #[test]
    fn files_in_use_go_at_the_next_sign_in() {
        use windows_sys::Win32::Foundation::FreeLibrary;
        use windows_sys::Win32::System::LibraryLoader::{LoadLibraryExW, DONT_RESOLVE_DLL_REFERENCES};
        let (pc, source, t) = ready();
        std::fs::copy(r"C:\Windows\System32\version.dll", source.join("ruscord.dll")).unwrap();
        install(&source, &pc.root, &t).unwrap();
        // Mapped like in a running Discord: it cannot be deleted.
        let dll = shortcut::wide(t.program.join("ruscord.dll").as_os_str());
        let loaded = unsafe { LoadLibraryExW(dll.as_ptr(), std::ptr::null_mut(), DONT_RESOLVE_DLL_REFERENCES) };
        assert!(!loaded.is_null());
        assert!(std::fs::remove_file(t.program.join("ruscord.dll")).is_err());
        remove(&pc, &t).unwrap();
        assert!(!t.program.exists(), "so that installing again cannot be undone by the clean-up");
        let trash = t.program.with_file_name("Ruscord-removed");
        assert_eq!(std::fs::read_dir(&trash).unwrap().count(), 1);
        let once = pc.get(ONCE_KEY, "RuscordCleanup").unwrap();
        assert!(once.ends_with(&format!("rd /s /q \"{}\"", trash.display())), "{once}");
        unsafe { FreeLibrary(loaded) };
        // A later install and uninstall clears it as well.
        install(&source, &pc.root, &t).unwrap();
        remove(&pc, &t).unwrap();
        assert!(!trash.exists());
        assert_eq!(pc.get(ONCE_KEY, "RuscordCleanup"), None);
    }

    #[test]
    fn keep_looks_only_once_if_nothing_changed() {
        let (pc, source, t) = ready();
        install(&source, &pc.root, &t).unwrap();
        takeover::SURVEYS.set(0);
        assert_eq!(keep(&t, &pc.root).unwrap(), [""; 0]);
        assert_eq!(takeover::SURVEYS.get(), 1);
    }

    #[test]
    fn keep_reapplies_only_while_installed() {
        let (pc, source, t) = ready();
        assert_eq!(keep(&t, &pc.root).unwrap(), [""; 0]);
        assert!(!t.home.exists(), "nothing is created");
        install(&source, &pc.root, &t).unwrap();
        pc.set(RUN_KEY, "Discord", &pc.run_value());
        assert_eq!(keep(&t, &pc.root).unwrap().len(), 1);
        assert_eq!(keep(&t, &pc.root).unwrap(), [""; 0]);
        remove(&pc, &t).unwrap();
        let before = pc.state();
        assert_eq!(keep(&t, &pc.root).unwrap(), [""; 0]);
        assert_eq!(pc.state(), before, "ruscord.exe still ran during the uninstall");
    }

    /// All that Discord can do to its entries while no Ruscord runs.
    #[test]
    fn keep_brings_everything_back_whatever_state_discord_is_in() {
        let (pc, source, t) = ready();
        install(&source, &pc.root, &t).unwrap();
        let settings = pc.root.dir.join("launcher_settings.toml");
        let paused = t.home.join("guard").join("dll-2.0.1-0.1.0.off");
        std::fs::create_dir_all(paused.parent().unwrap()).unwrap();
        std::fs::write(&paused, "").unwrap();
        for case in ["reset", "phoenix off", "no phoenix"] {
            match case {
                "phoenix off" => std::fs::write(&settings, include_str!("../../ruscord-launcher/tests/fixtures/launcher_settings/app.toml")).unwrap(),
                "no phoenix" => std::fs::remove_dir_all(pc.root.dir.join("phoenix-2.0.1")).unwrap(),
                _ => {}
            }
            let at = |f: &str| pc.root.dir.join(f);
            let link = Link { target: at("Discord.exe"), args: "--processStart Discord.exe".into(), dir: at("app-1.0.1"), icon: (at("app.ico"), 0) };
            shortcut::write(&pc.start_link(), &link).unwrap();
            pc.set(RUN_KEY, "Discord", &pc.run_value());
            pc.set(LINKS_KEY, "", &pc.links_value());
            reg::delete_value(&t.places.key(RUN_KEY), "Ruscord").unwrap();
            assert_eq!(keep(&t, &pc.root).unwrap().len(), 4, "{case}");
            assert_eq!(takeover::missed(&t.places, &pc.root, &t.ruscord()), [""; 0], "{case}");
            assert_eq!(pc.get(RUN_KEY, "Ruscord").unwrap(), format!("\"{}\" keep", t.ruscord().display()));
            assert!(paused.exists(), "only a new version or Repair ends the pause");
        }
    }

    #[test]
    fn what_leads_to_discord_only_later_is_taken_over_and_goes_back_to_it() {
        let elsewhere = r#""C:\Elsewhere\DiscordDevelopment.exe" --url -- "%1""#;
        // At the install, another client had Discord's links, or nobody.
        for before in [Some(elsewhere), None] {
            let (pc, source, t) = ready();
            match before {
                Some(v) => pc.set(LINKS_KEY, "", v),
                None => reg::delete_value(&t.places.key(LINKS_KEY), "").unwrap(),
            }
            install(&source, &pc.root, &t).unwrap();
            assert_eq!(keep(&t, &pc.root).unwrap(), [""; 0]);
            assert_eq!(pc.get(LINKS_KEY, "").as_deref(), before);

            // Discord takes them, and gets a shortcut and a pin.
            pc.set(LINKS_KEY, "", &pc.links_value());
            let link = Link { target: pc.root.launcher(), args: String::new(), dir: pc.root.dir.clone(), icon: (pc.root.launcher(), 0) };
            let new = [pc.start_link().with_file_name("New.lnk"), pc.pinned_link().with_file_name("New.lnk")];
            new.iter().for_each(|l| shortcut::write(l, &link).unwrap());
            assert_eq!(keep(&t, &pc.root).unwrap().len(), 3);
            assert!(pc.get(LINKS_KEY, "").unwrap().contains("ruscord.exe"));
            assert!(new.iter().all(|l| shortcut::read(l).unwrap().target == t.ruscord()));
            // Once more, after Discord has set it again.
            pc.set(LINKS_KEY, "", &pc.links_value());
            assert_eq!(keep(&t, &pc.root).unwrap(), ["Discord links"]);

            assert_eq!(remove(&pc, &t).unwrap(), [""; 0]);
            assert_eq!(pc.get(LINKS_KEY, "").unwrap(), pc.links_value());
            assert!(new.iter().all(|l| shortcut::read(l).unwrap() == link));
        }

        // If the other client took them back, they stay with it.
        let (pc, source, t) = ready();
        install(&source, &pc.root, &t).unwrap();
        pc.set(LINKS_KEY, "", elsewhere);
        assert_eq!(keep(&t, &pc.root).unwrap(), [""; 0]);
        remove(&pc, &t).unwrap();
        assert_eq!(pc.get(LINKS_KEY, "").unwrap(), elsewhere);
    }

    #[test]
    fn keep_does_not_wait_for_the_installer() {
        let (pc, source, t) = ready();
        install(&source, &pc.root, &t).unwrap();
        pc.set(RUN_KEY, "Discord", &pc.run_value());
        let lock = Lock::take(&t.home, Duration::ZERO).unwrap();
        let start = Instant::now();
        assert_eq!(keep(&t, &pc.root), Ok(Vec::new()));
        assert!(start.elapsed() < Duration::from_secs(1));
        drop(lock);
        assert_eq!(keep(&t, &pc.root).unwrap().len(), 1);
    }

    #[test]
    fn install_and_repair_scan_discord_ahead_of_the_first_start() {
        let (pc, source, t) = ready();
        let exe = ruscord_scan::testpe::build_pe(&[(".rdata", 0x2000, b"us-logout")], (0, 0));
        std::fs::write(pc.root.phoenix().unwrap().exe, exe).unwrap();
        let reports = || std::fs::read_dir(t.home.join("cache")).map_or(0, |d| d.count());
        install(&source, &pc.root, &t).unwrap();
        assert_eq!(reports(), 1);
        std::fs::remove_dir_all(t.home.join("cache")).unwrap();
        repair(&source, &pc.root, &t).unwrap();
        assert_eq!(reports(), 1);
    }

    #[test]
    fn verify_starts_the_installed_program() {
        // In place of ruscord.exe, a program that ends at once.
        let (pc, source, t) = ready();
        std::fs::copy(r"C:\Windows\System32\where.exe", source.join("ruscord.exe")).unwrap();
        install(&source, &pc.root, &t).unwrap();
        std::fs::write(t.home.join("status.json"), r#"{"pid":7,"ruscord":"0","loaded":true,"category":true}"#).unwrap();
        assert_eq!(verify(&t, &pc.root), Err(Problem::DidNotLoad(OLD_INSTALLER.into())), "the old report does not count, and this program's version is above ours");
        std::fs::remove_file(t.ruscord()).unwrap();
        assert_eq!(verify(&t, &pc.root), Err(Problem::Blocked("ruscord.exe".into())));
    }

    #[test]
    fn a_file_that_an_antivirus_takes_is_told() {
        let (pc, source, t) = ready();
        for f in ["ruscord.exe", "ruscord.dll"] {
            let blocked = Err(Problem::Blocked(f.into()));
            // While it is copied, with Windows' own errors for that.
            for n in VIRUS {
                let e = std::io::Error::from_raw_os_error(n);
                assert_eq!(Err::<(), _>(at_program(f, &t.program.join(f))(e)), blocked);
            }
            // Right after the install.
            install(&source, &pc.root, &t).unwrap();
            std::fs::remove_file(t.program.join(f)).unwrap();
            assert_eq!(verify(&t, &pc.root), blocked);
        }
        // Repair brings it back, and any other error stays what it is.
        install(&source, &pc.root, &t).unwrap();
        all_there(&t).unwrap();
        let denied = at_program("ruscord.dll", &t.program)(std::io::Error::from_raw_os_error(5));
        assert!(matches!(denied, Problem::Io(_)), "{denied:?}");
        assert!(Problem::Blocked("ruscord.dll".into()).message().contains("antivirus"));
    }

    #[test]
    fn a_file_that_goes_while_it_starts_is_told() {
        let (pc, source, t) = ready();
        // Ends after a while, in place of ruscord.exe.
        std::fs::copy(r"C:\Windows\System32\PING.EXE", source.join("ruscord.exe")).unwrap();
        for (gone, why) in [(true, "it did not start"), (false, "could not start it: blocked (os error 225)")] {
            install(&source, &pc.root, &t).unwrap();
            let (log, dll) = (log_file(&t.home), t.program.join("ruscord.dll"));
            std::fs::create_dir_all(log.parent().unwrap()).unwrap();
            std::fs::write(&log, "").unwrap();
            let line = format!("[start pid=1] starting Discord without Ruscord: {why}\n");
            let later = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                if gone {
                    std::fs::remove_file(dll).unwrap();
                }
                std::fs::write(log, line).unwrap();
            });
            assert_eq!(verify(&t, &pc.root), Err(Problem::Blocked("ruscord.dll".into())), "{why}");
            later.join().unwrap();
        }
    }

    #[test]
    fn verify_reports_each_outcome() {
        let (_pc, _, t) = ready();
        std::fs::create_dir_all(t.home.join("logs")).unwrap();
        let log = t.home.join("logs/ruscord.log");
        std::fs::write(&log, "[start pid=1] starting Discord without Ruscord: an old reason\n").unwrap();
        let from = std::fs::metadata(&log).unwrap().len();
        let wait = |status: &str, ended: bool| {
            std::fs::write(t.home.join("status.json"), status).unwrap();
            wait_for_report(&t.home, from, Duration::from_millis(300), || ended)
        };
        let status = |loaded: bool, category: bool, reason: &str| {
            format!("{{\"pid\":7,\"ruscord\":\"0.1.0\",\"discord\":null,\"loaded\":{loaded},\"category\":{category},\"reason\":{reason}}}")
        };
        assert_eq!(wait(&status(true, true, "null"), false), Ok(()));
        assert_eq!(wait(&status(true, false, "\"no list\""), false), Err(Problem::NotVisible));
        assert_eq!(wait(&status(false, false, "\"a panic\""), false), Err(Problem::DidNotLoad("a panic".into())));
        assert_eq!(wait("{\"pid\":", false), Err(Problem::DidNotLoad(String::new())), "missing, and the old reason is not shown");
        let mut text = std::fs::read_to_string(&log).unwrap();
        text += "[start pid=2] starting Discord without Ruscord: it is off\n[start pid=2] bye\n";
        std::fs::write(&log, text).unwrap();
        let start = Instant::now();
        let e = wait_for_report(&t.home, from, Duration::from_secs(20), || true);
        assert_eq!(e, Err(Problem::DidNotLoad("it is off".into())));
        assert!(start.elapsed() < Duration::from_secs(10), "no use waiting once ruscord.exe has handed over");
    }
}
