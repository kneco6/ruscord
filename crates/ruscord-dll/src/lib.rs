//! ruscord.dll: loaded into Discord Phoenix by the Ruscord launcher.
//!
//! `DllMain` only queues an APC on the loading thread. The launcher loads us
//! from an APC on Discord's suspended main thread, so our APC runs right
//! after `LoadLibraryW` returns, outside the loader lock, before Discord's
//! entry point.

pub mod crash;
pub mod guard;
pub mod host;
pub mod log;
pub mod mem;
pub mod plugins;
pub mod restart;
pub mod settings;
pub mod shared;
pub mod status;
pub mod verify;

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use ruscord_scan::report::ScanReport;
use windows_sys::Win32::Foundation::{BOOL, HMODULE, TRUE};
use windows_sys::Win32::System::LibraryLoader::{DisableThreadLibraryCalls, GetModuleFileNameW, GetModuleHandleW};
use windows_sys::Win32::System::SystemServices::{DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH};
use windows_sys::Win32::System::Threading::{GetCurrentThread, QueueUserAPC};

use guard::Marker;
use host::Host;
use plugins::choices::Choices;
use settings::model::AboutInfo;
use settings::plan::{self, CategoryPlan};
use settings::ui;
use status::Start;

/// For tests and diagnostics: the DLL's version as a C string.
#[no_mangle]
pub extern "C" fn ruscord_version() -> *const u8 {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr()
}

#[no_mangle]
#[allow(non_snake_case)]
pub extern "system" fn DllMain(module: HMODULE, reason: u32, _reserved: *mut c_void) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        unsafe {
            DisableThreadLibraryCalls(module);
            QueueUserAPC(Some(init_apc), GetCurrentThread(), 0);
        }
    }
    if reason == DLL_PROCESS_DETACH {
        ui::process_exit();
        plugins::process_exit();
    }
    TRUE
}

unsafe extern "system" fn init_apc(_: usize) {
    // First, because an update found at start restarts Discord very early.
    if std::panic::catch_unwind(keep_through_restarts).is_err() {
        log::append("restarts: failed inside");
    }
    let start = std::panic::catch_unwind(init).unwrap_or_else(|_| {
        log::append("init panicked; Ruscord is inactive for this run");
        Start { discord: None, loaded: false, category: Err("init panicked".into()) }
    });
    let ready = start.loaded;
    let _ = std::panic::catch_unwind(|| status::write(start));
    if ready {
        log::append("ruscord: ready");
    }
}

fn keep_through_restarts() {
    let setup = restart::Setup {
        discord: exe_path().into(),
        ruscord: own_path().with_file_name("ruscord.exe"),
        home: log::home(),
    };
    // SAFETY: this runs before Discord's entry point, and Ruscord is never
    // unloaded.
    if let Err(e) = unsafe { restart::install(setup) } {
        log::append(&format!("restarts: Ruscord will be gone after one: {e}"));
    }
}

fn init() -> Start {
    let (base, size) = main_image();
    log::append(&format!(
        "loaded v{} into {} (base {:#x}, size {:#x})",
        env!("CARGO_PKG_VERSION"),
        exe_path(),
        base as usize,
        size
    ));
    // After the first line, which may start a new file.
    if let Err(e) = crash::install(&log::home(), crash::SURVIVED) {
        log::append(&format!("no crash log: {e}"));
    }

    let mut start = Start { discord: None, loaded: true, category: Err("no RUSCORD_REPORT".into()) };
    match std::env::var_os("RUSCORD_REPORT") {
        None => log::append("no RUSCORD_REPORT; skipping anchor check"),
        Some(path) => match std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| {
            serde_json::from_slice::<ScanReport>(&b).map_err(|e| e.to_string())
        }) {
            Err(e) => {
                log::append(&format!("could not read report: {e}"));
                start.category = Err(format!("could not read report: {e}"));
            }
            Ok(report) => {
                log::append(&format!("report for {}", report.version.as_deref().unwrap_or("unknown build")));
                // Each anchor range is bounds-checked against SizeOfImage and
                // read only if its pages are committed and readable.
                let read = |rva: u32, len: usize| {
                    let end = (rva as usize).checked_add(len)?;
                    (end <= size).then_some(())?;
                    mem::read_live(base as usize + rva as usize, len)
                };
                let anchors = verify::verify(read, &report);
                for (name, check) in &anchors {
                    log::append(&format!("anchor {name}: {check:?}"));
                }
                let host = Host { report: &report, base: base as usize };
                let home = log::home();
                let build = report.version.as_deref().unwrap_or("unknown");
                let marker = Marker::plugins(&home, build);
                let after_crash = plugins::after_crash(&marker, &Marker::category(&home, build));
                start.category = settings_category(&host, anchors, &home, build, after_crash);
                start_plugins(&host, &home, marker, after_crash);
                start.discord = report.version.clone();
            }
        },
    }
    start
}

/// Puts the RUSCORD category into Discord's settings, or logs why not.
fn settings_category(host: &Host, anchors: Vec<(String, verify::AnchorCheck)>, home: &Path, build: &str, after_crash: bool) -> Result<(), String> {
    let marker = Marker::category(home, build);
    let plan = plan::decide(&host.report.functions, !marker.is_set());
    log::append(&format!("settings category: {plan:?}"));
    if let CategoryPlan::Off(why) = plan {
        return Err(why);
    }
    let info = AboutInfo {
        ruscord: env!("CARGO_PKG_VERSION").into(),
        discord: host.report.version.clone(),
        anchors,
        log: home.join("logs").join("ruscord.log"),
    };
    // SAFETY: this runs before Discord's entry point, and every function is
    // checked against the report before it is used.
    let armed = unsafe { ui::arm(&plan, host, &info, home, marker, after_crash) };
    match &armed {
        Ok(()) => log::append("settings category: installed"),
        Err(e) => log::append(&format!("settings category: off: {e}")),
    }
    armed
}

fn start_plugins(host: &Host, home: &Path, marker: Marker, after_crash: bool) {
    if after_crash {
        log::append("plugins: left off for this run, because Discord crashed in the last one");
    }
    let choices = Choices::load(home);
    for id in plugins::all_paused(&choices) {
        let what = if plugins::custom::is_id(id) { "file" } else { "internet warning" };
        log::append(&format!("plugin {id}: paused: its {what} changed, so it waits to be turned on again"));
    }
    for (id, result) in plugins::start_all(&choices, host, marker, after_crash) {
        match result {
            Ok(()) => log::append(&format!("plugin {id}: started")),
            Err(e) => log::append(&format!("plugin {id}: not started: {e}")),
        }
    }
}

/// Base address and SizeOfImage of the process's main exe, read from its
/// in-memory PE header.
fn main_image() -> (*const u8, usize) {
    unsafe {
        let base = GetModuleHandleW(std::ptr::null()) as *const u8;
        let e_lfanew = (base.add(0x3C) as *const u32).read_unaligned() as usize;
        let opt = base.add(e_lfanew + 24);
        let size = (opt.add(56) as *const u32).read_unaligned() as usize;
        (base, size)
    }
}

fn exe_path() -> String {
    module_path(std::ptr::null_mut())
}

/// Where ruscord.dll was loaded from.
fn own_path() -> PathBuf {
    let name: Vec<u16> = "ruscord.dll\0".encode_utf16().collect();
    module_path(unsafe { GetModuleHandleW(name.as_ptr()) }).into()
}

fn module_path(module: HMODULE) -> String {
    let mut buf = [0u16; 1024];
    let n = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) };
    String::from_utf16_lossy(&buf[..n as usize])
}
