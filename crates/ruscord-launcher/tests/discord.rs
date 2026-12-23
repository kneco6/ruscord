//! Which processes count as a running Discord. Uses renamed copies of the
//! harmless `ruscord-testee`, never Discord.

use std::path::{Path, PathBuf};
use std::time::Duration;

use ruscord_launcher::discord::DiscordRoot;
use ruscord_launcher::inject::spawn_with_dll;
use ruscord_launcher::procs::{is_running, kill};

#[test]
fn running_ignores_updater_and_helpers() {
    let testee = Path::new(env!("CARGO_BIN_EXE_ruscord-testee"));
    let dir = std::env::temp_dir().join(format!("ruscord-it-{}-running", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let start = |name: &str| {
        let exe: PathBuf = dir.join(name);
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::copy(testee, &exe).unwrap();
        spawn_with_dll(&exe, &["20000"], None, &[]).unwrap()
    };
    let others = [start("Discord.exe"), start("Update.exe"), start(r"phoenix-1\Discord Helper.exe"), start(r"other\Discord.exe")];
    let mut clients = [start(r"phoenix-1\Discord.exe"), start(r"app-1\Discord.exe")];
    let root = DiscordRoot::at(&dir).unwrap();
    let all_up = others.iter().chain(&clients).all(|p| is_running(*p));
    let mut found = root.running();
    others.iter().chain(&clients).for_each(|p| kill(*p));
    let after = root.running();
    std::thread::sleep(Duration::from_millis(200));
    let _ = std::fs::remove_dir_all(&dir);

    clients.sort();
    found.sort();
    assert!(all_up);
    assert_eq!(found, clients);
    assert!(after.is_empty());
}
