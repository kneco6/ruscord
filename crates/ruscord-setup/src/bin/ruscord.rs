//! `ruscord start [--autostart] -- <Discord's arguments>`: what Discord's
//! shortcuts, autostart entry and links run once Ruscord is installed.
//! `ruscord restart …`: from ruscord.dll, when Discord restarts itself.
//! `ruscord restart-now …`: from ruscord.dll, when the person clicks Restart.
//! `ruscord keep`: runs in the background from sign-in on. Looks after
//! Discord's entries, brings back a Discord that was opened past them, and
//! looks for updates while one runs.
//!
//! Here and not in the launcher crate, because it needs the takeover too.
#![windows_subsystem = "windows"]

use ruscord_launcher::hook::KEEP;
use ruscord_launcher::start;
use ruscord_setup::run::Beside;
use ruscord_setup::steps::Target;

include!("../system_dlls.rs");

fn main() -> std::process::ExitCode {
    only_system_dlls();
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let mut beside = Beside::new(Target::real(), &args);
    beside.set_up_updates();
    if args.first().is_some_and(|a| a == KEEP) {
        start::look_after(&mut beside);
        beside.finish();
        return std::process::ExitCode::SUCCESS;
    }
    beside.bring_keeper();
    start::run_with(&args, &mut beside)
}
