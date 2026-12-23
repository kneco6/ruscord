//! PermissionsViewer: a window with what each role in a server allows, opened
//! from a person's, a server's or a channel's menu.

use std::cmp::Reverse;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{Origin, Plugin};
use crate::host::Host;
use crate::log;
use crate::shared::menus::{self, Action, Click, Item, Menu, Place as Spot, Target};
use crate::shared::modal::{self, After, Color, Columns, Content, Draw, El, Event, Place, Size, Style, Window};
use crate::shared::state::{self, Client, Guild, Role, Rule};

pub const PERMISSIONS_VIEWER: Plugin = Plugin {
    id: "permissions-viewer",
    name: "PermissionsViewer",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/permissionsViewer", &["Nuckyz", "V (Vendicated)"]),
    description: "Right-click a server, a channel, or a person in a server, and choose \"View Permissions\": what each role allows, or what a channel's own rules say.",
    needs: &[
        // As in menus::USER and menus::SERVER.
        "media.menu_user",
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

/// How often it opened, and how often the roles were not known.
static SHOWN: AtomicUsize = AtomicUsize::new(0);
static UNKNOWN: AtomicUsize = AtomicUsize::new(0);

fn status() -> String {
    format!("showed permissions {} times, {} times they were unknown", SHOWN.load(Ordering::Relaxed), UNKNOWN.load(Ordering::Relaxed))
}

fn start(host: &Host) -> Result<(), String> {
    state::init_people(host)?;
    modal::init(host)?;
    menus::add(host, Menu::User, of_person)?;
    menus::add(host, Menu::Server, of_server)?;
    // The rest works without it.
    if let Err(e) = menus::add(host, Menu::Channel, of_channel) {
        log::append(&format!("permissions: no entry for channels: {e}"));
    }
    Ok(())
}

/// By bit: the bits are those of Discord's public documentation, the names those
/// that the app shows. Bit 47 is in neither. The app also knows "Manage Official
/// Messages", but its bit is not public.
const NAMES: [&str; 53] = [
    "Create Invite",
    "Kick, Approve, and Reject Members",
    "Ban Members",
    "Administrator",
    "Manage Channels",
    "Manage Server",
    "Add Reactions",
    "View Audit Log",
    "Priority Speaker",
    "Video",
    "View Channels",
    "Send Messages",
    "Send TTS Messages",
    "Manage Messages",
    "Embed Links",
    "Attach Files",
    "Read Message History",
    "Mention @everyone, @here, and All Roles",
    "Use External Emoji",
    "View Server Insights",
    "Connect",
    "Speak",
    "Mute Members",
    "Deafen Members",
    "Move Members",
    "Use Voice Activity",
    "Change Nickname",
    "Manage Nicknames",
    "Manage Roles",
    "Manage Webhooks",
    "Manage Expressions",
    "Use Application Commands",
    "Request to Speak",
    "Manage Events",
    "Manage Threads",
    "Create Public Threads",
    "Create Private Threads",
    "Use External Stickers",
    "Send Messages in Threads",
    "Use Activities",
    "Timeout Members",
    "View Server Subscription Insights",
    "Use Soundboard",
    "Create Expressions",
    "Create Events",
    "Use External Sounds",
    "Send Voice Messages",
    "",
    "Set Voice Channel Status",
    "Create Polls",
    "Use External Apps",
    "Pin Messages",
    "Bypass Slowmode",
];

/// The bits in the order of the original, whose picture shows the first 16. The
/// others are not checked: the rest for the whole server,
/// for text, for voice, for events.
const ORDER: [usize; NAMES.len() - 1] = [
    0, 1, 2, 3, 4, 5, 26, 27, 28, 29, 30, 43, 7, 10, 19, 41, 40, // server
    11, 12, 13, 14, 15, 16, 17, 18, 6, 31, 34, 35, 36, 37, 38, 46, 49, 50, 51, 52, // text
    20, 21, 22, 23, 24, 25, 8, 9, 39, 42, 45, 48, 32, // voice
    33, 44, // events
];

/// What each allows, in our own words, in the same order as the names.
const ABOUT: [&str; NAMES.len()] = [
    "Invite new people to the server.",
    "Remove members from the server. They can come back with a new invite.",
    "Remove members for good and delete their recent messages.",
    "Everything below, whatever the channels say. Dangerous to give away.",
    "Create, change and delete channels.",
    "Change the server's name, region and other settings, and add bots.",
    "Add new reactions to messages. Joining in on one that is there needs no permission.",
    "See who changed what in the server.",
    "Be heard more easily: others get quieter while they talk.",
    "Share their camera or screen, or stream a game.",
    "See channels, and read those that can be read.",
    "Send messages in text channels, and create posts in forums.",
    "Send messages that are read aloud to everyone who has the channel open.",
    "Delete messages of others.",
    "Show previews for links in their messages.",
    "Send pictures and other files.",
    "Read messages from before they opened the channel.",
    "Notify everyone, everyone online, or every role.",
    "Use emoji from other servers, with Nitro.",
    "See the server's statistics.",
    "Join voice channels.",
    "Talk in voice channels.",
    "Mute others in voice channels for everyone.",
    "Stop others in voice channels from hearing.",
    "Move others between voice channels.",
    "Talk without push-to-talk.",
    "Change their own nickname.",
    "Change the nicknames of others.",
    "Create roles, and change or delete those below their highest.",
    "Create, change and delete webhooks, which send messages from other apps.",
    "Change and delete emoji, stickers and sounds.",
    "Use commands of apps, with a slash or from a menu.",
    "Ask to speak in stage channels.",
    "Create, change, start and cancel events.",
    "Rename, close and delete threads, and see private ones.",
    "Create threads that everyone in the channel can see.",
    "Create threads that only invited people can see.",
    "Use stickers from other servers, with Nitro.",
    "Send messages in threads.",
    "Start activities in voice channels.",
    "Keep members from writing, reacting and talking for a while.",
    "See what the server earns with subscriptions.",
    "Play sounds from the server's soundboard.",
    "Add emoji, stickers and sounds, and change their own.",
    "Create events, and change their own.",
    "Play sounds from other servers, with Nitro.",
    "Send voice messages.",
    "",
    "Set the status of a voice channel.",
    "Create polls.",
    "Let answers of apps they added themselves be seen by everyone.",
    "Pin messages, and take them off again.",
    "Send messages without waiting in channels with slowmode.",
];

/// Discord's ids are never 0. So 0 as the user is the whole server, and as the
/// server it says that the other is a channel.
fn entry(server: u64, user: u64) -> Item {
    Item::new("View Permissions", None, Action::run(open, [server, user]))
}

fn of_person(target: &Target) -> Vec<Item> {
    match (target.server_id, target.user_id) {
        (Some(server), Some(user)) => vec![entry(server, user).place(Spot::AboveCopyId)],
        _ => vec![],
    }
}

fn of_server(target: &Target) -> Vec<Item> {
    target.server_id.map_or(vec![], |server| vec![entry(server, 0).place(Spot::EndOfGroup("privacy"))])
}

fn of_channel(target: &Target) -> Vec<Item> {
    let place = Spot::Below(&["mute-channel", "unmute-channel"]);
    target.channel_id.map_or(vec![], |channel| vec![entry(0, channel).place(place)])
}

fn open(click: &Click) {
    let [server, user] = click.data;
    // SAFETY: this is a click on our entry, so on the UI thread and with
    // nothing locked.
    unsafe {
        let rights = Client::of_click(click).map_or(Rights::nothing(NO_SERVER), |c| match server {
            0 => look_up_channel(c, user),
            _ => look_up(c, server, Some(user).filter(|&u| u != 0)),
        });
        let counter = if rights.missing.is_none() { &SHOWN } else { &UNKNOWN };
        counter.fetch_add(1, Ordering::Relaxed);
        let title = rights.name.as_ref().map_or("Permissions".into(), |name| format!("{name} Permissions"));
        let window = Window::new("permissions-viewer", title, Size::Wide, rights).with_columns().at_most(760.0);
        modal::open(click.window, click.app, window);
    }
}

const NO_SERVER: &str = "Ruscord could not read this server.";
const NOT_LOADED: &str = "Discord has not loaded this person's roles, so they are not known.";

const NO_CHANNEL: &str = "Ruscord could not read this channel.";
const HIDDEN: &str = "Discord does not tell what this channel's own rules are, so they are not known.";
const EMPTY: &str = "No permissions to display!";

/// One entry of the list on the left.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Giver {
    name: String,
    mark: Mark,
    badge: Option<Badge>,
    allows: Allows,
}

/// What a role has beside its name.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Badge {
    /// Its address.
    Picture(String),
    Emoji(String),
}

