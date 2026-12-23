//! The start program's lines in `<home>/logs/ruscord.log`, the file that the
//! DLL writes too (and moves away when it gets big).

use std::io::Write;
use std::path::Path;

/// Best effort: a log failure must never stop Discord from starting.
pub fn append(home: &Path, msg: &str) {
    let dir = home.join("logs");
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("ruscord.log")) {
        // In one write, because the DLL may be writing as well.
        let _ = f.write_all(format!("[start pid={}] {msg}\n", std::process::id()).as_bytes());
    }
}
