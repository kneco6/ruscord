//! Which plugins are on: `<home>/ruscord.json`.
//!
//! `{ "plugins": { "no-track": true } }`. A plugin that is not in the file is
//! off. Next to it, `"agreed": { "id": "text" }` has the notices that the person
//! was shown, and `"options": { "id": { "key": value } }` what was set in the
//! plugins' windows. An option that is not there has its default.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::options::Opt;
use super::Plugin;

pub struct Choices {
    file: PathBuf,
    /// The whole file, so that entries of other versions survive a save.
    all: Map<String, Value>,
}

const PLUGINS: &str = "plugins";
const AGREED: &str = "agreed";
const OPTIONS: &str = "options";

impl Choices {
    /// Never fails: without a usable file every plugin is off. A file that
    /// cannot be understood is kept as `ruscord.json.bad`.
    pub fn load(home: &Path) -> Choices {
        let file = home.join("ruscord.json");
        let all = read(&file).unwrap_or_default();
        Choices { file, all }
    }

    /// Reads the file again. If that fails, or it cannot be understood, all stays
    /// as it is, the file too: somebody may be writing it.
    pub fn reload(&mut self) -> Result<(), String> {
        match look(&self.file) {
            Ok(Some(all)) => self.all = all,
            Ok(None) => return Err("it is not as it should be".into()),
            Err(e) => return Err(e.to_string()),
        }
        Ok(())
    }

    /// Where the file is.
    pub fn home(&self) -> &Path {
        self.file.parent().unwrap_or(Path::new(""))
    }

    /// Whether any id that starts like this is on.
    pub fn any_on(&self, start: &str) -> bool {
        let on = |(id, on): (&String, &Value)| id.starts_with(start) && *on == Value::Bool(true);
        self.all.get(PLUGINS).and_then(Value::as_object).is_some_and(|p| p.iter().any(on))
    }

    pub fn is_on(&self, id: &str) -> bool {
        self.all.get(PLUGINS).and_then(|p| p.get(id)) == Some(&Value::Bool(true))
    }

    /// Whether the person was shown what the plugin's notice says now.
    pub fn agreed(&self, plugin: &Plugin) -> bool {
        plugin.notice.is_none_or(|n| self.all.get(AGREED).and_then(|a| a.get(plugin.id)).is_some_and(|a| a == n))
    }

    /// Turned on, and no notice is left to show. Only then the plugin starts.
    pub fn runs(&self, plugin: &Plugin) -> bool {
        self.is_on(plugin.id) && self.agreed(plugin)
    }

    /// Turned on, but the person does not know what its notice says now. It
    /// waits for them.
    pub fn paused(&self, plugin: &Plugin) -> bool {
        self.is_on(plugin.id) && !self.agreed(plugin)
    }

    /// Saves the choice. If that fails, nothing changes. Reads the file anew:
    /// it may not have been readable before.
    pub fn set(&mut self, id: &str, on: bool) -> Result<(), String> {
        self.change(|all| put(all, PLUGINS, id, on.into()))
    }

    /// Turns the plugin on, and saves that the person is shown its notice.
    pub fn agree(&mut self, plugin: &Plugin) -> Result<(), String> {
        self.agree_all(&[plugin])
    }

    /// Turns all of them on, and saves that the person is shown their notices.
    /// All or none: it is one change of the file.
    pub fn agree_all(&mut self, plugins: &[&Plugin]) -> Result<(), String> {
        self.change(|all| {
            for plugin in plugins {
                put(all, PLUGINS, plugin.id, true.into());
                if let Some(notice) = plugin.notice {
                    put(all, AGREED, plugin.id, notice.into());
                }
            }
        })
    }

    /// Turns every plugin off, also those that this version does not know.
    pub fn none(&mut self) -> Result<(), String> {
        self.change(|all| {
            let known = all.get_mut(PLUGINS).and_then(Value::as_object_mut);
            known.into_iter().flat_map(|k| k.values_mut()).for_each(|on| *on = false.into());
        })
    }

    /// Gives every option of `plugins` its saved value, or its default if there
    /// is none that fits.
    pub fn load_options(&self, plugins: &[Plugin]) {
        for p in plugins {
            let saved = self.all.get(OPTIONS).and_then(|o| o.get(p.id));
            for opt in p.options {
                if !saved.and_then(|s| s.get(opt.key)).is_some_and(|v| opt.set_json(v)) {
                    opt.reset();
                }
            }
        }
    }

    /// Saves an option of a plugin, and then sets it. If saving fails, or the
    /// value does not fit, nothing changes.
    pub fn set_option(&mut self, plugin: &Plugin, opt: &Opt, value: Value) -> Result<(), String> {
        if !opt.takes(&value) {
            return Err(format!("{}: {} cannot be {value}", plugin.id, opt.key));
        }
        self.change(|all| {
            let options = all.entry(OPTIONS).or_insert_with(|| Map::new().into());
            if !options.is_object() {
                *options = Map::new().into();
            }
            if let Some(options) = options.as_object_mut() {
                put(options, plugin.id, opt.key, value.clone());
            }
        })?;
        opt.set_json(&value);
        Ok(())
    }

