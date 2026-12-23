//! The release tool with keys that are locked with a passphrase, as openssl
//! makes them. All keys here are thrown away again.

mod common;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use common::in_console;
use ed25519_compact::{KeyPair, Seed};

const TOOL: &str = env!("CARGO_BIN_EXE_ruscord-release");
const PASS: &str = "throw-away-words-only-for-tests";
const LOCK: [&str; 11] = ["pkcs8", "-topk8", "-v2", "aes-256-cbc", "-scrypt", "-scrypt_N", "16384", "-scrypt_r", "8", "-scrypt_p", "8"];

struct Dir(PathBuf);

impl Dir {
    fn new(test: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("ruscord-locked äž {test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn openssl() -> String {
    std::env::var("ProgramFiles").unwrap() + r"\Git\mingw64\bin\openssl.exe"
}

fn run(program: &str, args: &[&str], stdin: &[u8]) -> Output {
    let mut c = Command::new(program).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    // It may end without reading.
    let _ = c.stdin.take().unwrap().write_all(stdin);
    c.wait_with_output().unwrap()
}

fn all(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr)
}

fn locked(d: &Dir, name: &str, pem: &str) -> PathBuf {
    let (file, open) = (d.0.join(name), d.0.join("open.pem"));
    std::fs::write(&open, pem).unwrap();
    let o = run(&openssl(), &[&LOCK[..], &["-in", open.to_str().unwrap(), "-passout", "stdin", "-out", file.to_str().unwrap()]].concat(), format!("{PASS}\n").as_bytes());
    std::fs::remove_file(open).unwrap();
    assert!(o.status.success(), "{}", all(&o));
    file
}

fn public(file: &Path, stdin: &[u8]) -> Output {
    run(TOOL, &["public", "--key", file.to_str().unwrap(), "--passphrase-stdin"], stdin)
}

fn half(pair: &KeyPair) -> String {
    format!("[{}]", pair.pk.iter().map(|b| format!("0x{b:02x}")).collect::<Vec<_>>().join(", "))
}

#[test]
fn a_locked_key_opens_with_its_passphrase_only() {
    let d = Dir::new("open");
    let pair = KeyPair::from_seed(Seed::new([0x5a; 32]));
    let file = locked(&d, "key.pem", &pair.sk.to_pem());
    assert!(std::fs::read_to_string(&file).unwrap().contains("ENCRYPTED"));
    // Every way in which a shell may pass it on.
    for (before, after) in [("", ""), ("", "\n"), ("", "\r\n"), ("\u{feff}", "\r\n"), ("\u{feff}\u{feff}", "\r\n"), ("", "\r\n\r\n")] {
        let o = public(&file, format!("{before}{PASS}{after}").as_bytes());
        assert!(o.status.success(), "{before:?} {after:?}: {}", all(&o));
        assert_eq!(all(&o).trim(), half(&pair));
    }
    for (stdin, why) in [("wrong-one\n", "wrong"), ("", "no passphrase"), ("\r\n", "no passphrase"), ("pässe\n", "plain letters"), ("p?sse\n", "by hand")] {
        let o = public(&file, stdin.as_bytes());
        assert!(!o.status.success() && all(&o).contains(why), "{stdin:?}: {}", all(&o));
        assert!(stdin.trim().is_empty() || !all(&o).contains(stdin.trim()));
    }
    assert_eq!(std::fs::read_dir(&d.0).unwrap().count(), 1, "nothing is written beside it");
}

/// Such as one that another program has set up for its own openssl.
#[test]
fn settings_for_another_openssl_do_not_matter() {
    let d = Dir::new("settings");
    let (conf, key) = (d.0.join("openssl.cnf"), d.0.join("key.pem"));
    std::fs::write(&conf, "openssl_conf = a\n[a]\nproviders = b\n[b]\nnull = c\n[c]\nactivate = 1\n").unwrap();
    let mut c = Command::new(TOOL).args(["new", "--passphrase-stdin", "--key"]).arg(&key).env("OPENSSL_CONF", &conf).stdin(Stdio::piped()).stderr(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    c.stdin.take().unwrap().write_all(PASS.as_bytes()).unwrap();
    let o = c.wait_with_output().unwrap();
    assert!(o.status.success(), "{}", all(&o));
}

#[test]
fn an_unlocked_key_needs_no_passphrase() {
    let d = Dir::new("plain");
    let (pair, file) = (KeyPair::from_seed(Seed::new([0x5a; 32])), d.0.join("key.pem"));
    std::fs::write(&file, pair.sk.to_pem()).unwrap();
    assert_eq!(all(&public(&file, b"")).trim(), half(&pair));
}

#[test]
fn what_is_locked_must_be_such_a_key() {
    let d = Dir::new("other");
    let ec = run(&openssl(), &["genpkey", "-algorithm", "ec", "-pkeyopt", "ec_paramgen_curve:P-256"], b"");
    let file = locked(&d, "ec.pem", &String::from_utf8(ec.stdout).unwrap());
    let o = public(&file, PASS.as_bytes());
    assert!(!o.status.success() && all(&o).contains("not an Ed25519 key"), "{}", all(&o));
    std::fs::write(&file, "-----BEGIN ENCRYPTED PRIVATE KEY-----\nnothing\n-----END ENCRYPTED PRIVATE KEY-----\n").unwrap();
    let o = public(&file, PASS.as_bytes());
    assert!(!o.status.success() && all(&o).contains("damaged"), "{}", all(&o));
}

#[test]
fn a_locked_key_in_a_repository_is_refused_before_it_asks() {
    let d = Dir::new("repo");
    let file = locked(&d, "key.pem", &KeyPair::from_seed(Seed::new([0x5a; 32])).sk.to_pem());
    std::fs::write(d.0.join(".git"), "").unwrap();
    let o = public(&file, b"");
    assert!(!o.status.success() && all(&o).contains("git repository"), "{}", all(&o));
}

#[test]
fn the_prompt_does_not_show_what_is_typed() {
    let d = Dir::new("prompt");
    let pair = KeyPair::from_seed(Seed::new([0x5a; 32]));
    let file = locked(&d, "key.pem", &pair.sk.to_pem());
    let command = format!("\"{TOOL}\" public --key \"{}\"", file.display());
    let (code, shown) = in_console(&command, &[("Passphrase", PASS)]);
    assert!(code == 0 && shown.contains(&half(&pair)[..40]), "{shown}");
    assert!(!shown.contains(PASS), "{shown}");
    let (code, shown) = in_console(&command, &[("Passphrase", "wrong-one")]);
    assert!(code == 1 && shown.contains("wrong, or") && !shown.contains("wrong-one"), "{shown}");
}

#[test]
fn makes_a_key_that_only_its_passphrase_opens() {
    let d = Dir::new("new");
    let new = |name: &str, stdin: &str| run(TOOL, &["new", "--key", d.0.join(name).to_str().unwrap(), "--passphrase-stdin"], stdin.as_bytes());
    // openssl loses input at some lengths if it also gets the key that way.
    let mut halves = Vec::new();
    for more in 0..12 {
        let (name, pass) = (format!("{more}.pem"), format!("{PASS}{}", "x".repeat(more)));
        let o = new(&name, &format!("{pass}\r\n"));
        assert!(o.status.success() && !all(&o).contains(PASS), "{}", all(&o));
        let file = d.0.join(&name);
        // 0x4000 is the work that each guess costs.
        let info = all(&run(&openssl(), &["asn1parse", "-in", file.to_str().unwrap()], b"")).to_lowercase();
        assert!(info.contains("aes-256-cbc") && info.contains("scrypt") && info.contains(":4000"), "{info}");
        let o = public(&file, pass.as_bytes());
        assert!(o.status.success(), "{more}: {}", all(&o));
        halves.push(all(&o));
    }
    halves.sort();
    halves.dedup();
    assert_eq!(halves.len(), 12);
    let before = std::fs::read(d.0.join("0.pem")).unwrap();
    for (name, stdin, why) in [("0.pem", PASS, "already"), ("short.pem", "only-short", "too short"), ("none/key.pem", PASS, "none")] {
        let o = new(name, stdin);
        assert!(!o.status.success() && all(&o).contains(why), "{}", all(&o));
    }
    assert!(before == std::fs::read(d.0.join("0.pem")).unwrap());
    std::fs::write(d.0.join(".git"), "").unwrap();
    assert!(all(&new("repo.pem", PASS)).contains("git repository"));
    assert_eq!(std::fs::read_dir(&d.0).unwrap().count(), 13, "nothing is left beside them");
}

/// The commands of docs/releasing.md in Windows PowerShell 5.1.
#[test]
fn made_and_opened_in_powershell() {
    let d = Dir::new("powershell");
    let docs = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/releasing.md")).unwrap().replace("\r\n", "\n");
    let block = |from: &str| {
        let text = docs.split(from).nth(1).unwrap_or_else(|| panic!("no {from}")).split("```powershell\n").nth(1).unwrap().split("```").next().unwrap();
        text.replace("$HOME", d.0.to_str().unwrap()).replace(r".\target\release\ruscord-release.exe", &format!("& '{TOOL}'"))
    };
    let run = |script: String, steps: &[(&str, &str)]| {
        let file = d.0.join("run.ps1");
        std::fs::write(&file, format!("\u{feff}$ErrorActionPreference = 'Stop'\n{script}")).unwrap();
        let (_, shown) = in_console(&format!("powershell.exe -NoProfile -ExecutionPolicy Bypass -File \"{}\"", file.display()), steps);
        assert!(!shown.contains("throw-away") && !shown.contains("other-words"), "{shown}");
        shown
    };
    let other = "other-words-for-the-spare";
    let make = block("<!-- make -->");
    let made = run(make.clone(), &[("passphrase", PASS), ("again", PASS), ("passphrase", other), ("again", "something-else-by-mistake")]);
    assert!(made.contains("different"), "{made}");
    let made = run(make.clone(), &[("passphrase", other), ("again", other)]);
    let keys = ["ruscord-key.pem", "ruscord-spare.pem"].map(|n| d.0.join("ruscord-keys").join(n));
    let texts = keys.each_ref().map(|k| std::fs::read_to_string(k).unwrap_or_else(|_| panic!("{made}")));
    assert!(texts.iter().all(|t| t.starts_with("-----BEGIN ENCRYPTED PRIVATE KEY-----")));

    // By hand and passed on it is the same passphrase, also in a console that
    // was switched to UTF-8.
    let shown = run(block("<!-- show -->"), &[("Passphrase", PASS), ("Passphrase", other)]);
    let halves: Vec<_> = keys.iter().zip([PASS, other]).map(|(k, p)| all(&public(k, p.as_bytes()))).collect();
    assert!(halves[0] != halves[1] && halves.iter().all(|h| h.starts_with("[0x") && shown.contains(&h[..60])), "{shown}\n{halves:?}");
    let ask = "$p = [Net.NetworkCredential]::new('', (Read-Host 'Say it' -AsSecureString)).Password\n";
    for encoding in ["", "[Console]::InputEncoding = [Text.Encoding]::UTF8\n", "$OutputEncoding = [Text.Encoding]::UTF8\n"] {
        let shown = run(format!("{ask}{encoding}$p | & '{TOOL}' public --key '{}' --passphrase-stdin", keys[0].display()), &[("Say it", PASS)]);
        assert!(shown.contains(&halves[0][..60]), "{encoding}{shown}");
    }

    // Without the tool.
    let shown = run(block("<!-- plain openssl -->"), &[("pass phrase", PASS)]);
    assert!(shown.contains("BEGIN PUBLIC KEY"), "{shown}");

    // Made again, nothing is replaced.
    let shown = run(make, &[]);
    assert!(shown.contains("already"), "{shown}");
    assert_eq!(texts, keys.each_ref().map(|k| std::fs::read_to_string(k).unwrap()));

    // Without anybody at the keyboard.
    std::fs::remove_dir_all(d.0.join("ruscord-keys")).unwrap();
    std::fs::create_dir(d.0.join("ruscord-keys")).unwrap();
    for (encoding, key) in ["", "[Console]::InputEncoding = [Text.Encoding]::UTF8\n$OutputEncoding = [Text.Encoding]::UTF8\n"].iter().zip(&keys) {
        let shown = run(format!("{ask}{encoding}$key = '{}'\n{}", key.display(), block("<!-- make from a script -->")), &[("Say it", PASS)]);
        let o = public(key, PASS.as_bytes());
        assert!(o.status.success(), "{encoding}{shown}{}", all(&o));
    }
}
