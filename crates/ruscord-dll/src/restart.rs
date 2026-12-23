//! Keeping Ruscord when Discord restarts itself.
//!
//! Phoenix restarts by starting another program and then quitting. Here its
//! import of `CreateProcessW` is replaced, so that such a start goes to
//! `ruscord.exe`, which waits for this Discord to end and then starts it with
//! Ruscord again. Every other start, and any doubt, is the original call.

use std::ffi::{c_void, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{LocalFree, BOOL, FILETIME};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Memory::{VirtualProtect, PAGE_READWRITE};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes, PROCESS_INFORMATION, STARTUPINFOW};
use windows_sys::Win32::UI::Shell::CommandLineToArgvW;

use crate::log;

pub struct Setup {
    /// The Discord.exe this runs in.
    pub discord: PathBuf,
    pub ruscord: PathBuf,
    /// Restarts go to Ruscord only while its `install.json` is in here.
    pub home: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Its own exe, told to wait for this process.
    Relaunch,
    /// Discord's launcher, after an update.
    Launcher,
    /// The new build, told to wait for this process.
    StartAfter,
}

type CreateProcess = unsafe extern "system" fn(
    *const u16,
    *mut u16,
    *const SECURITY_ATTRIBUTES,
    *const SECURITY_ATTRIBUTES,
    BOOL,
    u32,
    *const c_void,
    *const u16,
    *const STARTUPINFOW,
    *mut PROCESS_INFORMATION,
) -> BOOL;

static SETUP: OnceLock<Setup> = OnceLock::new();
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

/// Takes over the process starts of the main program.
///
/// # Safety
///
/// The main program must not be running yet, and this code must stay loaded.
pub unsafe fn install(setup: Setup) -> Result<(), String> {
    let slot = import_slot(crate::main_image().0, "CreateProcessW").ok_or("CreateProcessW is not imported")?;
    if SETUP.set(setup).is_err() {
        return Err("already installed".into());
    }
    ORIGINAL.store(*slot, Ordering::SeqCst);
    let mut old = 0;
    if VirtualProtect(slot.cast(), size_of::<usize>(), PAGE_READWRITE, &mut old) == 0 {
        return Err(format!("the import can't be changed: {}", std::io::Error::last_os_error()));
    }
    (*slot.cast::<AtomicUsize>()).store(create_process as CreateProcess as usize, Ordering::SeqCst);
    VirtualProtect(slot.cast(), size_of::<usize>(), old, &mut old);
    Ok(())
}

/// Where the image loaded at `base` keeps the address of the function that it
/// imports from kernel32 as `name`.
unsafe fn import_slot(base: *const u8, name: &str) -> Option<*mut usize> {
    let u32_at = |rva: usize| (base.add(rva) as *const u32).read_unaligned() as usize;
    // `all` stops at the first difference, so this never reads past the end.
    let is = |rva: usize, text: &str| {
        text.bytes().enumerate().all(|(i, b)| (*base.add(rva + i)).eq_ignore_ascii_case(&b)) && *base.add(rva + text.len()) == 0
    };
    // In the optional header (after 24 bytes), the second data directory.
    let mut entry = match u32_at(u32_at(0x3C) + 24 + 112 + 8) {
        0 => return None,
        rva => rva,
    };
    while u32_at(entry + 12) != 0 {
        let (names, slots) = (u32_at(entry), u32_at(entry + 16));
        if names != 0 && is(u32_at(entry + 12), "kernel32.dll") {
            for i in 0.. {
                let wanted = (base.add(names + i * 8) as *const u64).read_unaligned();
                if wanted == 0 {
                    break;
                }
                // The top bit marks an import by number. Two bytes of hint
                // come before the name.
                if wanted >> 63 == 0 && is(wanted as usize + 2, name) {
                    return Some(base.add(slots + i * 8) as *mut usize);
                }
            }
        }
        entry += 20;
    }
    None
}

