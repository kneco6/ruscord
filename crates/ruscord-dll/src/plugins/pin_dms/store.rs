//! The person's categories, per account: `<home>/dm-categories.json`.
//!
//! `{ "accounts": { "<account id>": { "rest_closed": false, "categories": [
//! { "id": 1, "name": "..", "color": 10070709, "collapsed": false,
//! "channels": ["<channel id>"] } ] } } }`. Ids are texts, because many
//! programs round such big numbers.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Map, Value};

use crate::log;
pub use crate::shared::save::write;

/// Grey-blue, for a category without a colour of its own.
pub const DEFAULT_COLOR: u32 = 0x99AAB5;
/// Longest name in characters.
pub const MAX_NAME: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Category {
    /// Unique in its account.
    pub id: u32,
    pub name: String,
    /// 0xRRGGBB
    pub color: u32,
    pub collapsed: bool,
    pub channels: Vec<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Account {
    /// Only in older files: the conversations are in the person's own order.
    /// This is an option now, and stays here only until the person changes that.
    pub keep_order: bool,
    /// The conversations without a category are hidden, if the option allows
    /// that.
    pub rest_closed: bool,
    pub categories: Vec<Category>,
}

/// A change the person makes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Opens or closes a category.
    Toggle(u32),
    /// The same for the conversations without one.
    ToggleRest,
    /// The person has chosen an order, so the one in the file no longer counts.
    ForgetOrder,
    /// `channel` goes into the new category right away.
    Create { name: String, color: u32, channel: Option<u64> },
    Edit { id: u32, name: String, color: u32 },
    /// One place up or down.
    Move { id: u32, up: bool },
    /// Its conversations go back to the others.
    Delete(u32),
    Put { channel: u64, id: u32 },
    TakeOut(u64),
    /// One place up or down in its category.
    Shift { channel: u64, up: bool },
}

/// Without line breaks and the like, and not too long. `None` if nothing is
/// left.
pub fn clean_name(name: &str) -> Option<String> {
    let name: String = name.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let name: String = name.trim().chars().take(MAX_NAME).collect();
    let name = name.trim_end();
    (!name.is_empty()).then(|| name.to_owned())
}

fn move_one<T>(all: &mut [T], which: impl Fn(&T) -> bool, up: bool) -> bool {
    let Some(at) = all.iter().position(which) else { return false };
    let to = if up { at.checked_sub(1) } else { Some(at + 1) };
    let Some(to) = to.filter(|&to| to < all.len()) else { return false };
    all.swap(at, to);
    true
}

impl Account {
    fn category(&mut self, id: u32) -> Option<&mut Category> {
        self.categories.iter_mut().find(|c| c.id == id)
    }

    pub fn category_of(&self, channel: u64) -> Option<&Category> {
        self.categories.iter().find(|c| c.channels.contains(&channel))
    }

    fn take_out(&mut self, channel: u64) -> bool {
        let before = self.category_of(channel).is_some();
        for c in &mut self.categories {
            c.channels.retain(|&ch| ch != channel);
        }
        before
    }

