//! The right-click menus: an entry for a conversation in the list, and the menu
//! of a category's heading.

use super::store::{Account, Category, Change};
use super::{ask_to_edit, changed, create, lock, Whose, PINS, VIEWS};
use crate::log;
use crate::shared::menus::{Action, Click, Item, Place, Target, Tone};
use crate::shared::state::{self, Client};
use std::collections::BTreeSet;
use std::sync::Mutex;

/// The list that has the conversation, if it is one account's only.
fn whose(channel: u64) -> Option<Whose> {
    VIEWS.with_borrow(|v| v.whose(|view, _| view.layout.as_ref().is_some_and(|(shown, _)| shown.contains(&channel))))
}

pub const ADD: &str = "Add Category";
const NO_DM: &str = "Send them a message first";

fn item(label: impl Into<String>, run: fn(&Click), data: [u64; 2]) -> Item {
    Item::new(label, None, Action::run(run, data))
}

/// In a person's menu, wherever it was opened: above "Close DM", or at the end.
/// In a group's at the top of the part with "Leave Group".
pub fn entries(target: &Target) -> Vec<Item> {
    let (items, why) = match submenu(target) {
        Ok((items, why)) => {
            let place = if target.user_id.is_some() { Place::Above("close-dm") } else { Place::TopOfRed };
            (vec![Item::new("Pin DMs", None, Action::Submenu(items)).place(place)], why)
        }
        Err(why) => (vec![], why),
    };
    tell(target, why);
    items
}

/// The conversation is not only known from the menu: the same person can be
/// clicked in a server, in the list of friends, and so on.
fn submenu(target: &Target) -> Result<(Vec<Item>, &'static str), &'static str> {
    // SAFETY: only called with a menu's target, on the UI thread.
    let client = unsafe { Client::of_target(target) };
    let signed_in = client.and_then(|c| unsafe { state::account_id(c) });
    let known = client.zip(target.user_id).and_then(|(c, user)| unsafe { state::read(c, |s| s.dm_with(user)) }?);
    if target.user_id.is_some() && target.user_id == signed_in {
        return Err("not added: nobody has a conversation with themselves");
    }
    let channel = match known {
        Some(None) if target.channel_id.is_none() => return Ok((vec![Item::new(NO_DM, None, Action::Nothing)], "added, but there is no conversation yet")),
        known => known.flatten().or(target.channel_id).ok_or("not added: the conversation is not known")?,
    };
    let account = signed_in.or_else(|| Some(whose(channel)?.0)).ok_or("not added: the account is not known")?;
    let pins = PINS.get().ok_or("not added: not started")?;
    let account = lock(&pins.store).open(account);
    Ok((choices(&account, (pins.options)().custom, channel), "added"))
}

/// Once for each kind of menu and answer.
fn tell(target: &Target, why: &'static str) {
    static TOLD: Mutex<BTreeSet<(String, &str)>> = Mutex::new(BTreeSet::new());
    let menu = match target {
        Target { user_id: None, .. } => "a group".into(),
        Target { place: Some(place), .. } => format!("a person, {place}"),
        Target { channel_id: Some(_), .. } => "a person in the list of conversations".into(),
        Target { server_id: Some(_), .. } => "a person in a server".into(),
        _ => "a person elsewhere".into(),
    };
    if TOLD.lock().unwrap_or_else(|e| e.into_inner()).insert((menu.clone(), why)) {
        log::append(&format!("plugin pin-dms: menu of {menu}: {why}"));
    }
}

/// In Vencord a conversation must be unpinned before it can go to another
/// category. Here every one is always offered, with a tick at its own.
fn choices(account: &Account, custom: bool, channel: u64) -> Vec<Item> {
    let now = account.category_of(channel);
    let entry = |c: &Category| match now {
        Some(now) if now.id == c.id => Item::new(format!("\u{2713} {}", c.name), None, Action::Nothing),
        _ => item(&c.name, put, [channel, c.id.into()]),
    };
    let mut items: Vec<Item> = account.categories.iter().map(entry).collect();
    if !items.is_empty() {
        items.push(Item::line());
    }
    items.push(item(ADD, new, [channel, 0]).tone(Tone::Brand));
    let Some(now) = now else { return items };
    items.push(item("Unpin DM", take_out, [channel, 0]).tone(Tone::Red));
    // Only then does the place in the category show.
    if custom {
        if now.channels.first() != Some(&channel) {
            items.push(item("Move Up", shift, [channel, 1]));
        }
        if now.channels.last() != Some(&channel) {
            items.push(item("Move Down", shift, [channel, 0]));
        }
    }
    items
}

/// The account of the window with the menu. The list need not be shown.
fn account_of(click: &Click) -> Option<u64> {
    // SAFETY: only called with an entry's click.
    let signed_in = unsafe { Client::of_click(click).and_then(|c| state::account_id(c)) };
    signed_in.or_else(|| Some(whose(click.data[0])?.0))
}

fn put(click: &Click) {
    if let Ok(id) = u32::try_from(click.data[1]) {
        apply(click, Change::Put { channel: click.data[0], id });
    }
}

fn take_out(click: &Click) {
    apply(click, Change::TakeOut(click.data[0]));
}

fn shift(click: &Click) {
    apply(click, Change::Shift { channel: click.data[0], up: click.data[1] == 1 });
}

fn new(click: &Click) {
    if let (Some(account), Some(pins)) = (account_of(click), PINS.get()) {
        create(pins, account, Some(click.data[0]), click);
    }
}

/// A new category without a conversation.
fn new_empty(click: &Click) {
    if let Some(pins) = PINS.get() {
        create(pins, click.data[0], None, click);
    }
}

/// The menu of a heading. Its entries carry the account and the category.
pub fn of_heading(id: u64, account: &Account, category: u32) -> Vec<Item> {
    let Some(at) = account.categories.iter().position(|c| c.id == category) else { return vec![] };
    let data = [id, category.into()];
    let mut items = vec![item("Edit Category", edit, data)];
    if at > 0 {
        items.push(item("Move Up", up, data));
    }
    if at + 1 < account.categories.len() {
        items.push(item("Move Down", down, data));
    }
    items.push(item(ADD, new_empty, data).tone(Tone::Brand));
    items.push(Item::line());
    items.push(item("Delete Category", delete, data).tone(Tone::Red));
    items
}

fn edit(click: &Click) {
    if let (Some(pins), Ok(id)) = (PINS.get(), u32::try_from(click.data[1])) {
        ask_to_edit(pins, click.data[0], id, click);
    }
}

fn up(click: &Click) {
    category(click, |id| Change::Move { id, up: true });
}

fn down(click: &Click) {
    category(click, |id| Change::Move { id, up: false });
}

fn delete(click: &Click) {
    category(click, Change::Delete);
}

fn category(click: &Click, change: impl Fn(u32) -> Change) {
    let account = click.data[0];
    if let Ok(id) = u32::try_from(click.data[1]) {
        changed(account, change(id), click.app);
    }
}

fn apply(click: &Click, what: Change) {
    if let Some(account) = account_of(click) {
        changed(account, what, click.app);
    }
}
