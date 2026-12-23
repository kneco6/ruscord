//! Signs a folder as a release. Runs on the PC of whoever holds the key.

use std::path::PathBuf;
use std::process::ExitCode;

use ruscord_update::github::tag;
use ruscord_update::keys::Keys;
use ruscord_update::locked::{ask, ask_twice, from_stdin, make, wipe};
use ruscord_update::manifest::{Channel, MANIFEST, SIGNATURE};
use ruscord_update::sign::{read_key, Release};
use ruscord_update::Version;

const USAGE: &str = "usage:
  ruscord-release sign <folder> --channel ruscord|plugins --version 1.2.3 --after 1.2.2 --key <file> [--interface <n>] [--new-keys] [--passphrase-stdin]
  ruscord-release public --key <file> [--passphrase-stdin]
  ruscord-release new --key <file> [--passphrase-stdin]

sign      writes manifest.json and manifest.json.sig for all files in the folder
public    shows the public key, for keys.rs
new       makes a key that is locked with a passphrase

--after      the newest version released so far in this channel, 0.0.0 for the first
--key        an Ed25519 key as openssl makes it. If it is locked, the tool asks for
             the passphrase
--interface  of the plugin pack: the interface it needs
--new-keys   this version brings new keys, and is signed with an old one
--passphrase-stdin  takes the passphrase from another program, through a pipe";

#[derive(Default)]
struct Args {
    folder: Option<PathBuf>,
    channel: Option<Channel>,
    version: Option<Version>,
    after: Option<Version>,
    key: Option<PathBuf>,
    interface: Option<u32>,
    new_keys: bool,
    from_stdin: bool,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    match run(&args) {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("ruscord-release: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<String, String> {
    let usage = || USAGE.to_owned();
    let (command, rest) = args.split_first().ok_or_else(usage)?;
    let a = parse(rest)?;
    let passphrase = if a.from_stdin { from_stdin } else { ask };
    let new_passphrase = if a.from_stdin { from_stdin } else { ask_twice };
    match (command.as_str(), a) {
        ("sign", Args { folder: Some(f), channel: Some(channel), version: Some(version), after: Some(after), key: Some(k), interface, new_keys, .. }) => {
            // Before the key is touched. A release from a build without keys
            // could never be followed by another one.
            let keys = Keys::built_in().map_err(|e| format!("{e}; put the two public keys into keys.rs first"))?;
            let mut key = read_key(&k, Some(&f), passphrase)?;
            let m = Release { folder: &f, channel, version, after, interface, keys: &keys, new_keys }.sign(&key);
            wipe(&mut *key);
            let files: Vec<_> = m?.files.iter().map(|f| format!("  {} {:>10}  {}", f.sha256, f.size, f.name)).collect();
            Ok(format!("{}\nsigned. Upload these, {MANIFEST} and {SIGNATURE} to a release with the tag {}", files.join("\n"), tag(channel, version)))
        }
        ("public", Args { folder: None, key: Some(k), .. }) => {
            let mut key = read_key(&k, None, passphrase)?;
            let bytes: Vec<_> = key.public_key().iter().map(|b| format!("0x{b:02x}")).collect();
            wipe(&mut *key);
            Ok(format!("[{}]", bytes.join(", ")))
        }
        ("new", Args { folder: None, key: Some(k), .. }) => {
            make(&k, new_passphrase)?;
            Ok(format!("made {}", k.display()))
        }
        _ => Err(usage()),
    }
}

fn parse(args: &[String]) -> Result<Args, String> {
    let usage = || USAGE.to_owned();
    let mut a = Args::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let value = args.as_slice().first();
        let version = || value.ok_or_else(usage)?.parse::<Version>();
        match arg.as_str() {
            "--channel" => a.channel = Some([Channel::Ruscord, Channel::Plugins].into_iter().find(|c| value.is_some_and(|v| v == c.name())).ok_or_else(usage)?),
            "--version" => a.version = Some(version()?),
            "--after" => a.after = Some(version()?),
            "--key" => a.key = Some(value.ok_or_else(usage)?.into()),
            "--interface" => a.interface = Some(value.and_then(|v| v.parse().ok()).ok_or_else(usage)?),
            "--passphrase-stdin" => {
                a.from_stdin = true;
                continue;
            }
            "--new-keys" => {
                a.new_keys = true;
                continue;
            }
            f if !f.starts_with("--") && a.folder.is_none() => {
                a.folder = Some(f.into());
                continue;
            }
            _ => return Err(usage()),
        }
        args.next();
    }
    Ok(a)
}