    /// False if nothing changed, because the category is gone or the change
    /// makes no sense.
    fn apply(&mut self, change: Change) -> bool {
        match change {
            Change::Toggle(id) => self.category(id).map(|c| c.collapsed = !c.collapsed).is_some(),
            Change::ToggleRest => {
                self.rest_closed = !self.rest_closed;
                true
            }
            Change::ForgetOrder => std::mem::take(&mut self.keep_order),
            Change::Create { name, color, channel } => {
                let Some(name) = clean_name(&name) else { return false };
                let Some(id) = self.categories.iter().map(|c| c.id).max().unwrap_or(0).checked_add(1) else { return false };
                if let Some(channel) = channel {
                    self.take_out(channel);
                }
                self.categories.push(Category { id, name, color: color & 0xFF_FFFF, collapsed: false, channels: channel.into_iter().collect() });
                true
            }
            Change::Edit { id, name, color } => {
                let (Some(name), Some(c)) = (clean_name(&name), self.category(id)) else { return false };
                let new = (name, color & 0xFF_FFFF);
                let changed = (&c.name, c.color) != (&new.0, new.1);
                (c.name, c.color) = new;
                changed
            }
            Change::Move { id, up } => move_one(&mut self.categories, |c| c.id == id, up),
            Change::Delete(id) => {
                let before = self.categories.len();
                self.categories.retain(|c| c.id != id);
                self.categories.len() != before
            }
            Change::Put { channel, id } => {
                if self.category(id).is_none_or(|c| c.channels.contains(&channel)) {
                    return false;
                }
                self.take_out(channel);
                self.category(id).map(|c| c.channels.push(channel)).is_some()
            }
            Change::TakeOut(channel) => self.take_out(channel),
            Change::Shift { channel, up } => {
                let Some(c) = self.categories.iter_mut().find(|c| c.channels.contains(&channel)) else { return false };
                move_one(&mut c.channels, |&ch| ch == channel, up)
            }
        }
    }

    fn to_json(&self) -> Value {
        let categories = self.categories.iter().map(|c| {
            let channels: Vec<_> = c.channels.iter().map(u64::to_string).collect();
            json!({ "id": c.id, "name": c.name, "color": c.color, "collapsed": c.collapsed, "channels": channels })
        });
        json!({ "keep_order": self.keep_order, "rest_closed": self.rest_closed, "categories": categories.collect::<Vec<_>>() })
    }

    /// Reads a list of categories. What is not understood gets a default. A
    /// conversation stays only in the first category that has it.
    fn from_list(list: &[Value], keep_order: bool) -> Account {
        let mut seen = HashSet::new();
        let mut account = Account { keep_order, rest_closed: false, categories: Vec::new() };
        for c in list.iter().filter_map(Value::as_object) {
            let channels = c.get("channels").and_then(Value::as_array).into_iter().flatten();
            let channels = channels.filter_map(|id| id.as_str()?.parse().ok()).filter(|&id: &u64| id != 0 && seen.insert(id)).collect();
            // Without a number of its own it gets a new one.
            let own_id = c.get("id").and_then(Value::as_u64).and_then(|id| u32::try_from(id).ok());
            let free = own_id.filter(|id| account.categories.iter().all(|c| c.id != *id));
            let next = || account.categories.iter().map(|c| c.id).max().unwrap_or(0).saturating_add(1);
            let id = free.unwrap_or_else(next);
            account.categories.push(Category {
                id,
                name: c.get("name").and_then(Value::as_str).and_then(clean_name).unwrap_or_else(|| "Category".into()),
                color: c.get("color").and_then(Value::as_u64).filter(|&c| c <= 0xFF_FFFF).map_or(DEFAULT_COLOR, |c| c as u32),
                collapsed: c.get("collapsed").and_then(Value::as_bool).unwrap_or(false),
                channels,
            });
        }
        account
    }

    fn from_json(value: &Value) -> Option<Account> {
        let list = value.get("categories")?.as_array()?;
        let is = |name| value.get(name).and_then(Value::as_bool).unwrap_or(false);
        Some(Account { rest_closed: is("rest_closed"), ..Account::from_list(list, is("keep_order")) })
    }
}

pub struct Store {
    file: PathBuf,
    /// The whole file, so that what other versions wrote survives a save.
    all: Arc<Map<String, Value>>,
    accounts: BTreeMap<u64, Arc<Account>>,
}

const ACCOUNTS: &str = "accounts";
const WHAT: &str = "plugin pin-dms: the saved categories";

