//! RemovedConnectionAlerts: tells which friends and servers are gone, in a
//! window that opens from the title bar, and by itself when somebody has gone.
//!
//! Ruscord keeps the names of both in `<home>/connections-<account id>.json`
//! and compares them with what the server says when Discord connects. Whoever is
//! gone is kept there with the time and the name of the picture.

use std::collections::{BTreeMap, HashMap};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_SHIFT};

use super::choices::save;
use super::options::Opt;
use super::{Origin, Plugin};
use crate::host::Host;
use crate::log;
use crate::shared::events::{self, Event};
use crate::shared::later;
use crate::shared::modal::{self, After, Color, Content, Draw, El, Kind, Place, Size, Style, Window};
use crate::shared::titlebar::{self, Button, Click};

pub const REMOVED_CONNECTION_ALERTS: Plugin = Plugin {
    id: "removed-connection-alerts",
    name: "RemovedConnectionAlerts",
    origin: Origin::better_discord("https://github.com/iyu46/RemovedConnectionAlerts", &["iris!"]),
    description: "Shows which friends and servers are gone from your account, and when: with the button in the title bar, and by itself when it happens. It can't tell who ended it, and keeps the list only on this PC.",
    needs: &NEEDS,
    notice: None,
    options: &[&JUST_CLICK],
    start,
    status: None,
};

const PARTS: [&[&str]; 4] = [events::NEEDS, titlebar::NEEDS, modal::NEEDS, later::NEEDS];
const NEEDS: [&str; PARTS[0].len() + PARTS[1].len() + PARTS[2].len() + PARTS[3].len()] = {
    let mut all = [""; PARTS[0].len() + PARTS[1].len() + PARTS[2].len() + PARTS[3].len()];
    let (mut part, mut n) = (0, 0);
    while part < PARTS.len() {
        let mut role = 0;
        while role < PARTS[part].len() {
            all[n] = PARTS[part][role];
            (role, n) = (role + 1, n + 1);
        }
        part += 1;
    }
    all
};

static JUST_CLICK: Opt = Opt::switch("just-click", "Delete without Ctrl+Shift", "A click on the x is enough to delete an entry of the history.", false);

/// Discord's number for "friend"; others are blocked people and requests.
const FRIEND: i64 = 1;
/// How many are kept that are gone, and how long a name may be.
const MAX_GONE: usize = 200;
const MAX_NAME: usize = 100;
/// So long somebody is "recently" gone, in seconds.
const RECENT: u64 = 24 * 60 * 60;

type Names = BTreeMap<u64, String>;

/// A moment, also as the person's clock showed it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct When {
    /// Since 1970.
    secs: u64,
    text: String,
}

/// A friend or a server that is gone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Gone {
    friend: bool,
    id: u64,
    name: String,
    /// What Discord calls the picture in its address.
    picture: Option<String>,
    when: When,
}

/// One account's friends and servers.
#[derive(Debug)]
struct List {
    file: PathBuf,
    friends: Names,
    servers: Names,
    /// Of both, as far as they have one. Their ids never meet.
    pictures: Names,
    /// The oldest first.
    removed: Vec<Gone>,
    /// Finished sentences that older versions of Ruscord wrote.
    gone: Vec<String>,
}

/// `None` until Discord connects.
static LIST: Mutex<Option<List>> = Mutex::new(None);

const WINDOW: &str = "removed-connections";
/// What the button at the bottom sends. No friend or server has the id 0.
const OKAY: [u64; 2] = [0, 0];

/// The window's content. It shows the list as it is at each drawing.
struct History;

impl Content for History {
    fn draw(&mut self, d: &Draw) -> El {
        let list = LIST.lock().unwrap_or_else(PoisonError::into_inner);
        let (removed, old) = list.as_ref().map_or((&[][..], &[][..]), |l| (&l.removed[..], &l.gone[..]));
        page(d, removed, old, secs_now())
    }

    fn on(&mut self, event: modal::Event, _: &Place) -> After {
        match event {
            modal::Event::Click(OKAY) => After::Close,
            modal::Event::Click(entry) if JUST_CLICK.on() || keys_held() => {
                let mut list = LIST.lock().unwrap_or_else(PoisonError::into_inner);
                if list.as_mut().is_some_and(|l| l.delete(entry)) {
                    After::Redraw
                } else {
                    After::Nothing
                }
            }
            _ => After::Nothing,
        }
    }
}

