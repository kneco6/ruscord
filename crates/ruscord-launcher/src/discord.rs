//! The person's Discord folder (`%LOCALAPPDATA%\Discord`): which client they
//! chose, where Phoenix is, and which clients run. Only ever reads.

use std::path::{Path, PathBuf};

use crate::install::Install;
use crate::procs::{final_path, in_folder, running_images};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Client {
    Electron,
    Phoenix,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscordRoot {
    pub dir: PathBuf,
}

/// `name`, which all programs that look after one Discord share. The person's
/// own Discord has it as it is; one in another folder, as in a test, has its
/// own, so that neither waits for the other. Nothing else can change it, and
/// in doubt it is the shared one.
pub fn shared_name(name: &str, discord: &Path) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let same = |p: &Path| {
        let folder = p.parent().map(final_path).unwrap_or_default();
        folder.join(p.file_name().unwrap_or_default()).to_string_lossy().to_lowercase()
    };
    let this = same(discord);
    match local_app_data() {
        Some(local) if same(&local.join("Discord")) != this => {
            let mut hash = DefaultHasher::new();
            this.hash(&mut hash);
            format!("{name}-{:x}", hash.finish())
        }
        _ => name.to_owned(),
    }
}

/// From Windows, whatever the environment says.
fn local_app_data() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath};
    unsafe {
        let mut text = std::ptr::null_mut();
        let ok = SHGetKnownFolderPath(&FOLDERID_LocalAppData, 0, std::ptr::null_mut(), &mut text) >= 0 && !text.is_null();
        let path = ok.then(|| {
            let len = (0..).take_while(|i| *text.add(*i) != 0).count();
            std::ffi::OsString::from_wide(std::slice::from_raw_parts(text, len)).into()
        });
        CoTaskMemFree(text.cast());
        path
    }
}

impl DiscordRoot {
    pub fn find() -> Option<DiscordRoot> {
        DiscordRoot::at(&DiscordRoot::place()?)
    }

    /// Where Discord is for everyone, whether it is there or not.
    pub fn place() -> Option<PathBuf> {
        Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Discord"))
    }

    /// `find`, but waits a little for a launcher that is just being replaced.
    /// Without it, a Phoenix or the updater can be started as well.
    pub fn find_patiently() -> Option<DiscordRoot> {
        for _ in 0..10 {
            if let Some(root) = DiscordRoot::find() {
                return Some(root);
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        let root = DiscordRoot { dir: DiscordRoot::place()? };
        (root.updater().is_file() || root.phoenix().is_some()).then_some(root)
    }

    /// `None` unless `dir` holds Discord's launcher.
    pub fn at(dir: &Path) -> Option<DiscordRoot> {
        // `running` compares with full paths, so a relative one is no use.
        let root = DiscordRoot { dir: std::path::absolute(dir).ok()? };
        root.launcher().is_file().then_some(root)
    }

    /// Discord's own start program. It starts the client the person chose.
    pub fn launcher(&self) -> PathBuf {
        self.dir.join("Discord.exe")
    }

    /// Always starts the Electron client, whatever the person chose.
    pub fn updater(&self) -> PathBuf {
        self.dir.join("Update.exe")
    }

    /// `Electron` unless the settings clearly say Phoenix, as in Discord's
    /// own launcher. That one switches Phoenix off when it fails to start, so
    /// this has to be read at every start.
    pub fn selected(&self) -> Client {
        match read_value(&self.dir.join("launcher_settings.toml"), "distribution").as_deref() {
            Some("phoenix") => Client::Phoenix,
            _ => Client::Electron,
        }
    }

    /// The finished build in `phoenix-<version>`.
    fn build(&self, version: &str) -> Option<Install> {
        let dir = self.dir.join(format!("phoenix-{version}"));
        let exe = dir.join("Discord.exe");
        // Discord's updater leaves this in a folder it is still filling.
        let unfinished = dir.join(".__discord_updater_host_install_staging").exists();
        (exe.is_file() && !unfinished).then_some(Install { dir, exe })
    }

    /// The finished build that `path`, its folder or its exe, names.
    pub fn build_at(&self, path: &Path) -> Option<Install> {
        let dir = if path.file_name()?.eq_ignore_ascii_case("Discord.exe") { path.parent()? } else { path };
        let name = dir.file_name()?.to_str()?.to_ascii_lowercase();
        let version = name.strip_prefix("phoenix-").filter(|v| numbers(v).is_some())?;
        // Not one of the same name elsewhere.
        self.build(version).filter(|b| final_path(&b.dir) == final_path(dir))
    }

    /// The Phoenix that Discord would start next, else the newest one there.
    pub fn phoenix(&self) -> Option<Install> {
        let next = read_value(&self.dir.join("install-state").join("phoenix.toml"), "next")
            // It becomes part of a path, so nothing but a version will do.
            .filter(|v| numbers(v).is_some());
        if let Some(found) = next.and_then(|v| self.build(&v)) {
            return Some(found);
        }
        let mut versions: Vec<(Vec<u64>, String)> = std::fs::read_dir(&self.dir)
            .ok()?
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let version = name.strip_prefix("phoenix-")?;
                Some((numbers(version)?, version.to_owned()))
            })
            .collect();
        versions.sort();
        versions.iter().rev().find_map(|(_, v)| self.build(v))
    }

