//! Test helper: a harmless process that stands in for Discord's programs.
//! Sleeps argv[1] ms and exits 0; a file `testee.txt` beside it, holding
//! `<ms> <exit code>`, goes first. A file `quit` beside it ends it sooner.
//! With a file `window` beside it, it has a window that is never shown, or
//! with `shown` too, one of no size that counts as shown; closing
//! that writes a file `closed` and ends it with 5. If the file names a program
//! beside it, that is started just before.
//! A shown one is hidden while there is a file `hide`, and then writes `hidden`.
//! A third word names a program beside it to start first, like Discord's
//! launcher does; with `raw` behind it, it hands on `--process-start-args`
//! and tells when it ran, as that does, and with `child` that one starts no other. If there is a folder `seen` beside it, it
//! writes `<pid>.json` there: its arguments, whether ruscord.dll is loaded, and
//! whether it is marked to stay without it.
//! With a file `counts` beside it, it counts its starts like Phoenix, and at the
//! fourth it goes back to the old app and ends.
//! A copy named `ruscord.exe` is the start program instead.

use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

fn main() {
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    let exe = std::env::current_exe().unwrap();
    if exe.file_name().is_some_and(|n| n == "ruscord.exe") {
        if args == ["keep"] {
            ruscord_launcher::start::look_after(&mut ());
        } else {
            let _ = ruscord_launcher::start::run(&std::env::args_os().skip(1).collect::<Vec<_>>());
        }
        return;
    }
    let here = exe.parent().unwrap().to_path_buf();
    // Like Discord's helpers: only for the process that started them.
    if args.first().is_some_and(|a| a == "--phoenix-start-after" || a == "--phoenix-relaunch") && args.get(1) != Some(&parent().to_string()) {
        std::process::exit(2);
    }
    // Before anyone can see that it runs: tests change it for the next one.
    let told = std::fs::read_to_string(here.join("testee.txt")).unwrap_or_default();
    let seen = here.join("seen");
    if seen.is_dir() {
        let name: Vec<u16> = "ruscord.dll\0".encode_utf16().collect();
        let dll = !unsafe { GetModuleHandleW(name.as_ptr()) }.is_null();
        let part = seen.join(format!("{}.part", std::process::id()));
        std::fs::write(&part, serde_json::json!({ "args": args, "dll": dll, "marked": std::env::var_os("RUSCORD_WITHOUT").is_some() }).to_string()).unwrap();
        std::fs::rename(&part, part.with_extension("json")).unwrap();
    }
    if here.join("counts").exists() && !count(here.parent().unwrap()) {
        return;
    }
    let mut told = told.split_whitespace();
    let ms = told.next().or(args.first().map(String::as_str)).and_then(|a| a.parse().ok()).unwrap_or(3000);
    let code = told.next().and_then(|c| c.parse().ok()).unwrap_or(0);
    let program = told.next().filter(|_| args.first().is_none_or(|a| a != "child"));
    if let Some(program) = program {
        let mut c = std::process::Command::new(here.join(program));
        let how = told.next();
        if how == Some("child") {
            c.arg("child");
        }
        if how == Some("raw") {
            c.env("DISCORD_LAUNCHER_INVOKED_AT_MS", now().to_string());
            if let Some(at) = args.iter().position(|a| a == "--process-start-args") {
                std::os::windows::process::CommandExt::raw_arg(&mut c, &args[at + 1]);
            }
        }
        c.spawn().unwrap();
    }
    if here.join("window").exists() {
        std::thread::spawn(hidden_window);
    }
    let began = std::time::Instant::now();
    let left = || std::time::Duration::from_millis(ms).saturating_sub(began.elapsed());
    while !left().is_zero() && !here.join("quit").exists() {
        std::thread::sleep(left().min(std::time::Duration::from_millis(20)));
    }
    std::process::exit(code);
}

fn now() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis()
}

/// False if it was the last attempt.
fn count(root: &std::path::Path) -> bool {
    let file = root.join("phoenix").join("boot-state");
    let old = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    let n = old.map_or(0, |v| v["attempts"].as_u64().unwrap()) + 1;
    let now = now();
    let (attempts, more) = if n < 4 { (n, "") } else { (0, ",\"fell_back_after\":3") };
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, format!(r#"{{"schema":1,"version":"2.0.1","attempts":{attempts},"started_at":{now},"stable":false{more}}}"#)).unwrap();
    if n >= 4 {
        std::fs::write(root.join("launcher_settings.toml"), "distribution = \"app\"\n").unwrap();
    }
    n < 4
}

fn parent() -> u32 {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    unsafe {
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(all, &mut e) != 0;
        while more && e.th32ProcessID != std::process::id() {
            more = Process32NextW(all, &mut e) != 0;
        }
        e.th32ParentProcessID
    }
}

fn hidden_window() {
    let last = std::fs::read_to_string(std::env::current_exe().unwrap().with_file_name("window")).unwrap();
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let shown = if std::env::current_exe().unwrap().with_file_name("shown").exists() { WS_VISIBLE } else { 0 };
    unsafe {
        let name: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let none = std::ptr::null_mut();
        let window = CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, name.as_ptr(), std::ptr::null(), WS_POPUP | shown, 0, 0, 0, 0, none, none, none, std::ptr::null());
        assert!(!window.is_null());
        std::fs::write(std::env::current_exe().unwrap().with_file_name("has-window"), "").unwrap();
        if shown != 0 {
            let handle = window as usize;
            std::thread::spawn(move || {
                let mut is_shown = true;
                loop {
                    let hide = std::env::current_exe().unwrap().with_file_name("hide").exists();
                    if hide == is_shown {
                        is_shown = !hide;
                        ShowWindow(handle as _, if hide { SW_HIDE } else { SW_SHOWNOACTIVATE });
                        if hide {
                            std::fs::write(std::env::current_exe().unwrap().with_file_name("hidden"), "").unwrap();
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            });
        }
        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, none, 0, 0) > 0 {
            if m.message == WM_CLOSE {
                std::fs::write(std::env::current_exe().unwrap().with_file_name("closed"), "").unwrap();
                if !last.is_empty() {
                    std::process::Command::new(std::env::current_exe().unwrap().with_file_name(&last)).spawn().unwrap();
                }
                std::process::exit(5);
            }
        }
    }
}
