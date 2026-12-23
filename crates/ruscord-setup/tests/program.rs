//! The real `ruscord.exe` in a made-up Discord folder, whose programs are
//! copies of the harmless `ruscord-testee`. `LOCALAPPDATA` and `RUSCORD_HOME`
//! point into that folder, and nothing is installed there, so it leaves the
//! real Discord, its shortcuts and the registry alone.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const PROGRAM: &str = env!("CARGO_BIN_EXE_ruscord");

/// Built by `cargo test --workspace`.
fn testee() -> PathBuf {
    let exe = PathBuf::from(PROGRAM).with_file_name("ruscord-testee.exe");
    assert!(exe.is_file(), "run `cargo build -p ruscord-launcher` first");
    exe
}

/// A lock that this made-up PC has for itself. The person's own programs may be
/// running, and must never wait for the ones here.
fn own_name(name: &str, local: &std::path::Path) -> Vec<u16> {
    let own = ruscord_launcher::discord::shared_name(name, &local.join("Discord"));
    assert_ne!(own, name);
    own.encode_utf16().chain([0]).collect()
}

fn exists(mutex: &[u16]) -> bool {
    use windows_sys::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
    let h = unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, mutex.as_ptr()) };
    if !h.is_null() {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(h) };
    }
    !h.is_null()
}

