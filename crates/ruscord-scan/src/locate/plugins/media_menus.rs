//! Discord's right-click menus (`media.menu_*`): the functions that return the
//! finished rows of a menu, and the ones that make a row.
//!
//! Ruscord appends its own rows to those lists, so a row's size and the fields
//! Ruscord writes are checked here as well.

use std::collections::BTreeSet;

use iced_x86::{FlowControl, Instruction, Mnemonic, OpKind, Register};

use super::super::code::{copies, last_write, lea_target, sets, stacks, store, Call, Code, Store, Value};
use super::super::signature::{any_reads, passes, takes, Base, Flow};
use super::super::{only, Ctx, Pick, Picks};
use super::{Area, Find, Finish};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

const USER: &str = "DMUserContextMenu";
const GROUP: [&str; 2] = ["LEAVE_GROUP_DM", "Edit Group"];
/// The menu behind the three dots of a profile, large and small.
const PROFILE: [&str; 2] = ["full_profile_overflow_menu", "user_profile_overflow_menu"];
const SERVER: &str = "mark-guild-read";
const CHANNEL: [&str; 2] = ["COLLAPSE_CATEGORY", "SPOILER_CHANNEL_CLEAR_AGREE"];
const IMAGE: &str = "image-context";
const IMAGE_ROWS: [&str; 3] = ["copy-native-link", "save-image", OPEN_LINK];
const OPEN_LINK: &str = "open-native-link";
const MESSAGE: [&str; 2] = ["MessageContextMenu", "search-google"];
const TEXT_BOX: &str = "PASTE_AS_PLAIN_TEXT";
const CUT_LABEL: &str = "CUT";
const CUT_ID: &str = "cut";
const TEXT_MENU_ID: &str = "chat-menu";
/// A row of the text box's menu that opens a submenu.
const SUBMENU_ID: &str = "suggestions";
/// The row of a person's menu that opens their profile.
const PROFILE_ID: &str = "user-profile";

/// The message menu's row that gets an icon through the function for pictures.
const STATS_ID: &str = "video-stats-for-nerds";
/// Names a function that draws a picture from any source.
const TOAST: &str = "toast-entity";

const STRINGS: &[&str] = &[
    STATS_ID, TOAST, USER, SERVER, IMAGE, IMAGE_ROWS[0], IMAGE_ROWS[1], OPEN_LINK, MESSAGE[0], MESSAGE[1], TEXT_BOX, CUT_LABEL, CUT_ID,
    TEXT_MENU_ID, SUBMENU_ID, GROUP[0], GROUP[1], CHANNEL[0], CHANNEL[1], PROFILE[0], PROFILE[1],
    PROFILE_ID,
];

pub(super) const AREA: Area = Area {
    roles: &[
        "media.menu_user",
        "media.menu_profile",
        "media.menu_group",
        "media.menu_server",
        "media.menu_image",
        "media.viewer_address",
        "media.menu_message",
        "media.menu_whole_message",
        "media.menu_message_picture",
        "media.menu_text_box",
        "media.menu_text_row",
        "media.menu_publish",
        "media.menu_clone_entity",
        "media.menu_cut",
        "media.menu_grow",
        "media.menu_submenu",
        "media.menu_body",
        "media.menu_id",
        "media.menu_icon",
        "media.menu_picture",
        "media.menu_session",
        "media.menu_client",
        "media.window_session",
        "media.open_link",
        "media.menu_channel",
        "media.open_profile",
    ],
    strings: STRINGS,
    icons: &["Image", "LinkExternalSmall", "MagnifyingGlass"],
    find: Find::Callers(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("media.menu_user", 0x1264BC0),
        ("media.menu_profile", 0x14D54B0),
        ("media.menu_group", 0x2B8C900),
        ("media.menu_server", 0x3C7483A),
        ("media.menu_image", 0x54B5C88),
        ("media.viewer_address", 0x5497783),
        ("media.menu_message", 0x6527EDD),
        ("media.menu_whole_message", 0x60F0A8A),
        ("media.menu_message_picture", 0xEB103EC),
        ("media.menu_text_box", 0x61A131B),
        ("media.menu_text_row", 0x5F02BFF),
        ("media.menu_publish", 0x8D07ECC),
        ("media.menu_clone_entity", 0xB9C4740),
        ("media.menu_cut", 0xB2D9940),
        ("media.menu_grow", 0x8A33990),
        ("media.menu_submenu", 0x633C62F),
        ("media.menu_body", 0xA0C6B23),
        ("media.menu_id", 0xA00FE22),
        ("media.menu_icon", 0x8D054F2),
        ("media.menu_picture", 0x8D0562F),
        ("media.menu_session", 0x8B19C47),
        ("media.menu_client", 0xA3CBF90),
        ("media.window_session", 0xA41B46E),
        ("media.open_link", 0xA132A5B),
        ("media.menu_channel", 0x3C82A2D),
        ("media.open_profile", 0xA2B813C),
    ],
    leaves: &["media.menu_body", "media.menu_client"],
    constants: &[("icon.Image", 0x164), ("icon.LinkExternalSmall", 0x180), ("icon.MagnifyingGlass", 0x18B), ("viewer.no_menu", 0x231)],
    hooked: &[
        "media.viewer_address",
        "media.menu_user",
        "media.menu_profile",
        "media.menu_group",
        "media.menu_server",
        "media.menu_image",
        "media.menu_message",
        "media.menu_whole_message",
        "media.menu_text_box",
        "media.menu_text_row",
        "media.menu_publish",
        "media.menu_channel",
    ],
};

/// One row, and the part of it that holds everything but the click handler.
const ROW_SIZE: u64 = 0x220;
const BODY_SIZE: u64 = 0x1F0;
const BODY: i64 = 0x20;
/// What a row starts with: that it can be clicked, how its handler is called,
/// the handler and its vtable.
const CLICKABLE: (i64, usize, Option<u64>) = (0x00, 8, Some(2));
const PLAIN_HANDLER: (i64, usize, Option<u64>) = (0x08, 8, Some(1));
const HANDLER: [i64; 2] = [0x10, 0x18];
/// The other way to call it: it gets the workspace as well.
const VIEW_HANDLER: (i64, usize, Option<u64>) = (0x08, 8, Some(0));
/// What such a handler keeps for "open a profile": its size and kind, the flag
/// at the end, and the words between them. The two words that say whether a
/// server and a channel are given are the first and the second.
const REQUEST: u64 = 0x68;
const OF_PROFILE: u64 = 2;
const REQUEST_WORDS: [i64; 6] = [0x08, 0x18, 0x20, 0x28, 0x30, 0x38];
const REQUEST_FLAG: i64 = 0x40;
/// A row that opens a submenu: what makes the rows and its vtable, no handler,
/// and the body further back.
const SUBMENU: (i64, usize, Option<u64>) = (0x00, 8, Some(0));
const NO_HANDLER: (i64, usize, Option<u64>) = (0x18, 8, Some(2));
const SUBMENU_ROWS: [i64; 2] = [0x08, 0x10];
const SUBMENU_BODY: i64 = 0x30;
/// Offset of the function in the vtable of a `dyn Fn`.
const VTABLE_CALL: u32 = 0x28;
/// Fields of the body: label, id, icon.
const LABEL: [(i64, usize); 2] = [(0x90, 16), (0xA0, 8)];
const ID: (i64, usize) = (0xA8, 1);
const ICON: (i64, usize) = (0x1D8, 2);
/// What can be left of a row's label, 0x38 bytes: its kind, and from +8 an
/// icon's number or 0x20 bytes that say where a picture is from.
const PICTURE_SLOT: [(i64, usize); 4] = [(0x00, 16), (0x10, 16), (0x20, 16), (0x30, 8)];
const SLOT_ICON: u64 = 5;
const SLOT_PICTURE: u64 = 7;
/// How a text that is counted starts.
const COUNTED_TEXT: u64 = 0x19;
const SLOT_SOURCE: [(i64, usize); 2] = [(0x08, 16), (0x18, 16)];
/// How many bytes of options the user menu takes.
const USER_OPTIONS: u64 = 0xB8;
/// Offset of the picture a message's menu was opened on, in what the menu is
/// made from, and of the picture's kind.
const CLICKED: i64 = 0xA8;
const PICTURE_KIND: i64 = 0x10;
/// Offset of the action behind the text box in what a text row is made from.
const TEXT_ACTION: i64 = 0x20;

struct Menus {
    /// Each uses the user menu's name; two of them have one caller, the menu.
    users: Vec<u32>,
    /// Its one caller is the server menu.
    server_rows: Pick,
    image: Pick,
    /// The message menu's builder, and what fits in it.
    message: Pick<(u32, u32)>,
    /// The same builder, if it can be hooked, and the picture's address.
    whole_message: Pick,
    picture: Pick,
    group: Pick,
    channel: Pick,
    profile: Pick,
    text: Pick<Text>,
    submenu: Pick,
    /// The opened picture's address, and where the viewer keeps that its menu
    /// is to stay empty.
    address: Pick<(u32, u32)>,
    rows: Pick<Rows>,
    /// Puts a picture into a row; whether anything of Discord's does is known
    /// only with its callers.
    row_picture: Pick,
}

/// What makes a row.
struct Rows {
    body: u32,
    id: u32,
    icon: u32,
    /// How a click gets from the window and the app to the client.
    from_window: Vec<u32>,
    open_link: Option<u32>,
}

struct Text {
    menu: u32,
    row: u32,
    publish: u32,
    clone_entity: u32,
    grow: u32,
    cut: u32,
}

fn find(cx: &Ctx) -> Box<dyn Finish> {
    // The message menu has the image rows too.
    let image_rows = using_all(cx, &IMAGE_ROWS, Some(MESSAGE[1]));
    let text_menu = only(cx.functions_using(TEXT_BOX));
    let message = using_all(cx, &MESSAGE, None);
    let of_message = |get: fn(&Ctx, &Code) -> Pick| message.as_ref().map_err(|s| *s).and_then(|menu| get(cx, menu));
    let row_picture = of_message(|cx, menu| row_picture(cx, menu).filter(|_| address_is_a_source(cx)).ok_or(Status::Missing));
    Box::new(Menus {
        users: cx.functions_using(USER).iter().map(|c| c.begin).collect(),
        server_rows: only(cx.functions_using(SERVER)).map(|c| c.begin),
        image: image_rows.as_ref().map_err(|s| *s).and_then(|rows| image(cx, rows.begin)),
        whole_message: of_message(|_, menu| if is_message_menu(menu) { Ok(menu.begin) } else { Err(Status::Missing) }),
        picture: of_message(picture),
        message: message.and_then(|builder| Ok((builder.begin, message_rows(cx, &builder)?))),
        group: using_all(cx, &GROUP, None).and_then(|menu| if is_group_menu(&menu) { Ok(menu.begin) } else { Err(Status::Missing) }),
        channel: using_all(cx, &CHANNEL, None).and_then(|menu| if is_channel_menu(&menu) { Ok(menu.begin) } else { Err(Status::Missing) }),
        profile: using_all(cx, &PROFILE, None).map(|menu| menu.begin),
        text: text_menu.as_ref().map_err(|s| *s).and_then(|menu| text(cx, menu).ok_or(Status::Missing)),
        submenu: text_menu.and_then(|menu| submenu(cx, &menu).filter(|_| opens_without_context(cx)).ok_or(Status::Missing)),
        address: only(cx.functions_using(IMAGE)).and_then(|menu| viewer_address(cx, &menu)),
        rows: image_rows.and_then(|menu| rows(cx, &menu).ok_or(Status::Missing)),
        row_picture,
    })
}