    /// Pids of this Discord's clients, Electron and Phoenix. Its updater and
    /// its launcher are not clients.
    pub fn running(&self) -> Vec<u32> {
        let root = final_path(&self.dir);
        running_images(|image| {
            // The name first: resolving the path of every process is slow.
            image.file_name().is_some_and(|n| n.eq_ignore_ascii_case("Discord.exe")) && is_client(&final_path(image), &root)
        })
    }
}

/// True for `<root>\app-…\Discord.exe` and `<root>\phoenix-…\Discord.exe`.
pub(crate) fn is_client(image: &Path, root: &Path) -> bool {
    let Some(folder) = image.parent() else { return false };
    let name = folder.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    in_folder(image, root)
        && folder.components().count() == root.components().count() + 1
        && (name.starts_with("app-") || name.starts_with("phoenix-"))
}

fn read_value(file: &Path, key: &str) -> Option<String> {
    value(&std::fs::read(file).ok()?, key)
}

/// The text under `key`, ahead of any `[section]`. This follows Discord's
/// launcher, which takes much less than TOML allows and drops the whole file
/// over one bad line. Reading more than it does would start Phoenix where
/// the launcher starts the Electron client.
fn value(file: &[u8], key: &str) -> Option<String> {
    if file.len() > 4096 || !file.is_ascii() {
        return None;
    }
    let text = std::str::from_utf8(file).ok()?.replace("\r\n", "\n");
    if text.contains('\r') {
        return None;
    }
    let is_name = |s: &str| {
        s.starts_with(|c: char| c.is_ascii_lowercase())
            && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    };
    let blank = [' ', '\t'];
    // What was named already: `[section]` and `section.key`.
    let mut named = std::collections::HashSet::new();
    let mut section = "";
    let mut found = None;
    for line in text.split('\n').map(|l| l.trim_matches(blank)).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let (rest, name) = if let Some((name, rest)) = line.strip_prefix('[').and_then(|l| l.split_once(']')) {
            section = name;
            (rest, format!("[{name}]"))
        } else {
            let (k, v) = line.split_once('=')?;
            let (k, v) = (k.trim_matches(blank), v.trim_matches(blank));
            if !is_name(k) {
                return None;
            }
            let wanted = section.is_empty() && k == key;
            let rest = if let Some((s, rest)) = v.strip_prefix('"').and_then(|v| v.split_once('"')) {
                if s.contains(|c: char| c == '\\' || c.is_ascii_control()) {
                    return None;
                }
                if wanted {
                    found = Some(s.to_owned());
                }
                rest
            } else {
                let (word, rest) = v.split_at(v.find([' ', '\t', '#']).unwrap_or(v.len()));
                let number = !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit());
                if wanted || !(number || word == "true" || word == "false") {
                    return None;
                }
                rest
            };
            (rest, format!("{section}.{k}"))
        };
        let rest = rest.trim_matches(blank);
        if !(rest.is_empty() || rest.starts_with('#')) || !(section.is_empty() && !name.starts_with('[') || is_name(section)) || !named.insert(name) {
            return None;
        }
    }
    found
}

