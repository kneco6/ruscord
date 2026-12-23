//! ServerInfo: a window that tells what Discord knows about a server, opened
//! from the server's menu.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::ptr::null;
use std::sync::atomic::{AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, DATE_SHORTDATE, TIME_NOSECONDS};
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

use super::{Origin, Plugin};
use crate::host::Host;
use crate::log;
use crate::shared::menus::{self, Action, Click, Item, Menu, Target, Weak};
use crate::shared::modal::{self, After, Color, Content, Draw, El, Event, Place, Size, Style, Window};
use crate::shared::profiles::{self, From, Whose};
use crate::shared::state::{self, Client, Guild, Person, Relation};

pub const SERVER_INFO: Plugin = Plugin {
    id: "server-info",
    name: "ServerInfo",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/serverInfo", &["V (Vendicated)", "Nuckyz"]),
    description: "Right-click a server and choose \"Server Info\" to see its owner, age, boosts and more, and which of your friends are in it. The lists only have people Discord has already loaded.",
    needs: &[
        // As in menus::SERVER.
        "media.menu_server",
        "media.menu_body",
        "media.menu_id",
        "media.menu_icon",
        "media.menu_grow",
        // As in state::NEEDS and state::CLICK.
        "channels.workspace",
        "channels.lock",
        "channels.unlock",
        "media.window_session",
        "media.menu_client",
        // As in modal::NEEDS.
        "modal.host",
        "modal.drop_host",
        "modal.new",
        "modal.open",
        "modal.close",
        "modal.entity",
        "modal.alloc",
        "modal.picture",
        "modal.add_picture",
        "modal.items_center",
        "modal.justify_center",
        "modal.width",
        "modal.height",
        "modal.full_width",
        "kit.padding",
        "kit.rounded",
        "modal.map_clicks",
        "history.bg",
        "history.new_text",
        "app.notify",
        "kit.new",
        "kit.flex",
        "kit.flex_col",
        "kit.px",
        "kit.gap",
        "kit.text_style",
        "kit.text_color",
        "kit.text",
        "kit.child",
        "kit.id",
        "kit.min_w_0",
        "kit.flex_none",
        "look.press",
        "kit.cursor_pointer",
    ],
    notice: None,
    options: &[],
    start,
    status: Some(status),
};

/// How many servers were shown, and how many could not be read.
static SHOWN: AtomicUsize = AtomicUsize::new(0);
static UNREAD: AtomicUsize = AtomicUsize::new(0);

fn status() -> String {
    format!("showed {} servers, could not read {}", SHOWN.load(Ordering::Relaxed), UNREAD.load(Ordering::Relaxed))
}

fn start(host: &Host) -> Result<(), String> {
    state::init_people(host)?;
    modal::init(host)?;
    if let Err(e) = profiles::init(host) {
        log::append(&format!("server-info: the owner cannot be clicked: {e}"));
    }
    menus::add(host, Menu::Server, entries)
}

thread_local! {
    /// The workspace with the menu that was opened last, so also with the one
    /// that is clicked.
    static WORKSPACE: Cell<Option<Weak>> = const { Cell::new(None) };
}

fn entries(target: &Target) -> Vec<Item> {
    WORKSPACE.set(target.workspace);
    let entry = |server| Item::new("Server Info", None, Action::run(open, [server, 0])).place(menus::Place::EndOfGroup("privacy"));
    target.server_id.map(entry).into_iter().collect()
}

fn open(click: &Click) {
    // SAFETY: this is a click on our entry, so on the UI thread and with
    // nothing locked.
    unsafe {
        let info = Client::of_click(click).and_then(|c| look_up(c, click.data[0]));
        let counter = if info.is_some() { &SHOWN } else { &UNREAD };
        counter.fetch_add(1, Ordering::Relaxed);
        let from = WORKSPACE.get().filter(|_| profiles::known()).map(|workspace| From { window: click.window, workspace });
        modal::open(click.window, click.app, Window::new("server-info", "Server Info", Size::Large, Info::new(info, from)).without_header());
    }
}