impl Badge {
    fn of(role: &Role) -> Option<Badge> {
        role.icon_url(64).map(Badge::Picture).or_else(|| role.emoji.clone().map(Badge::Emoji))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mark {
    /// The colour, 0 for none.
    Role(u32),
    Owner,
    /// The address of their picture.
    Person(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Allows {
    /// These, and no others.
    Only(u64),
    /// What a channel allows and denies. The rest is as in the server.
    Rule { allow: u64, deny: u64 },
    /// Of a role that Ruscord doesn't find in the server.
    Unknown,
}

struct Rights {
    /// Whose.
    name: Option<String>,
    givers: Vec<Giver>,
    /// Why not all of them are there.
    missing: Option<&'static str>,
    chosen: usize,
}

impl Rights {
    fn nothing(why: &'static str) -> Rights {
        Rights { name: None, givers: vec![], missing: Some(why), chosen: 0 }
    }
}

/// # Safety
///
/// As for `state::read`.
unsafe fn look_up(client: Client, server: u64, user: Option<u64>) -> Rights {
    let rights = state::read(client, |s| {
        let guild = s.guild(server)?;
        let Some(user) = user else {
            return Some(Rights { givers: givers(&guild, None), name: Some(guild.name), missing: None, chosen: 0 });
        };
        let name = s.people(&[user].into()).and_then(|p| Some(p.first()?.shown().to_owned()));
        let roles = s.member_roles(server, user);
        let mut list = roles.as_ref().map_or(vec![], |roles| givers(&guild, Some(roles)));
        if guild.owner == user {
            list.push(Giver { name: "@owner".into(), mark: Mark::Owner, badge: None, allows: Allows::Only(u64::MAX) });
        }
        Some(Rights { name, givers: list, missing: roles.is_none().then_some(NOT_LOADED), chosen: 0 })
    });
    rights.flatten().unwrap_or(Rights::nothing(NO_SERVER))
}

/// The rules of a channel, those of roles first.
///
/// # Safety
///
/// As for `state::read`.
unsafe fn look_up_channel(client: Client, channel: u64) -> Rights {
    let rights = state::read(client, |s| {
        let channel = s.channel(channel)?;
        let name = channel.name;
        let Some(rules) = channel.rules else { return Some(Rights { name, ..Rights::nothing(HIDDEN) }) };
        let guild = s.guild(channel.guild)?;
        let (people, roles): (Vec<Rule>, Vec<Rule>) = rules.into_iter().partition(|r| r.person);
        let mut list = of_roles(&guild, &roles);
        let known = s.people(&people.iter().map(|r| r.id).collect()).unwrap_or_default();
        list.extend(people.iter().map(|rule| {
            let person = known.iter().find(|p| p.id == rule.id);
            let picture = person.map_or_else(|| state::plain_picture(rule.id), |p| p.picture_url(64));
            Giver { name: person.map_or("Unknown User".into(), |p| p.name.clone()), mark: Mark::Person(picture), badge: None, allows: rule_of(rule) }
        }));
        Some(Rights { name, givers: list, missing: None, chosen: 0 })
    });
    rights.flatten().unwrap_or(Rights::nothing(NO_CHANNEL))
}

fn rule_of(rule: &Rule) -> Allows {
    Allows::Rule { allow: rule.allow, deny: rule.deny }
}

/// As `givers`, with what a channel says instead of the server.
fn of_roles(guild: &Guild, rules: &[Rule]) -> Vec<Giver> {
    let mut found: Vec<(Option<&Role>, &Rule)> = rules.iter().map(|rule| (guild.roles.iter().find(|r| r.id == rule.id), rule)).collect();
    found.sort_by_key(|(role, rule): &(Option<&Role>, &Rule)| (role.is_none(), rule.id == guild.id, Reverse(role.map(|r| r.position)), rule.id));
    let giver = |(role, rule): (Option<&Role>, &Rule)| Giver {
        name: role.map_or("Unknown Role".into(), |r| r.name.clone()),
        mark: Mark::Role(role.map_or(0, |r| r.color)),
        badge: role.and_then(Badge::of),
        allows: rule_of(rule),
    };
    found.into_iter().map(giver).collect()
}

/// These roles, or all: the most important first, @everyone last.
fn givers(guild: &Guild, ids: Option<&[u64]>) -> Vec<Giver> {
    let mut roles: Vec<&Role> = guild.roles.iter().filter(|r| r.id == guild.id || ids.is_none_or(|ids| ids.contains(&r.id))).collect();
    // Of two in one place, the older one comes first.
    roles.sort_by_key(|r| (r.id == guild.id, Reverse(r.position), r.id));
    let known = roles.into_iter().map(|r| Giver { name: r.name.clone(), mark: Mark::Role(r.color), badge: Badge::of(r), allows: Allows::Only(r.permissions) });
    let lost = ids.unwrap_or_default().iter().filter(|id| guild.roles.iter().all(|r| r.id != **id));
    let lost = lost.map(|_| Giver { name: "Unknown Role".into(), mark: Mark::Role(0), badge: None, allows: Allows::Unknown });
    known.chain(lost).collect()
}

/// Each permission's name, and whether `set` has it. Bits without a name are
/// only listed if they are set.
fn permissions(set: u64) -> Vec<(String, bool)> {
    let named = ORDER.iter().map(|&bit| (NAMES[bit].to_string(), set >> bit & 1 == 1));
    let unnamed = |bit: &usize| set != u64::MAX && set >> bit & 1 == 1 && !ORDER.contains(bit);
    let others = (0..64).filter(unnamed).map(|bit| (format!("Unknown permission (bit {bit})"), true));
    named.chain(others).collect()
}

/// The same for what a channel allows and denies, without the rest.
fn ruled(allow: u64, deny: u64) -> Vec<(String, bool)> {
    let is = |set: u64, bit: usize| set >> bit & 1 == 1;
    let name = |bit: usize| NAMES.get(bit).filter(|n| !n.is_empty()).map_or_else(|| format!("Unknown permission (bit {bit})"), |n| n.to_string());
    let others = (0..64).filter(|bit| !ORDER.contains(bit));
    ORDER.into_iter().chain(others).filter(|&bit| is(allow | deny, bit)).map(|bit| (name(bit), is(allow, bit))).collect()
}

impl Content for Rights {
    fn draw(&mut self, d: &Draw) -> El {
        let note = |text: &str| d.text(Style::Body, Color::Muted, text);
        let empty = || d.centred(d.text(Style::Title, Color::Default, EMPTY));
        let mut above: Vec<El> = self.missing.iter().map(|why| note(why)).collect();
        if above.is_empty() && self.givers.is_empty() {
            above.push(empty());
        }
        let columns = self.givers.get(self.chosen).map(|chosen| {
            let left = self.givers.iter().enumerate().map(|(n, giver)| entry_of(d, giver, n, n == self.chosen)).collect();
            let list = match chosen.allows {
                Allows::Only(set) => Some(permissions(set)),
                Allows::Rule { allow, deny } => Some(ruled(allow, deny)),
                Allows::Unknown => None,
            };
            let right = match list {
                Some(list) if list.is_empty() => empty(),
                Some(list) => {
                    let last = list.len() - 1;
                    d.column(0.0, list.iter().enumerate().map(|(n, (name, has))| permission(d, name, *has, n, n == last)).collect())
                }
                None => note("Ruscord does not find this role in the server."),
            };
            Columns { width: 200.0, left: d.column(2.0, left), right, of: self.chosen }
        });
        d.two_columns(above, columns)
    }

    fn on(&mut self, event: Event, _: &Place) -> After {
        match event {
            Event::Click([n, _]) if n < self.givers.len() as u64 && n != self.chosen as u64 => {
                self.chosen = n as usize;
                After::Redraw
            }
            _ => After::Nothing,
        }
    }
}

fn entry_of(d: &Draw, giver: &Giver, n: usize, chosen: bool) -> El {
    const DOT: f32 = 12.0;
    const FACE: f32 = 20.0;
    let dot = |color| d.tile(color, DOT, DOT, DOT / 2.0, None);
    let mark = match &giver.mark {
        Mark::Role(0) | Mark::Owner => dot(Color::Tab),
        Mark::Role(color) => dot(Color::Own(*color)),
        Mark::Person(url) => d.picture(url, FACE, FACE, FACE / 2.0).unwrap_or_else(|| d.space(FACE)),
    };
    let mut parts = vec![mark];
    parts.extend(giver.badge.as_ref().and_then(|badge| match badge {
        Badge::Picture(url) => d.picture(url, FACE, FACE, 0.0),
        Badge::Emoji(emoji) => Some(d.text(Style::Body, Color::Default, emoji)),
    }));
    parts.push(d.one_line(Style::Body, Color::Default, &giver.name));
    if giver.mark == Mark::Owner {
        parts.extend(d.icon("icons/Crown.svg", Color::Default, 18.0));
    }
    d.choice(d.row(8.0, parts), chosen, [n as u64, 0])
}

fn permission(d: &Draw, name: &str, has: bool, n: usize, last: bool) -> El {
    const MARK: f32 = 22.0;
    const FRAME: f32 = 26.0;
    const INFO: f32 = 24.0;
    let (file, letter, color, says) = match has {
        true => ("icons/CheckmarkLarge.svg", "\u{2713}", Color::Good, "Allowed"),
        false => ("icons/XLarge.svg", "\u{2715}", Color::Bad, "Denied"),
    };
    let mark = d.icon(file, color, MARK).unwrap_or_else(|| d.text(Style::BodyMedium, color, letter));
    let mark = d.about(&format!("mark-{n}"), says, d.framed(FRAME, 4.0, mark));
    let row = d.row(6.0, vec![mark, d.text(Style::Body, Color::Default, name)]);
    let about = NAMES.iter().position(|known| *known == name).map(|bit| ABOUT[bit]);
    let info = about.and_then(|about| Some(d.about(&format!("about-{n}"), about, d.icon("icons/CircleInformation.svg", Color::Faint, INFO)?)));
    let row = match info {
        Some(info) => d.aside(8.0, INFO, row, info),
        None => row,
    };
    let mut parts = vec![d.card(None, 10.0, 0.0, row)];
    if !last {
        parts.push(d.line(2.0, Color::ThickLine));
    }
    d.column(0.0, parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::modal::testing::{click, drawing, shown, shown_raw};
    use crate::shared::state::testing::{server, target, FakeGuild, CHANNEL, FRIEND, IGNORED, ME, MODERATOR, SERVER};

    fn rights(user: Option<u64>, guild: FakeGuild) -> Rights {
        let target = target(Some(ME), &[guild]);
        unsafe { look_up(Client::of_target(&target).unwrap(), SERVER, user) }
    }

    fn names(rights: &Rights) -> Vec<&str> {
        rights.givers.iter().map(|g| g.name.as_str()).collect()
    }

    fn allowed(giver: &Giver) -> Vec<String> {
        let Allows::Only(set) = giver.allows else { panic!("not known") };
        permissions(set).into_iter().filter(|p| p.1).map(|p| p.0).collect()
    }

    #[test]
    fn a_person_and_a_server_have_the_entry() {
        let t = Target { user_id: Some(ME), server_id: Some(SERVER), ..Target::default() };
        let c = Target { channel_id: Some(CHANNEL), ..Target::default() };
        let beside = Spot::Below(&["mute-channel", "unmute-channel"]);
        for (items, want, at) in [(of_person(&t), [SERVER, ME], Spot::AboveCopyId), (of_server(&t), [SERVER, 0], Spot::EndOfGroup("privacy")), (of_channel(&c), [0, CHANNEL], beside)] {
            let [Item { label, action: Action::Run(_, data), place, .. }] = &items[..] else { panic!("one entry") };
            assert_eq!((label.as_str(), *data, *place), ("View Permissions", want, at));
        }
        assert!(of_channel(&t).is_empty());
        assert!(of_person(&Target { server_id: None, ..t.clone() }).is_empty());
        assert!(of_person(&Target { user_id: None, ..t }).is_empty());
        assert!(of_server(&Target::default()).is_empty());
    }

    #[test]
    fn shows_what_each_role_of_a_person_allows() {
        let r = rights(Some(ME), server());
        assert_eq!((r.name.as_deref(), r.missing), (Some("dio"), None));
        assert_eq!(names(&r), ["Moderator", "@everyone"]);
        assert_eq!(allowed(&r.givers[0]), ["Manage Messages"]);
        assert_eq!(allowed(&r.givers[1]), ["View Channels"]);
    }

    #[test]
    fn the_owner_may_do_everything() {
        let r = rights(Some(FRIEND), server());
        assert_eq!(names(&r), ["@everyone", "@owner"]);
        assert!(allowed(&r.givers[1]).len() == 52);
        let r = rights(Some(FRIEND), FakeGuild { members: vec![], ..server() });
        assert_eq!((names(&r), r.missing), (vec!["@owner"], Some(NOT_LOADED)));
    }

    #[test]
    fn a_server_shows_all_roles_by_their_place() {
        let roles = vec![(SERVER, "@everyone", 0), (MODERATOR, "Low", 0), (MODERATOR + 1, "High", 0)];
        let r = rights(None, FakeGuild { roles, ..server() });
        assert_eq!((r.name.as_deref(), names(&r)), (Some("Stardust Crusaders"), vec!["High", "Low", "@everyone"]));
    }

    #[test]
    fn unknown_never_looks_like_no() {
        let r = rights(Some(ME), FakeGuild { members: vec![], ..server() });
        assert_eq!((r.givers.len(), r.missing), (0, Some(NOT_LOADED)));
        let mut lost = unsafe { look_up(Client::of_target(&target(Some(ME), &[])).unwrap(), SERVER, None) };
        assert_eq!(drawing(|d| lost.draw(d)).texts, [NO_SERVER]);
        let mut r = rights(Some(ME), FakeGuild { members: vec![(ME, vec![IGNORED])], ..server() });
        assert_eq!(names(&r), ["@everyone", "Unknown Role"]);
        r.chosen = 1;
        assert_eq!(drawing(|d| r.draw(d)).texts, ["@everyone", "Unknown Role", "Ruscord does not find this role in the server."]);
        // Discord knows more permissions than Ruscord.
        assert_eq!(permissions(1 << 60).last().unwrap(), &("Unknown permission (bit 60)".to_string(), true));
    }

    #[test]
    fn a_line_stands_between_the_roles_and_the_permissions() {
        let mut r = rights(Some(ME), server());
        assert_eq!(shown(|d| r.draw(d)).matches("[el w=4 fixed bg=c5]").count(), 1);
        let s = shown_raw(|d| r.draw(d));
        assert_eq!((s.matches("[el w=4 fixed bg=c5]").count(), s.matches(" scroll ").count()), (1, 2), "each scrolls: {s}");
        assert!(s.contains("#ruscord-right-0 "));
        r.chosen = 1;
        assert!(shown_raw(|d| r.draw(d)).contains("#ruscord-right-1 "), "another role starts at the top");
    }

    /// What is ticked and what is crossed on the right.
    fn marked(r: &mut Rights) -> (Vec<String>, Vec<String>) {
        let all = shown(|d| r.draw(d));
        let after = |icon: &str, says: &str| {
            let name = |part: &str| {
                assert!(part.contains(&format!("about:{says}")), "{part}");
                part.split('"').nth(1).unwrap().to_string()
            };
            all.split(icon).skip(1).map(name).collect()
        };
        (after("icon:icons/CheckmarkLarge.svg ca", "Allowed"), after("icon:icons/XLarge.svg cb", "Denied"))
    }

    #[test]
    fn a_channel_shows_only_its_own_rules() {
        let look = |n: u64| unsafe { look_up_channel(Client::of_target(&target(Some(ME), &[server()])).unwrap(), CHANNEL + n) };
        let mut r = look(0);
        assert_eq!((r.name.as_deref(), r.missing), (Some("general"), None));
        assert_eq!(names(&r), ["Moderator", "@everyone", "kira", "Unknown User"]);
        let mut of = |n| {
            r.chosen = n;
            marked(&mut r)
        };
        let list = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(of(0), (list(&["View Channels", "Manage Messages"]), vec![]));
        assert_eq!(of(1), (vec![], list(&["View Channels"])));
        assert_eq!(of(2), (list(&["Send Messages"]), vec![]));
        assert_eq!(of(3), (vec![], list(&["Unknown permission (bit 60)"])));
        assert_eq!(drawing(|d| r.draw(d)).pictures.len(), 2, "people have a picture");
        assert_eq!(drawing(|d| look(1).draw(d)).texts, [EMPTY]);
        assert_eq!(drawing(|d| look(2).draw(d)).texts, [HIDDEN]);
        assert_eq!(drawing(|d| look(3).draw(d)).texts, [NO_CHANNEL]);
    }

    #[test]
    fn a_role_shows_its_picture_or_emoji_before_its_name() {
        let icons = vec![[None, Some("\u{1F525}")], [Some("0123456789abcdef0123456789abcdef"), None]];
        let mut r = rights(Some(ME), FakeGuild { role_icons: icons, ..server() });
        let all = shown(|d| r.draw(d));
        let at = |part: &str| all.find(part).unwrap_or_else(|| panic!("{part}: {all}"));
        assert!(at("/role-icons/") < at("\"Moderator\"") && at("\"Moderator\"") < at("\u{1F525}") && at("\u{1F525}") < at("\"@everyone\""));
        assert_eq!(drawing(|d| r.draw(d)).pictures.len(), 1);
    }

    #[test]
    fn a_rule_that_says_nothing_shows_that() {
        let giver = Giver { name: "x".into(), mark: Mark::Role(0), badge: None, allows: Allows::Rule { allow: 0, deny: 0 } };
        let mut r = Rights { name: None, givers: vec![giver], missing: None, chosen: 0 };
        assert_eq!(drawing(|d| r.draw(d)).texts, ["x", EMPTY]);
    }

    #[test]
    fn looks_like_the_original() {
        let mut r = rights(Some(FRIEND), server());
        let all = shown(|d| r.draw(d));
        for (part, times) in [("icons/Crown.svg c0 36", 1), ("hover=d4", 1), ("line=2 line_ink=c7", 52), ("icons/CircleInformation.svg d5", 52), (" dots", 2)] {
            assert_eq!(all.matches(part).count(), times, "{part}: {all}");
        }
        assert!(all.contains("about:Create polls."));
        assert!(NAMES.iter().zip(ABOUT).all(|(name, about)| name.is_empty() == about.is_empty()));
    }

    #[test]
    fn a_click_chooses_a_role() {
        let mut r = rights(Some(ME), server());
        let marks = |r: &mut Rights| {
            assert_eq!(drawing(|d| r.draw(d)).texts[..2], ["Moderator", "@everyone"]);
            let (ticks, crosses) = marked(r);
            (ticks.len() + crosses.len(), ticks)
        };
        assert_eq!(marks(&mut r), (52, vec!["Manage Messages".to_string()]));
        assert_eq!(click(&mut r, [1, 0]), After::Redraw);
        assert_eq!(marks(&mut r).1, ["View Channels"]);
        assert_eq!(click(&mut r, [1, 0]), After::Nothing);
        assert_eq!(click(&mut r, [2, 0]), After::Nothing, "no such role");
    }

    #[test]
    fn they_stand_in_the_order_of_the_original() {
        let names: Vec<String> = permissions(0).into_iter().map(|p| p.0).collect();
        let first = [
            "Create Invite", "Kick, Approve, and Reject Members", "Ban Members", "Administrator", "Manage Channels", "Manage Server", "Change Nickname",
            "Manage Nicknames", "Manage Roles", "Manage Webhooks", "Manage Expressions", "Create Expressions", "View Audit Log", "View Channels",
            "View Server Insights", "View Server Subscription Insights",
        ];
        assert_eq!(names[..first.len()], first);
        let mut bits = ORDER.to_vec();
        bits.sort_unstable();
        assert!(bits.into_iter().eq((0..NAMES.len()).filter(|&bit| !NAMES[bit].is_empty())), "each once");
        // Mention everyone, connect, and one without a name.
        let all = ruled(1 << 17 | 1 << 60, 1 << 6 | 1 << 20);
        let order: Vec<_> = all.iter().map(|(name, has)| (name.as_str(), *has)).collect();
        assert_eq!(order, [("Mention @everyone, @here, and All Roles", true), ("Add Reactions", false), ("Connect", false), ("Unknown permission (bit 60)", true)]);
    }

    #[test]
    fn the_names_are_at_the_bits_that_discord_uses() {
        // Discord checks these seven for its moderator view.
        let moderator = 0x100_1800_002E_u64;
        let names: Vec<_> = NAMES.iter().enumerate().filter(|(bit, _)| moderator >> bit & 1 == 1).map(|(_, n)| *n).collect();
        assert_eq!(names, ["Kick, Approve, and Reject Members", "Ban Members", "Administrator", "Manage Server", "Manage Nicknames", "Manage Roles", "Timeout Members"]);
        // And this is all it gives an owner: 47 is left out there too.
        let all = 0x3F_7FFF_FFFF_FFFF_u64;
        assert!(NAMES.iter().enumerate().all(|(bit, name)| (all >> bit & 1 == 0) == name.is_empty()));
    }

    #[test]
    fn needs_all_that_it_uses() {
        for role in menus::USER.iter().chain(menus::SERVER).chain(state::NEEDS).chain(state::CLICK).chain(modal::NEEDS) {
            assert!(PERMISSIONS_VIEWER.needs.contains(role), "{role}");
        }
    }
}