impl Store {
    /// An error if there is a file that cannot be read now: to start empty
    /// would later overwrite it. One that is damaged, even in one account
    /// only, is first copied to `dm-categories.json.bad`.
    pub fn load(home: &Path) -> Result<Store, String> {
        let file = home.join("dm-categories.json");
        let all = match std::fs::read(&file) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(Value::Object(all)) if all.get(ACCOUNTS).is_none_or(Value::is_object) => {
                    if damaged_account(&all) {
                        keep_aside(WHAT, &file, &bytes)?;
                    }
                    all
                }
                _ => {
                    keep_aside(WHAT, &file, &bytes)?;
                    Map::new()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Map::new(),
            Err(e) => return Err(format!("the saved categories: {e}")),
        };
        let saved = all.get(ACCOUNTS).and_then(Value::as_object).into_iter().flatten();
        let accounts = saved.filter_map(|(id, a)| Some((id.parse().ok()?, Arc::new(Account::from_json(a)?)))).collect();
        Ok(Store { file, all: Arc::new(all), accounts })
    }

    /// The account's categories: none until the person makes some.
    pub fn open(&self, account: u64) -> Arc<Account> {
        self.accounts.get(&account).cloned().unwrap_or_default()
    }

    /// False if there was nothing to change.
    pub fn change(&mut self, account: u64, change: Change) -> bool {
        let mut new = self.accounts.get(&account).map(|a| (**a).clone()).unwrap_or_default();
        let changed = new.apply(change);
        if changed {
            self.accounts.insert(account, Arc::new(new));
        }
        changed
    }

    #[cfg(test)]
    pub fn replace(&mut self, account: u64, new: Account) {
        self.accounts.insert(account, Arc::new(new));
    }

    /// Whether an account still has the person's own order from an older file.
    pub fn by_hand(&self) -> bool {
        self.accounts.values().any(|a| a.keep_order)
    }

    /// The file's name, and what makes the contents it is to have now. That
    /// can run on another thread.
    pub fn contents(&self) -> (PathBuf, impl FnOnce() -> Vec<u8> + Send + 'static) {
        let (all, accounts) = (self.all.clone(), self.accounts.clone());
        let contents = move || {
            let mut all = (*all).clone();
            let saved = all.entry(ACCOUNTS).or_insert_with(|| Map::new().into());
            for (id, account) in &accounts {
                saved[id.to_string()] = account.to_json();
            }
            serde_json::to_vec_pretty(&all).unwrap_or_default()
        };
        (self.file.clone(), contents)
    }
}

/// Whether an account's categories cannot be read. They would be lost with
/// the next save.
fn damaged_account(all: &Map<String, Value>) -> bool {
    let accounts = all.get(ACCOUNTS).and_then(Value::as_object).into_iter().flatten();
    accounts.filter(|(id, _)| id.parse::<u64>().is_ok()).any(|(_, a)| Account::from_json(a).is_none())
}