impl Finish for Menus {
    fn callers_of(&self) -> Vec<u32> {
        let mut all = self.users.clone();
        all.extend(self.server_rows.ok());
        all.extend(self.profile.ok());
        all.extend(self.image.ok());
        all.extend(self.message.map(|m| m.1).ok());
        all.extend(self.whole_message.ok());
        all.extend(self.channel.ok());
        all.extend(self.row_picture.ok());
        all.extend(self.text.iter().flat_map(|t| [t.menu, t.row]));
        all
    }

    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        let mut put = |role, pick| {
            out.functions.insert(role, pick);
        };
        put("media.menu_user", user(cx, sites, &self.users));
        let server = self.server_rows.and_then(|rows| {
            let (menu, _) = cx.only_caller(sites, rows).ok_or(Status::Missing)?;
            hookable(cx, &menu, 4)
        });
        let session = server.and_then(|s| session(cx, s, self.group?).ok_or(Status::Missing));
        put("media.menu_group", self.group);
        put("media.open_profile", open_profile(cx, &self.users).ok_or(Status::Missing));
        put("media.menu_channel", self.channel.and_then(|menu| {
            // The view comes on the stack, and leads to the client as in the
            // others.
            let code = cx.code(menu).ok_or(Status::Missing)?;
            let framed = frame_end(&code).ok_or(Status::Missing)?;
            let first: Vec<u32> = code.calls().iter().filter(|c| c.index > framed).take(2).map(|c| c.target).collect();
            let gives_six = |&at: &u32| {
                let caller = cx.pdata.containing(at).and_then(|f| cx.code(f.begin));
                caller.is_some_and(|c| c.index_of(at).is_some_and(|index| passes(c.args(index), 6)))
            };
            let sites = cx.real_sites(sites, menu);
            let fits = session.is_ok_and(|(s, c)| first == [s, c]) && !sites.is_empty() && sites.iter().all(gives_six);
            if fits { Ok(menu) } else { Err(Status::Missing) }
        }));
        put("media.viewer_address", self.address.map(|a| a.0));
        put("media.menu_server", server);
        put("media.menu_session", session.map(|s| s.0));
        put("media.menu_client", session.map(|s| s.1));
        put("media.menu_profile", self.profile.and_then(|menu| {
            let (client, grow) = (session?.1, self.text.as_ref().map_err(|s| *s)?.grow);
            profile(cx, sites, menu, client, grow).ok_or(Status::Missing)
        }));
        // The hook sees every call, so nobody else may use the function.
        put("media.menu_image", self.image.and_then(|c| cx.only_caller(sites, c).map(|_| c).ok_or(Status::Missing)));
        put("media.menu_message", self.message.and_then(|(builder, rows)| {
            let sites = cx.real_sites(sites, rows);
            let ours = |&at: &u32| cx.pdata.containing(at).is_some_and(|f| f.begin == builder);
            if sites.len() == 2 && sites.iter().all(ours) { Ok(rows) } else { Err(Status::Missing) }
        }));
        put("media.menu_message_picture", self.picture);
        put("media.menu_whole_message", self.whole_message.and_then(|menu| {
            // Its frame hides the parameters on the stack, so the callers show them.
            let gives_seven = |&at: &u32| {
                let caller = cx.pdata.containing(at).and_then(|f| cx.code(f.begin));
                caller.is_some_and(|c| c.index_of(at).is_some_and(|index| passes(c.args(index), 7)))
            };
            let sites = cx.real_sites(sites, menu);
            if !sites.is_empty() && sites.iter().all(gives_seven) { Ok(menu) } else { Err(Status::Missing) }
        }));

        let text = self.text.and_then(|t| {
            // Its jump table hides its parameters, so the one caller shows them.
            let menu_ok = cx.only_caller(sites, t.menu).is_some_and(|(c, call)| passes(c.args(call), 3));
            let sites = cx.real_sites(sites, t.row);
            let ours = |&at: &u32| cx.pdata.containing(at).is_some_and(|f| f.begin == t.menu);
            if menu_ok && sites.iter().all(ours) { Ok(t) } else { Err(Status::Missing) }
        });
        let of_text = |get: fn(&Text) -> u32| text.as_ref().map(get).map_err(|s| *s);
        put("media.menu_text_box", of_text(|t| t.menu));
        put("media.menu_text_row", of_text(|t| t.row));
        put("media.menu_publish", of_text(|t| t.publish));
        put("media.menu_clone_entity", of_text(|t| t.clone_entity));
        put("media.menu_cut", of_text(|t| t.cut));
        put("media.menu_grow", of_text(|t| t.grow));
        let of_rows = |get: fn(&Rows) -> u32| self.rows.as_ref().map(get).map_err(|s| *s);
        // Ruscord fills the body of both kinds of row the same way.
        put("media.menu_submenu", self.submenu.and_then(|s| {
            let body = self.rows.as_ref().map_err(|s| *s)?.body;
            let first = cx.code(s).and_then(|c| c.calls().first().map(|c| c.target));
            if first == Some(body) { Ok(s) } else { Err(Status::Missing) }
        }));
        // The menu itself and a click in it end at the same client.
        put("media.window_session", self.rows.as_ref().map_err(|s| *s).and_then(|r| match (&r.from_window[..], session) {
            (&[from_window, client], Ok(menu)) if client == menu.1 && cx.code(from_window).is_some_and(|c| takes(cx, &c, 2)) => Ok(from_window),
            _ => Err(Status::Missing),
        }));
        put("media.open_link", self.rows.as_ref().map_err(|s| *s).and_then(|r| r.open_link.ok_or(Status::Missing)));
        put("media.menu_body", of_rows(|r| r.body));
        put("media.menu_id", of_rows(|r| r.id));
        put("media.menu_icon", of_rows(|r| r.icon));
        put("media.menu_picture", self.row_picture.and_then(|set| {
            of_rows(|r| r.body)?;
            let begins: BTreeSet<u32> = cx.real_sites(sites, set).into_iter().filter_map(|at| Some(cx.pdata.containing(at)?.begin)).collect();
            let shown = begins.into_iter().filter_map(|b| cx.code(b)).any(|c| gives_a_picture(&c, set));
            if shown { Ok(set) } else { Err(Status::Missing) }
        }));
        out.constants.extend(self.address.ok().map(|a| ("viewer.no_menu".to_string(), a.1)));
    }
}

/// What gives the image menu the address of the opened picture. It asks one
/// function whether there is to be a menu at all, and for some pictures the
/// viewer says no.
fn viewer_address(cx: &Ctx, menu: &Code) -> Pick<(u32, u32)> {
    let mut targets: Vec<u32> = menu.calls().iter().map(|c| c.target).collect();
    targets.sort_unstable();
    targets.dedup();
    let fits = |code: Code| {
        let ask = only(code.calls().into_iter().filter(|c| cx.code(c.target).is_some_and(|c| refuses(&c)))).ok()?;
        let first = code.calls().first()?.index;
        let viewer = code.ins[..first].iter().find(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Register && i.op1_register() == Register::RDX)?.op0_register();
        let flag = last_write(code.args(ask.index), Register::RDX).filter(|i| i.op1_kind() == OpKind::Register)?.op1_register().full_register();
        // One byte of the viewer, in a register that is not used for more.
        let load = last_write(&code.ins[first..ask.index], flag)?;
        let is_byte = load.mnemonic() == Mnemonic::Mov && load.op1_kind() == OpKind::Memory && load.memory_size().size() == 1;
        let at = u32::try_from(load.memory_displacement64()).ok()?;
        (is_byte && load.memory_base() == viewer && code.has_movable_start() && takes(cx, &code, 2)).then_some((code.begin, at))
    };
    only(targets.into_iter().filter_map(|t| cx.code(t)).filter_map(fits))
}

/// Gives nothing if its second or its third parameter is set.
fn refuses(code: &Code) -> bool {
    code.ins.len() < 20
        && code.ins.windows(3).any(|w| {
            w[0].mnemonic() == Mnemonic::Or
                && (w[0].op0_register(), w[0].op1_register()) == (Register::DL, Register::R8L)
                && w[1].mnemonic() == Mnemonic::Je
                && w[2].mnemonic() == Mnemonic::Xor
                && (w[2].op0_register(), w[2].op1_register()) == (Register::EAX, Register::EAX)
        })
}

/// Rows of a submenu come from a function that gets what a menu belongs to, or
/// from one that gets only the app. The viewer has nothing for the first kind
/// and shows an empty list, so Ruscord's rows are of the second. This is the
/// place in the viewer that calls it: the new list, the data, the app.
fn opens_without_context(cx: &Ctx) -> bool {
    let Ok(menu) = only(cx.functions_using(IMAGE)) else { return false };
    let named = |c: &Call| cx.passes_str(menu.args(c.index), Register::R8, Register::R9, IMAGE);
    let Some(convert) = menu.calls().into_iter().find(named).and_then(|c| cx.code(c.target)) else { return false };
    let steps = |code: &Code| -> Vec<Code> { code.calls().iter().filter_map(|c| cx.code(c.target)).collect() };
    let mut makers: Vec<Code> = steps(&convert).iter().flat_map(steps).collect();
    makers.sort_by_key(|c| c.begin);
    makers.dedup_by_key(|c| c.begin);
    let shows = |vtable: u32| cx.ptr_at(vtable.checked_add(VTABLE_CALL)?).and_then(|f| cx.code(f));
    let mut found: Vec<u32> = makers
        .iter()
        .flat_map(|c| c.ins.iter().filter_map(lea_target))
        .filter_map(shows)
        .filter(calls_with_app)
        .map(|c| c.begin)
        .collect();
    found.sort_unstable();
    found.dedup();
    found.len() == 1
}

fn calls_with_app(code: &Code) -> bool {
    let start = code.ins.windows(2).position(|w| {
        w[0].mnemonic() == Mnemonic::Cmp && w[0].memory_base() == Register::RDX && w[0].memory_displacement64() == 0
            && w[0].try_immediate(1).ok() == Some(1) && w[1].mnemonic() == Mnemonic::Jne
    });
    let Some(start) = start else { return false };
    let kept = |reg| code.ins[..start].iter().find(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Register && i.op1_register() == reg).map(|i| i.op0_register());
    let (Some(row), Some(app)) = (kept(Register::RDX), kept(Register::R9)) else { return false };
    let Some(call) = code.ins[start..].iter().position(|i| i.flow_control() == FlowControl::IndirectCall) else { return false };
    let before = &code.ins[start + 2..start + call];
    let reads = |base, at: i64| before.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.memory_base() == base && i.memory_displacement64() as i64 == at);
    let straight = before.iter().all(|i| i.flow_control() == FlowControl::Next);
    straight
        && SUBMENU_ROWS.into_iter().all(|at| reads(row, at))
        && before.iter().any(|i| i.memory_base() != Register::None && i.memory_displacement64() == u64::from(VTABLE_CALL))
        && copies(before, Register::R8, app)
        && last_write(before, Register::R9).is_none()
}

/// The one function that uses all of `texts` and not `but`.
fn using_all(cx: &Ctx, texts: &[&str], but: Option<&str>) -> Pick<Code> {
    let mut users = cx.functions_using(texts[0]);
    for text in &texts[1..] {
        let also: Vec<u32> = cx.functions_using(text).iter().map(|c| c.begin).collect();
        users.retain(|c| also.contains(&c.begin));
    }
    let others: Vec<u32> = but.map_or(vec![], |text| cx.functions_using(text).iter().map(|c| c.begin).collect());
    only(users.into_iter().filter(|c| !others.contains(&c.begin)))
}

fn hookable(cx: &Ctx, code: &Code, params: usize) -> Pick {
    if code.has_movable_prologue() && takes(cx, code, params) { Ok(code.begin) } else { Err(Status::Missing) }
}