/// Whether Ctrl and Shift are down.
fn keys_held() -> bool {
    [VK_CONTROL, VK_SHIFT].iter().all(|&key| unsafe { GetKeyState(key.into()) } < 0)
}

/// On the UI thread, from a click or when somebody is gone.
fn open(&Click { window, app, .. }: &Click) {
    // SAFETY: the title bar gives both, and holds nothing of Discord's.
    unsafe {
        if !modal::redraw(window, app, WINDOW) && !modal::open(window, app, Window::new(WINDOW, "RemovedConnectionAlerts", Size::Medium, History)) {
            log::append("removed connections: the window did not open");
        }
    }
}

/// All parts, the newest first in each; those without an entry are left out.
fn page(d: &Draw, removed: &[Gone], old: &[String], now: u64) -> El {
    let part = |title, style, friend, recent| {
        let fits = move |g: &&Gone| g.friend == friend && (now.saturating_sub(g.when.secs) < RECENT) == recent;
        (title, style, removed.iter().rev().filter(fits).map(|g| entry(d, g)).collect::<Vec<_>>())
    };
    let from_before = old.iter().rev().map(|text| d.text(Style::Small, Color::Default, text)).collect();
    let parts = [
        part("Recently removed friends", Style::Title, true, true),
        part("Recently removed servers", Style::Title, false, true),
        part("History of removed friends", Style::Heading, true, false),
        part("History of removed servers", Style::Heading, false, false),
        ("From older versions", Style::Heading, from_before),
    ];
    let mut page = Vec::new();
    for (title, style, rows) in parts.into_iter().filter(|p| !p.2.is_empty()) {
        page.push(d.column(8.0, [vec![d.text(style, Color::Strong, title)], rows].concat()));
    }
    if page.is_empty() {
        page.push(d.text(Style::Body, Color::Default, "Nothing to see here for now!"));
    }
    if !removed.is_empty() && !JUST_CLICK.on() {
        page.push(d.text(Style::Small, Color::Muted, "Ctrl+Shift+Click on an x to permanently delete!"));
    }
    page.push(d.row(0.0, vec![d.button("Okay", Kind::Main, OKAY)]));
    d.column(20.0, page)
}

/// The picture with a ring around it, the name and the time, and an x.
fn entry(d: &Draw, gone: &Gone) -> El {
    const PICTURE: f32 = 48.0;
    const RING: f32 = PICTURE + 2.0 * 3.0;
    const X: f32 = 22.0;
    let picture = d.picture(&gone.address(), PICTURE, PICTURE, PICTURE / 2.0);
    let ring = d.tile(Color::Strong, RING, RING, RING / 2.0, picture);
    let when = format!("Removed at: {}", gone.when.text);
    let lines = d.column(2.0, vec![d.text(Style::BodyMedium, Color::Strong, &gone.name), d.text(Style::Small, Color::Default, &when)]);
    let x = d.tile(Color::Button, X, X, X / 2.0, Some(d.text(Style::Small, Color::ButtonText, "\u{D7}")));
    d.aside(8.0, X, d.beside(6.0, RING, ring, lines), d.press(x, gone.key()))
}

impl Gone {
    /// Tells entries apart.
    fn key(&self) -> [u64; 2] {
        [self.id, self.when.secs << 1 | u64::from(self.friend)]
    }

    /// Of the picture, or of the one that Discord shows without one.
    fn address(&self) -> String {
        const FROM: &str = "https://cdn.discordapp.com";
        let kind = if self.friend { "avatars" } else { "icons" };
        match &self.picture {
            Some(name) if is_picture(name) => format!("{FROM}/{kind}/{}/{name}.png?size=96", self.id),
            _ => format!("{FROM}/embed/avatars/{}.png", (self.id >> 22) % 6),
        }
    }
}

fn start(host: &Host) -> Result<(), String> {
    modal::init(host)?;
    later::init_after(host)?;
    titlebar::add(host, Button { id: REMOVED_CONNECTION_ALERTS.id, icon: "UserMinus", tooltip: "Removal History", action: open })?;
    for name in ["RELATIONSHIP_ADD", "RELATIONSHIP_UPDATE", "RELATIONSHIP_REMOVE", "GUILD_CREATE", "GUILD_UPDATE", "GUILD_DELETE"] {
        events::on(host, name, changed)?;
    }
    events::on(host, "READY", connected)
}

