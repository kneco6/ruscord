//! The hooks that put the category into Discord's settings.
//!
//! Discord's functions are called and patched only after their first bytes
//! were compared with what the scanner read from the exe file. Discord may
//! panic through the hooks (hence `C-unwind`); our own code is caught and
//! falls back to the original.

use std::cell::Cell;
use std::collections::HashSet;
use std::ffi::{c_void, OsString};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use ruscord_hook::Hook;

use serde_json::Value;

use super::draw::{draw, keep, Accents, BoxColors, Boxes, Colors, Cut, El, Floats, Icons, Kit, Shown, SmolStr, SEARCH};
use super::entry::{add_before_log_out, deselect, entries_of, host_id, ClickVtable, Entry, RVec, NO_ICON};
use super::header::Crumbs;
use super::list::{self, CanRestart, Clicks, PluginRow, State};
use super::message::{Action, Carried};
use super::model::{about, themes, AboutInfo, CATEGORY, PAGES};
use super::pages::Pages;
use super::plan::CategoryPlan;
use super::restart::{own_folder, Restart};
use super::update::{GitHub, Updates};
use super::window::{Controls, InfoWindow, PluginWindow};
use crate::guard::Marker;
use crate::host::Host;
use crate::log;
use crate::plugins::choices::Choices;
use crate::plugins::options::Opt;
use crate::plugins::{self, custom, tags, Plugin, PLUGINS};
use crate::shared::{field, later, modal};

type Categories = unsafe extern "C-unwind" fn(*mut u8, *mut c_void, *mut RVec, *mut RVec, *mut c_void, *mut c_void) -> *mut u8;
type PageView = unsafe extern "C-unwind" fn(*const Content, *const SmolStr, *const u8) -> El;
type SetPage = unsafe extern "C-unwind" fn(*mut c_void, u8, *mut c_void);
type OnMessage = unsafe extern "C-unwind" fn(*mut c_void, *const Carried, *mut c_void, *mut c_void);
type Header = unsafe extern "C-unwind" fn(*const Crumbs, *const u8) -> El;
type Notify = unsafe extern "C-unwind" fn(*mut c_void, u32, u32);
type Placeholder = unsafe extern "C-unwind" fn(*const SmolStr, *const u8) -> El;
type Frame = unsafe extern "C-unwind" fn(*const u8, usize, El, bool) -> El;
type Grow = unsafe extern "C-unwind" fn(*mut RVec);
/// Gets Discord's window and the app.
type OpenWindow = unsafe fn(*mut c_void, *mut c_void, modal::Window) -> bool;

/// What Discord's page view is about to show; only what tells pages apart.
#[repr(C)]
struct Content {
    tag: u32,
    view_id: u64,
    _unused: u64,
    element: u64,
}

impl Content {
    fn key(&self) -> u64 {
        match self.tag {
            0 | 1 => self.element,
            2 => self.view_id,
            _ => 0,
        }
    }
}

struct Ui {
    /// `None`: the pages show Discord's placeholder.
    draw: Option<(Kit, Colors)>,
    placeholder: Option<Placeholder>,
    frame: Frame,
    grow: Grow,
    notify: Notify,
    page_click: usize,
    themes: Vec<Shown>,
    /// Only grows, so that a plugin keeps its number. Locked only to copy it or
    /// to add to it, and after `choices` if both are.
    plugins: Mutex<Vec<&'static Listed>>,
    /// The roles that this Discord has, as they were before the first hook.
    roles: HashSet<String>,
    /// Finds the person's own plugins. Reads files.
    find: FindPlugins,
    /// Makes the folder for them if there is none.
    make_folder: fn(&Path) -> std::io::Result<PathBuf>,
    /// The folder is being read.
    reloading: AtomicBool,
    /// It was read once. At the start only the plugins that are on are, to not
    /// hold Discord up.
    looked: AtomicBool,
    home: PathBuf,
    about: Vec<Shown>,
    updates: Updates,
    /// One for each row of ours.
    icons: [Option<u16>; 3],
    /// The plugins were not started this time.
    after_crash: bool,
    /// Locked only to look or to save, never while Discord's code runs.
    choices: Mutex<Choices>,
    log_folder: PathBuf,
    /// Shows a folder to the person. May take long.
    open: fn(&Path),
    /// What restarts Discord, and how: gives the reason if it did not.
    restart: Option<Restart>,
    restarts: fn(&Restart) -> String,
    /// Opens a window of ours, if this Discord has what it takes.
    open_window: Option<OpenWindow>,
    guard: Guard,
}

type FindPlugins = fn(&Path) -> Vec<&'static Plugin>;

/// A plugin, and what about it stays the same while Discord runs.
struct Listed {
    plugin: &'static Plugin,
    tags: &'static [&'static str],
    /// It is the person's own.
    custom: bool,
    /// Its folder is gone, or its file is another one now.
    gone: AtomicBool,
    switch_id: &'static str,
    info_id: &'static str,
    window_id: &'static str,
    off_id: &'static str,
    /// One for each of its options.
    option_ids: &'static [&'static str],
    available: bool,
    /// It was turned on when Discord started.
    was_on: bool,
    /// It was found only after that.
    later: bool,
    /// What its options were then.
    were: Vec<Value>,
}

impl Listed {
    /// The next start would differ from this one.
    fn changed(&self, choices: &Choices) -> bool {
        let on = choices.runs(self.plugin);
        let waits = |(opt, was): (&&Opt, &Value)| opt.restart && opt.json() != *was;
        on != self.was_on || on && self.plugin.options.iter().zip(&self.were).any(waits)
    }
}

/// Leaks all of it. `has` tells if this Discord has the function of a role.
fn listed(plugin: &'static Plugin, custom: bool, choices: &Choices, has: impl Fn(&str) -> bool) -> Listed {
    choices.load_options(std::slice::from_ref(plugin));
    let id = |what: String| -> &'static str { Box::leak(what.into_boxed_str()) };
    Listed {
        plugin,
        tags: if custom { custom::tags(plugin) } else { tags::of(plugin.id) },
        custom,
        gone: AtomicBool::new(false),
        switch_id: id(format!("ruscord-switch-{}", plugin.id)),
        info_id: id(format!("ruscord-info-{}", plugin.id)),
        window_id: id(format!("ruscord-window-{}", plugin.id)),
        off_id: id(format!("ruscord-off-{}", plugin.id)),
        option_ids: plugin.options.iter().map(|opt| id(format!("ruscord-option-{}-{}", plugin.id, opt.key))).collect::<Vec<_>>().leak(),
        available: plugin.needs.iter().all(|role| has(role)),
        was_on: choices.runs(plugin),
        later: false,
        were: plugin.options.iter().map(|opt| opt.json()).collect(),
    }
}

/// All that are there at the start.
fn all_listed(plugins: &'static [Plugin], own: Vec<&'static Plugin>, choices: &Choices, has: impl Fn(&str) -> bool) -> Vec<&'static Listed> {
    let all = plugins.iter().map(|p| (p, false)).chain(own.into_iter().map(|p| (p, true)));
    all.map(|(p, custom)| &*Box::leak(Box::new(listed(p, custom, choices, &has)))).collect()
}

/// What a reload changed, for the page.
fn told_found(new: usize, changed: usize, gone: usize) -> &'static str {
    let some = |n: usize, one: &str, more: &str| match n {
        0 => None,
        1 => Some(format!("1 {one}.")),
        n => Some(format!("{n} {more}.")),
    };
    let parts = [
        some(new, "new plugin was found", "new plugins were found"),
        some(changed, "plugin has changed", "plugins have changed"),
        some(gone, "plugin is gone", "plugins are gone"),
    ];
    let parts: Vec<_> = parts.into_iter().flatten().collect();
    if parts.is_empty() {
        return "Nothing new was found.";
    }
    list::kept(parts.join(" "))
}

impl Ui {
    /// What a page says right now.
    fn says(&self, page: usize) -> Vec<Shown> {
        match page {
            0 => self.themes.clone(),
            1 => {
                let clicks = self.clicks();
                let (told, view, found) = with_pages(|p| (p.told(), p.view(), p.news()));
                let choices = lock(&self.choices);
                let mut listed: Vec<_> = self.listed().into_iter().enumerate().filter(|(_, l)| !l.gone.load(Ordering::Acquire)).collect();
                listed.sort_by_cached_key(|(_, l)| l.plugin.name.to_lowercase());
                let rows: Vec<_> = listed.iter().map(|&(index, l)| row(index, l, &choices, told.contains(&index))).collect();
                let mut changed: Vec<_> = listed.iter().filter(|(_, l)| l.changed(&choices)).map(|(_, l)| l.plugin.name).collect();
                changed.extend(self.gone_but_running());
                let state = State { after_crash: self.after_crash, changed: &changed, restart: self.can_restart(), found };
                list::page(&rows, clicks, state, &view)
            }
            _ => {
                let mut page = self.about.clone();
                // Right below the heading.
                page.insert(1, self.updates.says(self.can_restart(), self.clicks().links));
                page
            }
        }
    }

    fn can_restart(&self) -> CanRestart {
        match &self.restart {
            _ if self.guard.leaving.load(Ordering::Acquire) => CanRestart::Now,
            _ if self.updates.is_loading() => CanRestart::No,
            Some(r) if r.is_ready() => CanRestart::Yes,
            _ => CanRestart::No,
        }
    }