/// The one function that alone calls two of `users`: the same menu is built in
/// a new and in an old way.
fn user(cx: &Ctx, sites: &[(u32, u32)], users: &[u32]) -> Pick {
    let callers: Vec<Code> = users.iter().filter_map(|&u| cx.only_caller(sites, u)).map(|(c, _)| c).collect();
    let mut shared: Vec<u32> = callers.iter().map(|c| c.begin).collect();
    shared.sort_unstable();
    let shared: Vec<u32> = shared.windows(2).filter(|w| w[0] == w[1]).map(|w| w[0]).collect();
    let menu = only(shared).and_then(|c| cx.code(c).ok_or(Status::Missing))?;
    let copies_options = menu.calls().iter().any(|c| sets(menu.args(c.index), Register::R8, USER_OPTIONS));
    if copies_options { hookable(cx, &menu, 7) } else { Err(Status::Missing) }
}

/// The menu of a profile. Its one caller shows the parameters: the list, the
/// user, seven more and the view's vtable. It reaches the client like the other
/// menus, and makes the same rows.
fn profile(cx: &Ctx, sites: &[(u32, u32)], menu: u32, client: u32, grow: u32) -> Option<u32> {
    let code = cx.code(menu)?;
    let (caller, call) = cx.only_caller(sites, menu)?;
    let calls = code.calls();
    let fits = passes(caller.args(call), 10)
        && code.has_movable_prologue()
        && calls.iter().any(|c| c.target == client)
        && calls.iter().any(|c| c.target == grow && steps_a_row(&code, c));
    fits.then_some(menu)
}

/// What opens a profile, from the row of a person's menu that does so: it takes
/// the workspace, the request, the window and where the app is.
fn open_profile(cx: &Ctx, users: &[u32]) -> Option<u32> {
    let rows = users.iter().filter_map(|&u| cx.code(u)).filter_map(|menu| {
        let calls = menu.calls();
        let named = |c: &Call| cx.passes_str(menu.args(c.index), Register::R8, Register::R9, PROFILE_ID);
        let at = only(calls.iter().enumerate().filter(|(_, c)| named(c)).map(|(n, _)| n)).ok()?;
        let row = calls.get(at.checked_sub(1)?)?;
        asks_for_profile(menu.args(row.index)).then_some(row.target)
    });
    let row = cx.code(only(rows).ok()?)?;
    let stores = row.object_stores();
    let has = |want| stores.iter().any(|s| s.constant() == want);
    let kept = HANDLER.into_iter().all(|at| stores.iter().any(|s| (s.offset, s.size) == (at, 8)));
    let vtable = only(row.ins.iter().filter_map(lea_target)).ok()?;
    let size_and_align = [REQUEST.to_le_bytes(), 8u64.to_le_bytes()].concat();
    let ok = has(CLICKABLE) && has(VIEW_HANDLER) && kept && copies_body(&row, BODY) && cx.bytes(vtable + 8, 16)? == size_and_align;
    let handler = handler(cx, &row).filter(|_| ok)?;

    let calls = handler.calls();
    let [workspace, window, app] = [Register::RDX, Register::R8, Register::R9].map(|r| kept_in(&handler.ins[..calls.first().map_or(0, |c| c.index)], r));
    let (workspace, window, app) = (workspace?, window?, app?);
    let gives_on = |c: &&Call| {
        let args = handler.args(c.index);
        copies(args, Register::RCX, workspace) && last_write(args, Register::RDX).is_some() && copies(args, Register::R8, window) && copies(args, Register::R9, app)
    };
    let opener = cx.code(only(calls.iter().filter(gives_on)).ok()?.target)?;
    // It moves the request out, eight bytes at a time.
    let moves = opener.ins.iter().any(|i| i.mnemonic() == Mnemonic::Movsq)
        && opener.ins.iter().any(|i| i.op0_register() == Register::ECX && i.try_immediate(1).ok() == Some(REQUEST / 8));
    let finds_app = opener.ins.iter().any(|i| i.memory_base() == Register::R9 && i.memory_displacement64() == 0);
    (moves && finds_app && takes(cx, &opener, 4)).then_some(opener.begin)
}

/// Whether the fifth parameter is a request for a profile, just written.
fn asks_for_profile(args: &[Instruction]) -> bool {
    let Some(at) = last_write(args, Register::RAX).filter(|i| i.mnemonic() == Mnemonic::Lea) else { return false };
    let given = args.iter().filter_map(store).any(|s| (s.base, s.offset, s.value) == (Register::RSP, 0x20, Value::Reg(Register::RAX)));
    let find = |offset: i64, size: usize| {
        args.iter().enumerate().rev().find_map(|(n, i)| {
            let s = store(i)?;
            ((s.base, s.offset, s.size) == (at.memory_base(), at.memory_displacement64() as i64 + offset, size)).then_some((n, s.value))
        })
    };
    let kind = match find(0, 8) {
        Some((_, Value::Imm(v))) => v == OF_PROFILE,
        Some((n, Value::Reg(r))) => sets(&args[..n], r, OF_PROFILE),
        _ => false,
    };
    given && kind && find(REQUEST_FLAG, 1).is_some_and(|f| f.1 == Value::Imm(0)) && REQUEST_WORDS.into_iter().all(|w| find(w, 8).is_some())
}

/// The register that `start` keeps a parameter in.
fn kept_in(start: &[Instruction], param: Register) -> Option<Register> {
    let keeps = |i: &&Instruction| i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.op1_kind() == OpKind::Register && i.op1_register() == param;
    start.iter().find(keeps).map(|i| i.op0_register())
}

/// The menu of a group in the DM list. Its frame is too large for `takes`, so
/// this looks at how it saves its three parameters, and at the rows it makes.
fn is_group_menu(code: &Code) -> bool {
    let Some(framed) = frame_end(code) else { return false };
    let Some(call) = code.calls().into_iter().find(|c| c.index > framed) else { return false };
    saves(code, &[Register::RCX, Register::RDX, Register::R8])
        && !any_reads(&code.ins[..call.index], Register::R9)
        && code.calls().iter().any(|c| steps_a_row(code, c))
}

/// The menu of a channel or a category in a server: the list, the channel, a
/// flag, and on the way to the view a text that nobody needs here.
fn is_channel_menu(code: &Code) -> bool {
    saves(code, &[Register::RCX, Register::RDX, Register::R8D, Register::R9]) && code.calls().iter().any(|c| steps_a_row(code, c))
}

/// The builder of the message menu, which returns all of its rows.
fn is_message_menu(code: &Code) -> bool {
    saves(code, &[Register::RCX, Register::RDX, Register::R8, Register::R9])
}

/// Whether a function with a very large frame can be hooked, and keeps these
/// parameters before it calls anything.
fn saves(code: &Code, params: &[Register]) -> bool {
    let Some(framed) = frame_end(code) else { return false };
    let Some(call) = code.calls().into_iter().find(|c| c.index > framed) else { return false };
    let saves = &code.ins[framed..call.index];
    let saved = |reg| saves.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Register && i.op1_register() == reg);
    code.has_movable_start() && params.iter().all(|&reg| saved(reg))
}

/// Index of the instruction that makes the stack frame.
fn frame_end(code: &Code) -> Option<usize> {
    code.ins.iter().position(|i| i.mnemonic() == Mnemonic::Sub && i.op0_register() == Register::RSP)
}

/// Whether the list has just been grown for one more row.
fn steps_a_row(code: &Code, call: &Call) -> bool {
    let next = code.ins[call.index + 1..].iter().find(|i| i.mnemonic() != Mnemonic::Nop);
    next.is_some_and(|i| i.mnemonic() == Mnemonic::Imul && i.try_immediate(2).ok() == Some(ROW_SIZE))
}

/// How both menus get from the view they belong to, their last parameter, to
/// the client with Discord's data: the first two calls of each.
fn session(cx: &Ctx, server: u32, group: u32) -> Option<(u32, u32)> {
    let steps = |menu: u32, view: Register| {
        let menu = cx.code(menu)?;
        let framed = frame_end(&menu)?;
        let calls: Vec<Call> = menu.calls().into_iter().filter(|c| c.index > framed).take(2).collect();
        let [session, client] = calls[..] else { return None };
        let chained = copies(menu.args(session.index), Register::RCX, view) && copies(menu.args(client.index), Register::RCX, Register::RAX);
        chained.then_some((session.target, client.target))
    };
    let found = steps(server, Register::R9)?;
    // The second only adds an offset.
    let client = cx.code(found.1)?;
    let adds = matches!(&client.ins[..], [lea, _] if lea.mnemonic() == Mnemonic::Lea && lea.memory_base() == Register::RCX);
    (steps(group, Register::R8) == Some(found) && adds && takes(cx, &cx.code(found.0)?, 1)).then_some(found)
}

/// The viewer calls it once, and it reaches the image's rows in two steps.
fn image(cx: &Ctx, rows: u32) -> Pick {
    let viewer = only(cx.functions_using(IMAGE))?;
    let calls = |code: &Code, target| code.calls().iter().any(|c| c.target == target);
    let reaches = |code: &Code| code.calls().iter().any(|c| cx.code(c.target).is_some_and(|step| calls(&step, rows)));
    let mut targets: Vec<u32> = viewer.calls().iter().map(|c| c.target).collect();
    targets.sort_unstable();
    targets.dedup();
    let menu = only(targets.into_iter().filter_map(|t| cx.code(t)).filter(reaches))?;
    hookable(cx, &menu, 4)
}

/// What turns a list of actions into rows. The builder calls it for the first
/// group, and in a loop for the others.
fn message_rows(cx: &Ctx, builder: &Code) -> Pick {
    let calls = builder.calls();
    let mut twice: Vec<u32> = calls.iter().map(|c| c.target).collect();
    twice.sort_unstable();
    twice.dedup();
    twice.retain(|t| calls.iter().filter(|c| c.target == *t).count() == 2);
    let fits = |code: &Code| {
        // The list: where it is, where it ends, and what its rows are made with.
        let list = Base::Param(1);
        makes_row_list(code)
            && Flow::of(code).is_some_and(|f| {
                f.reads.contains(&(list, 0x08, 8))
                    && f.reads.contains(&(list, 0x18, 8))
                    && f.hands_out(cx, list).iter().any(|&(_, n, at)| (n, at) == (1, 0x20))
            })
    };
    let rows = only(twice.into_iter().filter_map(|t| cx.code(t)).filter(fits))?;
    hookable(cx, &rows, 2)
}

/// What gives the address of the picture the message menu was opened on, or 0.
/// Two of the rows need it: each gets the picture from the menu, and hands it
/// on unchanged.
fn picture(cx: &Ctx, menu: &Code) -> Pick {
    // The picture's register just before the call, if it comes from the menu.
    let clicked = |call: &Call, param: Register| {
        let args = menu.args(call.index);
        let given = last_write(args, param).filter(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Register)?;
        let read = last_write(&menu.ins[..menu.index_of(given.ip() as u32)?], given.op1_register())?;
        (read.mnemonic() == Mnemonic::Mov && read.memory_displacement64() as i64 == CLICKED && read.memory_base() != Register::RBP).then_some(())
    };
    let hands_on = |call: &Call, n: usize| {
        let given = cx.code(call.target).and_then(|c| Some(Flow::of(&c)?.hands_out(cx, Base::Param(n)))).unwrap_or_default();
        given.into_iter().filter(|&(_, to, at)| (to, at) == (1, 0)).filter_map(|(target, ..)| target).collect::<Vec<_>>()
    };
    let calls = menu.calls();
    let targets = |param, n| -> Vec<u32> {
        calls.iter().filter(|c| clicked(c, param).is_some()).flat_map(|c| hands_on(c, n)).collect()
    };
    let (third, second) = (targets(Register::R8, 2), targets(Register::RDX, 1));
    let mut both: Vec<u32> = third.into_iter().filter(|t| second.contains(t)).collect();
    both.sort_unstable();
    both.dedup();
    let fits = |code: &Code| {
        let kind = code.ins.iter().find(|i| i.memory_base() == Register::RDX);
        let out: Vec<_> = code.ins.iter().filter_map(store).filter(|s| s.base == Register::RAX && s.size == 8).collect();
        let writes = |at| out.iter().any(|s| s.offset == at && matches!(s.value, Value::Reg(_)));
        code.calls().is_empty()
            && copies(&code.ins[..3.min(code.ins.len())], Register::RAX, Register::RCX)
            && kind.is_some_and(|i| i.memory_displacement64() as i64 == PICTURE_KIND)
            && out.iter().any(|s| (s.offset, s.value) == (0, Value::Imm(0)))
            && writes(0)
            && writes(8)
            && code.object_stores().iter().all(|s| s.base == Register::RAX)
    };
    only(both.into_iter().filter_map(|t| cx.code(t)).filter(fits)).map(|c| c.begin)
}

