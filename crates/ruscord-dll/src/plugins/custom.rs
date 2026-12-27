//! Plugins that other people made. Each is a folder in `<home>\plugins` with a
//! `plugin.json` and a DLL; `docs/custom-plugins.md` tells how to write one.
//!
//! To list them, only `plugin.json` and the bytes for a hash are read. Nothing
//! of a DLL runs, and Windows does not map it, until Discord starts with the
//! plugin turned on. Its notice has the hash, so a changed file is another
//! notice, and waits until the person agrees again (`Choices::paused`).
//!
//! That keeps out what the person did not turn on. It does not hold back what
//! they did: such a plugin can do all that Discord can.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::{c_void, OsString};
use std::fs::File;
use std::io::Read;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

use ruscord_hook::Hook;
use ruscord_plugin::abi::{RuscordHost, Start, INTERFACE, PANICKED, START, WRONG_HOST};
use ruscord_update::hash::{self, Sha256};
use serde::Deserialize;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_BAD_EXE_FORMAT, ERROR_MOD_NOT_FOUND, HMODULE};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};
use windows_sys::Win32::System::Diagnostics::Debug::{SetThreadErrorMode, SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};

use super::choices::Choices;
use super::origin::Origin;
use super::{Plugin, PLUGINS};
use crate::host::Host;
use crate::{log, mem};

/// Before the id in `ruscord.json`. No built-in plugin has a `:` in its id, so
/// none that comes later can meet a custom one there.
const PREFIX: &str = "custom:";

const MANIFEST: &str = "plugin.json";
const README: &str = "README.txt";

// What is read at most. Texts are counted in characters.
const MAX_FOLDERS: usize = 200;
const MAX_MANIFEST: u64 = 16 << 10;
const MAX_DLL: u64 = 64 << 20;
const MAX_ID: usize = 40;
const MAX_NAME: usize = 40;
const MAX_DESCRIPTION: usize = 300;
const MAX_LINK: usize = 200;
const MAX_AUTHORS: usize = 5;
const MAX_TAGS: usize = 5;
const MAX_TAG: usize = 20;
const MAX_NEEDS: usize = 64;
const MAX_ROLE: usize = 80;
/// Of a line in the log, and how many a plugin may write in one run: the log
/// is for everybody.
const MAX_LINE: usize = 1000;
const MAX_LINES: u32 = 1000;

/// Digits of the hash in the notice.
const DIGITS: usize = 32;

/// Another text here would pause every custom plugin of everybody.
fn notice(hash: &Sha256) -> String {
    let file = &hash.to_string()[..DIGITS];
    format!("This plugin is not from Ruscord. It runs as part of Discord and can read and do everything that Discord can, also with your account. Turn it on only if you trust who made it. File: {file}")
}

/// `plugin.json`. A field that is not known is an error, so that a typing
/// mistake does not go unnoticed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    id: String,
    name: String,
    description: String,
    /// One name, or several in `authors`.
    author: Option<String>,
    #[serde(default)]
    authors: Vec<String>,
    /// Where its code is.
    link: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    /// Roles of the Discord functions that it cannot work without.
    #[serde(default)]
    needs: Vec<String>,
    dll: String,
    interface: u32,
}

/// The part that stays the same in every interface.
#[derive(Deserialize)]
struct Head {
    interface: u32,
}

/// `text` without spaces around it, if it can be shown as it is.
fn text(what: &str, text: &str, max: usize) -> Result<String, String> {
    let text = text.trim();
    // Some letters are not seen, or turn the ones after them around.
    let hidden = |c: char| c.is_control() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}');
    match () {
        _ if text.is_empty() => Err(format!("{what} is empty")),
        _ if text.chars().count() > max => Err(format!("{what} is longer than {max} characters")),
        _ if text.contains(hidden) => Err(format!("{what} has characters that cannot be seen")),
        _ => Ok(text.into()),
    }
}

/// `text`, if it has only a to z, 0 to 9 and `more`.
fn plain(what: &str, text: &str, max: usize, more: &str) -> Result<String, String> {
    let fits = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || more.contains(c);
    match text.len() {
        1.. if text.len() <= max && text.chars().all(fits) => Ok(text.into()),
        _ => Err(format!("{what} must be 1 to {max} of a-z, 0-9 and {more}")),
    }
}

fn each(what: &str, all: &[String], most: usize, check: impl Fn(&str) -> Result<String, String>) -> Result<Vec<String>, String> {
    if all.len() > most {
        return Err(format!("{what}: there are more than {most}"));
    }
    all.iter().map(|t| check(t)).collect()
}