    /// The person's own that started with Discord, and are not there any more.
    fn gone_but_running(&self) -> Vec<&'static str> {
        let all = self.listed();
        let mut left: Vec<&Plugin> = Vec::new();
        for l in all.iter().filter(|l| l.was_on && l.gone.load(Ordering::Acquire)) {
            let id = l.plugin.id;
            let there = all.iter().any(|o| o.plugin.id == id && !o.gone.load(Ordering::Acquire));
            if !there && !left.iter().any(|p| p.id == id) {
                left.push(l.plugin);
            }
        }
        left.into_iter().map(|p| p.name).collect()
    }

    fn listed(&self) -> Vec<&'static Listed> {
        lock(&self.plugins).clone()
    }

    fn plugin(&self, index: usize) -> Option<&'static Listed> {
        lock(&self.plugins).get(index).copied().filter(|l| !l.gone.load(Ordering::Acquire))
    }

    /// There is work on a thread of its own, whose end the page shows.
    fn is_busy(&self) -> bool {
        self.updates.is_busy() || self.reloading.load(Ordering::Acquire)
    }

    /// Reads the person's choices and their own plugins again. Such a plugin
    /// starts with the next Discord, as every one does. Takes a while: not on
    /// Discord's UI thread.
    fn reload(&self) -> &'static str {
        let mut found = (self.find)(&self.home);
        let mut choices = lock(&self.choices);
        let read = choices.reload();
        let mut all = lock(&self.plugins);
        let live = |l: &&&'static Listed| !l.gone.load(Ordering::Acquire);
        for l in all.iter().filter(live).filter(|l| !l.custom) {
            choices.load_options(std::slice::from_ref(l.plugin));
        }
        let before: Vec<&'static Listed> = all.iter().filter(live).filter(|l| l.custom).copied().collect();
        let (mut new, mut changed) = (0, 0);
        for l in all.iter().filter(|l| l.custom) {
            // An unchanged one is the same as last time.
            let at = found.iter().position(|p| std::ptr::eq(*p, l.plugin));
            l.gone.store(at.is_none(), Ordering::Release);
            if let Some(at) = at {
                found.remove(at);
                choices.load_options(std::slice::from_ref(l.plugin));
                new += usize::from(!before.iter().any(|b| b.plugin.id == l.plugin.id));
            }
        }
        for plugin in found {
            let mut l = listed(plugin, true, &choices, |role| self.roles.contains(role));
            // What runs now is what was there at the start.
            l.was_on = all.iter().any(|old| old.plugin.id == plugin.id && old.was_on);
            l.later = true;
            match before.iter().any(|b| b.plugin.id == plugin.id) {
                true => changed += 1,
                false => new += 1,
            }
            all.push(Box::leak(Box::new(l)));
        }
        let still = |id: &str| all.iter().any(|l| l.custom && l.plugin.id == id && !l.gone.load(Ordering::Acquire));
        let gone = before.iter().filter(|b| !still(b.plugin.id)).count();
        let found = told_found(new, changed, gone);
        match read {
            Ok(()) => found,
            Err(e) => {
                log::append(&format!("ruscord.json was not read again: {e}"));
                list::kept(format!("ruscord.json could not be read, so what is on stays as it was. {found}"))
            }
        }
    }

    /// Reads the folder on a thread of its own. `told`: the page says what was
    /// found.
    fn begin_reload(&'static self, told: bool) {
        if self.reloading.swap(true, Ordering::AcqRel) {
            return;
        }
        self.looked.store(true, Ordering::Release);
        std::thread::spawn(move || {
            let found = log::safely("settings", "a reload", || Some(self.reload())).unwrap_or("The folder could not be read. The log says why.");
            if told {
                with_pages(|p| p.found(Some(found)));
            }
            self.reloading.store(false, Ordering::Release);
        });
    }

    /// The window that a click opens, and what opens it. `None` if the action
    /// is another one.
    fn window(&self, action: Action) -> Option<(OpenWindow, modal::Window)> {
        let window = match action {
            Action::Info(index) => {
                let (plugin, problem) = self.with_problem(index)?;
                InfoWindow { plugin, problem }.window()
            }
            Action::Window(index) => {
                let l = self.plugin(index).filter(|l| !l.plugin.options.is_empty())?;
                let (_, problem) = self.with_problem(index)?;
                let (kit, _) = self.draw.as_ref()?;
                let controls = Controls { switch_row: kit.switch_row, field: kit.field };
                PluginWindow::new(l.plugin, problem, l.option_ids, controls, save_option).window()
            }
            _ => return None,
        };
        Some((self.open_window?, window))
    }

    fn with_problem(&self, index: usize) -> Option<(&'static Plugin, Option<&'static str>)> {
        let l = self.plugin(index)?;
        Some((l.plugin, row(index, l, &lock(&self.choices), false).problem()))
    }

    fn clicks(&self) -> Clicks {
        let kit = self.draw.as_ref().map(|(kit, _)| kit);
        Clicks {
            windows: self.open_window.is_some() && kit.is_some_and(|k| k.on_click.is_some()),
            switches: kit.is_some_and(|k| k.switch_row.is_some()),
            links: kit.is_some_and(|k| k.on_click.is_some()),
            search: kit.is_some_and(|k| k.field.is_some()),
        }
    }

    /// The element for a page that says `text`.
    ///
    /// # Safety
    ///
    /// As for `draw`.
    unsafe fn element(&self, page: usize, text: &[Shown], theme: *const u8) -> Option<El> {
        match (&self.draw, self.placeholder) {
            (Some((kit, at)), _) => {
                let color = |at: u32| unsafe { (theme.add(at as usize) as *const u32).read_unaligned() };
                let boxes = kit.boxes.map(|b| Boxes { colors: b.colors.map(color), ..b });
                let floats = kit.floats.map(|f| Floats { background: color(f.background), ..f });
                let search = with_pages(|p| p.view().search);
                let accents = kit.accents.map(|a| a.map(color));
                Some(draw(&Kit { boxes, floats, accents, ..*kit }, text, &search, Colors { strong: color(at.strong), muted: color(at.muted) }, theme))
            }
            (None, Some(placeholder)) => Some(placeholder(&SmolStr::new(PAGES[page]), theme)),
            (None, None) => None,
        }
    }

    fn available(&self, index: usize) -> Option<&'static Plugin> {
        self.plugin(index).filter(|l| l.available).map(|l| l.plugin)
    }

    fn turn_all(&self, on: bool) {
        let mut choices = lock(&self.choices);
        // The person's own are left out: each has a warning of its own to read
        // before its file may run.
        let these: Vec<_> = self.listed().into_iter().enumerate().filter(|(_, l)| l.available && !l.custom && !choices.runs(l.plugin)).collect();
        let new: Vec<_> = these.iter().filter(|(_, l)| !choices.agreed(l.plugin)).map(|&(index, _)| index).collect();
        let saved = match on {
            true => choices.agree_all(&these.iter().map(|(_, l)| l.plugin).collect::<Vec<_>>()),
            false => choices.none(),
        };
        drop(choices);
        if on && saved.is_ok() {
            with_pages(|p| new.into_iter().for_each(|index| p.tell(index)));
        }
        log::append(&match saved {
            Ok(()) => format!("all plugins: {} from the next start", list::on_off(on)),
            Err(e) => format!("all plugins: the choice was not saved: {e}"),
        });
    }

    fn act(&'static self, action: Action) {
        // It was read by now, and may no longer be true.
        with_pages(|p| p.found(None));
        match action {
            Action::Toggle(index) => {
                let Some(plugin) = self.available(index) else { return };
                let mut choices = lock(&self.choices);
                let on = !choices.runs(plugin);
                let new = on && !choices.agreed(plugin);
                let saved = if on { choices.agree(plugin) } else { choices.set(plugin.id, false) };
                drop(choices);
                // It asks nothing: the plugin only starts with the next start of
                // Discord, so there is time to turn it off again.
                if new && saved.is_ok() {
                    with_pages(|p| p.tell(index));
                }
                tell(plugin, on, saved);
            }
            Action::KeepOff(index) => {
                let Some(plugin) = self.available(index) else { return };
                let mut choices = lock(&self.choices);
                if !choices.paused(plugin) {
                    return;
                }
                let saved = choices.set(plugin.id, false);
                drop(choices);
                tell(plugin, false, saved);
            }
            Action::Show(filter) => with_pages(|p| p.show(filter)),
            Action::Choose(list) => with_pages(|p| p.choose(list)),
            Action::Tag(number) => with_pages(|p| p.show_tag(tags::named(number))),
            Action::All(on) => self.turn_all(on),
            Action::OpenPluginsFolder => {
                std::thread::spawn(|| match (self.make_folder)(&self.home) {
                    Ok(folder) => (self.open)(&folder),
                    Err(e) => log::append(&format!("there is no plugins folder: {e}")),
                });
            }
            Action::Reload => self.begin_reload(true),
            // Handled where Discord's window is known, and in ours.
            Action::Info(_) | Action::Window(_) | Action::Option(_) => {}
            Action::Restart => {
                let Some(r) = self.restart.as_ref().filter(|_| self.can_restart() == CanRestart::Yes) else { return };
                if self.guard.leaving.swap(true, Ordering::AcqRel) {
                    return;
                }
                log::append("Discord restarts, as asked in the settings");
                // Every change is written while this is held, so all of them
                // are in their file now.
                drop(lock(&self.choices));
                std::thread::spawn(|| {
                    // Still here, so it did not work, and the person is asked to
                    // do it.
                    let why = (self.restarts)(r);
                    r.give_up();
                    log::append(&format!("Discord was not restarted: {why}"));
                    self.guard.leaving.store(false, Ordering::Release);
                });
            }
            Action::LookForUpdate => self.updates.look(),
            Action::Update => self.updates.get(),
            Action::WhatsNew => self.updates.show_news(),
            Action::OpenLogFolder => {
                std::thread::spawn(|| (self.open)(&self.log_folder));
            }
        }
    }
}

/// `told`: with its notice.
fn row(index: usize, l: &Listed, choices: &Choices, told: bool) -> PluginRow {
    PluginRow {
        index,
        name: l.plugin.name,
        description: l.plugin.description,
        tags: l.tags,
        custom: l.custom,
        switch_id: l.switch_id,
        info_id: l.info_id,
        window_id: l.window_id,
        off_id: l.off_id,
        settings: !l.plugin.options.is_empty(),
        on: choices.runs(l.plugin),
        paused: choices.paused(l.plugin),
        available: l.available,
        // What did not start was the file from before.
        failed: !l.later && plugins::failed(l.plugin.id),
        notice: l.plugin.notice.filter(|_| told),
    }
}

/// For a plugin's window.
fn save_option(app: *mut c_void, plugin: &'static Plugin, opt: &'static Opt, value: Value) -> Result<(), String> {
    let u = UI.get().ok_or("there are no settings")?;
    lock(&u.choices).set_option(plugin, opt, value)?;
    if let Some(id) = with_pages(|p| p.host()).filter(|_| opt.restart) {
        // The page behind the window then asks for a restart. This only
        // marks it for drawing.
        unsafe { (u.notify)(app, id[0], id[1]) };
    }
    Ok(())
}

/// If it was not saved, the next draw shows the switch as it was.
fn tell(plugin: &Plugin, on: bool, saved: Result<(), String>) {
    log::append(&match saved {
        Ok(()) => format!("plugin {}: {} from the next start", plugin.id, list::on_off(on)),
        Err(e) => format!("plugin {}: the choice was not saved: {e}", plugin.id),
    });
}

fn open_in_explorer(folder: &Path) {
    let Some(windows) = std::env::var_os("SystemRoot") else {
        return log::append("could not open a folder: SystemRoot is not set");
    };
    // Always in quotes: Explorer also splits its arguments at commas.
    let mut quoted = OsString::from("\"");
    quoted.push(folder);
    quoted.push("\"");
    if let Err(e) = std::process::Command::new(Path::new(&windows).join("explorer.exe")).raw_arg(quoted).spawn() {
        log::append(&format!("could not open a folder: {e}"));
    }
}

const RUNNING: &str = env!("CARGO_PKG_VERSION");

