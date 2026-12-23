//! What can keep Ruscord from working, and what to tell the person.

use std::path::Path;

use ruscord_launcher::cache::cached_report_in;
use ruscord_launcher::cli::choose_dll;
use ruscord_launcher::discord::{Client, DiscordRoot};
use ruscord_launcher::install::Install;
use ruscord_launcher::procs::final_path;
use ruscord_launcher::winver::{file_version, signer_of, DISCORD_SIGNER};
use ruscord_scan::report::scan;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenElevationType, TokenElevationTypeFull, TOKEN_ELEVATION_TYPE,
};

pub const AS_ADMIN: &str = "Ruscord is only for you, not for the whole PC. Start the installer again normally, without \u{201C}Run as administrator\u{201D}.";

/// "Run as administrator". That can be another user, whose Discord this would
/// change, and Discord would be opened with too many rights.
pub fn as_admin() -> bool {
    kind_of_rights().is_some_and(too_many)
}

/// Not where every program has them: with the UAC off there is no other way.
fn too_many(kind: TOKEN_ELEVATION_TYPE) -> bool {
    kind == TokenElevationTypeFull
}

pub const REDIRECTED: &str = "This was started from inside another app, which keeps its own copy of your files, so Ruscord would end up in the wrong place. Open the installer from Explorer instead.";

/// Some apps give the programs they start a private copy of the person's
/// folders and registry (MSIX, for example the Claude app). Windows tells such
/// a program nothing about it, but a new file shows where it really went.
/// False if no file can be made: installing then says why.
pub fn is_redirected(folder: &Path) -> bool {
    let probe = folder.join(format!("ruscord-{}.tmp", std::process::id()));
    if std::fs::File::create_new(&probe).is_err() {
        return false;
    }
    let went = final_path(&probe);
    let _ = std::fs::remove_file(&probe);
    goes_elsewhere(&final_path(folder), &went)
}

fn goes_elsewhere(folder: &Path, file: &Path) -> bool {
    !file.parent().is_some_and(|p| p.as_os_str().eq_ignore_ascii_case(folder))
}

fn kind_of_rights() -> Option<TOKEN_ELEVATION_TYPE> {
    let (mut kind, mut size) = (0, 0);
    // -4: this program's own rights; there is nothing to open or close.
    let own = -4isize as HANDLE;
    let ok = unsafe { GetTokenInformation(own, TokenElevationType, (&raw mut kind).cast(), 4, &mut size) };
    (ok != 0).then_some(kind)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    NoDiscord,
    PhoenixOff,
    ModifiedDiscord,
    /// Discord's version. A note only: Ruscord can be installed and waits.
    Unsupported(String),
    DiscordRunning,
    /// The reason from the log; can be empty.
    DidNotLoad(String),
    NotVisible,
    /// A program file of ours was taken away or may not be opened.
    Blocked(String),
    Io(String),
}

impl Problem {
    pub fn message(&self) -> String {
        match self {
            Problem::NoDiscord => "Discord isn't installed. Install it from discord.com, then click Retry.".into(),
            Problem::PhoenixOff => {
                "Phoenix isn't turned on. Turn it on in Discord's settings, restart Discord, then click Retry.".into()
            }
            Problem::ModifiedDiscord => {
                "This Discord has been changed by something else. Reinstall Discord first.".into()
            }
            Problem::Unsupported(version) => {
                format!("Ruscord doesn't support Discord {version} yet. Discord will start normally until an update does.")
            }
            Problem::DiscordRunning => "Discord is running. Quit it (also from the tray), then click Retry.".into(),
            Problem::DidNotLoad(why) => format!("Discord started, but Ruscord didn't load. {why}").trim_end().into(),
            Problem::NotVisible => {
                "Ruscord loaded, but its settings page isn't available in this Discord version yet.".into()
            }
            Problem::Blocked(file) => format!(
                "{file} was removed or blocked, most likely by your antivirus. Allow Ruscord there, then try again. The page you got it from says how."
            ),
            Problem::Io(what) => what.clone(),
        }
    }
}

/// What the checks found out about a Discord that is there.
struct Found {
    phoenix: bool,
    signed: bool,
    unsupported: Option<String>,
    running: bool,
}

fn problems(found: Found) -> Vec<Problem> {
    let mut out = Vec::new();
    if !found.phoenix {
        out.push(Problem::PhoenixOff);
    }
    if !found.signed {
        out.push(Problem::ModifiedDiscord);
    }
    out.extend(found.unsupported.map(Problem::Unsupported));
    if found.running {
        out.push(Problem::DiscordRunning);
    }
    out
}

/// Everything that is wrong before installing, in the order to fix it. Takes
/// seconds with a Discord build it hasn't seen, and changes nothing. What it
/// found is remembered in `home`, if Ruscord is installed there.
pub fn before(root: Option<&DiscordRoot>, home: &Path) -> Vec<Problem> {
    let Some(root) = root else { return vec![Problem::NoDiscord] };
    let phoenix = root.phoenix();
    let signed = std::iter::once(root.launcher())
        .chain(phoenix.iter().map(|p| p.exe.clone()))
        .all(|exe| signer_of(&exe).as_deref() == Some(DISCORD_SIGNER));
    problems(Found {
        phoenix: phoenix.is_some() && root.selected() == Client::Phoenix,
        signed,
        unsupported: phoenix.filter(|_| signed).and_then(|p| unsupported(&p, home)),
        running: !root.running().is_empty(),
    })
}

