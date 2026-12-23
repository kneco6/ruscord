//! Writes files on a thread of its own. A flush waits for the disk, up to
//! several frames if something else writes too, and Discord draws nothing
//! while its UI thread waits.

use std::collections::BTreeMap;
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

use crate::log;

struct Job {
    /// For the log.
    what: &'static str,
    contents: Box<dyn FnOnce() -> Vec<u8> + Send>,
}

struct Queue {
    waiting: BTreeMap<PathBuf, Job>,
    writing: bool,
    running: bool,
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue { waiting: BTreeMap::new(), writing: false, running: false });
static CHANGED: Condvar = Condvar::new();

fn queue() -> MutexGuard<'static, Queue> {
    QUEUE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Writes the file soon. Of several for one file only the last is written.
/// `contents` runs on the other thread, so it needs its own copy of all.
pub fn later(file: PathBuf, what: &'static str, contents: impl FnOnce() -> Vec<u8> + Send + 'static) {
    let mut q = queue();
    q.waiting.insert(file, Job { what, contents: Box::new(contents) });
    if !q.running {
        q.running = std::thread::Builder::new().name("ruscord-save".into()).spawn(work).is_ok();
        if !q.running {
            drop(q);
            while next() {}
            return;
        }
    }
    CHANGED.notify_all();
}

fn work() {
    loop {
        if !next() {
            let q = queue();
            drop(CHANGED.wait_while(q, |q| q.waiting.is_empty()).unwrap_or_else(PoisonError::into_inner));
        }
    }
}

/// False if there was nothing to write.
fn next() -> bool {
    let (file, job) = {
        let mut q = queue();
        let Some(next) = q.waiting.pop_first() else { return false };
        q.writing = true;
        next
    };
    let done = catch_unwind(AssertUnwindSafe(|| write(&file, &(job.contents)()).map_err(|e| e.to_string())));
    if let Err(e) = done.unwrap_or(Err("it panicked".into())) {
        log::append(&format!("{} were not saved: {e}", job.what));
    }
    queue().writing = false;
    CHANGED.notify_all();
    true
}

/// Through a second file, so that a crash never leaves half a file.
pub fn write(file: &Path, contents: &[u8]) -> std::io::Result<()> {
    if let Some(home) = file.parent() {
        std::fs::create_dir_all(home)?;
    }
    let new = file.with_extension("json.new");
    let mut out = std::fs::File::create(&new)?;
    out.write_all(contents)?;
    // On the disk before it takes the old one's place, should the power fail.
    out.sync_all()?;
    drop(out);
    std::fs::rename(&new, file).inspect_err(|_| {
        let _ = std::fs::remove_file(&new);
    })
}

/// Waits until all is written.
#[cfg(test)]
pub fn finish() {
    drop(CHANGED.wait_while(queue(), |q| q.writing || !q.waiting.is_empty()).unwrap_or_else(PoisonError::into_inner));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn nobody_waits_and_the_last_one_counts() {
        let home = std::env::temp_dir().join(format!("ruscord-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let (go, wait) = mpsc::channel::<()>();
        later(home.join("a.json"), "test", move || {
            wait.recv().unwrap();
            b"first".to_vec()
        });
        // The first is still not done, or this would never go on.
        later(home.join("b.json"), "test", || panic!("on purpose"));
        for n in 0..3u8 {
            later(home.join("c.json"), "test", move || vec![b'0' + n]);
        }
        go.send(()).unwrap();
        finish();
        let read = |name| std::fs::read(home.join(name)).ok();
        assert_eq!((read("a.json"), read("b.json"), read("c.json")), (Some(b"first".to_vec()), None, Some(b"2".to_vec())));
        std::fs::remove_dir_all(home).unwrap();
    }
}