    fn change(&mut self, f: impl FnOnce(&mut Map<String, Value>)) -> Result<(), String> {
        let mut all = read(&self.file).map_err(|e| format!("{}: {e}", self.file.display()))?;
        f(&mut all);
        save(&self.file, &all).map_err(|e| format!("{}: {e}", self.file.display()))?;
        self.all = all;
        Ok(())
    }
}

fn put(all: &mut Map<String, Value>, group: &str, id: &str, value: Value) {
    let group = all.entry(group).or_insert_with(|| Map::new().into());
    if !group.is_object() {
        *group = Map::new().into();
    }
    group[id] = value;
}

/// Nothing, if there is no file. One that cannot be understood is kept aside
/// and counts as none.
fn read(file: &Path) -> std::io::Result<Map<String, Value>> {
    match look(file)? {
        Some(all) => Ok(all),
        None => std::fs::rename(file, file.with_extension("json.bad")).map(|_| Map::new()),
    }
}

/// `None` if it cannot be understood. Changes nothing.
fn look(file: &Path) -> std::io::Result<Option<Map<String, Value>>> {
    let bytes = match std::fs::read(file) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Some(Map::new())),
        Err(e) => return Err(e),
    };
    Ok(match serde_json::from_slice(&bytes) {
        Ok(Value::Object(all)) if all.get(PLUGINS).is_none_or(Value::is_object) => Some(all),
        _ => None,
    })
}