impl Manifest {
    fn parse(bytes: &[u8]) -> Result<Manifest, String> {
        // Some editors put it at the start.
        let bytes = bytes.strip_prefix("\u{FEFF}".as_bytes()).unwrap_or(bytes);
        let wrong = |e: serde_json::Error| format!("{MANIFEST}: {e}");
        let head: Head = serde_json::from_slice(bytes).map_err(wrong)?;
        if head.interface != INTERFACE {
            return Err(format!("it is made for interface {}, and this Ruscord has {INTERFACE}", head.interface));
        }
        let m: Manifest = serde_json::from_slice(bytes).map_err(wrong)?;
        let authors = match (&m.author, &m.authors[..]) {
            (Some(one), []) => std::slice::from_ref(one),
            (None, all @ [_, ..]) => all,
            _ => return Err("it needs either author or authors".into()),
        };
        let link = m.link.as_deref().map(|l| match l.strip_prefix("https://") {
            Some(rest) if !rest.is_empty() && l.len() <= MAX_LINK && l.bytes().all(|b| b.is_ascii_graphic()) => Ok(l.into()),
            _ => Err(format!("link must start with https:// and have no spaces, and at most {MAX_LINK} characters")),
        });
        // A plain name of a file here: no folder, no drive, no `..`.
        let name = m.dll.strip_suffix(".dll").ok_or("dll must end with .dll")?;
        plain("dll", &name.to_ascii_lowercase(), 60, "_-")?;
        Ok(Manifest {
            id: plain("id", &m.id, MAX_ID, "-")?,
            name: text("name", &m.name, MAX_NAME)?,
            description: text("description", &m.description, MAX_DESCRIPTION)?,
            authors: each("authors", authors, MAX_AUTHORS, |t| text("an author", t, MAX_NAME))?,
            author: None,
            link: link.transpose()?,
            tags: each("tags", &m.tags, MAX_TAGS, |t| text("a tag", t, MAX_TAG))?,
            needs: each("needs", &m.needs, MAX_NEEDS, |t| plain("a role", t, MAX_ROLE, "._-"))?,
            dll: m.dll,
            interface: m.interface,
        })
    }
}

/// A plugin as it was in its folder. Each version of it is kept once, for good.
struct Custom {
    plugin: Plugin,
    tags: &'static [&'static str],
    manifest: Manifest,
    dll: PathBuf,
    hash: Sha256,
    hooks: AtomicU32,
    lines: AtomicU32,
}

static KNOWN: Mutex<Vec<&'static Custom>> = Mutex::new(Vec::new());

/// Leaks a new one, and gives the old one for one that has not changed.
fn keep(manifest: Manifest, dll: PathBuf, hash: Sha256) -> &'static Custom {
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(same) = known.iter().find(|c| c.hash == hash && c.dll == dll && c.manifest == manifest) {
        return same;
    }
    let text = |t: &str| -> &'static str { String::from(t).leak() };
    let all = |t: &[String]| -> &'static [&'static str] { t.iter().map(|t| text(t)).collect::<Vec<_>>().leak() };
    let new: &'static Custom = Box::leak(Box::new(Custom {
        plugin: Plugin {
            id: text(&format!("{PREFIX}{}", manifest.id)),
            name: text(&manifest.name),
            origin: Origin::custom(text(manifest.link.as_deref().unwrap_or_default()), all(&manifest.authors)),
            description: text(&manifest.description),
            needs: all(&manifest.needs),
            notice: Some(text(&notice(&hash))),
            options: &[],
            // A plain function cannot know which plugin it is for.
            start: |_| Err("only `custom::start` can start it".into()),
            status: None,
        },
        tags: all(&manifest.tags),
        manifest,
        dll,
        hash,
        hooks: AtomicU32::new(0),
        lines: AtomicU32::new(0),
    }));
    known.push(new);
    new
}

fn known(plugin: &Plugin) -> Option<&'static Custom> {
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner).iter().find(|c| std::ptr::eq(&c.plugin, plugin)).copied()
}

pub fn is_custom(plugin: &Plugin) -> bool {
    is_id(plugin.id)
}

pub fn is_id(id: &str) -> bool {
    id.starts_with(PREFIX)
}

/// What its author tagged it with. Nothing for a built-in plugin.
pub fn tags(plugin: &Plugin) -> &'static [&'static str] {
    known(plugin).map_or(&[], |c| c.tags)
}

/// Where the person puts them.
pub fn folder(home: &Path) -> PathBuf {
    home.join("plugins")
}