/// `2.0.10` as numbers, so that it is newer than `2.0.9`.
fn numbers(version: &str) -> Option<Vec<u64>> {
    let n: Vec<u64> = version.split('.').map(|n| n.parse().ok()).collect::<Option<_>>()?;
    (n.len() == 3).then_some(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::{tempdir, TestDir};

    fn root_with(files: &[(&str, &str)]) -> (TestDir, DiscordRoot) {
        let d = tempdir();
        for (name, text) in [("Discord.exe", "")].iter().chain(files) {
            let path = d.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let root = DiscordRoot::at(d.path()).unwrap();
        (d, root)
    }

    /// Tests start the real programs while the person uses theirs.
    #[test]
    fn only_the_persons_own_discord_has_the_shared_name() {
        let d = tempdir();
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
        let of = |p: &Path| shared_name(r"Local\X", p);
        for own in [local.join("Discord"), local.join("DISCORD"), local.join(".").join("Discord"), local.join("Temp").join("..").join("Discord")] {
            assert_eq!(of(&own), r"Local\X", "{}", own.display());
        }
        let (one, other) = (d.path().join("Discord"), d.path().join("a").join("Discord"));
        assert_ne!(of(&one), r"Local\X");
        assert_ne!(of(&one), of(&other));
        assert_eq!(of(&one), of(&d.path().join("discord")));
    }

    #[test]
    fn a_folder_without_discord_is_no_root() {
        assert_eq!(DiscordRoot::at(tempdir().path()), None);
    }

    #[test]
    fn selected_reads_both_fixtures() {
        for (text, client) in [
            (include_str!("../tests/fixtures/launcher_settings/phoenix.toml"), Client::Phoenix),
            (include_str!("../tests/fixtures/launcher_settings/app.toml"), Client::Electron),
        ] {
            let (_d, root) = root_with(&[("launcher_settings.toml", text)]);
            assert_eq!(root.selected(), client);
            assert!(value(text.as_bytes(), "distribution").is_some(), "read, not fallen back to");
        }
    }

    #[test]
    fn selected_defaults_to_electron() {
        let (_d, root) = root_with(&[]);
        assert_eq!(root.selected(), Client::Electron, "missing file");
        let (d, root) = root_with(&[]);
        let client = |text: &[u8]| {
            std::fs::write(d.path().join("launcher_settings.toml"), text).unwrap();
            root.selected()
        };
        // Each of these is Electron for Discord's launcher too.
        let good = "distribution = \"phoenix\"\n";
        let long = format!("{good}# {}", "x".repeat(4096));
        let after = |more: &str| format!("{good}{more}");
        let odd = [
            "", "phoenix", "distribution = [", "distribution = 7", "distribution = true", "distribution = \"Phoenix\"",
            "distribution = 'phoenix'", "distribution = \"phoenix", "distribution = \"phoenix\" x", "Distribution = \"phoenix\"",
            "[phoenix]\ndistribution = \"phoenix\"", "\u{FEFF}distribution = \"phoenix\"", "distribution = \"phoenix\"\rx = 1", &long,
            &after(good), &after("a = 1\na = 2"), &after("[a]\n[a]"), &after("[a]\nb = 1\nb = 1"), &after("[A]"), &after("[]"), &after("[a"),
            &after("a = [1]"), &after("a.b = 1"), &after("a = \"\\n\""), &after("a ="), &after("a = 1.5"), &after("# ä"),
        ];
        for text in odd {
            assert_eq!(client(text.as_bytes()), Client::Electron, "{text:?}");
        }
        assert_eq!(client(&[0xFF, 0xFE, 0x00]), Client::Electron, "not text");
        for text in [
            "distribution = \"phoenix\" # note", "# a\r\n\r\ndistribution=\"phoenix\"\r\n", include_str!("../tests/fixtures/launcher_settings/phoenix_retry.toml"), &after("phoenix_retry = \"requested\""),
            &after("a = 12 # b\n[a]\na = \"#\"\ndistribution = \"app\"\n[b]\na = false"),
        ] {
            assert_eq!(client(text.as_bytes()), Client::Phoenix, "{text:?}");
        }
    }

    #[test]
    fn phoenix_uses_install_state_version() {
        let (d, root) = root_with(&[
            ("phoenix-2.0.1/Discord.exe", ""),
            ("phoenix-2.0.2/Discord.exe", ""),
            ("install-state/phoenix.toml", "next = \"2.0.1\"\n"),
        ]);
        let dir = d.path().join("phoenix-2.0.1");
        assert_eq!(root.phoenix(), Some(Install { exe: dir.join("Discord.exe"), dir }));
    }

    #[test]
    fn phoenix_falls_back_to_highest_version() {
        let folders = [
            ("phoenix-2.0.9/Discord.exe", ""),
            ("phoenix-2.0.10/Discord.exe", ""),
            // Neither is a Phoenix that could start.
            ("phoenix-2.0.11/other.txt", ""),
            ("phoenix-old/Discord.exe", ""),
            ("phoenix-2.0.12/Discord.exe", ""),
            ("phoenix-2.0.12/.__discord_updater_host_install_staging", ""),
            ("app-3.0.0/Discord.exe", ""),
        ];
        for state in [None, Some("next = \"2.0.11\""), Some("next = \"2.0.12\""), Some("next = 1"), Some("broken"), Some(r#"next = "old""#), Some(r#"next = "2.0.9/../app-3.0.0""#)] {
            let mut files = folders.to_vec();
            files.extend(state.map(|s| ("install-state/phoenix.toml", s)));
            let (d, root) = root_with(&files);
            assert_eq!(root.phoenix().unwrap().dir, d.path().join("phoenix-2.0.10"), "{state:?}");
        }
        assert_eq!(root_with(&[]).1.phoenix(), None);
    }

    #[test]
    fn clients_are_only_in_client_folders() {
        let root = Path::new(r"C:\L\Discord");
        for (image, yes) in [
            (r"C:\L\Discord\app-1.0.9275\Discord.exe", true),
            (r"c:\l\DISCORD\Phoenix-2.0.1\discord.exe", true),
            (r"C:\L\Discord\Discord.exe", false),
            (r"C:\L\Discord\phoenix-2.0.1\sub\Discord.exe", false),
            (r"C:\L\Discord\other\Discord.exe", false),
            (r"C:\L\DiscordPTB\app-1.0.1\Discord.exe", false),
        ] {
            assert_eq!(is_client(Path::new(image), root), yes, "{image}");
        }
    }
}