/// Through a second file, so that a crash never leaves half a file.
pub(super) fn save(file: &Path, all: &Map<String, Value>) -> std::io::Result<()> {
    if let Some(home) = file.parent() {
        std::fs::create_dir_all(home)?;
    }
    let new = file.with_extension("json.new");
    std::fs::write(&new, serde_json::to_vec_pretty(all)?)?;
    std::fs::rename(&new, file).inspect_err(|_| {
        let _ = std::fs::remove_file(&new);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::origin::Origin;

    fn home(test: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ruscord-choices-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write(home: &Path, text: &str) {
        std::fs::write(home.join("ruscord.json"), text).unwrap();
    }

    fn read(home: &Path) -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(home.join("ruscord.json")).unwrap()).unwrap()
    }

    #[test]
    fn everything_is_off_without_a_file() {
        let h = home("none");
        assert!(!Choices::load(&h).is_on("no-track"));
        assert!(!h.join("ruscord.json").exists(), "looking creates nothing");
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn set_survives_a_reload() {
        let h = home("reload").join("new folder");
        let mut c = Choices::load(&h);
        c.set("no-track", true).unwrap();
        assert!(c.is_on("no-track"));
        assert!(Choices::load(&h).is_on("no-track"));
        assert!(!Choices::load(&h).is_on("other"));
        c.set("no-track", false).unwrap();
        assert!(!Choices::load(&h).is_on("no-track"));
        assert_eq!(std::fs::read_dir(&h).unwrap().count(), 1, "no temporary file is left");
        let _ = std::fs::remove_dir_all(h.parent().unwrap());
    }

    #[test]
    fn all_are_turned_on_with_their_notices_or_off() {
        let h = home("all");
        write(&h, r#"{ "plugins": { "later": true } }"#);
        let plugin = |id, notice| Plugin { id, name: "", origin: Origin::TEST, description: "", needs: &[], notice, options: &[], start: |_| Ok(()), status: None };
        let (a, b) = (plugin("a", None), plugin("b", Some("Tells x.")));
        let mut c = Choices::load(&h);
        c.agree_all(&[&a, &b]).unwrap();
        let c2 = Choices::load(&h);
        assert!(c2.runs(&a) && c2.runs(&b) && c2.is_on("later"));
        c.none().unwrap();
        let c2 = Choices::load(&h);
        assert!(!["a", "b", "later"].iter().any(|id| c2.is_on(id)), "also one of another version");
        assert!(c2.agreed(&b), "what was said is not said again");
        let _ = std::fs::remove_dir_all(&h);
        c.none().unwrap();
    }

    #[test]
    fn a_notice_is_agreed_to_once_for_each_text() {
        let h = home("agreed");
        write(&h, r#"{ "agreed": 5, "plugins": { "a": true, "b": true } }"#);
        let plugin = |id, notice| Plugin { id, name: "", origin: Origin::TEST, description: "", needs: &[], notice, options: &[], start: |_| Ok(()), status: None };
        let (a, b) = (plugin("a", Some("Tells x.")), plugin("b", None));
        let mut c = Choices::load(&h);
        assert!(!c.runs(&a), "on from before there was a notice");
        assert!(c.runs(&b), "nothing to agree to");
        c.agree(&a).unwrap();
        let mut c = Choices::load(&h);
        assert!(c.runs(&a));
        assert!(!c.runs(&plugin("a", Some("Tells x and y."))), "another text");
        c.set("a", false).unwrap();
        assert!(!c.runs(&a));
        assert!(Choices::load(&h).agreed(&a), "is not asked again");
        let _ = std::fs::remove_dir_all(&h);
    }

    /// A plugin with two options of its own, for one test.
    macro_rules! with_options {
        () => {{
            static ON: Opt = Opt::switch("on", "On", "", true);
            static NAME: Opt = Opt::text("name", "Name", "", "x");
            static P: [Plugin; 1] =
                [Plugin { id: "a", name: "", origin: Origin::TEST, description: "", needs: &[], notice: None, options: &[&ON, &NAME], start: |_| Ok(()), status: None }];
            &P
        }};
    }

    fn values(p: &Plugin) -> [Value; 2] {
        [p.options[0].json(), p.options[1].json()]
    }

    #[test]
    fn options_are_set_and_saved() {
        let h = home("options");
        write(&h, r#"{ "options": { "a": { "future": 1 }, "b": { "on": 2 } } }"#);
        let p = &with_options!()[0];
        let mut c = Choices::load(&h);
        c.set_option(p, p.options[0], false.into()).unwrap();
        c.set_option(p, p.options[1], "y".into()).unwrap();
        assert_eq!(values(p), [Value::from(false), "y".into()]);
        assert_eq!(read(&h), serde_json::json!({ "options": { "a": { "future": 1, "on": false, "name": "y" }, "b": { "on": 2 } } }));
        assert!(c.set_option(p, p.options[0], "no".into()).is_err());
        assert_eq!(values(p)[0], false);
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn saved_options_come_back_and_the_rest_is_default() {
        let h = home("options-load");
        let p = with_options!();
        write(&h, r#"{ "options": { "a": { "on": false, "name": "y" } } }"#);
        Choices::load(&h).load_options(p);
        assert_eq!(values(&p[0]), [Value::from(false), "y".into()]);
        for odd in [r#"{ "options": { "a": { "on": 5, "name": [] } } }"#, r#"{ "options": { "a": 1 } }"#, r#"{ "options": [] }"#, "{}"] {
            write(&h, odd);
            p[0].options[0].set_json(&false.into());
            Choices::load(&h).load_options(p);
            assert_eq!(values(&p[0]), [Value::from(true), "x".into()], "{odd}");
        }
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn an_option_that_is_not_saved_is_not_set() {
        let h = home("options-fail");
        let p = &with_options!()[0];
        let mut c = Choices::load(&h);
        std::fs::create_dir_all(h.join("ruscord.json").join("x")).unwrap();
        assert!(c.set_option(p, p.options[0], false.into()).is_err());
        assert_eq!(values(p)[0], true);
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn unknown_entries_are_kept() {
        let h = home("unknown");
        write(&h, r#"{ "theme": "x", "plugins": { "from-the-future": true, "odd": "yes" } }"#);
        let mut c = Choices::load(&h);
        assert!(!c.is_on("odd"), "only a plain true turns a plugin on");
        c.set("no-track", true).unwrap();
        let want = serde_json::json!({ "theme": "x", "plugins": { "from-the-future": true, "odd": "yes", "no-track": true } });
        assert_eq!(read(&h), want);
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn broken_file_is_kept_aside_and_everything_is_off() {
        for (n, text) in ["{ \"plugins\": { \"no-track\": true ", "[1, 2]", r#"{ "plugins": 5 }"#, ""].into_iter().enumerate() {
            let h = home(&format!("broken{n}"));
            write(&h, text);
            let mut c = Choices::load(&h);
            assert!(!c.is_on("no-track"));
            assert_eq!(std::fs::read_to_string(h.join("ruscord.json.bad")).unwrap(), text);
            c.set("no-track", true).unwrap();
            assert!(Choices::load(&h).is_on("no-track"));
            let _ = std::fs::remove_dir_all(&h);
        }
    }

    #[test]
    fn a_file_that_cannot_be_read_now_is_not_replaced() {
        use std::os::windows::fs::OpenOptionsExt;
        let h = home("locked");
        write(&h, r#"{ "plugins": { "other": true } }"#);
        // Nobody else may open it, as when a virus scanner reads it.
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(h.join("ruscord.json")).unwrap();
        let mut c = Choices::load(&h);
        assert!(!c.is_on("other"));
        assert!(c.set("no-track", true).is_err());
        drop(lock);
        c.set("no-track", true).unwrap();
        assert!(c.is_on("other") && c.is_on("no-track"));
        assert!(!h.join("ruscord.json.bad").exists());
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn failed_save_keeps_the_old_choice() {
        let h = home("fail");
        let mut c = Choices::load(&h);
        // A folder where the file should go cannot be replaced by one.
        std::fs::create_dir_all(h.join("ruscord.json").join("x")).unwrap();
        assert!(c.set("no-track", true).is_err());
        assert!(!c.is_on("no-track"));
        let _ = std::fs::remove_dir_all(&h);
    }
}
