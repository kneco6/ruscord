//! The release tool as a program, with a throwaway key.

use std::path::Path;
use std::process::{Command, Output};

use ed25519_compact::{KeyPair, Seed};

fn tool(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ruscord-release")).args(args).output().unwrap()
}

fn all(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr)
}

fn with_folder(test: &str, run: impl FnOnce(&Path)) {
    let d = std::env::temp_dir().join(format!("ruscord-release-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    run(&d);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn shows_the_public_key_and_never_the_private_one() {
    with_folder("public", |d| {
        let pair = KeyPair::from_seed(Seed::new([0xa7; 32]));
        let file = d.join("key.pem");
        let pem = pair.sk.to_pem();
        std::fs::write(&file, &pem).unwrap();
        let o = tool(&["public", "--key", file.to_str().unwrap()]);
        assert!(o.status.success(), "{}", all(&o));
        let first = format!("0x{:02x}, 0x{:02x}", pair.pk[0], pair.pk[1]);
        assert!(all(&o).contains(&first), "{}", all(&o));
        for secret in ["0xa7, 0xa7", "a7a7", "167, 167", "p6en", pem.lines().nth(1).unwrap()] {
            assert!(!all(&o).contains(secret));
        }
    });
}

#[test]
fn does_not_sign_with_a_key_that_this_build_does_not_know() {
    with_folder("sign", |d| {
        let key = d.join("key.pem");
        std::fs::write(&key, KeyPair::from_seed(Seed::new([7; 32])).sk.to_pem()).unwrap();
        let release = d.join("release");
        std::fs::create_dir(&release).unwrap();
        for n in ["ruscord.exe", "ruscord.dll"] {
            std::fs::write(release.join(n), n).unwrap();
        }
        let o = tool(&["sign", release.to_str().unwrap(), "--channel", "ruscord", "--version", "1.0.0", "--after", "0.0.0", "--key", key.to_str().unwrap()]);
        assert!(!o.status.success());
        assert!(all(&o).contains("not one of the two"), "{}", all(&o));
        assert_eq!(std::fs::read_dir(&release).unwrap().count(), 2);
    });
}

#[test]
fn wrong_arguments_show_the_usage() {
    for args in [&[][..], &["sign"], &["sign", "x", "--version"], &["sign", "x", "--what", "y"], &["public"]] {
        let o = tool(args);
        assert!(!o.status.success() && all(&o).contains("usage"), "{args:?}: {}", all(&o));
    }
}

#[test]
fn a_version_out_of_range_says_why() {
    let o = tool(&["sign", "x", "--channel", "ruscord", "--version", "1.10000.0", "--after", "1.0.0", "--key", "k"]);
    assert!(!o.status.success() && all(&o).contains("below 10000"), "{}", all(&o));
}
