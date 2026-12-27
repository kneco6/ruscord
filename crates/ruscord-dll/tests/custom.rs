//! Custom plugins end to end: cargo builds real DLLs, and Ruscord starts them
//! with a made-up Discord. Discord's own files are not needed.

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

use ruscord::guard::Marker;
use ruscord::host::Host;
use ruscord::plugins::{self, choices::Choices, custom};
use ruscord_scan::locate::FunctionReport;
use ruscord_scan::report::{ScanReport, Status};
use windows_sys::Win32::System::Diagnostics::Debug::{SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{VirtualAlloc, MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE};

/// Where the DLLs are: hello_plugin.dll, and those of `tests/custom-plugins`.
fn built() -> &'static [PathBuf; 2] {
    static BUILT: OnceLock<[PathBuf; 2]> = OnceLock::new();
    BUILT.get_or_init(|| {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        // Not the folder of the build that runs this: that one may be locked.
        let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("custom-plugins");
        for (project, what) in [(here.join("../../examples/hello-plugin"), &[][..]), (here.join("tests/custom-plugins"), &["--examples"])] {
            let mut cargo = Command::new(std::env::var_os("CARGO").unwrap_or("cargo".into()));
            let cargo = cargo.args(["build", "--offline", "--manifest-path"]).arg(project.join("Cargo.toml")).arg("--target-dir").arg(&target).args(what);
            let out = cargo.output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
        [target.join("debug"), target.join("debug").join("examples")]
    })
}

fn home(test: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("ruscord-custom-real-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    home
}

/// Puts a plugin into its folder. The id is the name of the folder.
fn put(home: &Path, id: &str, dll: &Path, needs: &str) -> PathBuf {
    let folder = custom::make_folder(home).unwrap().join(id);
    std::fs::create_dir_all(&folder).unwrap();
    let json = format!(r#"{{ "id": "{id}", "name": "{id}", "description": "x", "author": "x", "needs": [{needs}], "dll": "{id}.dll", "interface": 1 }}"#);
    std::fs::write(folder.join("plugin.json"), json).unwrap();
    let to = folder.join(format!("{id}.dll"));
    std::fs::copy(dll, &to).unwrap();
    to
}

/// Turns on all that are there now.
fn agree(home: &Path) -> Choices {
    let mut choices = Choices::load(home);
    for p in custom::find(home) {
        choices.agree(p).unwrap();
    }
    choices
}

/// Two functions that give 41, and a report that knows them.
fn discord() -> (ScanReport, usize) {
    const SIZE: usize = 32;
    let base = unsafe { VirtualAlloc(std::ptr::null(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) } as usize;
    assert_ne!(base, 0);
    let mut code = [0x90; SIZE];
    code[..5].copy_from_slice(&[0xB8, 41, 0, 0, 0]);
    code[SIZE - 1] = 0xC3;
    let functions = ["test.number", "test.other"].iter().enumerate().map(|(i, name)| {
        unsafe { ((base + i * SIZE) as *mut [u8; SIZE]).write(code) };
        FunctionReport { name: name.to_string(), status: Status::Found, rva: Some((i * SIZE) as u32), size: Some(SIZE as u32), prologue: code.to_vec() }
    });
    let report = ScanReport {
        file: "x".into(),
        file_size: 0,
        version: None,
        text_size: 0,
        pdata_entries: 0,
        anchors: vec![],
        functions: functions.collect(),
        constants: [("test.constant".to_string(), 5)].into(),
    };
    (report, base)
}

fn is_loaded(dll: &Path) -> bool {
    let wide: Vec<u16> = dll.as_os_str().encode_wide().chain([0]).collect();
    !unsafe { GetModuleHandleW(wide.as_ptr()) }.is_null()
}

const PLAY: &str = "RUSCORD_TEST_CUSTOM_HOME";

/// Runs `test` of this program in a process of its own, with this data folder:
/// a process starts plugins only once, and may not live through it.
fn play(test: &str, home: &Path) -> (bool, String) {
    let mut me = Command::new(std::env::current_exe().unwrap());
    let status = me.args(["--exact", test, "--nocapture"]).env(PLAY, home).env("RUSCORD_HOME", home).stdout(Stdio::null()).status().unwrap();
    (status.success(), std::fs::read_to_string(home.join("logs").join("ruscord.log")).unwrap_or_default())
}

fn played() -> Option<PathBuf> {
    std::env::var_os(PLAY).map(PathBuf::from)
}

#[test]
fn each_plugin_starts_or_says_why_not() {
    if let Some(home) = played() {
        return starts(&home);
    }
    let [hello, others] = built();
    let home = home("all");
    let dll = |name: &str| others.join(format!("{name}.dll"));
    let text = home.join("text");
    std::fs::write(&text, "no DLL").unwrap();
    put(&home, "broken", &text, "");
    put(&home, "changed", &dll("hooks"), "");
    put(&home, "fails", &dll("fails"), "");
    put(&home, "hello", &hello.join("hello_plugin.dll"), "");
    put(&home, "hooks", &dll("hooks"), r#""test.number""#);
    put(&home, "lacking", &dll("hooks"), r#""test.gone""#);
    put(&home, "nothing", &dll("nothing"), "");
    put(&home, "panics", &dll("panics"), "");
    let mut choices = agree(&home);
    put(&home, "changed", &dll("fails"), "");
    put(&home, "off", &dll("hooks"), "");
    choices.set("custom:no-such-folder", true).unwrap();
    let (well, log) = play("each_plugin_starts_or_says_why_not", &home);
    assert!(well, "{log}");

    let said = |text: &str| log.lines().any(|l| l.split_once("] ").is_some_and(|(_, l)| l == text));
    let hooks = "before 41, constant 5, test.gone was not found, test.number differs from the scanned file";
    for line in [
        "plugin custom:hello: hello from a custom plugin",
        &format!("plugin custom:hooks: {hooks}"),
        "plugin custom:hooks: from a thread",
        "plugin custom:hooks: the detour panicked: on purpose",
        "plugin custom:hooks: hooks: 1, lines in the log: 3",
        "plugin custom:fails: no luck",
        "plugin custom:panics: panicked: on purpose",
    ] {
        assert!(said(line), "{line}\nis not in\n{log}");
    }
    let _ = std::fs::remove_dir_all(&home);
}

/// In a process of its own.
fn starts(home: &Path) {
    let (report, base) = discord();
    let host = Host { report: &report, base };
    let choices = Choices::load(home);
    let dll = |id: &str| std::path::absolute(custom::folder(home)).unwrap().join(id).join(format!("{id}.dll"));

    assert_eq!(custom::find(home).len(), 9);
    assert!(!is_loaded(&dll("hello")), "to look is not to load");
    assert_eq!(plugins::all_paused(&choices), ["custom:changed"]);
    let started = plugins::start_all(&choices, &host, Marker::plugins(home, "1"), false);
    let error = |id, why: &str| (id, Err(why.to_string()));
    let want = [
        error("custom:broken", "its file is not a DLL for 64-bit Windows"),
        error("custom:fails", "its start gave the error 1"),
        ("custom:hello", Ok(())),
        ("custom:hooks", Ok(())),
        error("custom:lacking", "test.gone was not found"),
        error("custom:nothing", "its DLL has no ruscord_plugin_start"),
        error("custom:panics", "it panicked"),
    ];
    assert_eq!(started, want);
    for (id, result) in &want {
        assert_eq!(plugins::failed(id), result.is_err(), "{id}");
    }
    assert!(!plugins::failed("custom:off"));
    for (id, loaded) in [("hello", true), ("hooks", true), ("off", false), ("changed", false), ("lacking", false)] {
        assert_eq!(is_loaded(&dll(id)), loaded, "{id}");
    }
    assert!(Marker::plugins(home, "1").is_set(), "a crash now would be noticed");

    let call = |n: usize| unsafe { std::mem::transmute::<usize, unsafe extern "C-unwind" fn() -> u32>(base + n * 32)() };
    assert_eq!(call(0), 42, "hooked");
    assert_eq!(call(1), 41);
    assert!(host.get("test.other").is_ok(), "the plugin that failed left nothing behind");
    plugins::process_exit();
}

#[test]
fn a_plugin_that_crashes_is_left_off_next_time() {
    if let Some(home) = played() {
        unsafe { SetErrorMode(SEM_NOGPFAULTERRORBOX | SEM_FAILCRITICALERRORS) };
        ruscord::crash::install(&home, Duration::from_secs(60)).unwrap();
        let marker = || Marker::plugins(&home, "1");
        let after = plugins::after_crash(&marker(), &Marker::category(&home, "1"));
        let (report, base) = discord();
        let started = plugins::start_all(&Choices::load(&home), &Host { report: &report, base }, marker(), after);
        assert!(after && started.is_empty(), "the first time it does not come to this");
        return;
    }
    let home = home("crash");
    put(&home, "crashes", &built()[1].join("crashes.dll"), "");
    agree(&home);
    let test = "a_plugin_that_crashes_is_left_off_next_time";
    let (well, log) = play(test, &home);
    assert!(!well && log.contains("crash: code C0000005"), "{log}");
    assert!(play(test, &home).0, "off for one start");
    assert!(!play(test, &home).0, "and then again as the person chose");
    let _ = std::fs::remove_dir_all(&home);
}