unsafe extern "system" fn create_process(
    app: *const u16,
    cmd: *mut u16,
    process: *const SECURITY_ATTRIBUTES,
    thread: *const SECURITY_ATTRIBUTES,
    inherit: BOOL,
    flags: u32,
    env: *const c_void,
    dir: *const u16,
    startup: *const STARTUPINFOW,
    info: *mut PROCESS_INFORMATION,
) -> BOOL {
    let original: CreateProcess = std::mem::transmute(ORIGINAL.load(Ordering::SeqCst));
    let ours = std::panic::catch_unwind(|| SETUP.get().and_then(|s| replacement(s, &text(app), &text(cmd)))).ok().flatten();
    if let Some((app, mut cmd)) = ours {
        // Only the program changes: the caller gets this one's handles, and
        // everything it wants its program to have goes to this one.
        if original(app.as_ptr(), cmd.as_mut_ptr(), process, thread, inherit, flags, env, dir, startup, info) != 0 {
            return 1;
        }
    }
    // Last, so that its error is the one the caller sees.
    original(app, cmd, process, thread, inherit, flags, env, dir, startup, info)
}

/// Empty for null.
unsafe fn text(p: *const u16) -> Vec<u16> {
    if p.is_null() {
        return Vec::new();
    }
    std::slice::from_raw_parts(p, (0..).take_while(|i| *p.add(*i) != 0).count()).to_vec()
}

/// The program and command line to use instead, both ending in 0.
fn replacement(setup: &Setup, app: &[u16], cmd: &[u16]) -> Option<(Vec<u16>, Vec<u16>)> {
    let args = split(cmd);
    let exe = if app.is_empty() { PathBuf::from(args.first()?) } else { PathBuf::from(OsString::from_wide(app)) };
    let args = args.get(1..).unwrap_or_default();
    // Nearly every start is some other program; those are nobody's business.
    if !is_discord(&exe, &setup.discord) {
        return None;
    }
    let kind = kind(&exe, args, &setup.discord, std::process::id());
    let left_alone = if kind.is_none() {
        Some("no restart for Ruscord")
    } else if !setup.home.join("install.json").is_file() || !setup.ruscord.is_file() {
        Some("Ruscord isn't installed")
    } else {
        None
    };
    let seen = format!("Discord starts Discord: {kind:?}: {}", shape(args));
    if let Some(why) = left_alone {
        log::append(&format!("{seen} (left alone: {why})"));
        return None;
    }
    let mut line = OsString::from("\"");
    line.push(&setup.ruscord);
    line.push(format!("\" restart {} {} -- \"", std::process::id(), started()?));
    line.push(&exe);
    line.push("\"");
    let mut line: Vec<u16> = line.encode_wide().collect();
    // As it was written, so nothing gets lost in reading and quoting it.
    line.extend(after_program(cmd));
    line.push(0);
    if line.len() > 32_767 {
        return None;
    }
    log::append(&format!("{seen} (goes to Ruscord)"));
    Some((setup.ruscord.as_os_str().encode_wide().chain([0]).collect(), line))
}

/// When this process began, for telling it from a later one with its pid.
fn started() -> Option<u64> {
    let mut t = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
    let [a, b, c, d] = &mut t;
    let ok = unsafe { GetProcessTimes(GetCurrentProcess(), a, b, c, d) };
    (ok != 0).then_some(u64::from(t[0].dwHighDateTime) << 32 | u64::from(t[0].dwLowDateTime))
}

fn split(cmd: &[u16]) -> Vec<String> {
    if cmd.is_empty() {
        return Vec::new();
    }
    let cmd: Vec<u16> = cmd.iter().copied().chain([0]).collect();
    unsafe {
        let mut n = 0;
        let argv = CommandLineToArgvW(cmd.as_ptr(), &mut n);
        if argv.is_null() {
            return Vec::new();
        }
        let all = (0..n as usize).map(|i| String::from_utf16_lossy(&text(*argv.add(i)))).collect();
        LocalFree(argv.cast());
        all
    }
}

/// What follows the program's name. That name has no escapes: it ends at the
/// next quote, or at a space if it has none.
fn after_program(cmd: &[u16]) -> &[u16] {
    const QUOTE: u16 = b'"' as u16;
    let end = match cmd {
        [QUOTE, rest @ ..] => rest.iter().position(|c| *c == QUOTE).map(|i| i + 2),
        _ => cmd.iter().position(|c| *c == b' ' as u16 || *c == b'\t' as u16),
    };
    &cmd[end.unwrap_or(cmd.len())..]
}