static UI: OnceLock<Ui> = OnceLock::new();
static OPEN: Mutex<Option<Pages>> = Mutex::new(None);
static CATEGORIES: AtomicUsize = AtomicUsize::new(0);
static PAGE_VIEW: AtomicUsize = AtomicUsize::new(0);
static SET_PAGE: AtomicUsize = AtomicUsize::new(0);
static MESSAGE: AtomicUsize = AtomicUsize::new(0);
static HEADER: AtomicUsize = AtomicUsize::new(0);
static CLICK: ClickVtable = ClickVtable::new(clicked);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn with_pages<R>(f: impl FnOnce(&mut Pages) -> R) -> R {
    f(lock(&OPEN).get_or_insert_with(Pages::default))
}

/// Runs our own code; a bug in it must not reach Discord.
fn safely<R>(what: &str, f: impl FnOnce() -> Option<R>) -> Option<R> {
    log::safely("settings", what, f)
}

/// Marks the build as crashing while something is done for the first time,
/// and for a short while after.
struct Guard {
    marker: Marker,
    /// How long after a first time a crash still counts as caused by it.
    watch: Duration,
    done: AtomicU16,
    told: AtomicBool,
    /// Discord is about to be closed by us. A marker written now would look
    /// like a crash.
    leaving: AtomicBool,
    until: Mutex<Option<Instant>>,
}

/// Their places in `PAGES`.
const PLUGINS_PAGE: usize = 1;
const ABOUT: usize = 2;

const WATCH: Duration = Duration::from_secs(10);
const STEP_SIDEBAR: u8 = 0;
const STEP_VIEW: u8 = 1;
const STEP_SET_PAGE: u8 = 2;
const STEP_CLICK: u8 = 3;
/// Plus the page number.
const STEP_PAGE: u8 = 4;
const STEP_MESSAGE: u8 = 7;
/// The first message that is ours, however long after Discord's first one.
const STEP_ACTION: u8 = 8;
const STEP_HEADER: u8 = 9;
/// The first time something is typed into our search field.
const STEP_TYPED: u8 = 10;
/// The first window of a plugin.
const STEP_WINDOW: u8 = 11;

impl Guard {
    /// False if the marker cannot be written: then don't do it at all.
    fn first(&'static self, step: u8) -> bool {
        let bit = 1 << step;
        if self.done.load(Ordering::Acquire) & bit != 0 || self.leaving.load(Ordering::Acquire) {
            return true;
        }
        // Held while writing, so that the end of an earlier watch cannot
        // delete the marker again.
        let mut until = lock(&self.until);
        if self.marker.arm().is_err() {
            return false;
        }
        self.done.fetch_or(bit, Ordering::AcqRel);
        if until.replace(Instant::now() + self.watch).is_none() {
            std::thread::spawn(|| self.wait());
        }
        true
    }

    fn wait(&self) {
        loop {
            let left = match *lock(&self.until) {
                Some(t) => t.saturating_duration_since(Instant::now()),
                None => return,
            };
            if !left.is_zero() {
                std::thread::sleep(left);
                continue;
            }
            self.clear();
        }
    }

    fn clear(&self) {
        let mut until = lock(&self.until);
        if until.take_if(|t| *t <= Instant::now()).is_some() {
            self.marker.disarm();
        }
    }
}

/// The process is exiting, by itself or because of an error.
pub fn process_exit() {
    let Some(g) = UI.get().map(|u| &u.guard) else { return };
    if g.until.try_lock().is_ok_and(|u| u.is_some()) {
        g.marker.exited_early();
    }
}

unsafe extern "C-unwind" fn categories(
    out: *mut u8,
    ui: *mut c_void,
    header: *mut RVec,
    list: *mut RVec,
    window: *mut c_void,
    cx: *mut c_void,
) -> *mut u8 {
    safely("the sidebar", || {
        let u = UI.get()?;
        let list = unsafe { list.as_mut() }?;
        let host = unsafe { host_id(entries_of(list), u.page_click) };
        let open = with_pages(|p| p.sidebar(host));
        if !u.guard.first(STEP_SIDEBAR) {
            return None;
        }
        const IDS: [&str; 3] = ["ruscord-themes", "ruscord-plugins", "ruscord-about"];
        let mut new = vec![Entry::separator(), Entry::heading(CATEGORY)];
        new.extend((0..PAGES.len()).map(|i| Entry::row(IDS[i], PAGES[i], u.icons[i], i + 1, &CLICK, open == Some(i))));
        let added = unsafe { add_before_log_out(list, new, u.grow) };
        if added && open.is_some() {
            unsafe { deselect(entries_of(list), &CLICK) };
        }
        // A search also hides Log Out, so only the first time says something.
        if !u.guard.told.swap(true, Ordering::Relaxed) {
            let what = if added { "shown" } else { "not shown: the sidebar does not end with Log Out" };
            log::append(&format!("settings category: {what}"));
        }
        Some(())
    });
    let original: Categories = std::mem::transmute(CATEGORIES.load(Ordering::Acquire));
    original(out, ui, header, list, window, cx)
}

extern "C-unwind" fn clicked(data: usize, _window: *mut c_void, app: *mut c_void) {
    let page = data.wrapping_sub(1);
    let target = safely("a click", || {
        let u = UI.get().filter(|u| page < PAGES.len() && u.guard.first(STEP_CLICK))?;
        let id = with_pages(|p| p.click(page))?;
        if page == ABOUT {
            u.updates.opened();
        }
        if page == PLUGINS_PAGE && !u.looked.load(Ordering::Acquire) {
            u.begin_reload(false);
        }
        Some((u.notify, id))
    });
    if let Some((notify, id)) = target {
        // Only redraws. Discord's page change, which reports the page, is
        // never called.
        unsafe { notify(app, id[0], id[1]) };
        follow_update(app, id);
    }
}

/// How often the page is drawn again while there is work on another thread.
const FOLLOW: Duration = Duration::from_millis(250);

thread_local! {
    /// The settings screen that is drawn again while the work goes on.
    static FOLLOWED: Cell<Option<[u32; 2]>> = const { Cell::new(None) };
}

/// The work is on a thread of its own, which must not touch Discord. So the
/// page looks by itself for news, until there is no more work or it is closed.
fn follow_update(app: *mut c_void, id: [u32; 2]) {
    if UI.get().is_some_and(Ui::is_busy) && FOLLOWED.get() != Some(id) {
        FOLLOWED.set(Some(id));
        later::notify_after(FOLLOW, followed, app, id);
    }
}

unsafe extern "C-unwind" fn followed(app: *mut c_void, a: u32, b: u32) {
    let id = [a, b];
    if FOLLOWED.get() != Some(id) {
        return;
    }
    let next = safely("news of an update", || {
        let u = UI.get()?;
        let open = with_pages(|p| matches!(p.page(), Some(PLUGINS_PAGE | ABOUT)) && p.host() == Some(id));
        // Asked before the page is drawn, so that the end is drawn too.
        open.then(|| (u.notify, u.is_busy()))
    });
    if let Some((notify, busy)) = next {
        notify(app, a, b);
        if busy {
            return later::notify_after(FOLLOW, followed, app, id);
        }
    }
    FOLLOWED.set(None);
}

unsafe extern "C-unwind" fn page_view(content: *const Content, title: *const SmolStr, theme: *const u8) -> El {
    let ours = safely("a page", || {
        let u = UI.get()?;
        u.guard.first(STEP_VIEW);
        let page = with_pages(|p| p.content(unsafe { &*content }.key()))?;
        u.guard.first(STEP_PAGE + page as u8).then(|| (u, page, u.says(page)))
    });
    if let Some((u, page, text)) = ours {
        if let Some(inner) = u.element(page, &text, theme) {
            const NAME: &str = "us-page";
            return (u.frame)(NAME.as_ptr(), NAME.len(), inner, true);
        }
    }
    let original: PageView = std::mem::transmute(PAGE_VIEW.load(Ordering::Acquire));
    original(content, title, theme)
}

unsafe extern "C-unwind" fn set_page(host: *mut c_void, page: u8, cx: *mut c_void) {
    safely("a page change", || {
        UI.get()?.guard.first(STEP_SET_PAGE);
        with_pages(|p| p.discord_page());
        Some(())
    });
    let original: SetPage = std::mem::transmute(SET_PAGE.load(Ordering::Acquire));
    original(host, page, cx)
}

/// What a message of ours says.
enum Said {
    Clicked(Action),
    /// A field's number, and its new text.
    Typed(u8, String),
}

/// Discord's settings view gets a message, mostly from a click.
unsafe extern "C-unwind" fn message(this: *mut c_void, msg: *const Carried, window: *mut c_void, app: *mut c_void) {
    safely("a message", || Some(UI.get()?.guard.first(STEP_MESSAGE)));
    let typed = || {
        let ours = UI.get()?.clicks().search;
        let (number, text) = ours.then(|| unsafe { field::read((*msg).message, (*msg).vtable) })??;
        // Another field of ours would be drawn elsewhere, and is not Discord's either.
        Some(Said::Typed(number, text))
    };
    let Some(said) = (*msg).action().map(Said::Clicked).or_else(typed) else {
        let original: OnMessage = std::mem::transmute(MESSAGE.load(Ordering::Acquire));
        return original(this, msg, window, app);
    };
    // From here on the original must not see it: it panics on messages it
    // does not know. The message is only lent to us, so its count stays.
    if let Said::Clicked(action @ (Action::Info(_) | Action::Window(_))) = said {
        let ready = safely("a plugin's window", || UI.get().filter(|u| u.guard.first(STEP_WINDOW))?.window(action));
        // Discord's code, so none of our locks is held. Nor is the settings
        // view in use: that only starts in the original.
        if ready.is_some_and(|(open, new)| !open(window, app, new)) {
            log::append("settings: Discord has no place for a plugin's window");
        }
        return;
    }
    let target = safely("a switch or link", || {
        let step = if matches!(said, Said::Clicked(_)) { STEP_ACTION } else { STEP_TYPED };
        let u = UI.get().filter(|u| u.guard.first(step))?;
        match said {
            Said::Clicked(action) => u.act(action),
            Said::Typed(SEARCH, text) => with_pages(|p| p.search(text)),
            Said::Typed(..) => return None,
        }
        Some((u.notify, with_pages(|p| p.host())?))
    });
    if let Some((notify, id)) = target {
        notify(app, id[0], id[1]);
        follow_update(app, id);
    }
}

/// Discord draws the bar at the top, before it draws the page below it. Only
/// that finds out if our page is about to close, so here nothing changes.
unsafe extern "C-unwind" fn header(crumbs: *const Crumbs, theme: *const u8) -> El {
    let title = safely("the bar at the top", || {
        let guarded = UI.get()?.guard.first(STEP_HEADER);
        with_pages(|p| p.page()).filter(|_| guarded).map(|page| PAGES[page])
    });
    let original: Header = std::mem::transmute(HEADER.load(Ordering::Acquire));
    match title {
        Some(title) => original(&(*crumbs).with_title(title), theme),
        None => original(crumbs, theme),
    }
}