/// Copies a damaged file to the first free name, `.bad`, `.bad2` and so on. Not
/// again if the same is there already, and not if there is nothing in it.
/// `what` it is goes into the log.
pub fn keep_aside(what: &str, file: &Path, bytes: &[u8]) -> Result<(), String> {
    if bytes.trim_ascii().is_empty() {
        return Ok(());
    }
    for n in 1.. {
        let copy = file.with_extension(if n == 1 { "json.bad".into() } else { format!("json.bad{n}") });
        match std::fs::read(&copy) {
            Ok(old) if old == bytes => break,
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                write(&copy, bytes).map_err(|e| format!("a copy of the damaged file: {e}"))?;
                log::append(&format!("{what} are damaged; a copy is in {}", copy.display()));
                break;
            }
            Err(e) => return Err(format!("{}: {e}", copy.display())),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: u64 = 900_000_000_000_000_001;
    const A: u64 = 100_000_000_000_000_001;
    const B: u64 = 100_000_000_000_000_002;

    #[test]
    fn a_conversation_moves_within_its_category() {
        let mut a = Account::default();
        for channel in [A, B] {
            a.apply(Change::Create { name: "x".into(), color: 0, channel: Some(channel) });
        }
        a.apply(Change::Put { channel: B, id: 1 });
        assert!(a.apply(Change::Shift { channel: B, up: true }));
        assert_eq!(a.categories[0].channels, [B, A]);
        assert!(!a.apply(Change::Shift { channel: B, up: true }) && !a.apply(Change::Shift { channel: A, up: false }));
        assert!(!a.apply(Change::Shift { channel: 5, up: false }));
    }

    fn home(test: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ruscord-dm-categories-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn create(name: &str) -> Change {
        Change::Create { name: name.into(), color: 0x112233, channel: None }
    }

    fn names(store: &Store) -> Vec<String> {
        store.open(ME).categories.iter().map(|c| c.name.clone()).collect()
    }

    fn save(store: &Store) {
        let (file, contents) = store.contents();
        write(&file, &contents()).unwrap();
    }

    #[test]
    fn categories_survive_a_restart() {
        let h = home("restart");
        let mut s = Store::load(&h).unwrap();
        assert!(names(&s).is_empty());
        assert!(s.change(ME, create("Friends 🎉")));
        assert!(s.change(ME, create("Work")));
        assert!(s.change(ME, Change::Put { channel: A, id: 2 }));
        assert!(s.change(ME, Change::Toggle(2)));
        save(&s);
        let again = Store::load(&h).unwrap();
        let account = again.open(ME);
        assert_eq!(account, s.open(ME));
        let work = Category { id: 2, name: "Work".into(), color: 0x112233, collapsed: true, channels: vec![A] };
        assert_eq!(account.categories[1], work);
        assert_eq!(account.categories[0].name, "Friends 🎉");
        assert!(again.open(ME + 1).categories.is_empty(), "another account has its own");
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn categories_can_be_edited_moved_and_deleted() {
        let h = home("edit");
        let mut s = Store::load(&h).unwrap();
        for name in ["a", "b", "c"] {
            s.change(ME, create(name));
        }
        assert!(s.change(ME, Change::Edit { id: 2, name: "B!".into(), color: 0xFF_FF00FF }));
        assert_eq!(s.open(ME).categories[1].color, 0xFF00FF);
        assert!(!s.change(ME, Change::Edit { id: 2, name: " B! ".into(), color: 0xFF00FF }), "the same as before");
        assert!(s.change(ME, Change::Move { id: 3, up: true }));
        assert_eq!(names(&s), ["a", "c", "B!"]);
        assert!(!s.change(ME, Change::Move { id: 1, up: true }));
        assert!(!s.change(ME, Change::Move { id: 2, up: false }));
        assert!(s.change(ME, Change::Delete(3)));
        assert_eq!(names(&s), ["a", "B!"]);
        let before = s.open(ME);
        for gone in [Change::Delete(3), Change::Toggle(3), Change::Move { id: 3, up: true }, Change::Put { channel: A, id: 3 }, Change::TakeOut(A), Change::Edit { id: 3, name: "x".into(), color: 0 }] {
            assert!(!s.change(ME, gone.clone()), "{gone:?}");
        }
        assert_eq!(s.open(ME), before);
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn a_conversation_is_in_one_category_only() {
        let h = home("one");
        let mut s = Store::load(&h).unwrap();
        s.change(ME, create("a"));
        s.change(ME, Change::Create { name: "b".into(), color: 0, channel: Some(A) });
        assert_eq!(s.open(ME).category_of(A).unwrap().name, "b");
        assert!(s.change(ME, Change::Put { channel: A, id: 1 }));
        assert!(!s.change(ME, Change::Put { channel: A, id: 1 }), "it is there already");
        let account = s.open(ME);
        assert_eq!(account.categories.iter().map(|c| c.channels.len()).collect::<Vec<_>>(), [1, 0]);
        assert!(!s.change(ME, Change::Put { channel: A, id: 9 }));
        assert!(s.open(ME).category_of(A).is_some(), "still where it was");
        assert!(s.change(ME, Change::TakeOut(A)));
        assert!(s.open(ME).category_of(A).is_none());
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("  a\r\nb\t"), Some("a  b".into()));
        assert_eq!(clean_name(" \n "), None);
        assert_eq!(clean_name(&"é".repeat(200)).unwrap().chars().count(), MAX_NAME);
        let h = home("names");
        assert!(!Store::load(&h).unwrap().change(ME, create("  ")));
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn a_broken_file_is_kept_aside_and_an_unreadable_one_stops_the_plugin() {
        let h = home("broken");
        let file = h.join("dm-categories.json");
        std::fs::write(&file, "{ \"accounts\": 5").unwrap();
        assert!(names(&Store::load(&h).unwrap()).is_empty());
        assert_eq!(std::fs::read(h.join("dm-categories.json.bad")).unwrap(), b"{ \"accounts\": 5");
        // Again the same: no second copy. Another one: the first copy stays.
        assert!(Store::load(&h).is_ok());
        assert!(!h.join("dm-categories.json.bad2").exists());
        std::fs::write(&file, "[]").unwrap();
        assert!(Store::load(&h).is_ok());
        assert_eq!(std::fs::read(h.join("dm-categories.json.bad")).unwrap(), b"{ \"accounts\": 5");
        assert_eq!(std::fs::read(h.join("dm-categories.json.bad2")).unwrap(), b"[]");
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(Store::load(&h).is_err());
        let _ = std::fs::remove_dir_all(&h);
    }

    /// Nobody starts with categories, whatever else is on the PC.
    #[test]
    fn a_missing_or_empty_file_means_no_categories() {
        let h = home("empty");
        for contents in [None, Some(""), Some(" \r\n"), Some("{}"), Some(r#"{ "accounts": {} }"#)] {
            if let Some(contents) = contents {
                std::fs::write(h.join("dm-categories.json"), contents).unwrap();
            }
            let s = Store::load(&h).unwrap();
            assert_eq!(*s.open(ME), Account::default(), "{contents:?}");
            assert!(!s.by_hand());
        }
        assert!(!h.join("dm-categories.json.bad").exists(), "nothing was lost");
        let _ = std::fs::remove_dir_all(&h);
    }

    /// As versions wrote it that copied categories from elsewhere.
    #[test]
    fn categories_of_an_older_version_stay_as_they_are() {
        let h = home("older");
        let category = |id, name, collapsed, channels: &[u64]| {
            let channels: Vec<_> = channels.iter().map(u64::to_string).collect();
            json!({ "id": id, "name": name, "color": 10070709, "collapsed": collapsed, "channels": channels })
        };
        let account = json!({ "keep_order": true, "rest_closed": true, "categories": [category(1, "Old", true, &[B, A]), category(2, "Empty", false, &[])] });
        let all = json!({ "accounts": { ME.to_string(): account } });
        std::fs::write(h.join("dm-categories.json"), all.to_string()).unwrap();
        let s = Store::load(&h).unwrap();
        assert!(s.by_hand());
        assert_eq!(s.open(ME).categories[0].channels, [B, A]);
        assert_eq!(serde_json::from_slice::<Value>(&s.contents().1()).unwrap(), all);
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn one_damaged_account_is_kept_aside_and_the_others_work() {
        let h = home("account");
        let file = h.join("dm-categories.json");
        let damaged = format!(r#"{{ "accounts": {{ "{ME}": {{ "categories": [{{ "id": 1, "name": "a" }}] }}, "5": {{ "categories": 1 }} }} }}"#);
        std::fs::write(&file, &damaged).unwrap();
        let mut s = Store::load(&h).unwrap();
        assert_eq!(names(&s), ["a"]);
        s.change(5, create("new"));
        save(&s);
        assert_eq!(std::fs::read_to_string(h.join("dm-categories.json.bad")).unwrap(), damaged);
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn unknown_parts_of_the_file_survive() {
        let h = home("unknown");
        let file = h.join("dm-categories.json");
        std::fs::write(&file, r#"{ "later": 1, "accounts": { "x": { "y": 2 } } }"#).unwrap();
        let mut s = Store::load(&h).unwrap();
        s.change(ME, create("a"));
        save(&s);
        let saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!((&saved["later"], &saved["accounts"]["x"]["y"]), (&json!(1), &json!(2)));
        assert_eq!(saved["accounts"][ME.to_string()]["categories"][0]["name"], "a");
        let _ = std::fs::remove_dir_all(&h);
    }
}