/// Whether it reserves room for rows of the known size.
fn makes_row_list(code: &Code) -> bool {
    code.calls().iter().any(|c| stacks(code.args(c.index), Some(0x20), 8, ROW_SIZE))
}

/// Everything about a row, from the image menu's "open link": the one kind of
/// row whose handler only needs an address, called the way ours are.
fn rows(cx: &Ctx, menu: &Code) -> Option<Rows> {
    let calls = menu.calls();
    let sets_id = |c: &Call| cx.passes_str(menu.args(c.index), Register::R8, Register::R9, OPEN_LINK);
    let named = only(calls.iter().enumerate().filter(|(_, c)| sets_id(c)).map(|(n, _)| n)).ok()?;
    let row = cx.code(calls.get(named.checked_sub(1)?)?.target)?;
    let id = cx.code(calls[named].target)?;
    let icon = cx.code(calls.get(named + 1)?.target)?;
    let handler = handler(cx, &row)?;
    let from_window = steps_to_client(&handler);

    let stores = row.object_stores();
    let has = |want| stores.iter().any(|s| s.constant() == want);
    let row_ok = has(CLICKABLE)
        && has(PLAIN_HANDLER)
        && HANDLER.into_iter().all(|at| stores.iter().any(|s| (s.offset, s.size) == (at, 8)))
        && copies_body(&row, BODY)
        && gets_window_and_app(&handler);

    let body = cx.code(row.calls().first()?.target)?;
    let fields = body.object_stores();
    let writes = |f: &(i64, usize)| fields.iter().any(|s| (s.offset, s.size) == *f);
    let body_ok = body.calls().is_empty()
        && LABEL.iter().all(writes)
        && writes(&ID)
        && writes(&ICON)
        && fields.iter().all(|s| s.offset >= 0 && s.offset as u64 + s.size as u64 <= BODY_SIZE);

    let copies_row = |code: &Code| code.calls().iter().any(|c| sets(code.args(c.index), Register::R8, ROW_SIZE));
    let icon_ok = icon.object_stores().iter().any(|s| (s.offset, s.size, s.value) == (ICON.0, ICON.1, Value::Reg(Register::R8W)));
    let ok = row_ok && body_ok && icon_ok && copies_row(&id) && copies_row(&icon) && takes(cx, &id, 4) && takes(cx, &icon, 3);
    ok.then_some(Rows { body: body.begin, id: id.begin, icon: icon.begin, from_window, open_link: open_link(&handler) })
}

/// The function that puts an icon or a picture left of a row's label: the one
/// after "video-stats-for-nerds" got its id. It hands the whole slot to another,
/// which writes it at the start of either kind of row's body.
fn row_picture(cx: &Ctx, menu: &Code) -> Option<u32> {
    let calls = menu.calls();
    let sets_id = |c: &Call| cx.passes_str(menu.args(c.index), Register::R8, Register::R9, STATS_ID);
    let named = only(calls.iter().enumerate().filter(|(_, c)| sets_id(c)).map(|(n, _)| n)).ok()?;
    let next = calls.get(named + 1)?;
    let icon = menu.args(next.index).iter().filter_map(store).any(|s| s.base == Register::R8 && s.constant() == (0, 8, Some(SLOT_ICON)));

    let set = cx.code(next.target)?;
    let reads = Flow::of(&set)?.reads;
    let inner = cx.code(only(set.calls()).ok()?.target)?;
    let stores = inner.object_stores();
    let at_body = |s: &Store| PICTURE_SLOT.iter().all(|want| stores.iter().any(|o| o.base == s.base && (o.offset, o.size) == *want));
    let moves = |to: i64| inner.ins.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.try_immediate(1).ok() == Some(to as u64));
    let copies_row = inner.calls().iter().any(|c| sets(inner.args(c.index), Register::R8, ROW_SIZE));
    let ok = icon
        && takes(cx, &set, 3)
        && PICTURE_SLOT.iter().all(|&(at, size)| reads.contains(&(Base::Param(2), at, size as i64)))
        && stores.iter().any(at_body)
        && moves(BODY)
        && moves(SUBMENU_BODY)
        && copies_row;
    ok.then_some(set.begin)
}

/// Whether `code` calls `set` with a picture: the kind, and what says where it
/// is from.
fn gives_a_picture(code: &Code, set: u32) -> bool {
    let stores: Vec<Store> = code.ins.iter().filter_map(store).collect();
    let picture = |s: &&Store| s.constant() == (0, 8, Some(SLOT_PICTURE));
    code.calls().iter().filter(|c| c.target == set).any(|c| {
        stores.iter().filter(picture).any(|kind| {
            copies(code.args(c.index), Register::R8, kind.base)
                && SLOT_SOURCE.iter().all(|want| stores.iter().any(|s| s.base == kind.base && (s.offset, s.size) == *want))
        })
    })
}

/// Whether a picture's source that starts with 0 has an address, a text, from
/// +8: so reads it the function that a toast's picture is made with.
fn address_is_a_source(cx: &Ctx) -> bool {
    let reads_text = |code: &Code| {
        let compares = |i: &&Instruction| i.mnemonic() == Mnemonic::Cmp && i.op0_kind() == OpKind::Memory;
        let mut tests = code.ins.iter().filter(compares);
        let is = |i: Option<&Instruction>, at: u64, size: usize, value: u64| {
            i.is_some_and(|i| (i.memory_displacement64(), i.memory_size().size(), i.try_immediate(1).ok()) == (at, size, Some(value)))
        };
        let kind = tests.next();
        is(kind, 0, 8, 0) && kind.is_some_and(|i| i.memory_base() == Register::RDX) && is(tests.next(), 8, 1, COUNTED_TEXT) && tests.next().is_none()
    };
    let named = |c: &Code| c.calls().iter().any(|call| cx.passes_str(c.args(call.index), Register::RDX, Register::R8, TOAST));
    let first = |c: Code| cx.code(c.calls().first()?.target);
    only(cx.functions_using(TOAST).into_iter().filter(named).filter_map(first)).is_ok_and(|c| reads_text(&c))
}

/// The function behind the one vtable `row` stores.
fn handler(cx: &Ctx, row: &Code) -> Option<Code> {
    let vtable = only(row.ins.iter().filter_map(lea_target)).ok()?;
    cx.code(cx.ptr_at(vtable.checked_add(VTABLE_CALL)?)?)
}

/// Whether a click handler's second and third parameters are the window and
/// the app: it starts with the call that takes just these.
fn gets_window_and_app(handler: &Code) -> bool {
    handler.calls().first().is_some_and(|c| {
        let args = handler.args(c.index);
        copies(args, Register::RCX, Register::RDX) && copies(args, Register::RDX, Register::R8)
    })
}

/// The handler's first two calls, if the second takes what the first returns.
fn steps_to_client(handler: &Code) -> Vec<u32> {
    let calls = handler.calls();
    let chained = calls.get(1).is_some_and(|c| copies(handler.args(c.index), Register::RCX, Register::RAX));
    if chained { calls[..2].iter().map(|c| c.target).collect() } else { vec![] }
}

/// The handler's one call with an address, its length, 0, the window and the app.
fn open_link(handler: &Code) -> Option<u32> {
    let calls = handler.calls();
    let start = &handler.ins[..calls.first()?.index];
    let (window, app) = (kept_in(start, Register::RDX)?, kept_in(start, Register::R8)?);
    let opens = |c: &&Call| {
        let args = handler.args(c.index);
        let no_flag = last_write(args, Register::R8).is_some_and(|i| i.mnemonic() == Mnemonic::Xor && i.op0_register() == i.op1_register());
        let has_app = args.iter().filter_map(store).any(|s| (s.base, s.offset, s.value) == (Register::RSP, 0x20, Value::Reg(app)));
        passes(args, 5) && no_flag && has_app && copies(args, Register::R9, window)
    };
    only(calls.iter().filter(opens)).ok().map(|c| c.target)
}

/// Whether `row` puts a finished body at `offset`.
fn copies_body(row: &Code, offset: i64) -> bool {
    row.calls().iter().any(|c| {
        let args = row.args(c.index);
        let into = last_write(args, Register::RCX);
        sets(args, Register::R8, BODY_SIZE)
            && into.is_some_and(|i| i.mnemonic() == Mnemonic::Lea && i.memory_displacement64() as i64 == offset)
    })
}

/// What makes the text menu's row with a submenu. Nobody calls it: it proves
/// the layout of such a row.
fn submenu(cx: &Ctx, menu: &Code) -> Option<u32> {
    let calls = menu.calls();
    let sets_id = |c: &Call| cx.passes_str(menu.args(c.index), Register::R8, Register::R9, SUBMENU_ID);
    let named = only(calls.iter().enumerate().filter(|(_, c)| sets_id(c)).map(|(n, _)| n)).ok()?;
    let row = cx.code(calls.get(named.checked_sub(1)?)?.target)?;
    let stores = row.object_stores();
    let has = |want| stores.iter().any(|s| s.constant() == want);
    let make_rows = handler(cx, &row)?;
    // Parameters: the new list, the data, the window, and where the app is.
    let reads_app = Flow::of(&make_rows)?.reads.contains(&(Base::Param(3), 0, 8));
    let ok = has(SUBMENU)
        && has(NO_HANDLER)
        && SUBMENU_ROWS.into_iter().all(|at| stores.iter().any(|s| (s.offset, s.size) == (at, 8)))
        && copies_body(&row, SUBMENU_BODY)
        && reads_app;
    ok.then_some(row.begin)
}

/// The text box's menu. "Cut" is there only while text is selected; its action
/// is a plain function, like the ones Ruscord adds next to it.
fn text(cx: &Ctx, menu: &Code) -> Option<Text> {
    let calls = menu.calls();
    let names_cut = |c: &Call| cx.passes_str(menu.args(c.index), Register::RDX, Register::R8, CUT_LABEL);
    let label = only(calls.iter().enumerate().filter(|(_, c)| names_cut(c)).map(|(n, _)| n)).ok()?;
    let [clone, row, id] = calls.get(label + 1..label + 4)? else { return None };
    if !cx.passes_str(menu.args(id.index), Register::R8, Register::R9, CUT_ID) {
        return None;
    }
    let args = menu.args(row.index);
    let kept = args.iter().filter_map(store).find(|s| s.offset == TEXT_ACTION && s.size == 8 && !s.on_stack())?;
    let Value::Reg(action) = kept.value else { return None };
    let cut = last_write(args, action).and_then(lea_target)?;

    // The menu is handed over right before the call that names it.
    let publish = only_target(calls.windows(2).filter(|w| {
        cx.passes_str(menu.args(w[1].index), Register::R8, Register::R9, TEXT_MENU_ID)
    }).map(|w| w[0]))?;
    let grow = only_target(calls.iter().copied().filter(|c| steps_a_row(menu, c)))?;

    let code = |rva| cx.code(rva);
    let hooks_ok = menu.has_movable_prologue()
        && hookable(cx, &code(row.target)?, 4).is_ok()
        && hookable(cx, &code(publish)?, 1).is_ok();
    let grow_ok = makes_row_list(&code(grow)?) && takes(cx, &code(grow)?, 1);
    let calls_ok = passes(menu.args(clone.index), 2) && takes(cx, &code(cut)?, 2);
    (hooks_ok && grow_ok && calls_ok).then_some(Text {
        menu: menu.begin,
        row: row.target,
        publish,
        clone_entity: clone.target,
        grow,
        cut,
    })
}

