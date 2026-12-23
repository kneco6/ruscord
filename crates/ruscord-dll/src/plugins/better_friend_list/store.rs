//! Whom the person made a favorite or hid, per account: `<home>/friends.json`.
//!
//! `{ "accounts": { "<account id>": { "favorites": ["<user id>"],
//! "hidden": [] } } }`. Ids are texts, because many programs round such big
//! numbers.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use super::super::pin_dms::store::keep_aside;
use crate::shared::save;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum List {
    Favorites,
    Hidden,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Account {
    pub favorites: BTreeSet<u64>,
    pub hidden: BTreeSet<u64>,
}

impl Account {
    pub fn list(&self, list: List) -> &BTreeSet<u64> {
        match list {
            List::Favorites => &self.favorites,
            List::Hidden => &self.hidden,
        }
    }
}

pub struct Store {
    file: PathBuf,
    /// The whole file, so that what other versions wrote survives a save.
    all: Map<String, Value>,
    accounts: BTreeMap<u64, Account>,
}

const ACCOUNTS: &str = "accounts";

fn read(value: &Value) -> Account {
    let ids = |name: &str| value[name].as_array().into_iter().flatten().filter_map(|id| id.as_str()?.parse().ok()).collect();
    Account { favorites: ids("favorites"), hidden: ids("hidden") }
}

impl Store {
    /// An error if there is a file that cannot be read now: to start empty
    /// would later overwrite it.
    pub fn load(home: &Path) -> Result<Store, String> {
        let file = home.join("friends.json");
        let all = match std::fs::read(&file) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(Value::Object(all)) if all.get(ACCOUNTS).is_none_or(Value::is_object) => all,
                _ => {
                    keep_aside("plugin better-friend-list: the saved friends", &file, &bytes)?;
                    Map::new()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Map::new(),
            Err(e) => return Err(format!("the saved friends: {e}")),
        };
        let saved = all.get(ACCOUNTS).and_then(Value::as_object).into_iter().flatten();
        let accounts = saved.filter_map(|(id, a)| Some((id.parse().ok()?, read(a)))).collect();
        Ok(Store { file, all, accounts })
    }

    pub fn account(&self, id: u64) -> Account {
        self.accounts.get(&id).cloned().unwrap_or_default()
    }

    /// Puts the user into the list or takes them out, and saves soon.
    pub fn set(&mut self, account: u64, list: List, user: u64, there: bool) {
        let of = self.accounts.entry(account).or_default();
        let ids = match list {
            List::Favorites => &mut of.favorites,
            List::Hidden => &mut of.hidden,
        };
        if there { ids.insert(user) } else { ids.remove(&user) };
        let texts = |ids: &BTreeSet<u64>| ids.iter().map(u64::to_string).collect::<Vec<_>>();
        let accounts = self.all.entry(ACCOUNTS).or_insert_with(|| Map::new().into());
        if !accounts[account.to_string()].is_object() {
            accounts[account.to_string()] = json!({});
        }
        let saved = &mut accounts[account.to_string()];
        saved["favorites"] = texts(&of.favorites).into();
        saved["hidden"] = texts(&of.hidden).into();
        let contents = serde_json::to_vec_pretty(&self.all).unwrap_or_default();
        save::later(self.file.clone(), "plugin better-friend-list: the friends", || contents);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("ruscord-friends-{name}-{}", std::process::id()));
        // Windows uses the number of a process again.
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    #[test]
    fn each_account_has_its_own_and_other_things_stay() {
        let home = home("own");
        std::fs::write(home.join("friends.json"), r#"{ "later": 1, "accounts": { "5": { "favorites": ["9", 3, "x"], "note": "a" } } }"#).unwrap();
        let mut store = Store::load(&home).unwrap();
        assert_eq!(store.account(5), Account { favorites: [9].into(), hidden: [].into() });
        store.set(5, List::Hidden, u64::MAX, true);
        store.set(5, List::Favorites, 9, false);
        store.set(6, List::Favorites, 1, true);
        save::finish();
        let again = Store::load(&home).unwrap();
        assert_eq!(again.account(5), Account { favorites: [].into(), hidden: [u64::MAX].into() });
        assert_eq!((again.account(6).favorites, again.account(7)), ([1].into(), Account::default()));
        assert_eq!((&again.all["later"], &again.all[ACCOUNTS]["5"]["note"]), (&json!(1), &json!("a")));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_missing_or_empty_file_means_nobody() {
        let home = home("empty");
        for contents in [None, Some(""), Some("{}")] {
            if let Some(contents) = contents {
                std::fs::write(home.join("friends.json"), contents).unwrap();
            }
            assert_eq!(Store::load(&home).unwrap().account(1), Account::default(), "{contents:?}");
        }
        assert!(!home.join("friends.json.bad").exists());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_damaged_file_is_kept_aside() {
        let home = home("bad");
        std::fs::write(home.join("friends.json"), "{ \"accounts\"").unwrap();
        let mut store = Store::load(&home).unwrap();
        store.set(1, List::Hidden, 2, true);
        save::finish();
        assert_eq!(std::fs::read(home.join("friends.json.bad")).unwrap(), b"{ \"accounts\"");
        assert!(Store::load(&home).unwrap().account(1).list(List::Hidden).contains(&2));
        std::fs::remove_dir_all(home).unwrap();
    }
}