/// The folder, made if it is not there yet.
pub fn make_folder(home: &Path) -> std::io::Result<PathBuf> {
    let folder = folder(home);
    std::fs::create_dir_all(&folder)?;
    let readme = folder.join(README);
    if !readme.exists() {
        std::fs::write(readme, README_TEXT.replace('\n', "\r\n"))?;
    }
    Ok(folder)
}

const README_TEXT: &str = "\
Custom plugins for Ruscord

Put each plugin into a folder of its own in here, with its plugin.json and its
.dll file. Then click Reload on the Plugins page, turn the plugin on and restart
Discord.

A custom plugin is not from Ruscord. It can read and do everything that Discord
can, also with your account. Only use one if you trust who made it.

To remove one, turn it off, quit Discord and delete its folder.

How to write one:
https://github.com/kneco6/ruscord/blob/main/docs/custom-plugins.md
";

/// What is in the folder now, sorted by name. What cannot be used is left out,
/// and the log says why. Reads files, so not for Discord's UI thread.
pub fn find(home: &Path) -> Vec<&'static Plugin> {
    look_and_tell(home, |_| true)
}

/// Only those that are on, to start them. Usually there are none, and then the
/// start of Discord does not even look into the folder.
pub fn find_on(choices: &Choices) -> Vec<&'static Plugin> {
    match choices.any_on(PREFIX) {
        true => look_and_tell(choices.home(), |id| choices.is_on(id)),
        false => Vec::new(),
    }
}

fn look_and_tell(home: &Path, wanted: impl Fn(&str) -> bool) -> Vec<&'static Plugin> {
    /// What the last look found wrong, which is not told again and again.
    static TOLD: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let (found, wrong) = look(home, wanted);
    let mut told = TOLD.lock().unwrap_or_else(PoisonError::into_inner);
    for w in wrong.iter().filter(|w| !told.contains(w)) {
        log::append(&format!("custom plugins: {w}"));
    }
    *told = wrong;
    found.into_iter().map(|c| &c.plugin).collect()
}

/// The plugins with a wanted id, and what is wrong with others.
fn look(home: &Path, wanted: impl Fn(&str) -> bool) -> (Vec<&'static Custom>, Vec<String>) {
    let (mut found, mut wrong) = (Vec::new(), Vec::new());
    let all = std::path::absolute(folder(home)).and_then(|f| Ok((std::fs::read_dir(&f)?, f)));
    let (entries, folder) = match all {
        Ok(all) => all,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (found, wrong),
        Err(e) => return (found, vec![format!("the folder cannot be read: {e}")]),
    };
    // Links to elsewhere are no folders here.
    let folders = entries.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir()));
    let mut folders: Vec<OsString> = folders.map(|e| e.file_name()).collect();
    // Of two with one id, it is always the same one that counts.
    folders.sort();
    if folders.len() > MAX_FOLDERS {
        wrong.push(format!("there are more than {MAX_FOLDERS} folders, and the rest is left out"));
        folders.truncate(MAX_FOLDERS);
    }
    let mut taken: BTreeSet<String> = PLUGINS.iter().map(|p| p.id.into()).collect();
    for name in folders {
        match one(&folder.join(&name), &mut taken, &wanted) {
            Ok(custom) => found.extend(custom),
            Err(e) => wrong.push(line(&format!("{name:?} is left out: {e}"))),
        }
    }
    found.sort_by_cached_key(|c| (c.plugin.name.to_lowercase(), c.plugin.id));
    (found, wrong)
}

/// `None` if nobody wants it.
fn one(folder: &Path, taken: &mut BTreeSet<String>, wanted: &impl Fn(&str) -> bool) -> Result<Option<&'static Custom>, String> {
    let mut bytes = Vec::new();
    let file = open(&folder.join(MANIFEST), MAX_MANIFEST)?;
    file.take(MAX_MANIFEST).read_to_end(&mut bytes).map_err(|e| format!("{MANIFEST}: {e}"))?;
    let manifest = Manifest::parse(&bytes)?;
    if !taken.insert(manifest.id.clone()) {
        return Err(format!("another plugin has the id {}", manifest.id));
    }
    if !wanted(&format!("{PREFIX}{}", manifest.id)) {
        return Ok(None);
    }
    let dll = folder.join(&manifest.dll);
    let hash = hash_of(&open(&dll, MAX_DLL)?)?;
    Ok(Some(keep(manifest, dll, hash)))
}

/// Opens a plain file. Until it is closed, nobody can change, replace or delete
/// it. Fails while somebody writes it.
fn open(path: &Path, max: u64) -> Result<File, String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let file = File::options().read(true).share_mode(FILE_SHARE_READ).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path);
    let (file, about) = file.and_then(|f| f.metadata().map(|m| (f, m))).map_err(|e| format!("{name}: {e}"))?;
    match () {
        _ if !about.is_file() => Err(format!("{name} is no plain file")),
        _ if about.len() > max => Err(format!("{name} is larger than {} KB", max >> 10)),
        _ => Ok(file),
    }
}