/// Phoenix is chosen, but isn't signed by Discord, so the program hands over.
#[test]
fn the_program_hands_a_hostile_link_to_discord() {
    let base = std::env::temp_dir().join(format!("ruscord-program-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (discord, home) = (base.join("Discord"), base.join("home"));
    for folder in [discord.clone(), discord.join("phoenix-2.0.1")] {
        std::fs::create_dir_all(folder.join("seen")).unwrap();
        std::fs::write(folder.join("testee.txt"), "0 0").unwrap();
        std::fs::copy(testee(), folder.join("Discord.exe")).unwrap();
    }
    let choice = include_str!("../../ruscord-launcher/tests/fixtures/launcher_settings/phoenix.toml");
    std::fs::write(discord.join("launcher_settings.toml"), choice).unwrap();

    let mut started = std::process::Command::new(PROGRAM)
        .raw_arg(r#"start -- --url -- "discord://a" --autostart -- "b\""#)
        .env("LOCALAPPDATA", &base)
        .env("RUSCORD_HOME", &home)
        .spawn()
        .unwrap();

    let seen = || -> Vec<serde_json::Value> {
        let files = std::fs::read_dir(discord.join("seen")).unwrap().flatten().map(|e| e.path());
        files.filter(|p| p.extension().is_some_and(|x| x == "json")).map(|p| serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()).collect()
    };
    let end = Instant::now() + Duration::from_secs(10);
    while seen().is_empty() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    // While it stays it holds a lock beside the one for starts.
    let mut stays = own_name(ruscord_launcher::start::LOCK, &base);
    stays.pop();
    stays.extend("-stay\0".encode_utf16());
    while !exists(&stays) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(exists(&stays), "the lock is its own");
    // It would stay for two minutes.
    let _ = started.kill();
    let _ = started.wait();
    let log = std::fs::read_to_string(home.join("logs").join("ruscord.log")).unwrap_or_default();
    let link = serde_json::json!({ "args": ["--url", "--", "discord://a%20--autostart%20--%20b%22"], "dll": false, "marked": true });
    assert_eq!(seen(), [link], "{log}");
    assert_eq!(std::fs::read_dir(discord.join("phoenix-2.0.1").join("seen")).unwrap().count(), 0);
    assert!(log.contains("signature"), "{log}");
    assert!(!log.contains("discord://"), "links can hold secrets: {log}");
    // Only an installed Ruscord asks GitHub for updates.
    assert!(!log.contains("updates"), "{log}");
    assert!(!home.join("update").exists());
    assert!(!home.join("install.json").exists(), "nothing is taken over where Ruscord isn't installed");
    std::thread::sleep(Duration::from_millis(200));
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn the_programs_say_what_they_are() {
    for exe in [PROGRAM, env!("CARGO_BIN_EXE_RuscordInstaller")] {
        let version = ruscord_launcher::winver::file_version(exe.as_ref());
        assert_eq!(version.as_deref(), Some(env!("CARGO_PKG_VERSION")), "{exe}");
        let bytes = std::fs::read(exe).unwrap();
        assert!(bytes.windows(19).any(|w| w == b"Common-Controls\" ver" || w == b"Windows.Common-Cont"), "the manifest is there too: {exe}");
    }
}

/// The Restart button in `ruscord.dll` looks for these words in the program
/// beside it, before it offers to restart Discord.
#[test]
fn the_program_can_be_seen_to_know_restart_now() {
    let bytes = std::fs::read(PROGRAM).unwrap();
    let holds = |text: &str| bytes.windows(text.len()).any(|w| w == text.as_bytes());
    assert!(holds("restart-now"));
    assert!(!holds("usage: ruscord ["), "that is how the button knows the old launcher");
}

/// Somebody else's `version.dll` can lie in Downloads, beside the installer.
#[test]
fn nothing_is_loaded_from_the_folder_of_the_program() {
    use windows_sys::Win32::System::Diagnostics::Debug::{SetErrorMode, SEM_FAILCRITICALERRORS};
    let base = std::env::temp_dir().join(format!("ruscord-planted-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    for name in std::fs::read_dir(r"C:\Windows\System32").unwrap().flatten().map(|e| e.file_name()) {
        // Loading any of these fails, and with it the program.
        if name.to_string_lossy().to_lowercase().ends_with(".dll") {
            std::fs::write(base.join(name), "not a program").unwrap();
        }
    }
    // The programs inherit it: no message about the broken files.
    unsafe { SetErrorMode(SEM_FAILCRITICALERRORS) };
    // With this the installer takes itself for the second one, and ends at once.
    let name = own_name("Local\\RuscordInstaller", &base);
    unsafe { windows_sys::Win32::System::Threading::CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    // `keep` ends when there is no Discord.
    let ends: Vec<_> = [PROGRAM, env!("CARGO_BIN_EXE_RuscordInstaller")]
        .iter()
        .map(|exe| {
            let copy = base.join(exe.rsplit(['\\', '/']).next().unwrap());
            std::fs::copy(exe, &copy).unwrap();
            let run = || std::process::Command::new(&copy).arg("keep").env("LOCALAPPDATA", &base).env("RUSCORD_HOME", base.join("home")).status().unwrap();
            (copy.file_name().unwrap().to_owned(), run().code())
        })
        .collect();
    let _ = std::fs::remove_dir_all(&base);
    assert!(ends.iter().all(|(_, code)| *code == Some(0)), "{ends:x?}");
}

/// The optional script for Defender is only read here, never run. It must
/// stay with the two files that the installer puts in place.
#[test]
fn the_defender_script_allows_two_files_and_is_in_the_package() {
    let script = include_str!("../../../tools/allow-in-defender.ps1");
    let line = |start: &str| script.lines().find(|l| l.trim_start().starts_with(start)).unwrap().trim();
    assert_eq!(line("$files ="), r#"$files = "$Folder\ruscord.exe", "$Folder\ruscord.dll""#);
    assert_eq!(line("[string]$Folder"), r#"[string]$Folder = "$env:LOCALAPPDATA\Programs\Ruscord","#);
    // No other way to leave something out, and nothing else is changed.
    let changes: Vec<_> = script.split("-MpPreference ").skip(1).map(|r| r.split(" }").next().unwrap()).collect();
    assert_eq!(changes, ["-ExclusionPath $files"; 2]);
    assert!(!script.contains(r"Users\") && !script.contains("Set-MpPreference"));
    assert!(include_str!("../../../tools/package.ps1").contains(r"'tools\allow-in-defender.ps1'"));
    // The installer doesn't speak of it.
    let texts = [include_str!("../src/work.rs"), include_str!("../src/view.rs"), include_str!("../src/checks.rs"), include_str!("../src/window.rs"), include_str!("../src/main.rs")];
    assert!(texts.iter().all(|t| !t.contains("allow-in-defender")));
}
