//! End-to-end: injection and process closing against the harmless test
//! helper `ruscord-testee`. Never touches Discord.

mod common;

use std::path::Path;
use std::time::Duration;

use common::{built_dll, fresh_dir, testee, wait_for};
use ruscord_launcher::inject::spawn_with_dll;
use ruscord_launcher::procs::{close_running, electron_running, is_running, kill};
use ruscord_scan::status::Status;

#[test]
fn injects_dll_into_testee() {
    let dll = built_dll();
    let home = fresh_dir("home");
    let pid = spawn_with_dll(&testee(), &["3000"], Some(&dll), &[("RUSCORD_HOME", home.as_os_str())]).unwrap();
    let log = home.join("logs").join("ruscord.log");
    let ok = wait_for(
        || std::fs::read_to_string(&log).is_ok_and(|t| t.contains(&format!("[ruscord pid={pid}] ruscord: ready"))),
        Duration::from_secs(5),
    );
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    let status = Status::read(&home);
    kill(pid);
    assert!(ok, "log did not show ready for pid {pid}:\n{text}");
    assert!(text.contains("no RUSCORD_REPORT"), "{text}");
    let status = status.expect("no status.json");
    assert_eq!((status.pid, status.loaded, status.category), (pid, true, false));
    assert!(status.reason.unwrap().contains("RUSCORD_REPORT"));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn spawn_without_dll_runs_process() {
    let pid = spawn_with_dll(&testee(), &["200"], None, &[]).unwrap();
    assert!(wait_for(|| !is_running(pid), Duration::from_secs(5)));
}

#[test]
fn spawn_missing_exe_errors() {
    assert!(spawn_with_dll(Path::new("C:/nope/missing.exe"), &[], None, &[]).is_err());
}

#[test]
fn close_running_with_nothing_running_is_zero() {
    assert_eq!(close_running(&fresh_dir("empty")), Ok(0));
}

#[test]
fn close_only_targets_folder() {
    let a = fresh_dir("a");
    let b = fresh_dir("b");
    let (ea, eb) = (a.join("Discord.exe"), b.join("Discord.exe"));
    std::fs::copy(testee(), &ea).unwrap();
    std::fs::copy(testee(), &eb).unwrap();
    let pa = spawn_with_dll(&ea, &["120000"], None, &[]).unwrap();
    let pb = spawn_with_dll(&eb, &["120000"], None, &[]).unwrap();
    assert!(wait_for(|| is_running(pa) && is_running(pb), Duration::from_secs(2)));

    let closed = close_running(&a);
    let a_gone = wait_for(|| !is_running(pa), Duration::from_secs(3));
    let b_alive = is_running(pb);
    kill(pa);
    kill(pb);
    assert_eq!(closed, Ok(1));
    assert!(a_gone, "process in folder a still running");
    assert!(b_alive, "process in folder b was closed too");
    std::thread::sleep(Duration::from_millis(200));
    let _ = std::fs::remove_dir_all(&a);
    let _ = std::fs::remove_dir_all(&b);
}

#[test]
fn electron_running_finds_app_folder_processes_only() {
    // A Discord root: app-* holds the Electron client, phoenix-* the install.
    let root = fresh_dir("eroot");
    let (app, phx) = (root.join("app-1.0.1"), root.join("phoenix-2.0.1"));
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(&phx).unwrap();
    let (ea, ep) = (app.join("Discord.exe"), phx.join("Discord.exe"));
    std::fs::copy(testee(), &ea).unwrap();
    std::fs::copy(testee(), &ep).unwrap();
    let pa = spawn_with_dll(&ea, &["120000"], None, &[]).unwrap();
    let pp = spawn_with_dll(&ep, &["120000"], None, &[]).unwrap();
    assert!(wait_for(|| is_running(pa) && is_running(pp), Duration::from_secs(2)));

    let found = electron_running(&phx);
    kill(pa);
    kill(pp);
    assert_eq!(found, vec![pa]);
    std::thread::sleep(Duration::from_millis(200));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn spawn_works_while_exe_is_locked() {
    // The CLI holds the exe locked from the signature check through the spawn.
    let lock = ruscord_launcher::winver::LockedExe::open(&testee()).unwrap();
    let pid = spawn_with_dll(&testee(), &["200"], None, &[]).unwrap();
    assert!(wait_for(|| !is_running(pid), Duration::from_secs(5)));
    drop(lock);
}

/// `link` → `target` as a directory junction (no admin rights needed).
fn junction(link: &Path, target: &Path) {
    let st = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(st.success(), "mklink /J failed");
}

#[test]
fn close_running_sees_through_junctions() {
    // The same install reached by two paths: started through one, closed
    // through the other, both ways round.
    let base = fresh_dir("junction");
    let (real, link) = (base.join("real"), base.join("link"));
    std::fs::create_dir_all(&real).unwrap();
    std::fs::copy(testee(), real.join("Discord.exe")).unwrap();
    junction(&link, &real);

    let mut results = Vec::new();
    for (start, close) in [(&real, &link), (&link, &real)] {
        let pid = spawn_with_dll(&start.join("Discord.exe"), &["120000"], None, &[]).unwrap();
        assert!(wait_for(|| is_running(pid), Duration::from_secs(2)));
        let closed = close_running(close);
        let gone = wait_for(|| !is_running(pid), Duration::from_secs(3));
        kill(pid);
        results.push((closed, gone));
    }
    std::thread::sleep(Duration::from_millis(200));
    let _ = std::fs::remove_dir(&link);
    let _ = std::fs::remove_dir_all(&base);
    assert_eq!(results, vec![(Ok(1), true), (Ok(1), true)]);
}