const TABS: [&str; 4] = ["Server Info", "Friends", "Blocked Users", "Ignored Users"];
/// A click on the owner; less than it are the tabs.
const OWNER: u64 = 0x100;

/// All of it was read when the window opened.
struct Known {
    guild: Guild,
    owner: Option<Person>,
    /// When the person at the screen did, in ms since 1970.
    joined: Option<u64>,
    channels: Option<usize>,
    /// For the tabs after the first; `None` if not known.
    people: Option<[Vec<Person>; 3]>,
}

struct Info {
    known: Option<Known>,
    /// Where the owner's profile can open.
    from: Option<From>,
    /// Which tab.
    open: usize,
    /// Those that were open: from then on they show how many they list.
    seen: [bool; TABS.len()],
}

impl Info {
    fn new(known: Option<Known>, from: Option<From>) -> Info {
        Info { known, from, open: 0, seen: [false; TABS.len()] }
    }
}

/// # Safety
///
/// As for `state::read`.
unsafe fn look_up(client: Client, server: u64) -> Option<Known> {
    state::read(client, |s| {
        let guild = s.guild(server)?;
        let relations = s.relations();
        let users: BTreeSet<u64> = relations.iter().flatten().map(|r| r.user).collect();
        let here = s.members_among(server, &users);
        let wanted = here.iter().flatten().copied().chain([guild.owner]).collect();
        let people = s.people(&wanted);
        let owner = people.iter().flatten().find(|p| p.id == guild.owner).cloned();
        let of = |fits: fn(&Relation) -> bool| {
            let is = |p: &&Person| relations.iter().flatten().any(|r| r.user == p.id && fits(r)) && here.iter().flatten().any(|&u| u == p.id);
            let mut list: Vec<Person> = people.iter().flatten().filter(is).cloned().collect();
            list.sort_by_key(|p| p.shown().to_lowercase());
            list
        };
        let all_known = relations.is_some() && here.is_some() && people.is_some();
        let people = all_known.then(|| [of(|r| r.friend), of(|r| r.blocked), of(|r| r.ignored)]);
        let joined = s.account_id().and_then(|me| s.joined(server, me));
        Some(Known { owner, joined, channels: s.channel_count(server), people, guild })
    })?
}

/// The text of a field, and how it looks.
type Value = (String, Style, Color);