impl Host<'_> {
    fn icon(&self, name: &str) -> Option<u16> {
        self.constant(name).ok()?.try_into().ok().filter(|&n| n != NO_ICON)
    }

    unsafe fn kit(&self) -> Result<(Kit, Colors), String> {
        let told = |what: &str, e: String| log::append(&format!("settings: no {what}: {e}"));
        let kit = Kit {
            new: self.call("kit.new")?,
            flex: self.call("kit.flex")?,
            flex_col: self.call("kit.flex_col")?,
            px: self.call("kit.px")?,
            gap: self.call("kit.gap")?,
            text_style: self.call("kit.text_style")?,
            text_color: self.call("kit.text_color")?,
            text: self.call("kit.text")?,
            child: self.call("kit.child")?,
            id: self.call("kit.id").ok(),
            role: self.call("kit.role").ok(),
            attr: self.call("kit.attr").ok(),
            items_start: self.call("kit.items_start").ok(),
            justify_between: self.call("kit.justify_between").ok(),
            min_w_0: self.call("kit.min_w_0").ok(),
            flex_none: self.call("kit.flex_none").ok(),
            switch_row: self.call("kit.switch_row").ok(),
            on_click: self.call("kit.on_click").ok(),
            press: self.call("look.press").ok(),
            cursor_pointer: self.call("kit.cursor_pointer").ok(),
            field: field::Parts::new(self).map_err(|e| told("search field", e)).ok(),
            boxes: self.boxes().map_err(|e| told("cards", e)).ok(),
            floats: self.floats().map_err(|e| told("a list over the page", e)).ok(),
            icons: self.icons().map_err(|e| told("icons on cards", e)).ok(),
            cut: self.cut().map_err(|e| told("cards of one height", e)).ok(),
            one_line: self.call("lists.truncate").ok(),
            opacity: self.call("kit.opacity").ok(),
            accents: self.accents().map_err(|e| told("colours for links", e)).ok(),
        };
        Ok((kit, Colors { strong: self.constant("theme.text_strong")?, muted: self.constant("theme.text_muted")? }))
    }

    unsafe fn icons(&self) -> Result<Icons, String> {
        // Only then Discord has their files.
        for name in ["icon.Settings", "icon.CircleInformation", "icon.Folder", "icon.Refresh"] {
            self.constant(name)?;
        }
        Ok(Icons { put: self.call("presence.icon")?, items_center: self.call("modal.items_center")?, tooltip: self.call("format-bar.tooltip").ok() })
    }

    fn accents(&self) -> Result<Accents, String> {
        Ok(Accents {
            link: self.constant("theme.text_link")?,
            main: self.constant("theme.primary_background")?,
            main_text: self.constant("theme.primary_text")?,
        })
    }

    unsafe fn floats(&self) -> Result<Floats, String> {
        Ok(Floats {
            absolute: self.call("modal.absolute")?,
            full_width: self.call("modal.full_width")?,
            min_height: self.call("kit.min_height")?,
            background: self.constant("theme.background_surface_high")?,
        })
    }

    unsafe fn cut(&self) -> Result<Cut, String> {
        Ok(Cut { lines: self.call("kit.line_clamp")?, dots: self.call("kit.ellipsis")?, min_height: self.call("kit.min_height")? })
    }

    unsafe fn boxes(&self) -> Result<Boxes, String> {
        Ok(Boxes {
            flex_1: self.call("kit.flex_1")?,
            min_w_0: self.call("kit.min_w_0")?,
            padding: self.call("kit.padding")?,
            rounded: self.call("kit.rounded")?,
            border_width: self.call("kit.border_width")?,
            border_color: self.call("look.border_color")?,
            bg: self.call("history.bg")?,
            colors: BoxColors {
                text: self.constant("theme.text_default")?,
                card: self.constant("theme.card_background")?,
                border: self.constant("theme.border_subtle")?,
                warning: self.constant("theme.warning_background")?,
                warning_border: self.constant("theme.warning_border")?,
                secondary: self.constant("theme.secondary_background")?,
                secondary_text: self.constant("theme.secondary_text")?,
            },
        })
    }

    /// Puts in the hook that takes our messages. Without it a click on a
    /// switch or link would crash Discord, and typing would search its own
    /// settings, so then `kit` loses all of these.
    ///
    /// # Safety
    ///
    /// Discord must not be running yet.
    unsafe fn hook_messages(&self, kit: &mut Kit) -> Option<Hook> {
        if kit.on_click.is_none() {
            kit.press = None;
        }
        if kit.switch_row.is_none() && kit.on_click.is_none() && kit.field.is_none() {
            return None;
        }
        let hook = self.hook("settings.message", message as OnMessage as usize, &MESSAGE);
        if let Err(e) = &hook {
            log::append(&format!("settings: no plugin switches: {e}"));
            (kit.switch_row, kit.on_click, kit.press, kit.field) = (None, None, None, None);
        }
        hook.ok()
    }
}

/// Takes the hooks out again, the last one first. One that cannot go may
/// still need those installed before it, so they stay in too.
unsafe fn remove(mut installed: Vec<Hook>) {
    while let Some(h) = installed.pop() {
        if let Err(e) = h.remove() {
            return log::append(&format!("settings: {} hooks stay in: {e}", installed.len() + 1));
        }
    }
}

/// Puts in the category's other hooks. After an error, some may be in.
///
/// # Safety
///
/// Discord must not be running yet.
unsafe fn hook_settings(host: &Host, installed: &mut Vec<Hook>) -> Result<(), String> {
    installed.push(host.hook("settings.set_page", set_page as SetPage as usize, &SET_PAGE)?);
    installed.push(host.hook("settings.page_view", page_view as PageView as usize, &PAGE_VIEW)?);
    match host.hook("settings.header", header as Header as usize, &HEADER) {
        Ok(h) => installed.push(h),
        Err(e) => log::append(&format!("settings: the bar at the top keeps Discord's title: {e}")),
    }
    // The sidebar goes last: without rows nobody can open our pages.
    installed.push(host.hook("settings.categories", categories as Categories as usize, &CATEGORIES)?);
    Ok(())
}