fn hash_of(dll: &File) -> Result<Sha256, String> {
    hash::of_reader(dll, MAX_DLL).map(|(_, hash)| hash).map_err(|e| e.to_string())
}

/// `text` on one line that is not too long.
fn line(text: &str) -> String {
    text.chars().take(MAX_LINE).map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// The table of one plugin. It is never freed: the plugin may use it from any
/// thread until Discord ends.
#[repr(C)]
struct Table {
    /// First, because its address is what the plugin has.
    host: RuscordHost,
    custom: &'static Custom,
}

/// What only counts while a plugin starts, and only on this thread.
struct Now {
    table: *const RuscordHost,
    host: *const Host<'static>,
    hooks: Vec<Hook>,
}

thread_local! {
    static NOW: RefCell<Option<Now>> = const { RefCell::new(None) };
    static ERROR: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Loads the plugin and runs its start. The caller has checked that the person
/// agreed to it. If it fails, its hooks are gone again; the DLL stays loaded,
/// because nobody knows what else it began.
pub(super) fn start(plugin: &Plugin, host: &Host) -> Result<(), String> {
    let custom = known(plugin).ok_or("it is not known")?;
    // Open until Windows has loaded it, so that it is the file that was agreed
    // to and no other.
    let file = open(&custom.dll, MAX_DLL)?;
    if hash_of(&file)? != custom.hash {
        return Err("its file has just changed".into());
    }
    let module = unsafe { load(&custom.dll) }?;
    drop(file);
    // Addresses in a crash log can then be told apart.
    log::append(&format!("plugin {}: loaded at {:#x}", plugin.id, module as usize));
    let name: Vec<u8> = START.bytes().chain([0]).collect();
    let entry = unsafe { GetProcAddress(module, name.as_ptr()) }.ok_or(format!("its DLL has no {START}"))?;
    // SAFETY: that is what this name means.
    let entry: Start = unsafe { std::mem::transmute(entry) };

    let table = RuscordHost { size: size_of::<RuscordHost>() as u32, interface: INTERFACE, find: find_role, constant, hook, log: write, last_error };
    let table: &'static Table = Box::leak(Box::new(Table { host: table, custom }));
    NOW.set(Some(Now { table: &table.host, host: (host as *const Host).cast(), hooks: Vec::new() }));
    let code = unsafe { entry(&table.host) };
    let hooks = NOW.take().map(|now| now.hooks).unwrap_or_default();
    if code == 0 {
        return Ok(());
    }
    for hook in hooks.into_iter().rev() {
        // SAFETY: Discord does not run yet.
        if let Err(e) = unsafe { hook.remove() } {
            log::append(&format!("plugin {}: a hook stays: {e}", plugin.id));
        }
    }
    Err(match code {
        PANICKED => "it panicked".into(),
        WRONG_HOST => "it was built for another Ruscord".into(),
        code => format!("its start gave the error {code}"),
    })
}

/// Only Windows' own DLLs may come with it. One next to the plugin's would not
/// be in the hash, so the person would not hear when it changes.
unsafe fn load(dll: &Path) -> Result<HMODULE, String> {
    let path: Vec<u16> = dll.as_os_str().encode_wide().chain([0]).collect();
    let mut before = 0;
    // No message box of Windows if it is not a real DLL.
    SetThreadErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX, &mut before);
    let module = LoadLibraryExW(path.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
    let error = GetLastError();
    SetThreadErrorMode(before, std::ptr::null_mut());
    match error {
        _ if !module.is_null() => Ok(module),
        ERROR_BAD_EXE_FORMAT => Err("its file is not a DLL for 64-bit Windows".into()),
        ERROR_MOD_NOT_FOUND => Err("it needs another DLL that Windows does not have".into()),
        error => Err(format!("Windows could not load it (error {error})")),
    }
}

/// For the functions in the table: nothing may leave them but a plain answer.
fn answer<R>(otherwise: R, f: impl FnOnce() -> Result<R, String>) -> R {
    let result = catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err("Ruscord failed inside".into()));
    result.unwrap_or_else(|e| {
        // A thread that ends has none any more.
        let _ = ERROR.try_with(|error| error.replace(e));
        otherwise
    })
}

/// Runs `f` if the plugin of this table starts right now, on this thread.
fn now<R>(table: *const RuscordHost, f: impl FnOnce(&Host, &mut Now) -> Result<R, String>) -> Result<R, String> {
    let run = |now: &RefCell<Option<Now>>| {
        let mut now = now.borrow_mut();
        let now = now.as_mut().filter(|n| n.table == table).ok_or("this only works while the plugin starts, on the same thread")?;
        // SAFETY: `start` has it as long as this is set.
        f(unsafe { &*now.host }, now)
    };
    NOW.try_with(run).unwrap_or(Err("this thread is ending".into()))
}

/// A name that the plugin gave.
fn name(at: *const u8, len: usize) -> Result<String, String> {
    let bytes = if len <= MAX_ROLE { mem::read_live(at as usize, len) } else { None };
    bytes.and_then(|b| String::from_utf8(b).ok()).ok_or("the name is empty, too long or not a text".into())
}

unsafe extern "C" fn find_role(table: *const RuscordHost, role: *const u8, len: usize) -> usize {
    answer(0, || now(table, |host, _| host.get(&name(role, len)?).map(|(address, _)| address)))
}

unsafe extern "C" fn constant(table: *const RuscordHost, what: *const u8, len: usize, out: *mut u32) -> i32 {
    answer(1, || {
        let value = now(table, |host, _| host.constant(&name(what, len)?))?;
        if !out.is_aligned() || !mem::readable_at(out as usize, size_of::<u32>()) {
            return Err("there is no place for the number".into());
        }
        out.write(value);
        Ok(0)
    })
}

unsafe extern "C" fn hook(table: *const RuscordHost, role: *const u8, len: usize, detour: *const c_void, original: *const AtomicUsize) -> i32 {
    answer(1, || {
        // Not whether it can be written: a page of a DLL that nobody has
        // written yet says something else.
        if !original.is_aligned() || !mem::readable_at(original as usize, size_of::<usize>()) || !mem::readable_at(detour as usize, 1) {
            return Err("the hook has no function or no place for the original".into());
        }
        // SAFETY: the plugin promises that it stays, and its DLL is never
        // unloaded.
        let original: &'static AtomicUsize = &*original;
        if original.load(Relaxed) != 0 {
            return Err("the place for the original is in use".into());
        }
        now(table, |host, now| {
            now.hooks.push(host.hook(&name(role, len)?, detour as usize, original)?);
            Ok(())
        })?;
        (*table.cast::<Table>()).custom.hooks.fetch_add(1, Relaxed);
        Ok(0)
    })
}

unsafe extern "C" fn write(table: *const RuscordHost, text: *const u8, len: usize) {
    answer((), || {
        let custom = table.cast::<Table>().as_ref().ok_or("there is no table")?.custom;
        // A character has up to 4 bytes.
        let bytes = mem::read_live(text as usize, len.min(4 * MAX_LINE)).ok_or("there is no text")?;
        let before = custom.lines.try_update(Relaxed, Relaxed, |n| Some(n.saturating_add(1))).unwrap_or_default();
        match before.cmp(&MAX_LINES) {
            std::cmp::Ordering::Less => log::append(&format!("plugin {}: {}", custom.plugin.id, line(&String::from_utf8_lossy(&bytes)))),
            std::cmp::Ordering::Equal => log::append(&format!("plugin {}: it writes too much, so the rest is left out", custom.plugin.id)),
            std::cmp::Ordering::Greater => {}
        }
        Ok(())
    })
}

unsafe extern "C" fn last_error(_: *const RuscordHost, buffer: *mut u8, room: usize) -> usize {
    let copy = |error: &RefCell<String>| {
        let error = error.borrow();
        let n = error.len().min(room);
        if !buffer.is_null() {
            std::ptr::copy_nonoverlapping(error.as_ptr(), buffer, n);
        }
        error.len()
    };
    catch_unwind(AssertUnwindSafe(|| ERROR.try_with(copy).unwrap_or(0))).unwrap_or(0)
}

/// Those that started, for `log_status`. Read without a lock, because threads
/// may have ended with one.
static RUNNING: OnceLock<Vec<&'static Custom>> = OnceLock::new();

pub(super) fn running(plugins: &[&'static Plugin]) {
    let _ = RUNNING.set(plugins.iter().filter_map(|p| known(p)).collect());
}

/// What each did so far that Ruscord knows of.
pub(super) fn status() -> impl Iterator<Item = (&'static str, String)> {
    RUNNING.get().into_iter().flatten().map(|c| (c.plugin.id, format!("hooks: {}, lines in the log: {}", c.hooks.load(Relaxed), c.lines.load(Relaxed))))
}

#[cfg(test)]
mod tests;
