//! `ruscord-cli [--safe] [--allow-unsigned] [--scan-only] <install folder or exe>`

use std::process::ExitCode;

use ruscord_launcher::cache::{cached_report, home};
use ruscord_launcher::cli::{check_electron, check_signature, choose_dll, parse_args, Exit};
use ruscord_launcher::guard;
use ruscord_launcher::inject::spawn_with_dll;
use ruscord_launcher::install::resolve;
use ruscord_launcher::procs::{close_running, electron_running};
use ruscord_launcher::winver::{file_version, signer, LockedExe};
use ruscord_scan::report::Status;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ruscord-cli: {}", e.message);
            ExitCode::from(e.code)
        }
    }
}

fn run() -> Result<(), Exit> {
    let args = parse_args(std::env::args_os().skip(1))?;
    let install = resolve(&args.target).map_err(|e| Exit::new(2, e))?;
    // Held until Discord is started: the exe that runs is the exe checked.
    let exe = LockedExe::open(&install.exe).map_err(|e| Exit::new(2, e))?;
    let version = file_version(&install.exe);
    println!("Discord: {} ({})", install.exe.display(), version.as_deref().unwrap_or("unknown version"));

    check_signature(&install.exe, signer(&exe).as_deref(), args.allow_unsigned)?;
    let (report_path, report) = cached_report(&install.exe, version).map_err(|e| Exit::new(2, e))?;
    for a in &report.anchors {
        let s = match a.status {
            Status::Found => "found",
            Status::Missing => "missing",
            Status::Ambiguous => "ambiguous",
        };
        println!("  {s:<9} {}", a.name);
    }
    if args.scan_only {
        return Ok(());
    }

    let dll = std::env::current_exe()
        .map_err(|e| Exit::new(2, e.to_string()))?
        .with_file_name("ruscord.dll");
    let (dll, note) = choose_dll(args.safe, &dll, dll.is_file(), &report)?;
    if let Some(n) = note {
        println!("{n}");
    }

    if let Some(root) = install.dir.parent() {
        check_electron(&electron_running(&install.dir), root)?;
    }
    let markers = guard::of_running(&home());
    let closed = close_running(&install.dir).map_err(|e| Exit::new(5, e))?;
    if closed > 0 {
        for m in markers {
            guard::forget(&m);
        }
        println!("closed {closed} running Discord process(es) from {}", install.dir.display());
    }
    let pid = spawn_with_dll(&install.exe, &[], dll.as_deref(), &[("RUSCORD_REPORT", report_path.as_os_str())])
        .map_err(|e| Exit::new(2, e))?;
    println!("started Discord (pid {pid}){}", if dll.is_some() { " with Ruscord" } else { "" });
    println!("log: {}", home().join("logs").join("ruscord.log").display());
    drop(exe);
    Ok(())
}