/// Where all of `calls` go, if that is one place.
fn only_target(calls: impl Iterator<Item = Call>) -> Option<u32> {
    let mut targets: Vec<u32> = calls.map(|c| c.target).collect();
    targets.dedup();
    only(targets).ok()
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::*;
    use crate::report::Status::{Ambiguous, Found, Missing};
    use Op::{Call, Lea, LeaFn};

    const RET: &[u8] = &[0xC3];
    /// push rbx; sub rsp,30h; mov rbx,rcx; mov rax,rbx
    const FRAME: &[u8] = &[0x53, 0x48, 0x83, 0xEC, 0x30, 0x48, 0x89, 0xCB, 0x48, 0x89, 0xD8];
    const LEAVE: &[u8] = &[0x48, 0x83, 0xC4, 0x30, 0x5B, 0xC3]; // add rsp,30h; pop rbx; ret
    const NO_MENU: &[u8] = &[0x40, 0x8A, 0xAF, 0x31, 2, 0, 0]; // mov bpl,[rdi+231h]
    /// or dl,r8b; je +4; xor eax,eax; jmp +0; mov edx,r9d
    const REFUSE: &[u8] = &[0x44, 0x08, 0xC2, 0x74, 0x04, 0x31, 0xC0, 0xEB, 0x00, 0x44, 0x89, 0xCA];
    /// mov rdi,r9; mov rbx,rdx; cmp dword [rdx],1; jne +12h;
    /// mov rdx,[rbx+8]; mov rax,[rbx+10h]; mov rax,[rax+28h]; mov r8,rdi; call rax
    const SHOWN: &[u8] = &[
        0x4C, 0x89, 0xCF, 0x48, 0x89, 0xD3, 0x83, 0x3A, 0x01, 0x75, 0x11, 0x48, 0x8B, 0x53, 0x08, 0x48, 0x8B, 0x43, 0x10, 0x48, 0x8B, 0x40, 0x28,
        0x49, 0x89, 0xF8, 0xFF, 0xD0,
    ];
    const RDX: &[u8] = &[0x48, 0x89, 0xD0]; // mov rax,rdx
    const R8: &[u8] = &[0x4C, 0x89, 0xC0]; // mov rax,r8
    const R9: &[u8] = &[0x4C, 0x89, 0xC8]; // mov rax,r9
    const VIEW_R9: &[u8] = &[0x4C, 0x89, 0xC9]; // mov rcx,r9
    const VIEW_R8: &[u8] = &[0x4C, 0x89, 0xC1]; // mov rcx,r8
    const RESULT: &[u8] = &[0x48, 0x89, 0xC1]; // mov rcx,rax
    const FIFTH_TO_SEVENTH: &[u8] =
        &[0x48, 0x8B, 0x44, 0x24, 0x60, 0x48, 0x8B, 0x44, 0x24, 0x68, 0x48, 0x8B, 0x44, 0x24, 0x70];
    const LOCAL_RCX: &[u8] = &[0x48, 0x8D, 0x4C, 0x24, 0x28]; // lea rcx,[rsp+28h]
    const LOCAL_RDX: &[u8] = &[0x48, 0x8D, 0x54, 0x24, 0x28];
    const LOCAL_R8: &[u8] = &[0x4C, 0x8D, 0x44, 0x24, 0x28];
    const LOCAL_R9: &[u8] = &[0x4C, 0x8D, 0x4C, 0x24, 0x28];

    fn r8d(value: u32) -> Op {
        with32(&[0x41, 0xB8], value, &[])
    }
    fn r9d(value: u32) -> Op {
        with32(&[0x41, 0xB9], value, &[])
    }
    /// mov qword [rsp+20h],value
    fn fifth(value: u32) -> Op {
        with32(&[0x48, 0xC7, 0x44, 0x24, 0x20], value, &[])
    }
    /// imul rcx,rbx,value
    fn times(value: u32) -> Op {
        with32(&[0x48, 0x69, 0xCB], value, &[])
    }
    /// mov [rsp+28h],rsi; mov [rsp+20h],rdi; mov r9,rdi; mov rcx,rsi;
    /// mov rdx,rbx; mov r8d,eax
    const SIX: &[u8] = &[0x48, 0x89, 0x74, 0x24, 0x28, 0x48, 0x89, 0x7C, 0x24, 0x20, 0x49, 0x89, 0xF9, 0x48, 0x89, 0xF1, 0x48, 0x89, 0xDA, 0x41, 0x89, 0xC0];

    fn body(ops: &[Op]) -> Vec<Op> {
        // No call or return in the bytes that are checked for the hook.
        [&[b(FRAME), b(&[0x90; 21])], ops, &[b(LEAVE)]].concat()
    }

    /// mov [rsp+20h],rsi; mov rcx,r14; mov rdx,rbx; xor r8d,r8d; mov r9,rdi
    const LINK_ARGS: &[u8] = &[0x48, 0x89, 0x74, 0x24, 0x20, 0x4C, 0x89, 0xF1, 0x48, 0x89, 0xDA, 0x45, 0x31, 0xC0, 0x49, 0x89, 0xF9];

    /// mov [rbp+10h],rdx; mov [rbp+18h],r8; mov rdi,r9; mov r13,rcx
    const KEEP_MESSAGE: &[u8] = &[0x48, 0x89, 0x55, 0x10, 0x4C, 0x89, 0x45, 0x18, 0x4C, 0x89, 0xCF, 0x49, 0x89, 0xCD];
    /// mov rax,[rbp+10h]; mov rsi,[rax+0A8h]; mov r8,rsi
    const PICTURE: &[u8] = &[0x48, 0x8B, 0x45, 0x10, 0x48, 0x8B, 0xB0, 0xA8, 0, 0, 0, 0x49, 0x89, 0xF0];
    /// mov [rsp+20h],rax; mov [rsp+28h],rax; mov [rsp+30h],rax
    const FIFTH_TO_SEVENTH_ARGS: &[u8] =
        &[0x48, 0x89, 0x44, 0x24, 0x20, 0x48, 0x89, 0x44, 0x24, 0x28, 0x48, 0x89, 0x44, 0x24, 0x30];
    /// mov rcx,rsi; mov rdx,r14; mov r8,rbx; mov r9,rdi
    const FOUR_ARGS: &[u8] = &[0x48, 0x89, 0xF1, 0x4C, 0x89, 0xF2, 0x49, 0x89, 0xD8, 0x49, 0x89, 0xF9];
    /// mov [rsp+38h],rax; mov [rsp+40h],rax; mov [rsp+48h],rax
    const EIGHTH_TO_TENTH_ARGS: &[u8] = &[0x48, 0x89, 0x44, 0x24, 0x38, 0x48, 0x89, 0x44, 0x24, 0x40, 0x48, 0x89, 0x44, 0x24, 0x48];
    /// mov rax,rcx; mov rcx,[rdx+10h]; mov qword [rax],0; mov rdx,[rdx+98h];
    /// mov [rax],rcx; mov [rax+8],rdx
    const PICTURE_ADDRESS: &[u8] = &[
        0x48, 0x89, 0xC8, 0x48, 0x8B, 0x4A, 0x10, 0x48, 0xC7, 0x00, 0, 0, 0, 0, 0x48, 0x8B, 0x92, 0x98, 0, 0, 0, 0x48, 0x89, 0x08,
        0x48, 0x89, 0x50, 0x08,
    ];

    /// mov ecx,2
    const PROFILE_KIND: &[u8] = &[0xB9, 2, 0, 0, 0];
    /// mov [rbp+10h],rcx; then [rbp+18h], [rbp+28h] and on to [rbp+48h]
    const PROFILE_WORDS: &[u8] = &[
        0x48, 0x89, 0x4D, 0x10, 0x4C, 0x89, 0x75, 0x18, 0x4C, 0x89, 0x75, 0x28, 0x48, 0x89, 0x45, 0x30, 0x48, 0x89, 0x45, 0x38, 0x48, 0x89, 0x4D, 0x40,
        0x48, 0x89, 0x45, 0x48,
    ];
    /// mov byte [rbp+50h],0
    const PROFILE_FLAG: &[u8] = &[0xC6, 0x45, 0x50, 0];
    /// lea rax,[rbp+10h]; mov [rsp+20h],rax
    const PROFILE_GIVEN: &[u8] = &[0x48, 0x8D, 0x45, 0x10, 0x48, 0x89, 0x44, 0x24, 0x20];
    /// mov qword [rsi+8],0
    const WITH_VIEW: &[u8] = &[0x48, 0xC7, 0x46, 0x08, 0, 0, 0, 0];
    /// mov rsi,r9; mov rdi,r8; mov rbx,rdx; mov rdx,rcx; mov rcx,rbx; mov r8,rdi
    const GIVES_ON: &[u8] = &[0x4C, 0x89, 0xCE, 0x4C, 0x89, 0xC7, 0x48, 0x89, 0xD3, 0x48, 0x89, 0xCA, 0x48, 0x89, 0xD9, 0x49, 0x89, 0xF8];
    /// mov rax,[r9]
    const APP_BEHIND: &[u8] = &[0x49, 0x8B, 0x01];
    /// mov ecx,0Dh
    const REQUEST_WORDS_MOVED: &[u8] = &[0xB9, 0x0D, 0, 0, 0];
    /// mov word [r8+8],7Bh; mov qword [r8],5
    const ICON_SLOT: &[u8] = &[0x66, 0x41, 0xC7, 0x40, 0x08, 0x7B, 0, 0x49, 0xC7, 0x00, 5, 0, 0, 0];
    /// mov rcx,[r8+30h]; lea rax,[rsp+20h]; mov [rax+30h],rcx; movups
    /// xmm0,[r8]; movups xmm1,[r8+10h]; movups xmm2,[r8+20h]; and to [rax..]
    const TAKE_SLOT: &[u8] = &[
        0x49, 0x8B, 0x48, 0x30, 0x48, 0x8D, 0x44, 0x24, 0x20, 0x48, 0x89, 0x48, 0x30, 0x41, 0x0F, 0x10, 0x00, 0x41, 0x0F, 0x10, 0x48, 0x10,
        0x41, 0x0F, 0x10, 0x50, 0x20, 0x0F, 0x29, 0x50, 0x20, 0x0F, 0x29, 0x48, 0x10, 0x0F, 0x29, 0x00, 0x48, 0x8B, 0x02,
    ];
    /// mov eax,20h; mov eax,30h
    const EITHER_BODY: &[u8] = &[0xB8, 0x20, 0, 0, 0, 0xB8, 0x30, 0, 0, 0];
    /// mov [rdx+30h],rax; movups [rdx+20h],xmm2; [rdx+10h],xmm1; [rdx],xmm0
    const PUT_SLOT: &[u8] = &[0x48, 0x89, 0x42, 0x30, 0x0F, 0x11, 0x52, 0x20, 0x0F, 0x11, 0x4A, 0x10, 0x0F, 0x11, 0x02];
    /// movups [rdi+18h],xmm1; movups [rdi+8],xmm0
    const PICTURE_SLOT_FILLED: &[u8] = &[0x0F, 0x11, 0x4F, 0x18, 0x0F, 0x11, 0x47, 0x08];
    const PICTURE_KIND_SET: &[u8] = &[0x48, 0xC7, 0x07, 7, 0, 0, 0]; // mov qword [rdi],7
    const IS_ADDRESS: &[u8] = &[0x48, 0x83, 0x3A, 0]; // cmp qword [rdx],0
    const IS_COUNTED: &[u8] = &[0x80, 0x7A, 0x08, 0x19]; // cmp byte [rdx+8],19h

    fn image() -> Image {
        let mut i = Image::default();
        let mut s = |text: &str| i.string(text);
        let (user, server, image) = (s(USER), s(SERVER), s(IMAGE));
        let (leave, edit) = (s(GROUP[0]), s(GROUP[1]));
        let (large, small) = (s(PROFILE[0]), s(PROFILE[1]));
        let (link, save, open) = (s(IMAGE_ROWS[0]), s(IMAGE_ROWS[1]), s(OPEN_LINK));
        let (menu, google) = (s(MESSAGE[0]), s(MESSAGE[1]));
        let (paste, cut_label, cut_id) = (s(TEXT_BOX), s(CUT_LABEL), s(CUT_ID));
        let (text_id, submenu_id) = (s(TEXT_MENU_ID), s(SUBMENU_ID));
        let (stats, toast) = (s(STATS_ID), s(TOAST));
        i.func("other", vec![b(RET)]);
        i.func("copy", vec![b(RET)]);

        let profile_id = i.string(PROFILE_ID);
        i.func(
            "user_new",
            vec![
                Lea(Reg::Rcx, user),
                Call("other"),
                b(PROFILE_KIND),
                b(PROFILE_WORDS),
                b(PROFILE_FLAG),
                b(PROFILE_GIVEN),
                Call("profile_row"),
                Lea(Reg::R8, profile_id),
                r9d(PROFILE_ID.len() as u32),
                Call("id"),
                b(RET),
            ],
        );
        let clicked = i.box_vtable(0x68, 8, &[(0x28, "profile_clicked")]);
        i.func(
            "profile_row",
            vec![
                Call("body"),
                b(&[0x48, 0x8D, 0x4E, 0x20]), // lea rcx,[rsi+20h]
                r8d(0x1F0),
                Call("copy"),
                b(WITH_VIEW),
                Lea(Reg::Rax, clicked),
                b(&[0x48, 0x89, 0x7E, 0x10, 0x48, 0x89, 0x46, 0x18]), // mov [rsi+10h],rdi; mov [rsi+18h],rax
                b(&[0x48, 0xC7, 0x06, 2, 0, 0, 0]),                   // mov qword [rsi],2
                b(RET),
            ],
        );
        i.func("profile_clicked", vec![b(GIVES_ON), b(&[0x49, 0x89, 0xF1]), Call("profile_opener"), b(RET)]); // mov r9,rsi
        // mov rax,rcx; mov rax,r8; mov rsi,rdx; .. rep movsq
        i.func(
            "profile_opener",
            vec![b(&[0x48, 0x89, 0xC8]), b(R8), b(&[0x48, 0x89, 0xD6]), b(APP_BEHIND), b(REQUEST_WORDS_MOVED), b(&[0xF3, 0x48, 0xA5]), b(RET)],
        );
        for name in ["user_old", "user_elsewhere"] {
            i.func(name, vec![Lea(Reg::Rcx, user), b(RET)]);
        }
        i.func("elsewhere", vec![Call("user_elsewhere"), b(RET)]);
        i.func("user", body(&[b(RDX), b(R8), b(R9), b(FIFTH_TO_SEVENTH), Call("user_new"), r8d(0xB8), Call("copy"), Call("user_old")]));

        i.func("session", vec![b(&[0x48, 0x8B, 0x01]), b(RET)]); // mov rax,[rcx]
        i.leaf("client", vec![b(&[0x48, 0x8D, 0x41, 0x20]), b(RET)]); // lea rax,[rcx+20h]
        i.func("server_rows", vec![Lea(Reg::Rcx, server), b(RET)]);
        i.func(
            "server",
            body(&[b(RDX), b(R8), b(VIEW_R9), Call("session"), b(RESULT), Call("client"), Call("server_rows")]),
        );
        i.func("probe_stack", vec![b(RET)]);
        i.func(
            "group",
            vec![
                b(&[0x53, 0xB8, 0x98, 0x11, 0, 0, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90]), // push rbx; mov eax,1198h
                Call("probe_stack"),
                b(&[0x48, 0x29, 0xC4, 0x4C, 0x89, 0xC3]), // sub rsp,rax; mov rbx,r8
                b(&[0x48, 0x89, 0xD7, 0x49, 0x89, 0xCD]), // mov rdi,rdx; mov r13,rcx
                b(VIEW_R8),
                Call("session"),
                b(RESULT),
                Call("client"),
                Lea(Reg::Rcx, leave),
                Lea(Reg::Rcx, edit),
                Call("grow"),
                times(0x220),
                b(RET),
            ],
        );

        let (collapse, spoiler) = (i.string(CHANNEL[0]), i.string(CHANNEL[1]));
        i.func(
            "channel",
            vec![
                b(&[0x53, 0xB8, 0x98, 0x11, 0, 0, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90]), // push rbx; mov eax,1198h
                Call("probe_stack"),
                b(&[0x48, 0x29, 0xC4, 0x4D, 0x89, 0xCD, 0x45, 0x89, 0xC7]), // sub rsp,rax; mov r13,r9; mov r15d,r8d
                b(&[0x48, 0x89, 0xD7, 0x49, 0x89, 0xCC]), // mov rdi,rdx; mov r12,rcx
                b(&[0x48, 0x8B, 0x8D, 0x78, 0x18, 0, 0]), // mov rcx,[rbp+1878h]
                Call("session"),
                b(RESULT),
                Call("client"),
                Lea(Reg::Rcx, collapse),
                Lea(Reg::Rcx, spoiler),
                Call("grow"),
                times(0x220),
                b(RET),
            ],
        );
        i.func("channel_opener", vec![b(SIX), Call("channel"), b(RET)]);
        i.func("profile", body(&[Lea(Reg::R8, large), Lea(Reg::R9, small), Call("client"), Call("grow"), times(0x220)]));
        i.func("profile_caller", vec![Call("other"), b(FOUR_ARGS), b(FIFTH_TO_SEVENTH_ARGS), b(EIGHTH_TO_TENTH_ARGS), Call("profile"), b(RET)]);

        i.func(
            "viewer",
            vec![Lea(Reg::Rcx, image), Call("address"), Call("image"), Lea(Reg::R8, image), r9d(IMAGE.len() as u32), Call("convert"), b(RET)],
        );
        i.func(
            "address",
            vec![
                b(&[0x56, 0x57, 0x55, 0x48, 0x83, 0xEC, 0x20]), // push rsi; push rdi; push rbp; sub rsp,20h
                b(&[0x48, 0x89, 0xD7, 0x48, 0x89, 0xCE, 0x48, 0x89, 0xD1]), // mov rdi,rdx; mov rsi,rcx; mov rcx,rdx
                Call("current"),
                b(NO_MENU),
                b(&[0x48, 0x89, 0xC1, 0x89, 0xEA]), // mov rcx,rax; mov edx,ebp
                Call("ask"),
                b(&[0x48, 0x89, 0x06, 0x48, 0x83, 0xC4, 0x20, 0x5D, 0x5F, 0x5E, 0xC3]),
            ],
        );
        i.func("current", vec![b(&[0x48, 0x8B, 0x01]), b(RET)]);
        i.func("ask", vec![b(REFUSE), Call("other"), b(RET)]);
        i.func("convert", vec![Call("convert_rows"), b(RET)]);
        i.func("convert_rows", vec![Call("convert_submenu"), b(RET)]);
        i.func("shown", vec![b(&SHOWN[..6]), b(&SHOWN[6..11]), b(&SHOWN[11..]), b(RET)]);
        let shown = i.vtable(&[(0x28, "shown")]);
        i.func("convert_submenu", vec![Lea(Reg::Rax, shown), b(RET)]);
        i.func("image", body(&[b(RDX), b(R8), b(R9), Call("image_group")]));
        i.func("image_group", vec![Call("image_rows"), b(RET)]);
        i.func(
            "image_rows",
            body(&[
                Lea(Reg::Rcx, link),
                Lea(Reg::Rcx, save),
                Call("link_row"),
                Lea(Reg::R8, open),
                r9d(OPEN_LINK.len() as u32),
                Call("id"),
                r8d(0x1B3),
                Call("icon"),
            ]),
        );
        // mov rcx,rdx; mov rdx,r8
        i.func(
            "open_link",
            vec![
                b(&[0x4C, 0x89, 0xC6, 0x48, 0x89, 0xD7]), // mov rsi,r8; mov rdi,rdx
                b(&[0x48, 0x89, 0xD1, 0x4C, 0x89, 0xC2]), // mov rcx,rdx; mov rdx,r8
                Call("window_session"),
                b(RESULT),
                Call("client"),
                b(LINK_ARGS),
                Call("link_opener"),
                b(RET),
            ],
        );
        i.func("link_opener", vec![b(RET)]);
        i.func("window_session", vec![b(&[0x48, 0x8B, 0x01, 0x48, 0x8B, 0x12]), b(RET)]); // mov rax,[rcx]; mov rdx,[rdx]
        let vtable = i.vtable(&[(0x28, "open_link")]);
        i.func(
            "link_row",
            vec![
                Call("body"),
                b(&[0x48, 0x8D, 0x4E, 0x20]), // lea rcx,[rsi+20h]
                r8d(0x1F0),
                Call("copy"),
                b(&[0x48, 0xC7, 0x46, 0x08, 1, 0, 0, 0]),             // mov qword [rsi+8],1
                Lea(Reg::Rax, vtable),
                b(&[0x48, 0x89, 0x7E, 0x10, 0x48, 0x89, 0x46, 0x18]), // mov [rsi+10h],rdi; mov [rsi+18h],rax
                b(&[0x48, 0xC7, 0x06, 2, 0, 0, 0]),                   // mov qword [rsi],2
                b(RET),
            ],
        );
        i.leaf(
            "body",
            vec![
                b(&[0x48, 0x89, 0xC8]),                      // mov rax,rcx
                b(&[0xC6, 0x80, 0xA8, 0, 0, 0, 0xFF]),       // mov byte [rax+0A8h],0FFh
                b(&[0x0F, 0x11, 0x80, 0x90, 0, 0, 0]),       // movups [rax+90h],xmm0
                b(&[0x48, 0x89, 0x90, 0xA0, 0, 0, 0]),       // mov [rax+0A0h],rdx
                b(&[0x66, 0x44, 0x89, 0x80, 0xD8, 1, 0, 0]), // mov [rax+1D8h],r8w
                b(RET),
            ],
        );
        i.func("id", body(&[b(RDX), b(R8), b(R9), r8d(0x220), Call("copy")]));
        // mov [rdx+1D8h],r8w
        i.func("icon", body(&[b(&[0x66, 0x44, 0x89, 0x82, 0xD8, 1, 0, 0]), r8d(0x220), Call("copy")]));

        i.func(
            "message",
            vec![
                b(&[0x53, 0xB8, 0x08, 0x12, 0, 0, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90]), // push rbx; mov eax,1208h
                Call("probe_stack"),
                b(&[0x48, 0x29, 0xC4]), // sub rsp,rax
                b(KEEP_MESSAGE),
                Lea(Reg::Rcx, menu),
                Lea(Reg::Rcx, google),
                Lea(Reg::Rcx, link),
                Lea(Reg::Rcx, save),
                Lea(Reg::Rcx, open),
                Call("other"),
                Call("message_rows"),
                Call("other"),
                Call("message_rows"),
                b(PICTURE),
                Call("save_row"),
                b(&[0x48, 0x89, 0xF2]), // mov rdx,rsi
                Call("copy_row"),
                Lea(Reg::R8, stats),
                r9d(STATS_ID.len() as u32),
                Call("id"),
                b(LOCAL_R8),
                b(ICON_SLOT),
                b(LOCAL_RCX),
                b(LOCAL_RDX),
                Call("row_picture"),
                b(RET),
            ],
        );
        // sub rsp,68h; mov rsi,rcx
        i.func("row_picture", vec![b(&[0x48, 0x83, 0xEC, 0x68, 0x48, 0x89, 0xCE]), b(TAKE_SLOT), b(&[0x48, 0x89, 0xF1, 0x49, 0x89, 0xC0]), Call("put_slot"), b(&[0x48, 0x83, 0xC4, 0x68, 0xC3])]);
        i.func("put_slot", vec![b(EITHER_BODY), b(PUT_SLOT), r8d(0x220), Call("copy"), b(RET)]);
        i.func("server_row", vec![b(PICTURE_SLOT_FILLED), Call("copy"), b(PICTURE_KIND_SET), b(LOCAL_RCX), b(LOCAL_RDX), b(&[0x49, 0x89, 0xF8]), Call("row_picture"), b(RET)]);
        i.func("toast", vec![Call("source_address"), Lea(Reg::Rdx, toast), r8d(TOAST.len() as u32), Call("other"), b(RET)]);
        i.func("source_address", vec![b(IS_ADDRESS), b(IS_COUNTED), b(RET)]);
        for name in ["message_click", "message_more"] {
            i.func(name, vec![b(LOCAL_RCX), b(LOCAL_RDX), b(LOCAL_R8), b(LOCAL_R9), b(FIFTH_TO_SEVENTH_ARGS), Call("message"), b(RET)]);
        }
        i.func("save_row", body(&[b(&[0x4C, 0x89, 0xC2]), Call("picture")])); // mov rdx,r8
        i.func("copy_row", body(&[Call("picture")]));
        i.func("picture", vec![b(PICTURE_ADDRESS), b(RET)]);
        i.func("message_row", vec![b(&[0x48, 0x8B, 0x02]), b(RET)]); // mov rax,[rdx]
        i.func(
            "message_rows",
            body(&[
                b(&[0x48, 0x8B, 0x42, 0x08, 0x48, 0x8B, 0x42, 0x18]), // mov rax,[rdx+8]; mov rax,[rdx+18h]
                b(&[0x48, 0x8D, 0x52, 0x20]),                         // lea rdx,[rdx+20h]
                Call("message_row"),
                fifth(0x220),
                Call("other"),
            ]),
        );

        i.func("text_caller", vec![b(LOCAL_RCX), b(LOCAL_RDX), b(LOCAL_R8), Call("text_box"), b(RET)]);
        i.func("l10n", vec![b(RET)]);
        i.func("clone", vec![b(RDX), b(RET)]);
        i.func("cut", body(&[b(RDX)]));
        i.func("text_row", body(&[b(RDX), b(R8), b(R9)]));
        // sub rsp,28h; mov rdx,[rcx] and add rsp,28h; ret
        let grow = vec![b(&[0x48, 0x83, 0xEC, 0x28, 0x48, 0x8B, 0x11]), fifth(0x220), Call("other"), b(&[0x48, 0x83, 0xC4, 0x28, 0xC3])];
        i.func("grow", grow);
        i.func("publish", body(&[]));
        i.func("show", vec![b(RET)]);
        i.func("submenu_rows", vec![b(&[0x49, 0x8B, 0x01]), b(RET)]); // mov rax,[r9]
        let vtable = i.vtable(&[(0x28, "submenu_rows")]);
        i.func(
            "submenu_row",
            vec![
                Call("body"),
                b(&[0x48, 0x8D, 0x4E, 0x30]), // lea rcx,[rsi+30h]
                r8d(0x1F0),
                Call("copy"),
                b(&[0x48, 0xC7, 0x06, 0, 0, 0, 0, 0x48, 0x89, 0x7E, 0x08]), // mov qword [rsi],0; mov [rsi+8],rdi
                Lea(Reg::Rax, vtable),
                b(&[0x48, 0x89, 0x46, 0x10]),             // mov [rsi+10h],rax
                b(&[0x48, 0xC7, 0x46, 0x18, 2, 0, 0, 0]), // mov qword [rsi+18h],2
                b(RET),
            ],
        );
        i.func(
            "text_box",
            body(&[
                Call("submenu_row"),
                Lea(Reg::R8, submenu_id),
                r9d(SUBMENU_ID.len() as u32),
                Call("id"),
                Lea(Reg::Rcx, paste),
                Lea(Reg::Rdx, cut_label),
                r8d(3),
                Call("l10n"),
                b(LOCAL_RCX),
                b(LOCAL_RDX),
                Call("clone"),
                LeaFn(Reg::Rax, "cut"),
                b(LOCAL_R9),
                b(&[0x49, 0x89, 0x41, 0x20]), // mov [r9+20h],rax
                b(LOCAL_RCX),
                b(LOCAL_RDX),
                b(LOCAL_R8),
                Call("text_row"),
                Lea(Reg::R8, cut_id),
                r9d(3),
                Call("id"),
                b(LOCAL_RCX),
                Call("grow"),
                b(&[0x90]),
                times(0x220),
                b(LOCAL_RCX),
                Call("publish"),
                Lea(Reg::R8, text_id),
                r9d(TEXT_MENU_ID.len() as u32),
                Call("show"),
            ]),
        );
        i
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    const ROWS: &[&str] = &["media.menu_body", "media.menu_id", "media.menu_icon"];
    const TEXT: &[&str] = &[
        "media.menu_text_box",
        "media.menu_text_row",
        "media.menu_publish",
        "media.menu_clone_entity",
        "media.menu_cut",
        "media.menu_grow",
    ];
    const SESSION: &[&str] = &["media.menu_session", "media.menu_client"];

    fn assert_missing(what: &str, roles: &[&str], change: impl Fn(&mut Image)) {
        let r = run(change);
        for role in roles {
            assert_eq!(r.status(role), Missing, "{what}: {role}");
        }
    }

    #[test]
    fn finds_the_menus_and_what_makes_a_row() {
        let r = run(|_| {});
        for (role, name) in [
            ("media.menu_user", "user"),
            ("media.menu_profile", "profile"),
            ("media.menu_group", "group"),
            ("media.menu_server", "server"),
            ("media.menu_image", "image"),
            ("media.menu_message", "message_rows"),
            ("media.menu_whole_message", "message"),
            ("media.menu_message_picture", "picture"),
            ("media.menu_text_box", "text_box"),
            ("media.menu_text_row", "text_row"),
            ("media.menu_publish", "publish"),
            ("media.menu_clone_entity", "clone"),
            ("media.menu_cut", "cut"),
            ("media.menu_grow", "grow"),
            ("media.menu_submenu", "submenu_row"),
            ("media.menu_body", "body"),
            ("media.menu_id", "id"),
            ("media.menu_icon", "icon"),
            ("media.menu_picture", "row_picture"),
            ("media.menu_session", "session"),
            ("media.menu_client", "client"),
            ("media.menu_channel", "channel"),
            ("media.open_profile", "profile_opener"),
        ] {
            r.assert_at(role, name);
        }
    }

    #[test]
    fn a_profile_is_opened_as_its_row_does() {
        const OPENS: &[&str] = &["media.open_profile"];
        let missing = |what: &str, change: &dyn Fn(&mut Image)| assert_missing(what, OPENS, change);
        missing("another request", &|i| i.replace("user_new", b(PROFILE_KIND), b(&[0xB9, 3, 0, 0, 0])));
        missing("a word is not written", &|i| i.replace("user_new", b(PROFILE_WORDS), b(&PROFILE_WORDS[..24])));
        missing("the flag is set", &|i| i.replace("user_new", b(PROFILE_FLAG), b(&[0xC6, 0x45, 0x50, 1])));
        missing("the request is not given", &|i| i.replace("user_new", b(PROFILE_GIVEN), b(&PROFILE_GIVEN[..4])));
        missing("the handler is called without the workspace", &|i| i.replace("profile_row", b(WITH_VIEW), b(&[0x48, 0xC7, 0x46, 0x08, 1, 0, 0, 0])));
        missing("the window is not given on", &|i| i.replace("profile_clicked", b(GIVES_ON), b(&GIVES_ON[..15])));
        missing("another app", &|i| i.replace("profile_opener", b(APP_BEHIND), b(R9)));
        missing("a smaller request", &|i| i.replace("profile_opener", b(REQUEST_WORDS_MOVED), b(&[0xB9, 0x0C, 0, 0, 0])));
    }

    #[test]
    fn user_menu_is_the_one_caller_of_both_ways_to_build_it() {
        const USER_MENU: &[&str] = &["media.menu_user"];
        assert_missing("two callers", USER_MENU, |i| i.func("second", vec![Call("user_new"), b(RET)]));
        assert_missing("another size", USER_MENU, |i| i.replace("user", r8d(0xB8), r8d(0xC0)));
        assert_missing("six parameters", USER_MENU, |i| i.replace("user", b(FIFTH_TO_SEVENTH), b(&FIFTH_TO_SEVENTH[..10])));
        assert_missing("only one way left", USER_MENU, |i| i.remove_call("user", "user_old"));
    }

    #[test]
    fn profile_menu_is_built_like_the_others() {
        const PROFILE_MENU: &[&str] = &["media.menu_profile"];
        assert_missing("two callers", PROFILE_MENU, |i| i.func("second", vec![Call("profile"), b(RET)]));
        assert_missing("a parameter less", PROFILE_MENU, |i| i.replace("profile_caller", b(EIGHTH_TO_TENTH_ARGS), b(&EIGHTH_TO_TENTH_ARGS[..10])));
        assert_missing("another client", PROFILE_MENU, |i| i.retarget("profile", 0, "other"));
        assert_missing("another list", PROFILE_MENU, |i| i.retarget("profile", 1, "other"));
        assert_missing("another row size", PROFILE_MENU, |i| i.replace("profile", times(0x220), times(0x228)));
    }

    #[test]
    fn group_menu_takes_the_channel_and_the_view() {
        const GROUP_MENU: &[&str] = &["media.menu_group"];
        assert_missing("another row size", GROUP_MENU, |i| i.replace("group", times(0x220), times(0x228)));
        assert_missing("no view", GROUP_MENU, |i| {
            i.replace("group", b(&[0x48, 0x29, 0xC4, 0x4C, 0x89, 0xC3]), b(&[0x48, 0x29, 0xC4]));
            i.replace("group", b(VIEW_R8), b(LOCAL_RCX));
        });
        assert_missing("a fourth parameter", GROUP_MENU, |i| i.ops("group").insert(3, b(R9)));
        assert_missing("a call in the hooked bytes", GROUP_MENU, |i| i.ops("group").insert(0, Call("other")));
    }

    #[test]
    fn channel_menu_gets_its_view_last() {
        const CHANNEL_MENU: &[&str] = &["media.menu_channel"];
        assert_missing("another row size", CHANNEL_MENU, |i| i.replace("channel", times(0x220), times(0x228)));
        assert_missing("another way to the client", CHANNEL_MENU, |i| i.retarget("channel", 2, "other"));
        assert_missing("five parameters", CHANNEL_MENU, |i| i.replace("channel_opener", b(SIX), b(&SIX[5..])));
        assert_missing("nobody opens it", CHANNEL_MENU, |i| i.remove("channel_opener"));
    }

    #[test]
    fn server_menu_is_the_one_caller_of_its_rows() {
        const SERVER_MENU: &[&str] = &["media.menu_server"];
        assert_missing("two callers", SERVER_MENU, |i| i.func("second", vec![Call("server_rows"), b(RET)]));
        assert_missing("three parameters", SERVER_MENU, |i| i.replace("server", b(VIEW_R9), b(&[0x48, 0x89, 0xD1])));
        assert_missing("rows gone", SERVER_MENU, |i| i.remove_call("server", "server_rows"));
    }

    #[test]
    fn both_menus_reach_the_client_the_same_way() {
        assert_missing("not from the view", SESSION, |i| i.replace("group", b(VIEW_R8), b(LOCAL_RCX)));
        assert_missing("another way", SESSION, |i| i.retarget("group", 1, "other"));
        assert_missing("not chained", SESSION, |i| i.replace("server", b(RESULT), b(LOCAL_RCX)));
        assert_missing("does more", SESSION, |i| i.ops("client").insert(0, b(R9)));
    }

    #[test]
    fn image_menu_belongs_to_the_viewer_alone() {
        const IMAGE_MENU: &[&str] = &["media.menu_image"];
        assert_missing("another caller", IMAGE_MENU, |i| i.func("second", vec![Call("image"), b(RET)]));
        assert_missing("no way to the rows", IMAGE_MENU, |i| i.remove_call("image_group", "image_rows"));
        assert_missing("three parameters", IMAGE_MENU, |i| i.replace("image", b(R9), b(RDX)));
        let two = run(|i| {
            i.func("image2", vec![Call("image_group"), b(RET)]);
            i.ops("viewer").insert(0, Call("image2"));
        });
        assert_eq!(two.status("media.menu_image"), Ambiguous);
    }

    #[test]
    fn message_rows_are_made_for_the_message_menu_alone() {
        const MESSAGE_MENU: &[&str] = &["media.menu_message"];
        assert_missing("another caller", MESSAGE_MENU, |i| i.func("second", vec![Call("message_rows"), b(RET)]));
        assert_missing("called once", MESSAGE_MENU, |i| i.retarget("message", 2, "copy"));
        assert_missing("another row size", MESSAGE_MENU, |i| i.replace("message_rows", fifth(0x220), fifth(0x228)));
        assert_missing("another list", MESSAGE_MENU, |i| {
            i.replace("message_rows", b(&[0x48, 0x8D, 0x52, 0x20]), b(&[0x48, 0x8D, 0x52, 0x28]));
        });
    }

    #[test]
    fn the_whole_message_menu_can_be_hooked() {
        const WHOLE: &[&str] = &["media.menu_whole_message"];
        assert_missing("a call in the hooked bytes", WHOLE, |i| i.ops("message").insert(0, Call("other")));
        assert_missing("a parameter that is not kept", WHOLE, |i| i.replace("message", b(KEEP_MESSAGE), b(&KEEP_MESSAGE[..11])));
        assert_missing("six parameters", WHOLE, |i| i.replace("message_more", b(FIFTH_TO_SEVENTH_ARGS), b(&FIFTH_TO_SEVENTH_ARGS[..10])));
        assert_missing("nobody calls it", WHOLE, |i| {
            i.remove("message_click");
            i.remove("message_more");
        });
    }

    #[test]
    fn a_picture_in_a_message_has_an_address() {
        const PIC: &[&str] = &["media.menu_message_picture"];
        let change = |at: usize, to: u8, bytes: &[u8]| {
            let mut new = bytes.to_vec();
            new[at] = to;
            new
        };
        assert_missing("another field of the menu", PIC, |i| i.replace("message", b(PICTURE), b(&change(7, 0xB0, PICTURE))));
        assert_missing("another kind of field", PIC, |i| i.replace("picture", b(PICTURE_ADDRESS), b(&change(6, 0x18, PICTURE_ADDRESS))));
        assert_missing("no length", PIC, |i| i.replace("picture", b(PICTURE_ADDRESS), b(&change(27, 0x10, PICTURE_ADDRESS))));
        assert_missing("it does more", PIC, |i| i.ops("picture").insert(0, Call("other")));
        assert_missing("only one row uses it", PIC, |i| i.retarget("copy_row", 0, "other"));
    }

    #[test]
    fn a_row_has_the_layout_ruscord_writes() {
        assert_missing("another handler form", ROWS, |i| {
            i.replace("link_row", b(&[0x48, 0xC7, 0x46, 0x08, 1, 0, 0, 0]), b(&[0x48, 0xC7, 0x46, 0x08, 0, 0, 0, 0]));
        });
        // mov rcx,r8; mov rdx,r9
        assert_missing("a handler with an event", ROWS, |i| {
            i.replace("open_link", b(&[0x48, 0x89, 0xD1, 0x4C, 0x89, 0xC2]), b(&[0x4C, 0x89, 0xC1, 0x4C, 0x89, 0xCA]));
        });
        // Window and app the other way round; a flag that is not 0.
        for (at, part) in [(2, 0x7C), (16, 0xF1)] {
            let mut args = LINK_ARGS.to_vec();
            args[at] = part;
            assert_missing("other link arguments", &["media.open_link"], |i| i.replace("open_link", b(LINK_ARGS), b(&args)));
        }
        let mut flag = LINK_ARGS.to_vec();
        flag[11..14].copy_from_slice(&[0x45, 0x89, 0xC8]); // mov r8d,r9d
        assert_missing("a link with a flag", &["media.open_link"], |i| i.replace("open_link", b(LINK_ARGS), b(&flag)));
        assert_missing("a click that ends at another client", &["media.window_session"], |i| i.retarget("open_link", 1, "other"));
        assert_missing("another body size", ROWS, |i| i.replace("link_row", r8d(0x1F0), r8d(0x1F8)));
        assert_missing("another body place", ROWS, |i| {
            i.replace("link_row", b(&[0x48, 0x8D, 0x4E, 0x20]), b(&[0x48, 0x8D, 0x4E, 0x28]));
        });
        assert_missing("another label", ROWS, |i| {
            i.replace("body", b(&[0x0F, 0x11, 0x80, 0x90, 0, 0, 0]), b(&[0x0F, 0x11, 0x80, 0x98, 0, 0, 0]));
        });
        assert_missing("a longer body", ROWS, |i| i.ops("body").insert(1, b(&[0x88, 0x90, 0xF0, 1, 0, 0])));
        assert_missing("another row size", ROWS, |i| i.replace("id", r8d(0x220), r8d(0x228)));
        assert_missing("another icon place", ROWS, |i| {
            i.replace("icon", b(&[0x66, 0x44, 0x89, 0x82, 0xD8, 1, 0, 0]), b(&[0x66, 0x44, 0x89, 0x82, 0xDA, 1, 0, 0]));
        });
    }

    #[test]
    fn a_picture_can_be_left_of_a_label() {
        const PIC: &[&str] = &["media.menu_picture"];
        let changed = |bytes: &[u8], at: usize, to: u8| {
            let mut new = bytes.to_vec();
            new[at] = to;
            b(&new)
        };
        assert_missing("another kind for icons", PIC, |i| i.replace("message", b(ICON_SLOT), changed(ICON_SLOT, 10, 4)));
        assert_missing("a longer slot", PIC, |i| i.replace("row_picture", b(TAKE_SLOT), changed(TAKE_SLOT, 3, 0x38)));
        assert_missing("put elsewhere", PIC, |i| i.replace("put_slot", b(PUT_SLOT), changed(PUT_SLOT, 3, 0x38)));
        assert_missing("another body of a click", PIC, |i| i.replace("put_slot", b(EITHER_BODY), changed(EITHER_BODY, 1, 0x28)));
        assert_missing("another body of a submenu", PIC, |i| i.replace("put_slot", b(EITHER_BODY), changed(EITHER_BODY, 6, 0x38)));
        assert_missing("another row size", PIC, |i| i.replace("put_slot", r8d(0x220), r8d(0x228)));
        assert_missing("another kind for pictures", PIC, |i| i.replace("server_row", b(PICTURE_KIND_SET), changed(PICTURE_KIND_SET, 3, 8)));
        assert_missing("a source elsewhere", PIC, |i| i.replace("server_row", b(PICTURE_SLOT_FILLED), changed(PICTURE_SLOT_FILLED, 7, 0x10)));
        assert_missing("nothing of Discord's has a picture", PIC, |i| i.remove("server_row"));
        assert_missing("an address of another kind", PIC, |i| i.replace("source_address", b(IS_ADDRESS), changed(IS_ADDRESS, 3, 1)));
        assert_missing("an address elsewhere", PIC, |i| i.replace("source_address", b(IS_COUNTED), changed(IS_COUNTED, 2, 0x10)));
        assert_missing("no toast", PIC, |i| i.remove("toast"));
        let r = run(|i| i.remove("toast"));
        assert_eq!(r.status("media.menu_body"), Found, "rows without a picture are still there");
    }

    #[test]
    fn a_submenu_has_the_layout_ruscord_writes() {
        const SUB: &[&str] = &["media.menu_submenu"];
        assert_missing("another body place", SUB, |i| {
            i.replace("submenu_row", b(&[0x48, 0x8D, 0x4E, 0x30]), b(&[0x48, 0x8D, 0x4E, 0x20]));
        });
        assert_missing("a handler", SUB, |i| {
            i.replace("submenu_row", b(&[0x48, 0xC7, 0x46, 0x18, 2, 0, 0, 0]), b(&[0x48, 0xC7, 0x46, 0x18, 1, 0, 0, 0]));
        });
        assert_missing("called differently", SUB, |i| i.replace("submenu_rows", b(&[0x49, 0x8B, 0x01]), b(&[0x49, 0x8B, 0x00])));
        assert_missing("another body", SUB, |i| i.retarget("submenu_row", 0, "other"));
        let changed = |at: usize, to: u8| {
            let mut new = SHOWN[11..].to_vec();
            new[at] = to;
            new
        };
        let shown = |new: Vec<u8>| move |i: &mut Image| i.replace("shown", b(&SHOWN[11..]), b(&new));
        assert_missing("the viewer takes the rows from elsewhere", SUB, shown(changed(3, 0x18)));
        assert_missing("the viewer calls another function", SUB, shown(changed(11, 0x20)));
        assert_missing("the viewer gives it no app", SUB, shown(changed(14, 0xD8)));
        assert_missing("another kind has no context", SUB, |i| i.replace("shown", b(&SHOWN[6..11]), b(&[0x83, 0x3A, 0x02, 0x75, 0x11])));
        assert_missing("the viewer has no submenus", SUB, |i| i.remove_call("convert_rows", "convert_submenu"));
    }

    #[test]
    fn the_viewer_says_for_which_pictures_it_has_no_menu() {
        const ADDRESS: &[&str] = &["media.viewer_address"];
        let r = run(|_| {});
        r.assert_at("media.viewer_address", "address");
        assert_eq!(r.located.constants.get("viewer.no_menu"), Some(&0x231));
        assert_missing("another answer", ADDRESS, |i| {
            i.replace("ask", b(REFUSE), b(&[0x44, 0x08, 0xC2, 0x75, 0x04, 0x31, 0xC0, 0xEB, 0x00, 0x44, 0x89, 0xCA]));
        });
        assert_missing("a word", ADDRESS, |i| i.replace("address", b(NO_MENU), b(&[0x66, 0x8B, 0xAF, 0x31, 2, 0, 0])));
        assert_missing("not of the viewer", ADDRESS, |i| i.replace("address", b(NO_MENU), b(&[0x40, 0x8A, 0xAE, 0x31, 2, 0, 0])));
        assert_missing("nobody asks", ADDRESS, |i| i.retarget("address", 1, "other"));
        assert_missing("a call in the hooked bytes", ADDRESS, |i| i.ops("address").insert(0, Call("other")));
    }

    #[test]
    fn text_box_menu_offers_cut_as_a_plain_function() {
        assert_missing("two callers", TEXT, |i| i.func("second", vec![Call("text_box"), b(RET)]));
        assert_missing("a row elsewhere", TEXT, |i| i.func("second", vec![Call("text_row"), b(RET)]));
        assert_missing("action elsewhere", TEXT, |i| {
            i.replace("text_box", b(&[0x49, 0x89, 0x41, 0x20]), b(&[0x49, 0x89, 0x41, 0x28]));
        });
        assert_missing("another row size", TEXT, |i| i.replace("text_box", times(0x220), times(0x228)));
        assert_missing("one parameter more for cut", TEXT, |i| i.ops("cut").insert(1, b(R8)));
        assert_missing("not published", TEXT, |i| i.retarget("text_box", 7, "show"));
    }

    #[test]
    fn the_menus_do_not_depend_on_each_other() {
        let r = run(|i| i.remove("text_caller"));
        assert_eq!(r.status("media.menu_text_box"), Missing);
        for role in ["media.menu_user", "media.menu_server", "media.menu_image", "media.menu_message", "media.menu_body"] {
            assert_eq!(r.status(role), Found, "{role}");
        }
    }
}