/// In rows of three. The owner comes before them, with a picture.
fn fields(known: &Known) -> [(&'static str, Value); 8] {
    let g = &known.guild;
    let plain = |text: Option<String>, unknown: &str| (text.unwrap_or(unknown.into()), Style::Body, Color::Default);
    let time = |ms: Option<u64>, unknown: &str| (ms.and_then(local_time).unwrap_or(unknown.into()), Style::BodyMedium, Color::Default);
    let vanity = g.vanity.as_ref().filter(|v| !v.is_empty());
    let level = if g.boost_level <= 3 { g.boost_level.to_string() } else { "?".into() };
    let verification = ["None", "Low", "Medium", "High", "Highest"].get(usize::from(g.verification));
    [
        ("Created At", time(state::created(g.id), "?")),
        ("Joined At", time(known.joined, "-")),
        ("Vanity Link", vanity.map_or(plain(None, "-"), |v| (format!("discord.gg/{v}"), Style::Body, Color::Link))),
        ("Preferred Locale", plain(g.locale.clone(), "-")),
        ("Verification Level", plain(verification.map(|v| v.to_string()), "?")),
        ("Server Boosts", plain(Some(format!("{} (Level {level})", g.boosts.map_or("?".into(), |n| n.to_string()))), "?")),
        ("Channels", plain(known.channels.map(|n| n.to_string()), "?")),
        // Without @everyone, which every server has.
        ("Roles", plain(g.roles.len().checked_sub(1).map(|n| n.to_string()), "?")),
    ]
}

/// How far the parts stand in from the sides of what Discord leaves us.
const HEADER_IN: f32 = 10.0;
const TABS_IN: f32 = 12.0;
const TEXT_IN: f32 = 16.0;
/// From the last line to where Discord's own margin starts.
const FOOT: f32 = 31.0;

impl Content for Info {
    fn draw(&mut self, d: &Draw) -> El {
        let Some(known) = &self.known else {
            let text = d.text(Style::Body, Color::Muted, "Ruscord could not read this server.");
            return d.column(16.0, vec![top(d, d.space(0.0)), d.inset(TEXT_IN, text), d.space(FOOT)]);
        };
        let count = |n: usize| known.people.as_ref().filter(|_| self.seen[n]).and_then(|p| Some(p.get(n.checked_sub(1)?)?.len()));
        let names: Vec<String> = TABS.iter().enumerate().map(|(n, name)| count(n).map_or(name.to_string(), |c| format!("{name} ({c})"))).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let open = match self.open.checked_sub(1) {
            None => about(d, known, self.from.is_some()),
            Some(n) => people(d, known.people.as_ref().map(|p| &p[n][..])),
        };
        let tabs = d.inset(TABS_IN, d.tab_bar(&names, self.open, |n| [n as u64, 0]));
        let banner = known.guild.banner_url(1024).filter(|_| self.open == 0).and_then(|url| d.picture(&url, BANNER.0, BANNER.1, 0.0));
        let mut parts = vec![top(d, header(d, &known.guild)), d.space(32.0), tabs];
        parts.extend(banner.into_iter().flat_map(|b| [d.space(16.0), d.inset(BANNER_IN, b)]));
        parts.extend([d.space(28.0), d.inset(TEXT_IN, open), d.space(FOOT)]);
        d.column(0.0, parts)
    }

    fn on(&mut self, event: Event, place: &Place) -> After {
        match event {
            Event::Click([OWNER, _]) => {
                let (Some(known), Some(from)) = (&self.known, self.from) else { return After::Nothing };
                // SAFETY: this is a click, so on the UI thread, in the app that
                // the menu was in.
                unsafe { profiles::open_soon(place.app, from, Whose { user: known.guild.owner, server: Some(known.guild.id) }) };
                After::Close
            }
            Event::Click([tab, _]) if tab < TABS.len() as u64 && tab != self.open as u64 => {
                self.open = tab as usize;
                self.seen[self.open] = true;
                After::Redraw
            }
            _ => After::Nothing,
        }
    }
}

/// As wide as the window inside, less a little, and cropped to the original's
/// height.
const BANNER_IN: f32 = 8.0;
const BANNER: (f32, f32) = (614.0, 334.0);

/// `left` with the X in the corner, which stands a little in the margin at the
/// right. Without one Discord's own header is above.
fn top(d: &Draw, left: El) -> El {
    let left = d.inset(HEADER_IN, left);
    match d.x() {
        Some(x) => d.wide(638.0, d.corner(24.0, d.column(0.0, vec![d.space(18.0), left]), x)),
        None => left,
    }
}

fn header(d: &Draw, guild: &Guild) -> El {
    const SIDE: f32 = 48.0;
    // Without a picture Discord shows the words' first letters.
    let letters = || {
        let letters: String = guild.name.split_whitespace().filter_map(|w| w.chars().next()).take(3).collect();
        d.tile(Color::Card, SIDE, SIDE, 0.0, Some(d.text(Style::BodyMedium, Color::Default, &letters)))
    };
    let icon = guild.icon_url(128).and_then(|url| d.picture(&url, SIDE, SIDE, 0.0)).unwrap_or_else(letters);
    let mut lines = vec![d.text(Style::BodyMedium, Color::Default, &guild.name)];
    lines.extend(guild.description.as_ref().map(|text| d.text(Style::Small, Color::Default, text)));
    d.row(10.0, vec![icon, d.column(3.0, lines)])
}

fn person(d: &Draw, person: &Person, side: f32) -> Option<El> {
    d.picture(&person.picture_url(128), side, side, side / 2.0)
}

fn about(d: &Draw, known: &Known, opens: bool) -> El {
    const COLUMNS: usize = 3;
    let field = |name: &str, value: El| d.column(7.0, vec![d.text(Style::BodyMedium, Color::Default, name), value]);
    let owner = match &known.owner {
        Some(owner) => {
            const CLICK: [u64; 2] = [OWNER, 0];
            let mut row: Vec<El> = person(d, owner, 20.0).map(|p| if opens { d.press(p, CLICK) } else { p }).into_iter().collect();
            let name = d.mention(&format!("@{}", owner.shown()));
            // The line is a little higher than the others.
            row.extend([if opens { d.link(name, CLICK) } else { name }, d.space(24.0)]);
            d.row(3.0, row)
        }
        None => d.text(Style::Body, Color::Muted, &format!("Not loaded (ID {})", known.guild.owner)),
    };
    let mut all = vec![field("Server Owner", owner)];
    all.extend(fields(known).into_iter().map(|(name, (text, style, color))| field(name, d.text(style, color, &text))));
    d.column(14.0, all.chunks(COLUMNS).map(|row| d.columns(16.0, row.to_vec())).collect())
}

fn people(d: &Draw, list: Option<&[Person]>) -> El {
    let Some(list) = list else {
        return d.text(Style::Body, Color::Muted, "Ruscord could not read who is in this server.");
    };
    let row = |p: &Person| {
        let mut names = vec![d.text(Style::BodyMedium, Color::Strong, p.shown())];
        if p.shown() != p.name {
            names.push(d.text(Style::Small, Color::Muted, &p.name));
        }
        let mut row: Vec<El> = person(d, p, 32.0).into_iter().collect();
        row.push(d.column(0.0, names));
        d.card(None, 8.0, 8.0, d.row(12.0, row))
    };
    let mut rows: Vec<El> = list.iter().map(row).collect();
    rows.push(d.text(Style::Small, Color::Muted, "Only people that Discord has already loaded for this server."));
    d.column(1.0, rows)
}

/// A time in ms since 1970 as this PC writes it: its zone, its order.
fn local_time(ms: u64) -> Option<String> {
    /// From 1601, where Windows starts, in ms.
    const START: u64 = 11_644_473_600_000;
    let ticks = ms.checked_add(START)?.checked_mul(10_000)?;
    let file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    // SAFETY: plain values, and a null zone is the PC's own.
    unsafe {
        let (mut utc, mut local): (SYSTEMTIME, SYSTEMTIME) = std::mem::zeroed();
        let done = FileTimeToSystemTime(&file, &mut utc) != 0 && SystemTimeToTzSpecificLocalTime(null(), &utc, &mut local) != 0;
        done.then(|| written(&local, None))?
    }
}

/// `language`: such as "de-DE", or the PC's own.
fn written(time: &SYSTEMTIME, language: Option<&str>) -> Option<String> {
    let language: Option<Vec<u16>> = language.map(|l| l.encode_utf16().chain([0]).collect());
    let language = language.as_ref().map_or(null(), |l| l.as_ptr());
    let (mut day, mut clock) = ([0u16; 80], [0u16; 80]);
    // SAFETY: the lengths are those of the buffers.
    let lengths = unsafe {
        [
            GetDateFormatEx(language, DATE_SHORTDATE, time, null(), day.as_mut_ptr(), day.len() as i32, null()),
            GetTimeFormatEx(language, TIME_NOSECONDS, time, null(), clock.as_mut_ptr(), clock.len() as i32),
        ]
    };
    // With the zero at the end; 0 if it failed.
    let text = |buffer: &[u16], length: i32| Some(String::from_utf16_lossy(buffer.get(..usize::try_from(length).ok()?.checked_sub(1)?)?));
    Some(format!("{} {}", text(&day, lengths[0])?, text(&clock, lengths[1])?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::modal::testing::{click, drawing, shown};
    use crate::shared::profiles::testing::{ASKED, FROM};
    use crate::shared::state::testing::{server, target, FakeGuild, FRIEND, JOINED, ME, SERVER, STRANGER};

    fn info(guild: FakeGuild) -> Info {
        let target = target(Some(ME), &[guild]);
        let known = unsafe { look_up(Client::of_target(&target).unwrap(), SERVER) };
        Info::new(known, Some(FROM))
    }

    fn texts(info: &mut Info) -> Vec<String> {
        drawing(|d| info.draw(d)).texts
    }

    #[test]
    fn one_entry_opens_the_window() {
        let items = entries(&Target { server_id: Some(SERVER), ..Target::default() });
        let [Item { label, action: Action::Run(_, data), .. }] = &items[..] else { panic!("one entry") };
        assert_eq!((label.as_str(), data[0]), ("Server Info", SERVER));
        assert!(entries(&Target::default()).is_empty(), "no server");
    }

    #[test]
    fn a_click_on_the_owner_closes_this_and_opens_the_profile() {
        let mut info = info(server());
        let count = |info: &mut Info| {
            let all = shown(|d| info.draw(d));
            ["click:", "hover=line"].map(|part| all.matches(part).count())
        };
        let [clicks, lines] = count(&mut info);
        assert_eq!(lines, 1, "the name");
        assert_eq!(click(&mut info, [OWNER, 0]), After::Close);
        let (_, from, whose) = ASKED.take().unwrap();
        assert_eq!((from, whose), (FROM, Whose { user: FRIEND, server: Some(SERVER) }));

        info.from = None;
        assert_eq!(count(&mut info), [clicks - 2, 0], "neither the picture nor the name");
        assert_eq!((click(&mut info, [OWNER, 0]), ASKED.take()), (After::Nothing, None));
        info.from = Some(FROM);
        info.known.as_mut().unwrap().owner = None;
        assert_eq!(count(&mut info), [clicks - 2, 0], "nobody to click on");
    }

    #[test]
    fn remembers_where_the_menu_was() {
        entries(&Target { server_id: Some(SERVER), workspace: Some(FROM.workspace), ..Target::default() });
        assert_eq!(WORKSPACE.get(), Some(FROM.workspace));
        entries(&Target { server_id: Some(SERVER), ..Target::default() });
        assert_eq!(WORKSPACE.get(), None);
    }

    #[test]
    fn tells_about_the_server() {
        let mut info = info(server());
        let [created, joined] = [state::created(SERVER).unwrap(), JOINED].map(|ms| local_time(ms).unwrap());
        assert_eq!(
            texts(&mut info),
            [
                "Stardust Crusaders", "Rocks", "Server Info", "Friends", "Blocked Users", "Ignored Users",
                "Server Owner", "@Jotaro", "Created At", &created, "Joined At", &joined,
                "Vanity Link", "discord.gg/stardust", "Preferred Locale", "de", "Verification Level", "High",
                "Server Boosts", "14 (Level 2)", "Channels", "3", "Roles", "1",
            ]
        );
        let pictures = drawing(|d| info.draw(d)).pictures;
        assert!(pictures[0].starts_with(&format!("https://cdn.discordapp.com/icons/{SERVER}/")), "{pictures:?}");
        assert!(pictures[1].starts_with(&format!("https://cdn.discordapp.com/avatars/{FRIEND}/")), "{pictures:?}");
        assert_eq!(pictures.len(), 2, "no banner");
    }

    #[test]
    fn a_server_without_a_picture_shows_letters_and_a_banner_is_shown() {
        let banner = Some("0123456789abcdef0123456789abcdef");
        let mut info = info(FakeGuild { icon: None, banner, description: None, ..server() });
        assert_eq!(texts(&mut info)[..2], ["SC", "Stardust Crusaders"]);
        assert!(drawing(|d| info.draw(d)).pictures.iter().any(|p| p.starts_with("https://cdn.discordapp.com/banners/")));
        info.open = 1;
        assert!(!drawing(|d| info.draw(d)).pictures.iter().any(|p| p.contains("/banners/")), "only in the first tab");
    }

    #[test]
    fn the_tabs_list_who_is_here() {
        let mut info = info(FakeGuild { members: vec![(FRIEND, vec![]), (STRANGER, vec![])], ..server() });
        const NOTE: &str = "Only people that Discord has already loaded for this server.";
        assert_eq!(click(&mut info, [1, 0]), After::Redraw);
        assert_eq!(texts(&mut info)[2..], ["Server Info", "Friends (1)", "Blocked Users", "Ignored Users", "Jotaro", "jotaro", NOTE]);
        assert_eq!(click(&mut info, [2, 0]), After::Redraw);
        assert_eq!(texts(&mut info)[6..], ["kira", NOTE]);
        assert_eq!(click(&mut info, [3, 0]), After::Redraw);
        assert_eq!(texts(&mut info)[6..], [NOTE]);
        assert_eq!(texts(&mut info)[2..6], ["Server Info", "Friends (1)", "Blocked Users (1)", "Ignored Users (0)"], "each once it was open");
        assert_eq!(click(&mut info, [3, 0]), After::Nothing, "open already");
        assert_eq!(click(&mut info, [4, 0]), After::Nothing, "no such tab");
    }

    #[test]
    fn unknown_never_looks_like_no() {
        let mut info = info(FakeGuild { boosts: None, vanity: None, ..server() });
        let known = info.known.as_mut().unwrap();
        (known.owner, known.channels, known.people, known.joined) = (None, None, None, None);
        (known.guild.boost_level, known.guild.verification, known.guild.locale) = (9, 9, None);
        let shown = texts(&mut info);
        assert_eq!(shown[2..6], TABS, "no numbers");
        assert_eq!(shown[7], format!("Not loaded (ID {FRIEND})"));
        assert_eq!(shown[13..].iter().step_by(2).collect::<Vec<_>>(), ["-", "-", "?", "? (Level ?)", "?", "1"]);
        assert_eq!(click(&mut info, [1, 0]), After::Redraw);
        assert_eq!(texts(&mut info)[2..6], TABS, "still no numbers");
        assert_eq!(texts(&mut info)[6..], ["Ruscord could not read who is in this server."]);
        let mut none = Info::new(None, Some(FROM));
        assert_eq!(texts(&mut none), ["Ruscord could not read this server."]);
    }

    #[test]
    fn writes_times_as_the_language_does() {
        let time = SYSTEMTIME { wYear: 2022, wMonth: 2, wDayOfWeek: 3, wDay: 9, wHour: 14, wMinute: 46, wSecond: 5, wMilliseconds: 0 };
        assert_eq!(written(&time, Some("de-DE")).unwrap(), "09.02.2022 14:46");
        assert!(written(&time, Some("en-US")).unwrap().starts_with("2/9/2022 2:46"));
        assert!(written(&SYSTEMTIME { wMonth: 13, ..time }, None).is_none());
        assert!(local_time(1_467_048_024_770).unwrap().contains("16"));
        assert!(local_time(u64::MAX).is_none());
    }

    /// Entries stand in the order in which plugins start.
    #[test]
    fn stands_right_below_view_permissions() {
        let of = |id: &str| super::super::PLUGINS.iter().position(|p| p.id == id).unwrap();
        let [viewer, info, icons] = ["permissions-viewer", "server-info", "view-icons"].map(of);
        assert!(viewer < info && info < icons, "nobody else adds to a server's menu");
    }

    /// As in the picture of the original: icon, X, underline, mention.
    #[test]
    fn looks_like_the_original() {
        let mut info = info(server());
        let all = shown(|d| info.draw(d));
        for part in ["w=1276 fixed", "96x96 r0", "icons/XLarge.svg", "h=4 fixed bg=d1", "bg=d3", "40x40 r20"] {
            assert_eq!(all.matches(part).count(), 1, "{part}: {all}");
        }
    }

    #[test]
    fn needs_all_that_it_uses() {
        for role in menus::SERVER.iter().chain(state::NEEDS).chain(state::CLICK).chain(modal::NEEDS) {
            assert!(SERVER_INFO.needs.contains(role), "{role}");
        }
    }
}