/// The version of this Discord, if Ruscord finds nothing it knows in it: the
/// case in which the start program leaves Ruscord out.
pub(crate) fn unsupported(install: &Install, home: &Path) -> Option<String> {
    let version = file_version(&install.exe);
    // Without Ruscord there is nobody to keep the result for, and an uninstall
    // may just have removed it.
    let report = if home.join("install.json").is_file() {
        cached_report_in(home, &install.exe, version.clone()).ok()?.1
    } else {
        scan(&install.exe).ok()?
    };
    let (dll, _) = choose_dll(false, Path::new("ruscord.dll"), true, &report).ok()?;
    let folder = || install.dir.file_name().unwrap_or_default().to_string_lossy().replace("phoenix-", "");
    dll.is_none().then(|| version.unwrap_or_else(folder))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_run_as_administrator_is_refused() {
        use windows_sys::Win32::Security::{TokenElevationTypeDefault, TokenElevationTypeLimited};
        assert_eq!([TokenElevationTypeDefault, TokenElevationTypeFull, TokenElevationTypeLimited].map(too_many), [false, true, false]);
        assert!(kind_of_rights().is_some());
    }
    use crate::testpc::Pc;

    #[test]
    fn a_private_copy_of_a_folder_is_noticed() {
        let d = crate::testdir::tempdir();
        assert!(!is_redirected(d.path()));
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0, "nothing is left");
        assert!(!is_redirected(&d.path().join("missing")));
        // Moved by the person, for example to another drive.
        let link = d.path().join("link");
        std::fs::create_dir(d.path().join("real")).unwrap();
        let mklink = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).args([&link, &d.path().join("real")]).output().unwrap();
        assert!(mklink.status.success() && !is_redirected(&link));

        assert!(goes_elsewhere(Path::new(r"C:\U\Local"), Path::new(r"C:\U\Local\Packages\X_1\LocalCache\Local\f")));
        assert!(!goes_elsewhere(Path::new(r"C:\U\Local"), Path::new(r"c:\u\local\f")));

        // As it is where this test runs: such a copy is in one of these folders.
        let local = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
        let name = format!("ruscord-test-{}.tmp", std::process::id());
        std::fs::write(local.join(&name), "").unwrap();
        let copy = std::fs::read_dir(local.join("Packages")).unwrap().flatten().any(|p| p.path().join("LocalCache").join("Local").join(&name).exists());
        std::fs::remove_file(local.join(&name)).unwrap();
        assert_eq!(is_redirected(&local), copy);
        eprintln!("redirected here: {copy}");
    }

    #[test]
    fn every_problem_has_a_message() {
        let all = [
            Problem::NoDiscord,
            Problem::PhoenixOff,
            Problem::ModifiedDiscord,
            Problem::Unsupported("<version>".into()),
            Problem::DiscordRunning,
            Problem::DidNotLoad(String::new()),
            Problem::NotVisible,
            Problem::Blocked("ruscord.dll".into()),
        ];
        for p in all {
            assert!(!p.message().is_empty(), "{p:?}");
        }
        assert_eq!(Problem::DidNotLoad("why".into()).message(), "Discord started, but Ruscord didn't load. why");
        assert_eq!(Problem::Io("Plain words.".into()).message(), "Plain words.");
    }

    /// Settings that were kept keep the folder, but nothing else in it.
    #[test]
    fn a_scan_is_kept_only_while_ruscord_is_installed() {
        let d = crate::testdir::tempdir();
        let exe = d.path().join("Discord.exe");
        std::fs::write(&exe, ruscord_scan::testpe::build_pe(&[(".rdata", 0x2000, b"us-logout")], (0, 0))).unwrap();
        let (install, home) = (Install { dir: d.path().into(), exe }, d.path().join("home"));
        std::fs::create_dir(&home).unwrap();
        for installed in [false, true] {
            if installed {
                std::fs::write(home.join("install.json"), "{}").unwrap();
            }
            assert!(unsupported(&install, &home).is_some());
            assert_eq!(home.join("cache").exists(), installed);
        }
    }

    #[test]
    fn before_lists_problems_in_order() {
        let all = Found { phoenix: false, signed: false, unsupported: Some("2.0.1".into()), running: true };
        let want = [Problem::PhoenixOff, Problem::ModifiedDiscord, Problem::Unsupported("2.0.1".into()), Problem::DiscordRunning];
        assert_eq!(problems(all), want);
        assert_eq!(problems(Found { phoenix: true, signed: true, unsupported: None, running: false }), []);
        assert_eq!(before(None, Path::new("")), [Problem::NoDiscord]);
        // Unsigned files, and Phoenix not chosen.
        let pc = Pc::new();
        assert_eq!(before(Some(&pc.root), &pc.home), [Problem::PhoenixOff, Problem::ModifiedDiscord]);
    }
}