/// Also comes after an account switch and after a long loss of connection.
fn connected(e: &Event) {
    let mut list = LIST.lock().unwrap_or_else(PoisonError::into_inner);
    let now = When::now();
    *list = List::connect(&log::home(), e, now.clone()).map_err(|e| log::append(&format!("removed connections: not compared: {e}"))).ok();
    if list.as_ref().is_some_and(|l| l.removed.last().is_some_and(|g| g.when == now)) {
        titlebar::soon(open);
    }
}

fn changed(e: &Event) {
    let mut list = LIST.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(list) = list.as_mut() else { return };
    if list.hear(e, When::now()) {
        titlebar::soon(open);
    }
}

fn secs_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs())
}

impl When {
    fn now() -> When {
        let (mut t, mut utc) = unsafe { std::mem::zeroed::<(SYSTEMTIME, SYSTEMTIME)>() };
        unsafe {
            GetSystemTime(&mut utc);
            GetLocalTime(&mut t);
        }
        // Zones differ by less than a day from UTC, in steps of 15 minutes.
        let minutes = |t: &SYSTEMTIME| t.wDayOfWeek as i32 * 1440 + t.wHour as i32 * 60 + t.wMinute as i32;
        const WEEK: i32 = 7 * 1440;
        let ahead = (minutes(&t) - minutes(&utc) + 3 * WEEK / 2).rem_euclid(WEEK) - WEEK / 2;
        let ahead = (ahead as f32 / 15.0).round() as i32 * 15;
        let text = format!("{:04}/{:02}/{:02} {:02}:{:02}:{:02} {}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, zone(ahead));
        When { secs: secs_now(), text }
    }
}

/// How many minutes a clock is ahead of UTC, as `UTC+5:45`.
fn zone(ahead: i32) -> String {
    let sign = if ahead < 0 { '-' } else { '+' };
    match (ahead.abs() / 60, ahead.abs() % 60) {
        (0, 0) => "UTC".into(),
        (h, 0) => format!("UTC{sign}{h}"),
        (h, m) => format!("UTC{sign}{h}:{m:02}"),
    }
}

/// Without line breaks and other characters that nobody sees.
fn clean(name: &str) -> Option<String> {
    let unseen = |c: char| c.is_control() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    let name: String = name.chars().filter(|&c| !unseen(c)).take(MAX_NAME).collect();
    (!name.trim().is_empty()).then_some(name)
}

/// `Ann (@ann_1)`, or what there is of it.
fn person(user: &Event) -> Option<String> {
    let part = |key| user.text(key).and_then(clean);
    match (part("global_name"), part("username")) {
        (Some(name), Some(login)) => Some(format!("{name} (@{login})")),
        (name, login) => name.or(login),
    }
}

fn server(guild: &Event) -> Option<String> {
    guild.text("properties.name").or(guild.text("name")).and_then(clean)
}

/// The picture's name, if it can be a part of an address.
fn picture(e: &Event, key: &str) -> Option<String> {
    e.text(key).filter(|name| is_picture(name)).map(str::to_owned)
}

fn is_picture(name: &str) -> bool {
    (1..=64).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn server_picture(guild: &Event) -> Option<String> {
    picture(guild, "properties.icon").or_else(|| picture(guild, "icon"))
}

/// If nearly everything would vanish at once, rather trust the old list.
fn or_old(new: Names, old: &Names) -> Names {
    if new.is_empty() && old.len() > 1 {
        old.clone()
    } else {
        new
    }
}

impl List {
    /// Compares what READY says with the file, and saves it. After an error
    /// the file is as it was.
    fn connect(home: &Path, ready: &Event, now: When) -> Result<List, String> {
        let odd = |what: &str| format!("READY has no usable {what}");
        let account = ready.id("user.id").ok_or_else(|| odd("user"))?;
        let old = List::load(home.join(format!("connections-{account}.json")))?;

        let users: HashMap<u64, Event> = ready.each("users").into_iter().flatten().filter_map(|u| Some((u.id("id")?, u))).collect();
        let mut pictures = old.pictures;
        let mut has = |id, picture: Option<String>| drop(picture.map(|p| pictures.insert(id, p)));
        let (mut friends, mut others) = (Names::new(), Vec::new());
        for r in ready.each("relationships").ok_or_else(|| odd("relationships"))? {
            let (Some(id), Some(kind)) = (r.id("id"), r.number("type")) else { return Err(odd("relationships")) };
            if kind != FRIEND {
                others.push(id);
                continue;
            }
            let user = r.at("user");
            let user = user.as_ref().filter(|u| person(u).is_some()).or_else(|| users.get(&id));
            has(id, user.and_then(|u| picture(u, "avatar")));
            let name = user.and_then(person).or_else(|| old.friends.get(&id).cloned());
            friends.insert(id, name.unwrap_or_else(|| "Someone without a known name".into()));
        }
        let mut servers = Names::new();
        for g in ready.each("guilds").ok_or_else(|| odd("guilds"))? {
            let id = g.id("id").ok_or_else(|| odd("guilds"))?;
            // Without a name while its server has an outage.
            has(id, server_picture(&g));
            let name = server(&g).or_else(|| old.servers.get(&id).cloned());
            servers.insert(id, name.unwrap_or_else(|| "without a known name".into()));
        }

        let mut list = List { friends: or_old(friends, &old.friends), servers: or_old(servers, &old.servers), file: old.file, pictures, removed: old.removed, gone: old.gone };
        for (id, name) in old.friends {
            if !list.friends.contains_key(&id) && !others.contains(&id) {
                list.lose(true, id, name, &now);
            }
        }
        for (id, name) in old.servers {
            if !list.servers.contains_key(&id) {
                list.lose(false, id, name, &now);
            }
        }
        list.save()?;
        Ok(list)
    }

    fn lose(&mut self, friend: bool, id: u64, name: String, now: &When) {
        let picture = self.pictures.remove(&id);
        self.removed.push(Gone { friend, id, name, picture, when: now.clone() });
    }

    /// Whether the entry was there. It stays away if the file can be written.
    fn delete(&mut self, key: [u64; 2]) -> bool {
        let before = self.removed.len();
        self.removed.retain(|g| g.key() != key);
        let gone = self.removed.len() < before;
        if gone {
            if let Err(e) = self.save() {
                log::append(&format!("removed connections: {e}"));
            }
        }
        gone
    }

    /// Something changed while Discord runs. True if somebody is gone.
    fn hear(&mut self, e: &Event, now: When) -> bool {
        let Some(id) = e.id("id") else { return false };
        let mut gone = None;
        let user = e.at("user");
        let changed = match e.name {
            "RELATIONSHIP_REMOVE" => {
                gone = self.friends.remove(&id).map(|name| (true, name));
                false
            }
            "RELATIONSHIP_ADD" | "RELATIONSHIP_UPDATE" => match (e.number("type"), user.as_ref().and_then(person)) {
                (Some(FRIEND), Some(name)) => {
                    let new = self.has(id, user.as_ref().and_then(|u| picture(u, "avatar")));
                    self.friends.insert(id, name.clone()) != Some(name) || new
                }
                (Some(FRIEND), None) => false,
                (Some(_), _) => self.friends.remove(&id).is_some(),
                (None, _) => false,
            },
            // During an outage servers go too, but with `unavailable`.
            "GUILD_DELETE" if e.at("unavailable").is_none() || e.flag("unavailable") == Some(false) => {
                gone = self.servers.remove(&id).map(|name| (false, name));
                false
            }
            "GUILD_CREATE" | "GUILD_UPDATE" => server(e).is_some_and(|name| {
                let new = self.has(id, server_picture(e));
                self.servers.insert(id, name.clone()) != Some(name) || new
            }),
            _ => false,
        };
        let new = gone.is_some();
        if let Some((friend, name)) = gone {
            self.lose(friend, id, name, &now);
        }
        if new || changed {
            if let Err(e) = self.save() {
                log::append(&format!("removed connections: {e}"));
            }
        }
        new
    }

    /// Whether the picture is a new one. Without one, the last stays.
    fn has(&mut self, id: u64, picture: Option<String>) -> bool {
        picture.is_some_and(|p| self.pictures.insert(id, p.clone()) != Some(p))
    }

    /// Nothing, if there is no file yet. One that cannot be understood is
    /// kept aside and counts as none.
    fn load(file: PathBuf) -> Result<List, String> {
        let bytes = match std::fs::read(&file) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(List { file, friends: Names::new(), servers: Names::new(), pictures: Names::new(), removed: Vec::new(), gone: Vec::new() }),
            Err(e) => return Err(format!("the saved list cannot be read: {e}")),
        };
        let names = |v: &Value| -> Option<Names> { v.as_object()?.iter().map(|(id, name)| Some((id.parse().ok()?, name.as_str()?.to_owned()))).collect() };
        let parse = |v: Value| {
            // Files of older versions have neither pictures nor `removed`.
            let pictures = v.get("pictures").map_or(Some(Names::new()), names)?;
            let removed = v.get("removed").map_or(Some(Vec::new()), |r| serde_json::from_value(r.clone()).ok())?;
            Some((names(v.get("friends")?)?, names(v.get("servers")?)?, pictures, removed, serde_json::from_value(v.get("gone")?.clone()).ok()?))
        };
        match serde_json::from_slice(&bytes).ok().and_then(parse) {
            Some((friends, servers, pictures, removed, gone)) => Ok(List { file, friends, servers, pictures, removed, gone }),
            None => {
                std::fs::rename(&file, file.with_extension("json.bad")).map_err(|e| format!("the saved list is broken: {e}"))?;
                List::load(file)
            }
        }
    }

    fn save(&mut self) -> Result<(), String> {
        self.removed.drain(..self.removed.len().saturating_sub(MAX_GONE));
        self.pictures.retain(|id, _| self.friends.contains_key(id) || self.servers.contains_key(id));
        let names = |names: &Names| Value::Object(names.iter().map(|(id, name)| (id.to_string(), json!(name))).collect());
        let all = Map::from_iter([("friends".into(), names(&self.friends)), ("servers".into(), names(&self.servers)), ("pictures".into(), names(&self.pictures)), ("removed".into(), json!(self.removed)), ("gone".into(), json!(self.gone))]);
        save(&self.file, &all).map_err(|e| format!("the list was not saved: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::modal::tests::shown;

    fn now() -> When {
        When { secs: 1_798_000_000, text: "2026/12/23 04:26:40 UTC".into() }
    }

    /// Who is gone: f for a friend, s for a server, the id and the name.
    fn gone(l: &List) -> Vec<String> {
        assert!(l.removed.iter().all(|g| g.when == now()));
        l.removed.iter().map(|g| format!("{}{} {}", if g.friend { "f" } else { "s" }, g.id, g.name)).collect()
    }

    fn home(test: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ruscord-connections-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn friend(id: u64, name: &str) -> Value {
        json!({ "id": id.to_string(), "type": 1, "user": { "id": id.to_string(), "username": name, "global_name": null } })
    }

    fn server(id: u64, name: &str) -> Value {
        json!({ "id": id.to_string(), "name": name })
    }

    fn ready_data(friends: &[Value], servers: &[Value]) -> Value {
        json!({ "user": { "id": "7" }, "users": [], "relationships": friends, "guilds": servers })
    }

    fn ready(home: &Path, data: &Value) -> Result<List, String> {
        List::connect(home, &Event::new("READY", data), now())
    }

    /// Connects, and returns the list as it is after a restart.
    fn connect(home: &Path, friends: &[Value], servers: &[Value]) -> List {
        ready(home, &ready_data(friends, servers)).unwrap()
    }

    #[test]
    fn the_first_time_nothing_is_missing() {
        let h = home("first");
        let l = connect(&h, &[friend(1, "ann")], &[server(5, "Chess")]);
        assert!(l.removed.is_empty());
        assert_eq!((l.friends[&1].as_str(), l.servers[&5].as_str()), ("ann", "Chess"));
        assert!(h.join("connections-7.json").exists());
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn who_went_while_discord_was_closed_is_told_once() {
        let h = home("closed");
        connect(&h, &[friend(1, "ann"), friend(2, "bob")], &[server(5, "Chess"), server(6, "Go")]);
        let want = ["f1 ann", "s6 Go"];
        assert_eq!(gone(&connect(&h, &[friend(2, "bob")], &[server(5, "Chess")])), want);
        assert_eq!(gone(&connect(&h, &[friend(2, "bob")], &[server(5, "Chess")])), want, "kept, not told again");
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn an_outage_is_not_a_loss() {
        let h = home("outage");
        let mut l = connect(&h, &[], &[server(5, "Chess"), server(6, "Go")]);
        assert!(!l.hear(&Event::new("GUILD_DELETE", &json!({ "id": "5", "unavailable": true })), now()));
        assert!(!l.hear(&Event::new("GUILD_DELETE", &json!({ "id": "5", "unavailable": "?" })), now()));
        // Also when it lasts over a restart: then the server has no name.
        let l = connect(&h, &[], &[json!({ "id": "5", "unavailable": true }), server(6, "Go")]);
        assert!(l.removed.is_empty());
        assert_eq!(l.servers[&5], "Chess");
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn changes_while_discord_runs() {
        let h = home("live");
        let mut l = connect(&h, &[friend(1, "ann"), friend(2, "bob"), friend(3, "cid")], &[server(5, "Chess")]);
        let mut hear = |name, data: Value| l.hear(&Event::new(name, &data), now());
        assert!(hear("RELATIONSHIP_REMOVE", json!({ "id": "1", "type": 1 })));
        assert!(!hear("RELATIONSHIP_REMOVE", json!({ "id": "1", "type": 1 })), "only once");
        assert!(!hear("RELATIONSHIP_REMOVE", json!({ "id": "9", "type": 3 })), "a request, not a friend");
        // The person blocks a friend, which is no surprise.
        assert!(!hear("RELATIONSHIP_ADD", json!({ "id": "2", "type": 2 })));
        assert!(!hear("RELATIONSHIP_REMOVE", json!({ "id": "2", "type": 2 })));
        assert!(!hear("RELATIONSHIP_ADD", friend(4, "dan")));
        assert!(!hear("RELATIONSHIP_UPDATE", json!({ "id": "3", "type": 1, "nickname": "c" })));
        assert!(!hear("GUILD_CREATE", json!({ "id": "8", "properties": { "name": "New" } })));
        assert!(!hear("GUILD_UPDATE", server(5, "Chess Club")));
        assert!(hear("GUILD_DELETE", json!({ "id": "5" })));
        assert!(!hear("GUILD_DELETE", json!({ "id": "5" })));
        assert!(!hear("GUILD_DELETE", json!({})));
        assert_eq!(gone(&l), ["f1 ann", "s5 Chess Club"]);
        // All of it was saved.
        let again = connect(&h, &[friend(3, "cid"), friend(4, "dan")], &[server(8, "New")]);
        assert_eq!(again.removed, l.removed);
        assert_eq!(again.friends, l.friends);
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn a_blocked_friend_is_not_told_after_a_restart_either() {
        let h = home("blocked");
        connect(&h, &[friend(1, "ann")], &[]);
        assert!(connect(&h, &[json!({ "id": "1", "type": 2 })], &[]).removed.is_empty());
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn what_is_not_understood_changes_nothing() {
        let h = home("odd");
        let friends = [friend(1, "ann"), friend(2, "bob")];
        let servers = [server(5, "Chess"), server(6, "Go")];
        connect(&h, &friends, &servers);
        let file = h.join("connections-7.json");
        let before = std::fs::read(&file).unwrap();
        let good = ready_data(&friends[..1], &servers[..1]);
        for (key, odd) in [("relationships", json!(null)), ("relationships", json!([{ "type": 1 }])), ("relationships", json!([{ "id": "1" }])), ("guilds", json!(null)), ("guilds", json!([{}])), ("user", json!({}))] {
            let mut data = good.clone();
            data[key] = odd;
            assert!(ready(&h, &data).is_err(), "{key}");
            assert_eq!(std::fs::read(&file).unwrap(), before);
        }
        // Everybody gone at once is more likely a mistake.
        let l = connect(&h, &[], &servers);
        assert!(l.removed.is_empty() && l.friends.len() == 2);
        let l = connect(&h, &friends, &[]);
        assert!(l.removed.is_empty() && l.servers.len() == 2);
        // But the last one can go.
        connect(&h, &friends[..1], &servers);
        assert_eq!(connect(&h, &[], &servers).removed.len(), 2);
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn every_account_has_its_own_list() {
        let h = home("accounts");
        connect(&h, &[friend(1, "ann")], &[server(5, "Chess")]);
        let mut other = ready_data(&[friend(2, "bob")], &[server(6, "Go")]);
        other["user"]["id"] = json!("8");
        assert!(ready(&h, &other).unwrap().removed.is_empty());
        assert!(connect(&h, &[friend(1, "ann")], &[server(5, "Chess")]).removed.is_empty());
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn a_missing_or_empty_file_means_nobody_is_gone() {
        let h = home("empty");
        assert!(connect(&h, &[], &[]).removed.is_empty());
        for contents in ["", "{}", "[]"] {
            std::fs::create_dir_all(&h).unwrap();
            std::fs::write(h.join("connections-7.json"), contents).unwrap();
            let l = connect(&h, &[friend(1, "ann")], &[]);
            assert!(l.removed.is_empty() && l.gone.is_empty(), "{contents}");
        }
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn a_broken_file_is_kept_aside_and_one_in_use_stays() {
        use std::os::windows::fs::OpenOptionsExt;
        let h = home("broken");
        std::fs::create_dir_all(&h).unwrap();
        let file = h.join("connections-7.json");
        std::fs::write(&file, r#"{ "friends": 5 }"#).unwrap();
        assert!(connect(&h, &[friend(1, "ann")], &[]).removed.is_empty());
        assert_eq!(std::fs::read_to_string(h.join("connections-7.json.bad")).unwrap(), r#"{ "friends": 5 }"#);
        let before = std::fs::read(&file).unwrap();
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap();
        assert!(ready(&h, &ready_data(&[], &[])).is_err());
        drop(lock);
        assert_eq!(std::fs::read(&file).unwrap(), before);
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn names_are_found_and_made_safe_to_show() {
        let h = home("names");
        // As newer READYs have it: the people in a list of their own.
        let mut data = ready_data(&[json!({ "id": "1", "type": 1, "user_id": "1" }), json!({ "id": "2", "type": 1 })], &[json!({ "id": "5", "properties": { "name": "a\nb\u{202E}" } }), server(6, &"x".repeat(500))]);
        data["users"] = json!([{ "id": "1", "username": "ann_1", "global_name": "Ann" }]);
        let l = ready(&h, &data).unwrap();
        assert_eq!(l.friends.values().collect::<Vec<_>>(), ["Ann (@ann_1)", "Someone without a known name"]);
        assert_eq!(l.servers[&5], "ab");
        assert_eq!(l.servers[&6].len(), MAX_NAME);
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn only_the_newest_notices_stay() {
        let h = home("many");
        let servers: Vec<_> = (1..=210).map(|i| server(i, &format!("s{i}"))).collect();
        connect(&h, &[], &servers);
        let l = connect(&h, &[], &servers[209..]);
        assert_eq!(l.removed.len(), MAX_GONE);
        assert_eq!((gone(&l)[0].as_str(), gone(&l)[MAX_GONE - 1].as_str()), ("s10 s10", "s209 s209"));
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn pictures_are_kept_for_those_who_go() {
        let h = home("pictures");
        let person = |avatar: Value| json!({ "id": "1", "type": 1, "user": { "id": "1", "username": "ann", "avatar": avatar } });
        let mut l = connect(&h, &[person(json!("a_1f")), friend(2, "bob")], &[json!({ "id": "5", "properties": { "name": "Chess", "icon": "2e" } }), json!({ "id": "6", "name": "Go", "icon": "3d" })]);
        // Only what can be in an address.
        l.hear(&Event::new("RELATIONSHIP_ADD", &json!({ "id": "3", "type": 1, "user": { "username": "cid", "avatar": "../x" } })), now());
        l.hear(&Event::new("GUILD_DELETE", &json!({ "id": "6" })), now());
        // Also after a restart.
        let l = connect(&h, &[friend(9, "eva")], &[server(7, "New")]);
        assert_eq!(l.removed.iter().map(|g| (g.id, g.picture.as_deref())).collect::<Vec<_>>(), [(6, Some("3d")), (1, Some("a_1f")), (2, None), (3, None), (5, Some("2e"))]);
        assert!(l.pictures.is_empty(), "no more than needed");
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn what_older_versions_wrote_stays() {
        let h = home("older");
        std::fs::create_dir_all(&h).unwrap();
        let old = "2026-12-01: bob is no longer in your friends list.";
        let file = json!({ "friends": { "1": "Ann (ann_1)" }, "servers": {}, "gone": [old] });
        std::fs::write(h.join("connections-7.json"), file.to_string()).unwrap();
        let l = connect(&h, &[], &[]);
        assert_eq!((l.gone.as_slice(), gone(&l)), (&[old.to_owned()][..], vec!["f1 Ann (ann_1)".into()]));
        // They can still read ours.
        let v: Value = serde_json::from_slice(&std::fs::read(h.join("connections-7.json")).unwrap()).unwrap();
        assert_eq!((&v["friends"], &v["gone"]), (&json!({}), &json!([old])));
        assert_eq!(connect(&h, &[], &[]).gone, [old]);
        let _ = std::fs::remove_dir_all(&h);
    }

    const DAY: u64 = 86_400;

    fn entry_of(friend: bool, name: &str, secs: u64) -> Gone {
        Gone { friend, id: secs, name: name.into(), picture: None, when: When { secs, text: format!("day {}", secs / DAY) } }
    }

    /// The texts in the window, in their order.
    fn texts(removed: &[Gone], old: &[&str], now: u64) -> Vec<String> {
        let old: Vec<_> = old.iter().map(|s| s.to_string()).collect();
        let s = shown(|d| page(d, removed, &old, now));
        s.split('"').skip(1).step_by(2).map(str::to_owned).collect()
    }

    #[test]
    fn the_window_has_the_same_parts_as_the_original() {
        assert_eq!(texts(&[], &[], 0), ["Nothing to see here for now!", "Okay"]);
        let all = [entry_of(true, "ann", DAY), entry_of(false, "Go", DAY), entry_of(true, "bob", 3 * DAY), entry_of(true, "cid", 3 * DAY + 5), entry_of(false, "Chess", 3 * DAY)];
        let want = [
            "Recently removed friends",
            "cid", "Removed at: day 3", "\u{D7}",
            "bob", "Removed at: day 3", "\u{D7}",
            "Recently removed servers",
            "Chess", "Removed at: day 3", "\u{D7}",
            "History of removed friends",
            "ann", "Removed at: day 1", "\u{D7}",
            "History of removed servers",
            "Go", "Removed at: day 1", "\u{D7}",
            "From older versions",
            "b", "a",
            "Ctrl+Shift+Click on an x to permanently delete!",
            "Okay",
        ];
        assert_eq!(texts(&all, &["a", "b"], 4 * DAY - 1), want);
        // A clock that was set back.
        assert_eq!(texts(&all[..1], &[], 0)[0], "Recently removed friends");
    }

    #[test]
    fn a_picture_is_the_one_discord_shows() {
        let mut g = Gone { id: 5 << 22 | 7, picture: Some("a_1f".into()), ..entry_of(true, "ann", 1) };
        assert_eq!(g.address(), "https://cdn.discordapp.com/avatars/20971527/a_1f.png?size=96");
        g.friend = false;
        assert_eq!(g.address(), "https://cdn.discordapp.com/icons/20971527/a_1f.png?size=96");
        // The file may have been changed by somebody.
        for none in [None, Some("../x".into())] {
            g.picture = none;
            assert_eq!(g.address(), "https://cdn.discordapp.com/embed/avatars/5.png");
        }
        assert!(shown(|d| entry(d, &g)).contains("<https://cdn.discordapp.com/embed/avatars/5.png 96x96 r48>"));
    }

    #[test]
    fn an_entry_is_deleted_for_good_only_with_the_keys() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetKeyboardState;
        let h = home("delete");
        connect(&h, &[friend(1, "ann"), friend(2, "bob")], &[]);
        let l = connect(&h, &[json!({ "id": "3", "type": 1 })], &[]);
        let key = l.removed[0].key();
        *LIST.lock().unwrap() = Some(l);
        let place = Place { app: std::ptr::null_mut() };
        let click = |held: &[u16], data| {
            let mut keys = [0u8; 256];
            held.iter().for_each(|&k| keys[k as usize] = 0x80);
            assert_ne!(unsafe { SetKeyboardState(keys.as_ptr()) }, 0);
            History.on(modal::Event::Click(data), &place)
        };
        assert_eq!([&[][..], &[VK_CONTROL], &[VK_SHIFT]].map(|held| click(held, key)), [After::Nothing; 3]);
        assert_eq!(click(&[VK_CONTROL, VK_SHIFT], key), After::Redraw);
        assert_eq!(click(&[VK_CONTROL, VK_SHIFT], key), After::Nothing, "it is gone");
        assert_eq!(click(&[], OKAY), After::Close);
        *LIST.lock().unwrap() = None;
        assert_eq!(gone(&connect(&h, &[json!({ "id": "3", "type": 1 })], &[])), ["f2 bob"]);
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn a_time_has_its_zone() {
        assert_eq!([0, 60, -210, 345].map(zone), ["UTC", "UTC+1", "UTC-3:30", "UTC+5:45"]);
        let When { secs, text } = When::now();
        assert!(secs > 1_700_000_000);
        assert_eq!((text.split(' ').count(), text.split(' ').next().unwrap().len()), (3, 10), "{text}");
    }
}