/// Installs the category. Must run before any of Discord's UI code.
///
/// # Safety
///
/// `host` must describe the image it was made from.
pub unsafe fn arm(plan: &CategoryPlan, host: &Host, info: &AboutInfo, home: &Path, marker: Marker, after_crash: bool) -> Result<(), String> {
    let mut draw = match plan {
        CategoryPlan::Off(why) => return Err(why.clone()),
        CategoryPlan::Native { .. } => host.kit().map_err(|e| log::append(&format!("settings: placeholder pages: {e}"))).ok(),
        CategoryPlan::Placeholder { .. } => None,
    };
    // Everything that can be missing or needs unpatched functions comes
    // before the first hook.
    let frame = host.call("kit.page_frame")?;
    let grow = host.call("list.grow")?;
    let notify = host.call("app.notify")?;
    let page_click = host.get("settings.row_click")?.0;
    later::init(host);
    let choices = Choices::load(home);
    let roles: HashSet<String> = host.report.functions.iter().filter(|f| host.get(&f.name).is_ok()).map(|f| f.name.clone()).collect();
    let plugins = all_listed(PLUGINS, custom::find_on(&choices), &choices, |role| roles.contains(role));

    let mut installed: Vec<Hook> = Vec::new();
    if let Some((kit, _)) = &mut draw {
        installed.extend(host.hook_messages(kit));
    }
    let open_window = match installed.is_empty() {
        true => None,
        false => modal::init(host).map_err(|e| log::append(&format!("settings: plugins have no window: {e}"))).ok().map(|()| modal::open as OpenWindow),
    };
    let ui = Ui {
        draw,
        placeholder: host.call("settings.placeholder").ok(),
        frame,
        grow,
        notify,
        page_click,
        themes: keep(themes()),
        plugins: Mutex::new(plugins),
        roles,
        find: custom::find,
        make_folder: custom::make_folder,
        reloading: AtomicBool::new(false),
        looked: AtomicBool::new(false),
        home: home.to_owned(),
        about: keep(about(info)),
        updates: Updates::new(RUNNING, Box::new(GitHub::new(home, own_folder(), RUNNING))),
        icons: ["icon.PaintPalette", "icon.PuzzlePiece", "icon.CircleInformation"].map(|name| host.icon(name)),
        after_crash,
        choices: Mutex::new(choices),
        log_folder: info.log.parent().unwrap_or(home).to_owned(),
        open: open_in_explorer,
        restart: Restart::here(),
        restarts: Restart::run,
        open_window,
        guard: Guard { marker, watch: WATCH, done: AtomicU16::new(0), told: AtomicBool::new(false), leaving: AtomicBool::new(false), until: Mutex::new(None) },
    };
    if UI.set(ui).is_err() {
        remove(installed);
        return Err("already installed".into());
    }
    let result = hook_settings(host, &mut installed);
    if result.is_err() {
        remove(installed);
    }
    if let Some(r) = UI.get().and_then(|u| u.restart.as_ref()) {
        std::thread::spawn(|| r.look());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::update::tests as update_tests;
    use crate::settings::draw::SwitchOpts;
    use crate::settings::entry::Click;
    use crate::host::testing::image;
    use crate::plugins::origin::Origin;
    use crate::settings::message::{Message, VTable};
    use crate::shared::icon::Icon;
    use std::cell::RefCell;

    thread_local! {
        static CALLS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        /// The messages of what can be clicked on the last drawn page.
        static CLICKABLE: RefCell<Vec<Carried>> = const { RefCell::new(Vec::new()) };
    }

    fn log(s: String) {
        CALLS.with_borrow_mut(|c| c.push(s));
    }
    fn calls() -> Vec<String> {
        CALLS.take()
    }

    /// Discord's theme: the colours our pages use.
    static THEME: [u32; 11] = [0xAA, 0xBB, 1, 2, 3, 4, 5, 6, 7, 8, 9];
    const COLORS: Colors = Colors { strong: 0, muted: 4 };
    fn theme() -> *const u8 {
        THEME.as_ptr().cast()
    }

    // Page parts that log only texts, switches and links.
    unsafe extern "C-unwind" fn new() -> El {
        4 as El
    }
    unsafe extern "C-unwind" fn same(e: El) -> El {
        e
    }
    unsafe extern "C-unwind" fn px(v: u8) -> f32 {
        v.into()
    }
    unsafe extern "C-unwind" fn gap(e: El, _: f32) -> El {
        e
    }
    unsafe extern "C-unwind" fn text_style(e: El, _: u16) -> El {
        e
    }
    unsafe extern "C-unwind" fn text_color(e: El, color: u32) -> El {
        assert!(THEME.contains(&color));
        e
    }
    unsafe fn str_of(t: *mut SmolStr) -> &'static str {
        let [_, ptr, len] = *(t as *const [usize; 3]);
        std::str::from_utf8(std::slice::from_raw_parts(ptr as *const u8, len)).unwrap()
    }
    unsafe extern "C-unwind" fn text(e: El, t: *mut SmolStr) -> El {
        log(str_of(t).into());
        e
    }
    unsafe extern "C-unwind" fn child(e: El, _: El) -> El {
        e
    }
    unsafe extern "C-unwind" fn switch_row(id: *mut SmolStr, _: *mut SmolStr, _: *mut SwitchOpts, on: u8, disabled: u8, m: *const Message, v: *const VTable, at: *const u8) -> El {
        assert_eq!(at, theme());
        log(format!("{} on={on} disabled={disabled}", str_of(id)));
        CLICKABLE.with_borrow_mut(|c| c.push(Carried { message: m, vtable: v }));
        4 as El
    }
    unsafe extern "C-unwind" fn on_click(e: El, m: *const Message, v: *const VTable) -> El {
        log("^ link".into());
        CLICKABLE.with_borrow_mut(|c| c.push(Carried { message: m, vtable: v }));
        e
    }
    const KIT: Kit = Kit {
        new,
        flex: same,
        flex_col: same,
        px,
        gap,
        text_style,
        text_color,
        text,
        child,
        id: None,
        role: None,
        attr: None,
        items_start: None,
        justify_between: None,
        min_w_0: None,
        flex_none: None,
        switch_row: Some(switch_row),
        on_click: Some(on_click),
        press: None,
        cursor_pointer: None,
        field: None,
        boxes: None,
        floats: None,
        icons: None,
        cut: None,
        one_line: None,
        opacity: None,
        accents: None,
    };

    /// With everything a page can have. Only the warning is logged.
    fn full_kit() -> Kit {
        unsafe extern "C-unwind" fn bg(e: El, color: u32) -> El {
            if color == 4 {
                log("warning".into());
            }
            e
        }
        let colors = BoxColors { text: 8, card: 12, border: 16, warning: 20, warning_border: 24, secondary: 36, secondary_text: 40 };
        let boxes = Boxes { flex_1: same, min_w_0: same, padding: gap, rounded: gap, border_width: gap, border_color: text_color, bg, colors };
        unsafe extern "C-unwind" fn id(e: El, _: *const u8, _: usize) -> El {
            e
        }
        unsafe extern "C-unwind" fn put(e: El, icon: *mut Icon) -> El {
            let file = str_of((icon as *mut SmolStr).byte_add(0x10));
            log(file.into());
            e
        }
        let icons = Some(Icons { put, items_center: same, tooltip: None });
        unsafe extern "C-unwind" fn lines(e: El, _: usize) -> El {
            e
        }
        let cut = Some(Cut { lines, dots: same, min_height: gap });
        let floats = Some(Floats { absolute: same, full_width: same, min_height: gap, background: 12 });
        Kit { cut, floats, one_line: Some(same), opacity: Some(gap), field: Some(field::tests::parts()), press: Some(on_click), boxes: Some(boxes), id: Some(id), icons, ..KIT }
    }

    static LATER: Opt = Opt::switch("later", "Later", "", false).at_restart();
    static NOW: Opt = Opt::switch("now", "Now", "", false);

    static TEST_PLUGINS: [Plugin; 3] = [
        Plugin { id: "a", name: "Alpha", origin: Origin::TEST, description: "Does a.", needs: &["there"], notice: None, options: &[], start: |_| Ok(()), status: None },
        Plugin { id: "b", name: "Beta", origin: Origin::TEST, description: "Does b.", needs: &["there", "gone"], notice: None, options: &[], start: |_| Ok(()), status: None },
        Plugin { id: "c", name: "Gamma", origin: Origin::TEST, description: "Does c.", needs: &["there"], notice: Some("Tells x."), options: &[&LATER, &NOW], start: |_| Ok(()), status: None },
    ];

    /// The plugins that stand in the person's folder.
    static OWN: Mutex<Vec<&'static Plugin>> = Mutex::new(Vec::new());

    /// What the opener was asked for, and whether it may finish.
    static OPENED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    static MAY_OPEN: AtomicBool = AtomicBool::new(false);
    fn slow_open(folder: &Path) {
        let t = Instant::now();
        while !MAY_OPEN.load(Ordering::Acquire) && t.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(5));
        }
        lock(&OPENED).push(folder.into());
    }

    unsafe fn open_window(window: *mut c_void, app: *mut c_void, new: modal::Window) -> bool {
        // As Discord's own code, it may come back to us.
        assert!(OPEN.try_lock().is_ok() && UI.get().unwrap().choices.try_lock().is_ok(), "nothing is locked");
        log(format!("window {:?} {} {}", new.title(), window as usize, app as usize));
        true
    }

    fn temp_home(test: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("ruscord-ui-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    fn test_ui(draw: Option<Kit>, home: &Path) -> Ui {
        let info = AboutInfo { ruscord: "0".into(), discord: None, anchors: vec![], log: r"C:\R\logs\l".into() };
        let choices = Choices::load(home);
        Ui {
            draw: draw.map(|kit| (kit, COLORS)),
            placeholder: Some(placeholder),
            frame,
            grow,
            notify,
            page_click: page_click as Click as usize,
            themes: keep(themes()),
            plugins: Mutex::new(all_listed(&TEST_PLUGINS, vec![], &choices, |role| role == "there")),
            roles: HashSet::from(["there".into()]),
            find: |_| lock(&OWN).clone(),
            make_folder: custom::make_folder,
            reloading: AtomicBool::new(false),
            looked: AtomicBool::new(true),
            home: home.into(),
            about: keep(about(&info)),
            updates: update_tests::fake().1,
            icons: [Some(0x1B5), None, Some(0x7B)],
            after_crash: false,
            choices: Mutex::new(choices),
            log_folder: info.log.parent().unwrap().into(),
            open: slow_open,
            restart: None,
            restarts: |_| panic!("no test restarts by accident"),
            open_window: Some(open_window),
            guard: Guard { marker: Marker::category(home, "1"), watch: Duration::from_millis(300), done: AtomicU16::new(0), told: AtomicBool::new(false), leaving: AtomicBool::new(false), until: Mutex::new(None) },
        }
    }

    unsafe extern "C-unwind" fn original_categories(out: *mut u8, ui: *mut c_void, header: *mut RVec, list: *mut RVec, window: *mut c_void, cx: *mut c_void) -> *mut u8 {
        assert_eq!([ui as usize, header as usize, window as usize, cx as usize], [11, 12, 13, 14]);
        log(format!("sidebar of {}", (*list).len));
        out
    }
    unsafe extern "C-unwind" fn original_view(content: *const Content, title: *const SmolStr, theme: *const u8) -> El {
        assert_eq!((title as usize, theme, (*content).tag), (21, self::theme(), 2));
        log("discord's page".into());
        1 as El
    }
    unsafe extern "C-unwind" fn original_set_page(host: *mut c_void, page: u8, cx: *mut c_void) {
        assert_eq!((host as usize, cx as usize), (31, 32));
        log(format!("set page {page}"));
    }
    unsafe extern "C-unwind" fn original_message(this: *mut c_void, msg: *const Carried, window: *mut c_void, app: *mut c_void) {
        log(format!("discord's message {} {msg:?} {} {}", this as usize, window as usize, app as usize));
    }
    unsafe extern "C-unwind" fn original_header(crumbs: *const Crumbs, at: *const u8) -> El {
        assert_eq!(at, theme());
        let words = &*(crumbs as *const [usize; 15]);
        let (parent, group) = (words[0] != usize::MAX, words[12] as u8 != 0xFF);
        log(format!("title {} parent={parent} group={group} {crumbs:?}", str_of(&words[8] as *const usize as *mut SmolStr)));
        6 as El
    }
    unsafe extern "C-unwind" fn notify(app: *mut c_void, a: u32, b: u32) {
        log(format!("redraw {a}:{b} in {}", app as usize));
    }
    unsafe extern "C-unwind" fn placeholder(_: *const SmolStr, theme: *const u8) -> El {
        assert_eq!(theme, self::theme());
        log("placeholder".into());
        2 as El
    }
    unsafe extern "C-unwind" fn frame(name: *const u8, len: usize, inner: El, flag: bool) -> El {
        let name = std::str::from_utf8(std::slice::from_raw_parts(name, len)).unwrap();
        log(format!("frame {name} {} {flag}", inner as usize));
        3 as El
    }
    unsafe extern "C-unwind" fn grow(_: *mut RVec) {
        panic!("the test list has room");
    }
    extern "C-unwind" fn page_click(_: usize, _: *mut c_void, _: *mut c_void) {}
    static PAGE_ROW: ClickVtable = ClickVtable::new(page_click);

    fn sidebar(host: [u32; 2]) -> Vec<Entry> {
        sidebar_ending(host, "us-logout")
    }

    fn sidebar_ending(host: [u32; 2], last: &'static str) -> Vec<Entry> {
        let mut click_data = [0u32; 0x20];
        click_data[14..16].copy_from_slice(&host);
        let mut list = Vec::with_capacity(16);
        list.push(Entry::row("us-account", "Account", None, click_data.as_ptr() as usize, &PAGE_ROW, true));
        list.push(Entry::separator());
        list.push(Entry::row(last, "Log Out", None, 1, &PAGE_ROW, false));
        let mut v = RVec { cap: 16, ptr: list.as_mut_ptr(), len: list.len() };
        let mut out = 0u8;
        unsafe {
            assert_eq!(categories(&mut out, 11 as _, 12 as _, &mut v, 13 as _, 14 as _), &mut out as *mut u8);
            list.set_len(v.len);
        }
        list
    }

    fn view(id: u64) -> usize {
        CLICKABLE.take();
        let content = Content { tag: 2, view_id: id, _unused: 0, element: 0 };
        unsafe { page_view(&content, 21 as _, theme()) as usize }
    }

    /// Discord draws the bar at the top for a page of its own. Returns what
    /// it wrote there.
    fn bar() -> String {
        let (title, group) = ("Sessions", "Account");
        let mut words = [7usize; 15];
        words[8..11].copy_from_slice(&[0x18, title.as_ptr() as usize, title.len()]);
        words[12..].copy_from_slice(&[0x18, group.as_ptr() as usize, group.len()]);
        let before = words;
        let at = words.as_ptr();
        assert_eq!(unsafe { header(at.cast(), theme()) }, 6 as El);
        assert_eq!(words, before, "Discord's own texts stay");
        let line = calls().pop().unwrap();
        match line.strip_suffix(&format!(" {at:?}")) {
            Some(line) => format!("{line} (as it came)"),
            None => line.rsplit_once(' ').unwrap().0.into(),
        }
    }

    /// The hooks' slots belong to one test at a time.
    static SLOTS: Mutex<()> = Mutex::new(());

    /// Discord delivers a message to its settings view.
    fn deliver(msg: &Carried) {
        unsafe { message(41 as _, msg, 43 as _, 44 as _) };
    }

    /// Clicks the nth switch or link of the last drawn page.
    fn click(n: usize) {
        CLICKABLE.with_borrow(|c| deliver(&c[n]));
    }

    fn selected(list: &[Entry]) -> Vec<u8> {
        list.iter().map(|e| e.0[0xA2]).collect()
    }

    /// Waits until nothing is watched any more.
    fn settled(home: &std::path::Path) {
        let t = Instant::now();
        while Marker::category(home, "1").is_set() {
            assert!(t.elapsed() < Duration::from_secs(5), "the marker stays");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// One settings session, through the real hook functions, with Discord's
    /// side played by the fakes above.
    #[test]
    fn a_settings_session() {
        let _slots = lock(&SLOTS);
        let home = temp_home("session");
        // Turned on when Discord still had what it needs.
        std::fs::write(home.join("ruscord.json"), r#"{ "plugins": { "b": true, "c": true } }"#).unwrap();
        let (world, updates) = update_tests::fake();
        assert!(UI.set(Ui { updates, ..test_ui(Some(full_kit()), &home) }).is_ok());
        MESSAGE.store(original_message as OnMessage as usize, Ordering::Release);
        HEADER.store(original_header as Header as usize, Ordering::Release);
        CATEGORIES.store(original_categories as Categories as usize, Ordering::Release);
        PAGE_VIEW.store(original_view as PageView as usize, Ordering::Release);
        SET_PAGE.store(original_set_page as SetPage as usize, Ordering::Release);

        // Every first time is watched for a crash, also when Discord's own
        // code runs through our hook.
        let watched = || Marker::category(&home, "1").is_set();
        assert!(!watched());
        assert_eq!(view(99), 1);
        assert!(watched(), "first page view");
        settled(&home);
        calls();

        // Settings open: five entries are added, Discord's page is shown.
        let list = sidebar([7, 9]);
        assert_eq!(selected(&list), [1, 0, 0, 0, 0, 0, 0, 0]);
        let icons: Vec<_> = list[3..6].iter().map(|e| u16::from_le_bytes([e.0[0xA0], e.0[0xA1]])).collect();
        assert_eq!(icons, [0x1B5, 0xFFFF, 0x7B]);
        assert!(watched(), "first sidebar");
        settled(&home);
        assert_eq!(view(100), 1);
        assert_eq!(calls(), ["sidebar of 8", "discord's page"]);
        assert_eq!(bar(), "title Sessions parent=true group=true (as it came)");
        assert!(watched(), "first bar at the top");
        settled(&home);

        // Click on About: only a redraw is asked for, no page change.
        clicked(3, std::ptr::null_mut(), 5 as *mut c_void);
        assert_eq!(calls(), ["redraw 7:9 in 5"]);
        assert!(watched(), "first click");
        settled(&home);
        assert_eq!(bar(), "title About parent=false group=false");
        assert_eq!(selected(&sidebar([7, 9])), [0, 0, 0, 0, 0, 1, 0, 0]);
        assert_eq!(view(100), 3);
        let about = calls();
        assert_eq!(about[..4], ["sidebar of 8", "About", "Updates", "You have Ruscord 1.1.0. It looks for new versions by itself while Discord runs."]);
        assert_eq!(about[4..6], ["Check for updates", "^ link"]);
        assert_eq!(about[about.len() - 3..], ["Open log folder", "^ link", "frame us-page 4 true"]);

        // Discord's own messages reach it as they came.
        settled(&home);
        let vtable = [0usize, 8, 8, 0];
        let theirs = Carried { message: 8 as _, vtable: vtable.as_ptr().cast() };
        deliver(&theirs);
        assert_eq!(calls(), [format!("discord's message 41 {:?} 43 44", &theirs as *const Carried)]);
        assert!(watched(), "first message");
        settled(&home);

        // The log folder opens in its own time. Discord doesn't wait for it.
        click(1);
        assert!(watched(), "first message of ours");
        assert_eq!(calls(), ["redraw 7:9 in 44"]);
        assert!(lock(&OPENED).is_empty());
        MAY_OPEN.store(true, Ordering::Release);
        let t = Instant::now();
        while lock(&OPENED).is_empty() {
            assert!(t.elapsed() < Duration::from_secs(5), "the folder never opens");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(*lock(&OPENED), [Path::new(r"C:\R\logs")]);

        // Plugins: a switch each. The second one lacks a function.
        clicked(2, std::ptr::null_mut(), 5 as *mut c_void);
        calls();
        const PAUSED: [&str; 6] =
            ["ruscord-switch-c on=0 disabled=0", "Does c.", "warning", "Paused: its internet warning changed.", "Keep it off", "^ link"];
        const GAMMA: [&str; 2] = ["ruscord-switch-c on=0 disabled=0", "Does c."];
        let page_with = |alpha: &str, gamma: &[&str]| {
            assert_eq!(view(100), 3);
            // One icon each: a gear for the one with options.
            const INFO: [&str; 2] = ["icons/CircleInformation.svg", "^ link"];
            const GEAR: [&str; 2] = ["icons/Settings.svg", "^ link"];
            let beta = ["Beta", "ruscord-switch-b on=0 disabled=1", "Not available in this Discord version."];
            // Both were off when Discord started.
            const BAR: &str = "Some plugins need a restart";
            let top: &[&str] = match (alpha.contains("on=1"), gamma[0].contains("on=1")) {
                (true, true) => &["warning", BAR, "Please restart Discord to apply your changes: Alpha, Gamma."],
                (true, false) => &["warning", BAR, "Please restart Discord to apply your changes: Alpha."],
                (false, true) => &["warning", BAR, "Please restart Discord to apply your changes: Gamma."],
                (false, false) => &[],
            };
            const PAUSES: [&str; 3] =
                ["warning", "Some plugins are paused", "Gamma is paused: its internet warning changed. Turn it on again to use it."];
            let pauses: &[&str] = if gamma == PAUSED { &PAUSES } else { &[] };
            let on = [alpha, gamma[0]].iter().filter(|s| s.contains("on=1")).count();
            let summary = format!("{on} of 3 are on. The gear opens the settings of a plugin.");
            const BUTTONS: [&str; 10] =
                ["Enable All", "^ link", "Disable All", "^ link", "icons/Folder.svg", "Plugins Folder", "^ link", "icons/Refresh.svg", "Reload", "^ link"];
            let filters = ["Show All", "\u{25BE}", "^ link"];
            let want = [&["Plugins", &summary], &BUTTONS[..], top, pauses, &filters, &INFO, &["Alpha", alpha, "Does a."], &INFO, &beta, &GEAR, &["Gamma"], gamma, &["frame us-page 4 true"]].concat();
            assert_eq!(calls(), want);
        };
        let page = |alpha: &str| page_with(alpha, &GAMMA);
        let saved = |id: &str| Choices::load(&home).is_on(id);
        let (off, on) = ("ruscord-switch-a on=0 disabled=0", "ruscord-switch-a on=1 disabled=0");
        page_with(off, &PAUSED);

        // A click toggles, saves and redraws.
        click(6);
        assert_eq!(calls(), ["redraw 7:9 in 44"]);
        assert!(saved("a"));
        page_with(on, &PAUSED);

        // Two clicks end where they started, also without a redraw between.
        click(6);
        assert!(!saved("a"));
        click(6);
        assert_eq!(calls(), ["redraw 7:9 in 44", "redraw 7:9 in 44"]);
        assert!(saved("a"));
        page_with(on, &PAUSED);

        // An unavailable plugin keeps its choice.
        click(8);
        assert!(saved("b"));
        calls();
        page_with(on, &PAUSED);

        // One with a notice is on with one click, and then says it, although
        // it was on before it had one.
        const TOLD: [&str; 4] = ["ruscord-switch-c on=1 disabled=0", "Does c.", "warning", "Tells x."];
        const ON: [&str; 2] = ["ruscord-switch-c on=1 disabled=0", "Does c."];
        let runs = || Choices::load(&home).runs(&TEST_PLUGINS[2]);
        let redraw = ["redraw 7:9 in 44"];
        assert!(!runs(), "it does not start before the person was told");
        // It can be kept off without that, and then is off like any other.
        click(11);
        assert_eq!(calls(), redraw);
        let c = Choices::load(&home);
        assert!(!c.is_on("c") && !c.agreed(&TEST_PLUGINS[2]));
        page(on);
        lock(&UI.get().unwrap().choices).set("c", true).unwrap();
        page_with(on, &PAUSED);
        click(10);
        assert_eq!(calls(), redraw);
        assert!(runs());
        // A click that comes late does not turn it off.
        deliver(&Carried { message: Message::of(Action::KeepOff(2)), vtable: &crate::settings::message::VTABLE });
        calls();
        assert!(runs());
        page_with(on, &TOLD);
        // It stays there until the page is left, and only while it is on.
        click(6);
        click(6);
        calls();
        page_with(on, &TOLD);
        click(10);
        assert!(!runs());
        calls();
        page(on);
        click(10);
        calls();
        page_with(on, &TOLD);
        clicked(3, std::ptr::null_mut(), 5 as *mut c_void);
        clicked(2, std::ptr::null_mut(), 5 as *mut c_void);
        calls();
        page_with(on, &ON);
        // What was said is not said again.
        click(10);
        calls();
        page(on);
        click(10);
        assert!(runs());
        calls();
        page_with(on, &ON);
        click(10);
        calls();
        page(on);

        // A click on an icon opens a window, and changes nothing.
        settled(&home);
        for (n, title) in [(5, "Alpha"), (7, "Beta"), (9, "Gamma Settings")] {
            click(n);
            assert_eq!(calls(), [format!("window {title:?} 43 44")]);
            assert!(watched(), "first window");
        }
        page(on);
        for stray in [Action::Window(9), Action::Info(9), Action::Window(0)] {
            deliver(&Carried { message: Message::of(stray), vtable: &crate::settings::message::VTABLE });
            assert_eq!(calls(), [""; 0], "no such window");
        }
        // What is set there is saved. The page only needs to know what waits
        // for a restart.
        let set = |opt: &'static Opt| save_option(44 as _, &TEST_PLUGINS[2], opt, true.into());
        assert_eq!((set(&NOW), calls()), (Ok(()), vec![]));
        assert_eq!((set(&LATER), calls()), (Ok(()), vec![redraw[0].to_string()]));
        let file: Value = serde_json::from_slice(&std::fs::read(home.join("ruscord.json")).unwrap()).unwrap();
        assert_eq!(file["options"]["c"], serde_json::json!({ "now": true, "later": true }));

        // A choice that cannot be saved is not shown either.
        std::fs::remove_file(home.join("ruscord.json")).unwrap();
        std::fs::create_dir_all(home.join("ruscord.json").join("x")).unwrap();
        click(6);
        assert_eq!(calls(), ["redraw 7:9 in 44"]);
        page(on);
        settled(&home);

        // Typing lists what fits, and the page is drawn again each time.
        let say = |said| field::tests::carried(said, 0x20, |message, vtable| deliver(&Carried { message, vtable }));
        let listed = || {
            field::tests::LOG.take();
            view(100);
            let field = field::tests::LOG.take()[0].clone();
            let ids = ["ruscord-switch-a", "ruscord-switch-b", "ruscord-switch-c"];
            (field, calls().iter().filter_map(|c| ids.iter().position(|id| c.starts_with(id))).collect::<Vec<_>>())
        };
        let field = |text: &str| format!("new ruscord-plugin-search {text:?}");
        say(field::tests::typed("gam"));
        assert!(watched(), "first typing");
        assert_eq!(calls(), ["redraw 7:9 in 44"]);
        assert_eq!(listed(), (field("gam"), vec![2]));
        // The list of filters opens, and closes with a choice.
        click(4);
        assert_eq!(listed(), (field("gam"), vec![2]));
        click(6);
        assert_eq!(listed(), (field("gam"), vec![]), "it is off");
        say(field::tests::x());
        assert_eq!(listed(), (field(""), vec![0]), "only what is on");
        click(4);
        listed();
        click(7);
        assert_eq!(listed(), (field(""), vec![1, 2]));
        // Discord's own settings search is not touched.
        let theirs = field::tests::typed("x");
        say(theirs);
        calls();
        say(theirs);
        assert!(calls()[0].starts_with("discord's message 41"));
        // The next visit starts afresh.
        clicked(2, std::ptr::null_mut(), 5 as *mut c_void);
        assert_eq!(listed(), (field(""), vec![0, 1, 2]));
        calls();
        settled(&home);

        // Without Log Out (a search) our rows are not there, so Discord's
        // highlight stays.
        assert_eq!(selected(&sidebar_ending([7, 9], "us-other")), [1, 0, 0]);
        assert_eq!(calls(), ["sidebar of 3"]);
        settled(&home);

        // A Discord page is picked: ours goes away.
        unsafe { set_page(31 as _, 4, 32 as _) };
        assert!(watched(), "first page change");
        assert_eq!(calls(), ["set page 4"]);
        assert_eq!(bar(), "title Sessions parent=true group=true (as it came)");
        assert_eq!(selected(&sidebar([7, 9]))[..6], [1, 0, 0, 0, 0, 0]);
        assert_eq!(view(101), 1);
        assert_eq!(calls(), ["sidebar of 8", "discord's page"]);

        // An update, from the first click on. The page is drawn again by
        // itself while there is work, and once more when it is done.
        let work = || UI.get().unwrap().is_busy();
        let follow = || unsafe { followed(44 as _, 7, 9) };
        let shows = |text: &str| {
            calls();
            view(101);
            calls().iter().any(|c| c == text)
        };
        clicked(3, std::ptr::null_mut(), 44 as _);
        assert_eq!(FOLLOWED.get(), Some([7, 9]), "it is found out if one waits already");
        update_tests::until(|| !work());
        follow();
        assert_eq!((FOLLOWED.get(), calls().last().unwrap().as_str()), (None, redraw[0]));
        let page = "https://github.com/kneco6/ruscord/releases/tag/v1.2.0".to_string();
        lock(&world.looks).push(Ok(Some(("1.2.0".into(), page.clone()))));
        lock(&world.gets).push(Ok(()));
        assert!(shows("Check for updates"));
        let hold = lock(&world.hold);
        click(0);
        assert_eq!(calls(), redraw);
        assert!(shows("Looking for updates..."));
        follow();
        assert_eq!((calls(), FOLLOWED.get()), (vec![redraw[0].to_string()], Some([7, 9])), "it goes on");
        drop(hold);
        update_tests::until(|| !work());
        follow();
        assert_eq!(FOLLOWED.get(), None);
        assert!(shows("New version found: Ruscord 1.2.0"));
        // The link, then the button.
        click(0);
        update_tests::until(|| *lock(&world.shown) == [page.clone()]);
        assert!(shows("See what's new"));
        let hold = lock(&world.hold);
        click(1);
        assert!(shows("Downloading Ruscord 1.2.0..."));
        assert_eq!(UI.get().unwrap().can_restart(), CanRestart::No, "a restart would lose it");
        // A page without news is not drawn for it, and the download goes on.
        clicked(1, std::ptr::null_mut(), 44 as _);
        calls();
        follow();
        assert_eq!((calls(), FOLLOWED.get()), (vec![], None));
        drop(hold);
        update_tests::until(|| !work());
        clicked(3, std::ptr::null_mut(), 44 as _);
        assert!(shows("Ruscord 1.2.0 is ready"));
        // An old timer does nothing.
        follow();
        assert_eq!(calls(), [""; 0]);

        // Closed with About open, then opened again: a Discord page. The bar
        // is drawn before that is known, and leaves it to be found out.
        clicked(3, std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(view(101), 3);
        assert_eq!(bar(), "title About parent=false group=false");
        assert_eq!(with_pages(|p| p.page()), Some(2));
        assert_eq!(selected(&sidebar([8, 1]))[0], 1);
        assert_eq!(view(102), 1);

        // A click with a number that is not ours does nothing.
        calls();
        clicked(0, std::ptr::null_mut(), std::ptr::null_mut());
        clicked(9, std::ptr::null_mut(), std::ptr::null_mut());
        assert!(calls().is_empty());

        // It kept running, so the marker goes.
        settled(&home);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn without_the_message_hook_there_are_no_switches() {
        let home = temp_home("no-hook");
        let (report, base) = image(&[]);
        let mut kit = full_kit();
        assert!(unsafe { Host { report: &report, base }.hook_messages(&mut kit) }.is_none());
        assert!(kit.press.is_none() && kit.field.is_none(), "nothing that sends a message");
        let u = test_ui(Some(kit), &home);
        lock(&u.choices).set("a", true).unwrap();
        for page in 0..PAGES.len() {
            assert!(unsafe { u.element(page, &u.says(page), theme()) }.is_some());
        }
        let all = calls();
        assert!(CLICKABLE.take().is_empty(), "{all:?}");
        let list = ["Alpha", "On", "Beta", "Not available in this Discord version.", "Gamma", "Off"];
        assert!(all.windows(list.len()).any(|w| w == list), "{all:?}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn options_that_wait_for_a_restart_ask_for_one() {
        static WAITS: Opt = Opt::switch("waits", "", "", false).at_restart();
        static FREE: Opt = Opt::switch("free", "", "", false);
        static ONE: [Plugin; 1] = [Plugin { id: "o", name: "O", origin: Origin::TEST, description: "", needs: &[], notice: None, options: &[&WAITS, &FREE], start: |_| Ok(()), status: None }];
        let home = temp_home("waits");
        std::fs::write(home.join("ruscord.json"), r#"{ "plugins": { "o": true }, "options": { "o": { "waits": true } } }"#).unwrap();
        let mut choices = Choices::load(&home);
        let l = listed(&ONE[0], false, &choices, |_| true);
        assert!(WAITS.on() && !l.changed(&choices), "as it was saved");
        choices.set_option(&ONE[0], &FREE, true.into()).unwrap();
        assert!(!l.changed(&choices));
        choices.set_option(&ONE[0], &WAITS, false.into()).unwrap();
        assert!(l.changed(&choices));
        choices.set("o", false).unwrap();
        assert!(l.changed(&choices), "it was on");
        choices.set("o", true).unwrap();
        choices.set_option(&ONE[0], &WAITS, true.into()).unwrap();
        assert!(!l.changed(&choices), "back where it was");

        choices.set("o", false).unwrap();
        let l = listed(&ONE[0], false, &choices, |_| true);
        choices.set_option(&ONE[0], &WAITS, false.into()).unwrap();
        assert!(!l.changed(&choices), "it is off anyway");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// Our Plugins page is open, without anything drawn.
    fn open_plugins() {
        with_pages(|p| {
            *p = Pages::default();
            p.sidebar(Some([7, 9]));
            p.content(1);
            p.click(PLUGINS_PAGE);
        });
    }

    fn top_text(u: &Ui) -> &'static str {
        match u.says(1)[0] {
            Shown::Top { text, .. } => text,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn all_plugins_are_turned_on_or_off_at_once() {
        let _slots = lock(&SLOTS);
        static MINE: Plugin = Plugin { id: "mine", name: "Mine", origin: Origin::TEST, description: "", needs: &[], notice: Some("Trust it?"), options: &[], start: |_| Ok(()), status: None };
        let home = temp_home("all");
        let u: &'static Ui = Box::leak(Box::new(test_ui(Some(full_kit()), &home)));
        lock(&u.plugins).push(Box::leak(Box::new(listed(&MINE, true, &lock(&u.choices), |_| true))));
        open_plugins();
        u.act(Action::All(true));
        let c = Choices::load(&home);
        assert_eq!(TEST_PLUGINS.iter().map(|p| c.runs(p)).collect::<Vec<_>>(), [true, false, true], "Beta cannot run");
        assert!(!c.is_on("mine"), "the person's own needs a click of its own");
        let notes = || u.says(1).iter().filter_map(|s| if let Shown::Card(s, Some(n)) = s { Some((s.name, n.text)) } else { None }).collect::<Vec<_>>();
        assert_eq!(notes(), [("Gamma", "Tells x.")], "the notice is told");
        u.act(Action::All(true));
        u.act(Action::Toggle(3));
        assert_eq!(notes(), [("Gamma", "Tells x."), ("Mine", "Trust it?")]);
        assert!(Choices::load(&home).is_on("mine"));

        u.act(Action::All(false));
        let c = Choices::load(&home);
        assert!(!["a", "b", "c", "mine"].iter().any(|id| c.is_on(id)));
        assert!(top_text(u).starts_with("0 of 4 are on."));
        with_pages(|p| *p = Pages::default());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_reload_finds_the_plugins_of_the_person() {
        let _slots = lock(&SLOTS);
        fn mine(id: &'static str, name: &'static str, notice: &'static str) -> &'static Plugin {
            Box::leak(Box::new(Plugin { id, name, origin: Origin::TEST, description: "", needs: &["there"], notice: Some(notice), options: &[], start: |_| Ok(()), status: None }))
        }
        let home = temp_home("reload");
        let u: &'static Ui = Box::leak(Box::new(test_ui(Some(full_kit()), &home)));
        open_plugins();
        let reload = |own: &[&'static Plugin]| {
            *lock(&OWN) = own.to_vec();
            u.act(Action::Reload);
            update_tests::until(|| !u.is_busy());
            top_text(u).split_once("of a plugin.").unwrap().1.trim()
        };
        let cards = || u.says(1).iter().filter_map(|s| if let Shown::Card(s, _) = s { Some((s.name, s.on, s.enabled)) } else { None }).collect::<Vec<_>>();
        const REST: [(&str, bool, bool); 3] = [("Alpha", false, true), ("Beta", false, false), ("Gamma", false, true)];
        assert_eq!(reload(&[]), "Nothing new was found.");
        let first = mine("m", "bravo", "File 1");
        assert_eq!(reload(&[first]), "1 new plugin was found.");
        assert_eq!(cards(), [REST[0], REST[1], ("bravo", false, true), REST[2]], "by name, and off");
        assert_eq!(reload(&[first]), "Nothing new was found.");
        // Its number is the next one, whatever its place on the page.
        u.act(Action::Toggle(3));
        assert_eq!(top_text(u), "1 of 4 are on. The gear opens the settings of a plugin.", "what was found is no news any more");
        assert!(u.says(1).iter().any(|s| matches!(s, Shown::Notice { text: "Please restart Discord to apply your changes: bravo.", .. })));

        // Another file with the same id waits for the person.
        let second = mine("m", "bravo", "File 2");
        assert_eq!(reload(&[second]), "1 plugin has changed.");
        assert_eq!(cards()[2], ("bravo", false, true));
        assert!(u.says(1).iter().any(|s| matches!(s, Shown::Notice { title: "Some plugins are paused", .. })));
        // A late click on the old one does nothing.
        u.act(Action::Toggle(3));
        assert!(!Choices::load(&home).runs(second));
        assert_eq!(reload(&[]), "1 plugin is gone.");
        assert_eq!(cards(), REST);
        // Back as it was at first, which the person knows.
        assert_eq!(reload(&[first, mine("n", "November", "x")]), "2 new plugins were found.");
        assert!(cards().contains(&("bravo", true, true)));

        // One that runs, and is not there any more, runs until a restart.
        let runs = Listed { was_on: true, ..listed(mine("r", "Romeo", "x"), true, &lock(&u.choices), |_| true) };
        lock(&u.plugins).push(Box::leak(Box::new(runs)));
        reload(&[]);
        assert!(!cards().iter().any(|c| c.0 == "Romeo"));
        assert!(u.says(1).iter().any(|s| matches!(s, Shown::Notice { text: "Please restart Discord to apply your changes: Romeo.", .. })));

        // A file that cannot be read changes nothing.
        u.act(Action::Toggle(0));
        let file = home.join("ruscord.json");
        std::fs::write(&file, "{ oh").unwrap();
        assert!(reload(&[]).starts_with("ruscord.json could not be read, so what is on stays as it was."));
        assert!(lock(&u.choices).is_on("a") && std::fs::read(&file).unwrap() == b"{ oh");

        // What was changed in the file counts, too.
        std::fs::write(home.join("ruscord.json"), r#"{ "plugins": { "a": true } }"#).unwrap();
        reload(&[]);
        assert_eq!(cards(), [("Alpha", true, true), REST[1], REST[2]]);
        lock(&OWN).clear();
        with_pages(|p| *p = Pages::default());
        let _ = std::fs::remove_dir_all(&home);
    }

    /// With the real reader of the folder.
    #[test]
    fn a_reload_reads_the_folder() {
        let _slots = lock(&SLOTS);
        let home = temp_home("folder-read");
        let mut u = test_ui(Some(full_kit()), &home);
        u.find = custom::find;
        let u: &'static Ui = Box::leak(Box::new(u));
        open_plugins();
        let reload = || {
            u.act(Action::Reload);
            update_tests::until(|| !u.is_busy());
            top_text(u).split_once("of a plugin.").unwrap().1.trim()
        };
        // The page looks by itself when it is first opened, and says nothing.
        u.looked.store(false, Ordering::Release);
        u.begin_reload(false);
        update_tests::until(|| !u.is_busy());
        assert!(u.looked.load(Ordering::Acquire) && top_text(u).ends_with("of a plugin."));
        assert_eq!(reload(), "Nothing new was found.");
        let folder = custom::make_folder(&home).unwrap().join("mine");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("plugin.json"), r#"{ "id": "mine", "name": "Bravo", "description": "Does it.", "author": "Di", "tags": ["Fun"], "dll": "mine.dll", "interface": 1 }"#).unwrap();
        std::fs::write(folder.join("mine.dll"), "one").unwrap();
        assert_eq!(reload(), "1 new plugin was found.");
        let l = u.plugin(3).unwrap();
        assert_eq!((l.plugin.id, l.tags, l.custom, l.available), ("custom:mine", &["Fun"][..], true, true));
        u.act(Action::Toggle(3));
        assert!(Choices::load(&home).runs(l.plugin), "the person agreed to this file");
        assert_eq!(reload(), "Nothing new was found.");

        std::fs::write(folder.join("mine.dll"), "two").unwrap();
        assert_eq!(reload(), "1 plugin has changed.");
        let l = u.plugin(4).unwrap();
        let choices = Choices::load(&home);
        assert!(choices.paused(l.plugin) && !choices.runs(l.plugin), "another file waits for the person");
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(reload(), "1 plugin is gone.");
        with_pages(|p| *p = Pages::default());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn the_plugins_folder_is_made_and_opened() {
        let _slots = lock(&SLOTS);
        static SHOWN: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
        let home = temp_home("folder");
        let mut u = test_ui(Some(full_kit()), &home);
        u.open = |folder| lock(&SHOWN).push(folder.into());
        let u: &'static Ui = Box::leak(Box::new(u));
        u.act(Action::OpenPluginsFolder);
        update_tests::until(|| !lock(&SHOWN).is_empty());
        assert_eq!(*lock(&SHOWN), [home.join("plugins")]);
        assert!(home.join("plugins").is_dir());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_click_restarts_once_and_leaves_no_marker() {
        let _slots = lock(&SLOTS);
        static RUNS: Mutex<usize> = Mutex::new(0);
        static MAY_END: AtomicBool = AtomicBool::new(false);
        let home = temp_home("restart");
        let ours = home.join("ours");
        std::fs::create_dir_all(&ours).unwrap();
        let mut u = test_ui(Some(full_kit()), &home);
        u.restart = Some(Restart::new(ours.clone(), "D".into()));
        u.restarts = |_| {
            *lock(&RUNS) += 1;
            // What was chosen is there for the next Discord.
            let home = std::env::temp_dir().join(format!("ruscord-ui-restart-{}", std::process::id()));
            assert!(Choices::load(&home).is_on("a"));
            let t = Instant::now();
            while !MAY_END.load(Ordering::Acquire) && t.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(5));
            }
            "refused".into()
        };
        let u: &'static Ui = Box::leak(Box::new(u));
        lock(&u.choices).set("a", true).unwrap();
        // The first below the heading.
        let top = || u.says(1)[1];
        let runs = || *lock(&RUNS);
        let until = |what: &dyn Fn() -> bool| {
            let t = Instant::now();
            while !what() {
                assert!(t.elapsed() < Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        // Without a launcher there is no button, and no click does anything.
        assert!(matches!(top(), Shown::Notice { text: "Please restart Discord to apply your changes: Alpha.", restart: false, .. }));
        u.act(Action::Restart);
        assert!(!u.guard.leaving.load(Ordering::Acquire));

        std::fs::write(ours.join("ruscord.exe"), "restart-now").unwrap();
        assert!(matches!(top(), Shown::Notice { restart: false, .. }), "drawing reads no program");
        u.restart.as_ref().unwrap().look();
        assert!(matches!(top(), Shown::Notice { restart: true, .. }));
        assert_eq!(runs(), 0, "only a click does it");
        u.act(Action::Restart);
        u.act(Action::Restart);
        until(&|| runs() == 1);
        assert!(matches!(top(), Shown::Notice { title: "Discord restarts", restart: false, .. }));
        // What is done for the first time now can't be taken for a crash.
        assert!(u.guard.first(STEP_HEADER) && !Marker::category(&home, "1").is_set());
        u.act(Action::Restart);

        // It was refused and Discord goes on: now the person is asked to do it.
        MAY_END.store(true, Ordering::Release);
        until(&|| matches!(top(), Shown::Notice { text: "Please restart Discord to apply your changes: Alpha.", restart: false, .. }));
        u.act(Action::Restart);
        assert_eq!(runs(), 1);
        assert!(u.guard.first(STEP_HEADER) && Marker::category(&home, "1").is_set());
        settled(&home);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn plugins_page_tells_of_a_crash() {
        let home = temp_home("crash");
        let mut u = test_ui(Some(KIT), &home);
        let tells = |u: &Ui| u.says(1).iter().any(|s| matches!(s, Shown::Notice { title: "Discord crashed", .. }));
        assert!(!tells(&u));
        u.after_crash = true;
        assert!(tells(&u));
        let _ = std::fs::remove_dir_all(&home);
    }

    const NEEDED: [&str; 3] = ["settings.set_page", "settings.page_view", "settings.categories"];

    /// Hooks an image with these functions. Returns the result, how many
    /// hooks went in, and if all could be taken out again.
    fn hooked(roles: &[&str]) -> (Result<(), String>, usize, bool) {
        let _slots = lock(&SLOTS);
        let (report, base) = image(&roles.iter().map(|r| (*r, &[][..])).collect::<Vec<_>>());
        let host = Host { report: &report, base };
        let mut installed = Vec::new();
        let result = unsafe { hook_settings(&host, &mut installed) };
        let count = installed.len();
        assert!(count == 0 || roles.iter().any(|r| host.get(r).is_err()), "a hooked function differs");
        unsafe { remove(installed) };
        (result, count, roles.iter().all(|r| host.get(r).is_ok()))
    }

    #[test]
    fn category_needs_all_hooks_but_the_bars() {
        assert_eq!(hooked(&NEEDED), (Ok(()), 3, true));
        assert_eq!(hooked(&[&NEEDED[..], &["settings.header"]].concat()), (Ok(()), 4, true));
        for gone in NEEDED {
            let rest: Vec<_> = NEEDED.into_iter().chain(["settings.header"]).filter(|r| *r != gone).collect();
            let (result, _, clean) = hooked(&rest);
            assert_eq!((result, clean), (Err(format!("{gone} was not found")), true));
        }
    }

    #[test]
    fn icons_that_are_no_index_are_left_out() {
        let (mut report, base) = image(&[]);
        for (name, v) in [("icon.A", 0), ("icon.B", 0xFFFE), ("icon.C", 0xFFFF), ("icon.D", 0x1_0001)] {
            report.constants.insert(name.into(), v);
        }
        let host = Host { report: &report, base };
        assert_eq!(["icon.A", "icon.B", "icon.C", "icon.D", "icon.E"].map(|n| host.icon(n)), [Some(0), Some(0xFFFE), None, None, None]);
    }

    #[test]
    fn without_page_parts_discords_placeholder_is_shown() {
        let home = temp_home("placeholder");
        let mut u = test_ui(None, &home);
        assert_eq!(unsafe { u.element(1, &u.says(1), theme()) }, Some(2 as El));
        assert_eq!(calls(), ["placeholder"]);
        u.placeholder = None;
        assert_eq!(unsafe { u.element(1, &u.says(1), theme()) }, None);
        let _ = std::fs::remove_dir_all(&home);
    }
}