fn plain(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\").to_lowercase();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned()
}

/// The path below the folder that holds Discord's launcher and its
/// `phoenix-…` folders: `discord.exe` or `phoenix-2.0.1\discord.exe`.
fn below_root(p: &Path, discord: &Path) -> Option<String> {
    let dir = discord.parent()?;
    if !plain(Path::new(dir.file_name()?)).starts_with("phoenix-") {
        return None;
    }
    Some(plain(p).strip_prefix(&plain(dir.parent()?))?.strip_prefix('\\')?.to_owned())
}

/// Any client of this Discord, or its launcher.
fn is_discord(exe: &Path, discord: &Path) -> bool {
    below_root(exe, discord).is_some_and(|b| b.rsplit('\\').next() == Some("discord.exe"))
}

/// `None` for every start that is not surely one of the known restarts.
fn kind(exe: &Path, args: &[String], discord: &Path, pid: u32) -> Option<Kind> {
    // Another client than Phoenix is the person's choice.
    if args.iter().any(|a| a.starts_with("--distribution") && a != "--distribution=phoenix") {
        return None;
    }
    let below = below_root(exe, discord)?;
    let pid = pid.to_string();
    let first: Vec<&str> = args.iter().map(String::as_str).take_while(|a| *a != "--").collect();
    match first[..] {
        ["--phoenix-relaunch", p, ..] if p == pid && plain(exe) == plain(discord) => Some(Kind::Relaunch),
        ["--phoenix-start-after", p, target] if p == pid && args.len() == 3 && below.starts_with("phoenix-") => {
            // It names the build to start, which has to be the program itself.
            let target = below_root(Path::new(target), discord)?;
            (target == below || below.strip_suffix("\\discord.exe") == Some(&target)).then_some(Kind::StartAfter)
        }
        _ if below == "discord.exe" && first.windows(2).any(|w| w[0] == "--processStartAndWait" && w[1].eq_ignore_ascii_case("Discord.exe")) => {
            Some(Kind::Launcher)
        }
        _ => None,
    }
}

/// The arguments for the log: names of options, and `*` for all that could
/// be a path, a link or a token.
fn shape(args: &[String]) -> String {
    let one = |a: &String| match a.split_once('=') {
        _ if a == "--distribution=phoenix" || a == "--distribution=app" || a.eq_ignore_ascii_case("Discord.exe") => a.clone(),
        Some((name, _)) if is_option(name) => format!("{name}=*"),
        None if is_option(a) => a.clone(),
        _ => "*".into(),
    };
    let end = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let mut out: Vec<String> = args[..end].iter().map(one).collect();
    if end < args.len() {
        out.push(format!("-- ({} more)", args.len() - end - 1));
    }
    out.join(" ")
}

