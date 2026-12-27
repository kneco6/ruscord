//! With files that are no real DLLs. `tests/custom.rs` loads real ones.

use super::*;
use crate::host::testing::image;
use crate::plugins::start_all;
use crate::guard::Marker;
use serde_json::{json, Value};

/// A data folder that goes with the test.
struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn home(test: &str) -> Home {
    let home = Home(std::env::temp_dir().join(format!("ruscord-custom-{test}-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&home.0);
    std::fs::create_dir_all(folder(&home.0)).unwrap();
    home
}

fn good(id: &str, name: &str) -> Value {
    json!({ "id": id, "name": name, "description": "Does x.", "author": "Ann", "dll": "a.dll", "interface": 1 })
}

impl Home {
    fn put(&self, name: &str, manifest: &Value, dll: &[u8]) {
        let folder = folder(&self.0).join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(MANIFEST), manifest.to_string()).unwrap();
        std::fs::write(folder.join("a.dll"), dll).unwrap();
    }

    /// Names, and what is wrong.
    fn look(&self) -> (Vec<&'static str>, Vec<String>) {
        let (found, wrong) = look(&self.0, |_| true);
        (found.iter().map(|c| c.plugin.name).collect(), wrong)
    }
}

/// The error for a good file with this field changed, or left out for null.
fn error(field: &str, value: Value) -> String {
    let mut all = good("x", "X");
    match value {
        Value::Null => drop(all.as_object_mut().unwrap().remove(field)),
        value => all[field] = value,
    }
    Manifest::parse(all.to_string().as_bytes()).expect_err(&all.to_string())
}

#[test]
fn a_full_manifest_is_shown_as_it_is() {
    let home = home("full");
    let mut all = good("my-plugin-2", "  My Plugin ");
    all.as_object_mut().unwrap().remove("author");
    for (field, value) in [("authors", json!(["Ann", "Bö"])), ("link", json!("https://a.b/c")), ("tags", json!(["Chat", "Fun"])), ("needs", json!(["app.notify"]))] {
        all[field] = value;
    }
    home.put("x", &all, b"abc");
    let found = find(&home.0);
    let [p] = found[..] else { panic!("{:?}", home.look()) };
    assert_eq!((p.id, p.name, p.description, p.needs), ("custom:my-plugin-2", "My Plugin", "Does x.", &["app.notify"][..]));
    assert_eq!(p.origin, Origin::custom("https://a.b/c", &["Ann", "Bö"]));
    assert!(is_custom(p) && p.options.is_empty());
    assert_eq!(tags(p), ["Chat", "Fun"]);
    // The hash of "abc".
    assert!(p.notice.unwrap().ends_with("File: ba7816bf8f01cfea414140de5dae2223"), "{:?}", p.notice);
    for p in PLUGINS {
        assert!(!is_custom(p) && tags(p).is_empty() && !p.id.contains(':'), "{}", p.id);
    }
}

#[test]
fn a_manifest_is_strict() {
    let long = |n| Value::from("x".repeat(n));
    let many = |n| Value::from(vec!["x"; n]);
    let cases = [
        ("id", Value::Null, "missing field"),
        ("id", json!(""), "id must be"),
        ("id", json!("Big"), "id must be"),
        ("id", json!("a:b"), "id must be"),
        ("id", long(41), "id must be"),
        ("name", json!(" "), "name is empty"),
        ("name", long(41), "name is longer"),
        ("name", json!("a\nb"), "cannot be seen"),
        ("name", json!("a\u{202E}b"), "cannot be seen"),
        ("description", long(301), "description is longer"),
        ("author", Value::Null, "either author or authors"),
        ("authors", many(1), "either author or authors"),
        ("author", long(41), "an author is longer"),
        ("link", json!("http://a.b"), "link must"),
        ("link", json!("https://"), "link must"),
        ("link", json!("https://a b"), "link must"),
        ("link", json!(format!("https://{}", "a".repeat(200))), "link must"),
        ("tags", many(6), "tags: there are more than 5"),
        ("tags", json!([""]), "a tag is empty"),
        ("needs", json!(["a b"]), "a role must be"),
        ("needs", many(65), "needs: there are more than 64"),
        ("interface", Value::Null, "missing field"),
        ("interface", json!(2), "interface 2"),
        ("interface", json!("1"), "invalid type"),
        ("tag", json!("typing mistake"), "unknown field"),
    ];
    for (field, value, want) in cases {
        let got = error(field, value.clone());
        assert!(got.contains(want), "{field} {value}: {got}");
    }
    for dll in ["", ".dll", "a.exe", "a", "../a.dll", "..\\a.dll", "b/a.dll", "C:a.dll", "C:\\a.dll", "a.dll:b.dll", "\\\\pc\\a.dll", "a.b.dll", " a.dll", "a.dll "] {
        assert!(error("dll", dll.into()).contains("dll must"), "{dll}");
    }
    for broken in ["", "[]", "{", "5"] {
        assert!(Manifest::parse(broken.as_bytes()).is_err());
    }
    let with_mark = [b"\xEF\xBB\xBF", good("x", "X").to_string().as_bytes()].concat();
    assert_eq!(Manifest::parse(&with_mark).unwrap().authors, ["Ann"], "as Windows PowerShell writes it");
}

#[test]
fn newer_interfaces_are_named_even_with_unknown_fields() {
    let e = Manifest::parse(br#"{ "interface": 7, "wasm": true }"#).unwrap_err();
    assert_eq!(e, "it is made for interface 7, and this Ruscord has 1");
}

#[test]
fn a_broken_folder_does_not_stop_the_others() {
    let home = home("broken");
    home.put("5", &good("z", "alpha"), b"1");
    home.put("4", &good("a", "Beta"), b"1");
    home.put("6", &good("a", "Second a"), b"2");
    home.put("7", &good("no-track", "Not NoTrack"), b"2");
    home.put("1", &json!([]), b"");
    home.put("2", &good("gone", "Gone"), b"");
    let at = folder(&home.0);
    std::fs::remove_file(at.join("2").join("a.dll")).unwrap();
    std::fs::create_dir(at.join("3")).unwrap();
    std::fs::write(at.join(README), "no folder").unwrap();
    // A folder where the file should be, and one that is too large.
    home.put("8", &good("folder", "Folder"), b"");
    std::fs::remove_file(at.join("8").join("a.dll")).unwrap();
    std::fs::create_dir(at.join("8").join("a.dll")).unwrap();
    home.put("9", &good("large", "Large"), b"");
    File::options().write(true).open(at.join("9").join("a.dll")).unwrap().set_len(MAX_DLL + 1).unwrap();
    std::fs::create_dir(at.join("99")).unwrap();
    std::fs::write(at.join("99").join(MANIFEST), vec![b' '; MAX_MANIFEST as usize + 1]).unwrap();

    let (names, wrong) = home.look();
    assert_eq!(names, ["alpha", "Beta"]);
    let want = [
        ("\"1\"", "plugin.json"),
        ("\"2\"", "a.dll"),
        ("\"3\"", "plugin.json"),
        ("\"6\"", "another plugin has the id a"),
        ("\"7\"", "another plugin has the id no-track"),
        ("\"8\"", "a.dll"),
        ("\"9\"", "a.dll is larger than 65536 KB"),
        ("\"99\"", "plugin.json is larger than 16 KB"),
    ];
    assert_eq!(wrong.len(), want.len(), "{wrong:#?}");
    for ((name, why), got) in want.iter().zip(&wrong) {
        assert!(got.starts_with(name) && got.contains(why), "{got}");
    }
}

#[test]
fn links_to_elsewhere_are_not_followed() {
    let home = home("links");
    home.put("real", &good("a", "A"), b"1");
    let at = folder(&home.0);
    let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).args([at.join("link"), at.join("real")]).output().unwrap();
    assert!(made.status.success() && at.join("link").join(MANIFEST).exists());
    assert_eq!(home.look(), (vec!["A"], vec![]));
    let _ = std::fs::remove_dir(at.join("link"));
}

#[test]
fn nothing_there_is_no_error() {
    let home = home("none");
    assert_eq!(home.look(), (vec![], vec![]));
    std::fs::remove_dir(folder(&home.0)).unwrap();
    assert_eq!(home.look(), (vec![], vec![]));
    assert!(!folder(&home.0).exists(), "looking makes nothing");
}

#[test]
fn an_unchanged_plugin_is_the_same_one_again() {
    let home = home("same");
    let ptr = || find(&home.0)[0] as *const Plugin;
    home.put("x", &good("x", "X"), b"1");
    let first = ptr();
    assert_eq!(ptr(), first);
    home.put("x", &good("x", "X"), b"2");
    let second = ptr();
    assert_ne!(second, first);
    home.put("x", &good("x", "Y"), b"2");
    assert_ne!(ptr(), second);
    home.put("x", &good("x", "X"), b"1");
    assert_eq!(ptr(), first, "an earlier version too");
}

#[test]
fn a_changed_file_waits_until_the_person_agrees_again() {
    let home = home("changed");
    home.put("x", &good("x", "X"), b"1");
    let mut choices = Choices::load(&home.0);
    let p = find(&home.0)[0];
    assert!(!choices.runs(p) && !choices.paused(p), "off at first");
    assert!(find_on(&choices).is_empty());
    choices.agree(p).unwrap();
    assert!(choices.is_on("custom:x") && !choices.is_on("x"));
    assert!(choices.runs(find_on(&choices)[0]));
    home.put("x", &good("x", "X"), b"2");
    let p = find_on(&choices)[0];
    assert!(choices.paused(p) && !choices.runs(p));
    assert_eq!(crate::plugins::all_paused(&choices), ["custom:x"]);
    choices.agree(p).unwrap();
    assert!(choices.runs(p));
    choices.set("custom:x", false).unwrap();
    assert!(find_on(&choices).is_empty());
}

#[test]
fn only_the_file_that_was_agreed_to_is_loaded() {
    let home = home("swapped");
    let (report, base) = image(&[]);
    let host = Host { report: &report, base };
    home.put("x", &good("x", "X"), b"1");
    let p = find(&home.0)[0];
    home.put("x", &good("x", "X"), b"2");
    assert_eq!(start(p, &host), Err("its file has just changed".into()));
    home.put("x", &good("x", "X"), b"1");
    // It comes to Windows, which knows that this is no DLL.
    assert_eq!(start(p, &host), Err("its file is not a DLL for 64-bit Windows".into()));
}

#[test]
fn nobody_changes_the_file_while_it_is_open() {
    let home = home("open");
    home.put("x", &good("x", "X"), b"1");
    let dll = folder(&home.0).join("x").join("a.dll");
    let held = open(&dll, 10).unwrap();
    assert!(std::fs::write(&dll, "2").is_err());
    assert!(std::fs::remove_file(&dll).is_err());
    assert!(std::fs::rename(&dll, dll.with_extension("old")).is_err());
    assert!(std::fs::rename(dll.parent().unwrap(), folder(&home.0).join("y")).is_err());
    assert_eq!(std::fs::read(&dll).unwrap(), b"1");
    drop(held);
    let writes = File::options().append(true).open(&dll).unwrap();
    assert!(open(&dll, 10).is_err(), "somebody writes it");
    drop(writes);
    assert!(open(&dll, 10).is_ok());
}

#[test]
fn after_a_crash_none_starts() {
    let home = home("crash");
    home.put("x", &good("x", "X"), b"1");
    let mut choices = Choices::load(&home.0);
    choices.agree(find(&home.0)[0]).unwrap();
    let (report, base) = image(&[]);
    assert_eq!(start_all(&choices, &Host { report: &report, base }, Marker::plugins(&home.0, "1"), true), []);
}

#[test]
fn the_folder_is_made_once_and_keeps_what_is_in_it() {
    let home = home("make");
    std::fs::remove_dir_all(&home.0).unwrap();
    let at = make_folder(&home.0).unwrap();
    assert_eq!(at, folder(&home.0));
    let readme = at.join(README);
    let text = std::fs::read_to_string(&readme).unwrap();
    assert!(text.contains("custom-plugins.md\r\n") && !text.contains("\r\r"));
    std::fs::write(&readme, "mine").unwrap();
    make_folder(&home.0).unwrap();
    assert_eq!(std::fs::read_to_string(&readme).unwrap(), "mine");
    assert_eq!(home.look(), (vec![], vec![]));
}

fn last() -> String {
    let mut text = vec![0; 200];
    let len = unsafe { last_error(std::ptr::null(), text.as_mut_ptr(), text.len()) };
    String::from_utf8(text[..len].to_vec()).unwrap()
}

/// What `start` gives a plugin.
fn table(test: &str) -> (Home, &'static Table) {
    let home = home(test);
    home.put("x", &good("x", "X"), b"1");
    let custom = known(find(&home.0)[0]).unwrap();
    let host = RuscordHost { size: size_of::<RuscordHost>() as u32, interface: INTERFACE, find: find_role, constant, hook, log: write, last_error };
    (home, Box::leak(Box::new(Table { host, custom })))
}

#[test]
fn the_functions_only_work_during_the_start_on_its_thread() {
    let (_home, table) = table("late");
    let role = b"there";
    let find = |table: &Table| unsafe { find_role(&table.host, role.as_ptr(), role.len()) };
    assert_eq!(find(table), 0);
    assert!(last().contains("only works while the plugin starts"), "{}", last());
    let (report, base) = image(&[("there", &[])]);
    let host = Host { report: &report, base };
    NOW.set(Some(Now { table: &table.host, host: (&host as *const Host).cast(), hooks: vec![] }));
    assert_eq!(find(table), base);
    let other: &'static Table = Box::leak(Box::new(Table { host: RuscordHost { ..table.host }, custom: table.custom }));
    assert_eq!(find(other), 0, "another plugin's");
    let table: &'static Table = table;
    assert_eq!(std::thread::spawn(move || unsafe { find_role(&table.host, b"there".as_ptr(), 5) }).join().unwrap(), 0);
    NOW.take();
    assert_eq!(find(table), 0);
}

#[test]
fn bad_calls_give_errors() {
    let (_home, table) = table("bad");
    let (report, base) = image(&[("there", &[])]);
    let host = Host { report: &report, base };
    NOW.set(Some(Now { table: &table.host, host: (&host as *const Host).cast(), hooks: vec![] }));
    let null = std::ptr::null();
    unsafe {
        assert_eq!((find_role(&table.host, null, 5), last().contains("name")), (0, true));
        assert_eq!(find_role(&table.host, b"there".as_ptr(), 0), 0);
        assert_eq!(find_role(&table.host, b"there".as_ptr(), usize::MAX), 0);
        assert_eq!((constant(&table.host, b"there".as_ptr(), 5, std::ptr::null_mut()), last()), (1, "there was not found".into()));
        static SLOT: AtomicUsize = AtomicUsize::new(0);
        assert_eq!(hook(&table.host, b"there".as_ptr(), 5, std::ptr::null(), &SLOT), 1);
        assert_eq!(hook(&table.host, b"there".as_ptr(), 5, base as _, std::ptr::null()), 1);
        SLOT.store(1, Relaxed);
        assert_eq!((hook(&table.host, b"there".as_ptr(), 5, base as _, &SLOT), last()), (1, "the place for the original is in use".into()));
        write(&table.host, null, 5);
        write(null.cast(), b"x".as_ptr(), 1);
        // The whole length, but no more than there is room for.
        let mut small = [7u8; 3];
        assert_eq!(last_error(&table.host, small.as_mut_ptr(), 2), "there is no table".len());
        assert_eq!(small, [b't', b'h', 7]);
    }
    assert!(NOW.take().unwrap().hooks.is_empty());
}

#[test]
fn a_line_of_a_plugin_is_one_line() {
    assert_eq!(line("a\r\nb\u{1b}c"), "a  b c");
    assert_eq!(line(&"ä".repeat(5000)).chars().count(), MAX_LINE);
}
