//! Helpers shared by the end-to-end tests.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub fn testee() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_ruscord-testee"))
}

pub fn fresh_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("ruscord-it-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub fn wait_for(mut cond: impl FnMut() -> bool, max: Duration) -> bool {
    let t = Instant::now();
    while t.elapsed() < max {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    cond()
}

/// The DLL next to the test binaries. `cargo test` does not build it, so a
/// missing or out-of-date DLL fails here instead of testing old code.
pub fn built_dll() -> PathBuf {
    let dll = testee().parent().unwrap().join("ruscord.dll");
    let hint = "run `cargo build -p ruscord-dll` before `cargo test`";
    let built = std::fs::metadata(&dll).and_then(|m| m.modified()).unwrap_or_else(|_| panic!("{} missing: {hint}", dll.display()));
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let newest = [crates.join("ruscord-dll"), crates.join("ruscord-scan")]
        .iter()
        .flat_map(|c| [c.join("Cargo.toml")].into_iter().chain(std::fs::read_dir(c.join("src")).unwrap().flatten().map(|e| e.path())))
        .filter_map(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
        .max()
        .unwrap();
    assert!(built >= newest, "{} is older than its sources: {hint}", dll.display());
    dll
}