fn is_option(a: &str) -> bool {
    a.strip_prefix("--").is_some_and(|n| !n.is_empty() && n.len() < 40 && n.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: &str = r"C:\Users\test\AppData\Local\Discord\phoenix-2.0.101989\Discord.exe";
    const LAUNCHER: &str = r"C:\Users\test\AppData\Local\Discord\Discord.exe";

    fn kind_of(cmd: &str) -> Option<Kind> {
        let args = split(&cmd.encode_utf16().collect::<Vec<_>>());
        kind(Path::new(&args[0]), &args[1..], Path::new(OWN), 1234)
    }

    #[test]
    fn only_known_restarts_are_ours() {
        let new = OWN.replace("101989", "101990");
        let new_dir = new.replace(r"\Discord.exe", "");
        for (cmd, expected) in [
            (format!(r#""{OWN}" --phoenix-relaunch 1234"#), Some(Kind::Relaunch)),
            (format!(r#""{}" --phoenix-relaunch 1234 --start-minimized"#, OWN.to_uppercase()), Some(Kind::Relaunch)),
            (format!(r#""\\?\{OWN}" --phoenix-relaunch 1234 --url -- discord://a"#), Some(Kind::Relaunch)),
            (format!(r#""{LAUNCHER}" --processStartAndWait Discord.exe --distribution=phoenix"#), Some(Kind::Launcher)),
            (format!(r#""{LAUNCHER}" --distribution=phoenix --processStartAndWait Discord.exe --process-start-args "--start-inactive""#), Some(Kind::Launcher)),
            (format!(r#""{new}" --phoenix-start-after 1234 "{new}""#), Some(Kind::StartAfter)),
            (format!(r#""{new}" --phoenix-start-after 1234 "{new_dir}""#), Some(Kind::StartAfter)),
            // The person switches to the other client.
            (format!(r#""{LAUNCHER}" --distribution=app --processStartAndWait Discord.exe"#), None),
            (format!(r#""{LAUNCHER}" --processStartAndWait Discord.exe --distribution=app"#), None),
            (format!(r#""{LAUNCHER}" --processStartAndWait Discord.exe --distribution app"#), None),
            (format!(r#""{OWN}" --phoenix-relaunch 1234 --distribution=app"#), None),
            // Another process, another program, or something unknown.
            (format!(r#""{OWN}" --phoenix-relaunch 99"#), None),
            (format!(r#""{OWN}" --phoenix-relaunch"#), None),
            (format!(r#""{OWN}" --x --phoenix-relaunch 1234"#), None),
            (format!(r#""{new}" --phoenix-relaunch 1234"#), None),
            (format!(r#""{new}" --phoenix-start-after 1234 C:\x"#), None),
            (format!(r#""{new}" --phoenix-start-after 1234 "{OWN}""#), None),
            (format!(r#""{new}" --phoenix-start-after 1234 "{new}" --more"#), None),
            (format!(r#""{new}" --phoenix-swap-helper 1234"#), None),
            (format!(r#""{LAUNCHER}" --processStart Discord.exe"#), None),
            (format!(r#""{LAUNCHER}" --url -- --processStartAndWait Discord.exe"#), None),
            (format!(r#""{LAUNCHER}" --processStartAndWait Other.exe"#), None),
            (r#""C:\Other\Discord.exe" --processStartAndWait Discord.exe"#.into(), None),
        ] {
            assert_eq!(kind_of(&cmd), expected, "{cmd}");
        }
        assert!(!is_discord(Path::new(&OWN.replace("Discord.exe", "discord_media.exe")), Path::new(OWN)));
    }

    #[test]
    fn nothing_is_a_restart_outside_a_phoenix_folder() {
        let args = ["--phoenix-relaunch", "1234"].map(String::from);
        let exe = Path::new(r"C:\x\Discord.exe");
        assert_eq!(kind(exe, &args, exe, 1234), None);
    }

    #[test]
    fn the_log_gets_no_paths_links_or_tokens() {
        let args = [
            "--phoenix-start-after", "1234", r"C:\Users\test\x", "--token=secret", "--distribution=phoenix", "--SECRET123", "Discord.exe",
            "--process-start-args", "--url discord://secret", "--", "discord://secret", "--secret",
        ];
        assert_eq!(
            shape(&args.map(String::from)),
            "--phoenix-start-after * * --token=* --distribution=phoenix * Discord.exe --process-start-args * -- (2 more)"
        );
    }

    #[test]
    fn the_rest_of_the_line_stays_as_written() {
        let after = |s: &str| String::from_utf16(after_program(&s.encode_utf16().collect::<Vec<_>>())).unwrap();
        assert_eq!(after(r#""C:\a b\x.exe" --a "b\"c"  d"#), r#" --a "b\"c"  d"#);
        assert_eq!(after(r"C:\x.exe -a"), " -a");
        assert_eq!(after(r"C:\x.exe"), "");
        assert_eq!(after(r#""C:\x"#), "");
    }

    #[test]
    fn imports_are_found_by_name() {
        let base = crate::main_image().0;
        unsafe {
            let slot = import_slot(base, "CreateProcessW").expect("std starts processes with it");
            assert_ne!(*slot, 0);
            assert!(import_slot(base, "CreateProcess").is_none(), "only whole names count");
        }
    }
}
