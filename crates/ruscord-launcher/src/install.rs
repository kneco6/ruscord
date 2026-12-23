//! Finding the Discord executable of a Phoenix install.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Install {
    /// The install folder (where the exe lives).
    pub dir: PathBuf,
    pub exe: PathBuf,
}

/// Given an exe, uses it. Given a folder, uses `runtime_executable` from its
/// `discord-packaging.json`, else `Discord.exe`. Errors if the exe is missing.
///
/// The result is absolute, because `dir` scopes which processes get closed.
/// The Electron client's root folder (it holds `app-*` folders) is refused.
pub fn resolve(path: &Path) -> Result<Install, String> {
    let path = std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let (dir, exe) = if path.is_file() {
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        (dir, path)
    } else {
        let name = std::fs::read(path.join("discord-packaging.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|v| v.get("runtime_executable")?.as_str().map(str::to_owned))
            .unwrap_or_else(|| "Discord.exe".to_owned());
        if Path::new(&name).file_name() != Some(name.as_ref()) {
            return Err(format!(
                "runtime_executable {name:?} in {}\\discord-packaging.json is not a plain file name",
                path.display()
            ));
        }
        let exe = path.join(name);
        (path, exe)
    };
    if has_electron_apps(&dir) {
        return Err(format!(
            "{} is the Electron Discord folder (it has app-* folders); pass the phoenix-* folder inside it instead",
            dir.display()
        ));
    }
    if !exe.is_file() {
        return Err(format!("no Discord executable at {}", exe.display()));
    }
    Ok(Install { dir, exe })
}

fn has_electron_apps(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            e.file_name().to_string_lossy().to_ascii_lowercase().starts_with("app-")
                && e.file_type().is_ok_and(|t| t.is_dir())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_folder_uses_packaging_json() {
        let d = crate::testdir::tempdir();
        std::fs::write(d.path().join("discord-packaging.json"), r#"{"runtime_executable": "Foo.exe", "version": 2}"#).unwrap();
        std::fs::write(d.path().join("Foo.exe"), b"").unwrap();
        let i = resolve(d.path()).unwrap();
        assert_eq!(i.exe, d.path().join("Foo.exe"));
        assert_eq!(i.dir, d.path());
    }

    #[test]
    fn resolve_folder_defaults_to_discord_exe() {
        let d = crate::testdir::tempdir();
        std::fs::write(d.path().join("Discord.exe"), b"").unwrap();
        assert_eq!(resolve(d.path()).unwrap().exe, d.path().join("Discord.exe"));
    }

    #[test]
    fn resolve_file_uses_it_and_its_folder() {
        let d = crate::testdir::tempdir();
        let exe = d.path().join("DiscordPTB.exe");
        std::fs::write(&exe, b"").unwrap();
        let i = resolve(&exe).unwrap();
        assert_eq!((i.dir.as_path(), i.exe.as_path()), (d.path(), exe.as_path()));
    }

    #[test]
    fn resolve_relative_path_is_absolute() {
        // A relative dir would make the folder-scoped close match every process.
        let rel = PathBuf::from(format!("ruscord-reltest-{}", std::process::id()));
        std::fs::create_dir_all(&rel).unwrap();
        std::fs::write(rel.join("Discord.exe"), b"").unwrap();
        let by_dir = resolve(&rel);
        let by_exe = resolve(&rel.join("Discord.exe"));
        let _ = std::fs::remove_dir_all(&rel);
        for i in [by_dir.unwrap(), by_exe.unwrap()] {
            assert!(i.dir.is_absolute(), "{}", i.dir.display());
            assert!(i.exe.is_absolute(), "{}", i.exe.display());
            assert_eq!(i.exe.parent(), Some(i.dir.as_path()));
        }
    }

    #[test]
    fn resolve_refuses_electron_root() {
        // %LOCALAPPDATA%\Discord holds the Electron client's app-* folders;
        // closing "everything in that folder" would take the Electron client down.
        let d = crate::testdir::tempdir();
        std::fs::create_dir_all(d.path().join("app-1.0.9275")).unwrap();
        std::fs::write(d.path().join("Discord.exe"), b"").unwrap();
        for target in [d.path().to_path_buf(), d.path().join("Discord.exe")] {
            let err = resolve(&target).unwrap_err();
            assert!(err.contains("Electron"), "{err}");
        }
    }

    #[test]
    fn resolve_rejects_packaged_exe_outside_folder() {
        for name in [r"..\Evil.exe", r"C:\Windows\notepad.exe", r"sub\Foo.exe"] {
            let d = crate::testdir::tempdir();
            let json = serde_json::json!({ "runtime_executable": name }).to_string();
            std::fs::write(d.path().join("discord-packaging.json"), json).unwrap();
            let err = resolve(d.path()).unwrap_err();
            assert!(err.contains("runtime_executable"), "{name}: {err}");
        }
    }

    #[test]
    fn resolve_missing_exe_errors() {
        let d = crate::testdir::tempdir();
        let err = resolve(d.path()).unwrap_err();
        assert!(err.contains("Discord.exe"), "{err}");
    }
}
