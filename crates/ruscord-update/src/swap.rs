//! Putting files in the place of others, also of a program that runs.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Tries again for a moment: virus scanners hold new files briefly.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let denied = |e: &io::Error| e.kind() == io::ErrorKind::PermissionDenied;
    for _ in 0..20 {
        match fs::rename(from, to) {
            Err(e) if denied(&e) => std::thread::sleep(Duration::from_millis(25)),
            r => return r,
        }
    }
    fs::rename(from, to)
}

/// Writes `bytes` so that `file` is always either the old or the new one.
pub fn write(file: &Path, bytes: &[u8]) -> io::Result<()> {
    let new = beside(file, "new");
    let write = || {
        let mut f = fs::File::create(&new)?;
        io::Write::write_all(&mut f, bytes)?;
        f.sync_all()
    };
    write().and_then(|_| rename(&new, file)).inspect_err(|_| {
        let _ = fs::remove_file(&new);
    })
}

/// Puts a copy of `from` in the place of `to`. There is a whole `to` at every
/// moment, even if the PC loses power: a missing `ruscord.exe` would leave
/// Discord's shortcuts without a program.
pub fn replace(from: &Path, to: &Path) -> io::Result<()> {
    let (new, old) = (beside(to, "new"), free(to));
    let put = || {
        fs::copy(from, &new)?;
        fs::File::options().write(true).open(&new)?.sync_all()?;
        if to.is_dir() {
            return Err(io::Error::other("a folder is in its place"));
        }
        if !to.exists() {
            return rename(&new, to);
        }
        // Windows does not replace a running program, unless the file has a
        // second name that keeps it alive.
        if fs::hard_link(to, &old).is_ok() {
            return rename(&new, to);
        }
        // No second names on this disk. Then there are two steps.
        rename(to, &old)?;
        rename(&new, to).inspect_err(|_| {
            let _ = rename(&old, to);
        })
    };
    let result = put();
    let _ = fs::remove_file(&new);
    if to.exists() {
        let _ = fs::remove_file(&old);
    }
    result
}

/// Removes the replaced programs in `dir` that no longer run.
pub fn tidy(dir: &Path) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name();
        let ours = name.to_str().and_then(|n| n.rsplit_once(".old")).is_some_and(|(_, n)| n.parse::<u32>().is_ok());
        if ours {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// A name for the old file, not taken by one that still runs.
fn free(file: &Path) -> PathBuf {
    (0u32..).map(|i| beside(file, &format!("old{i}"))).find(|p| !p.exists()).unwrap()
}

fn beside(file: &Path, extension: &str) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".");
    name.push(extension);
    name.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{running, tempdir};

    fn names(dir: &Path) -> Vec<String> {
        let mut n: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        n.sort();
        n
    }

    #[test]
    fn replaces_and_creates() {
        let d = tempdir();
        let (new, file) = (d.path().join("n"), d.path().join("ruscord.dll"));
        fs::write(&new, "one").unwrap();
        replace(&new, &file).unwrap();
        fs::write(&new, "two").unwrap();
        replace(&new, &file).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"two");
        tidy(d.path());
        assert_eq!(names(d.path()), ["n", "ruscord.dll"]);
    }

    #[test]
    fn replaces_a_running_program_again_and_again() {
        let d = tempdir();
        let file = d.path().join("ruscord.exe");
        let mut child = running(&file);
        let new = d.path().join("n");
        for text in ["one", "two", "three"] {
            fs::write(&new, text).unwrap();
            replace(&new, &file).unwrap();
            assert_eq!(fs::read(&file).unwrap(), text.as_bytes());
        }
        assert!(child.runs(), "still runs");
        tidy(d.path());
        assert_eq!(fs::read(&file).unwrap(), b"three");
        drop(child);
        tidy(d.path());
        assert_eq!(names(d.path()), ["n", "ruscord.exe"]);
    }

    #[test]
    fn a_failure_leaves_the_old_file() {
        let d = tempdir();
        let file = d.path().join("ruscord.dll");
        fs::write(&file, "old").unwrap();
        assert!(replace(&d.path().join("missing"), &file).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"old");
        assert_eq!(names(d.path()), ["ruscord.dll"]);
    }
}
