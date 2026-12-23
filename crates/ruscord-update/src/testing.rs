//! Throwaway keys, releases and folders for tests.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ed25519_compact::{KeyPair, Seed};
use serde_json::{json, Value};

use crate::hash::of_reader;
use crate::keys::Keys;

pub fn key(n: u8) -> KeyPair {
    KeyPair::from_seed(Seed::new([n; 32]))
}

/// The updater under test trusts keys 1 and 2.
pub fn keys() -> Keys {
    Keys::new([*key(1).pk, *key(2).pk]).unwrap()
}

/// A manifest for these files, as the release tool would write it.
pub fn manifest(channel: &str, version: &str, files: &[(&str, &[u8])]) -> Value {
    let files: Vec<_> = files
        .iter()
        .map(|(name, bytes)| json!({ "name": name, "size": bytes.len(), "sha256": of_reader(*bytes, u64::MAX).unwrap().1.to_string() }))
        .collect();
    let mut m = json!({ "format": 1, "channel": channel, "version": version, "files": files });
    if channel == "plugins" {
        m["interface"] = 1.into();
    }
    m
}

pub struct TestDir(PathBuf);

static N: AtomicU32 = AtomicU32::new(0);

pub fn tempdir() -> TestDir {
    let n = N.fetch_add(1, Ordering::Relaxed);
    let p = std::env::temp_dir().join(format!("ruscord-update-test-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    TestDir(p)
}

impl TestDir {
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        // Programs that ended a moment ago may still be held.
        for _ in 0..20 {
            if std::fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// What the test server does with one request.
#[derive(Clone)]
pub enum Answer {
    /// Status, extra headers, body.
    Send(u16, String, Vec<u8>),
    /// This text as it is, then the pieces, with a pause before each.
    Slow(String, Vec<Vec<u8>>, Duration),
}

impl Answer {
    pub fn ok(body: impl Into<Vec<u8>>) -> Answer {
        Answer::Send(200, String::new(), body.into())
    }

    pub fn to(url: &str) -> Answer {
        Answer::Send(302, format!("Location: {url}\r\n"), Vec::new())
    }
}

/// Stands for every site: `https://host/path` arrives here as `/host/path`.
#[derive(Clone)]
pub struct Server {
    pub port: u16,
    answers: Arc<Mutex<HashMap<String, Answer>>>,
    /// First lines and headers of all requests.
    seen: Arc<Mutex<Vec<String>>>,
}

impl Server {
    pub fn start() -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = Server { port: listener.local_addr().unwrap().port(), answers: Default::default(), seen: Default::default() };
        let s = server.clone();
        std::thread::spawn(move || {
            for c in listener.incoming().flatten() {
                let s = s.clone();
                std::thread::spawn(move || s.serve(c));
            }
        });
        server
    }

    pub fn set(&self, url: &str, answer: Answer) {
        let path = url.strip_prefix("https:/").unwrap();
        self.answers.lock().unwrap().insert(path.into(), answer);
    }

    /// The requests since the last call.
    pub fn seen(&self) -> Vec<String> {
        std::mem::take(&mut self.seen.lock().unwrap())
    }

    fn serve(&self, mut c: TcpStream) {
        let mut request = Vec::new();
        let mut byte = [0];
        while !request.ends_with(b"\r\n\r\n") && c.read(&mut byte).is_ok_and(|n| n == 1) {
            request.push(byte[0]);
        }
        let request = String::from_utf8_lossy(&request).into_owned();
        let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
        self.seen.lock().unwrap().push(request);
        let answer = self.answers.lock().unwrap().get(&path).cloned();
        // The other side may hang up at any time, and that is fine.
        let _ = match answer.unwrap_or(Answer::Send(404, String::new(), b"no".to_vec())) {
            Answer::Send(status, headers, body) => {
                let head = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n", body.len());
                c.write_all(head.as_bytes()).and_then(|_| c.write_all(&body))
            }
            Answer::Slow(head, pieces, pause) => c.write_all(head.as_bytes()).and_then(|_| {
                pieces.iter().try_for_each(|p| {
                    std::thread::sleep(pause);
                    c.write_all(p)
                })
            }),
        };
    }
}

/// Copies a program that waits to `path`, and runs it from there.
pub fn running(path: &Path) -> Running {
    let system = std::env::var_os("SystemRoot").unwrap();
    std::fs::copy(Path::new(&system).join("System32").join("PING.EXE"), path).unwrap();
    Running(Command::new(path).args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap())
}

/// Writes a signed release into `dir`, with key `n`.
pub fn put(dir: &Path, channel: &str, version: &str, files: &[(&str, &[u8])], n: u8) {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();
    let text = manifest(channel, version, files).to_string();
    std::fs::write(dir.join("manifest.json.sig"), &*key(n).sk.sign(&text, None)).unwrap();
    std::fs::write(dir.join("manifest.json"), text).unwrap();
    for (name, bytes) in files {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
}

/// Ends the program when dropped.
pub struct Running(Child);

impl Running {
    pub fn runs(&mut self) -> bool {
        self.0.try_wait().unwrap().is_none()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
