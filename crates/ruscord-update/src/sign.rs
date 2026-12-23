//! Making and signing a release, for the release tool.
//!
//! The key is made with `openssl genpkey -algorithm ed25519 -out <file>`. It
//! is read here and nowhere else, and no message contains any of it. It may be
//! locked with a passphrase, see `locked`.

use std::fs;
use std::path::Path;

use ed25519_compact::SecretKey;

use crate::hash;
use crate::keys::Keys;
use crate::locked::{is_locked, unlock, Secret};
use crate::manifest::{Channel, File, Manifest, Signed, FORMAT, MANIFEST, MAX_FILE, SIGNATURE};
use crate::swap;
use crate::version::Version;

/// Reads the private key for a release in `release`. Refuses one that is about to be published: in the
/// release folder, or anywhere in a git repository. `passphrase` is only asked
/// if the key is locked.
pub fn read_key(file: &Path, release: Option<&Path>, passphrase: impl FnOnce() -> Result<Secret, String>) -> Result<SecretKey, String> {
    let at = |e: std::io::Error| format!("{}: {e}", file.display());
    let real = fs::canonicalize(file).map_err(at)?;
    let release = release.map(|r| fs::canonicalize(r).map_err(|e| format!("{}: {e}", r.display()))).transpose()?;
    if release.is_some_and(|r| real.starts_with(r)) {
        return Err("the key is in the release folder; keep it far from anything that gets published".into());
    }
    outside_repositories(&real)?;
    let mut text = Secret::from(fs::read(&real).map_err(at)?);
    if is_locked(text.text()) {
        text = unlock(file, &passphrase()?)?;
    }
    SecretKey::from_pem(text.text()).map_err(|_| format!("{} is not an Ed25519 key as openssl makes it", file.display()))
}

/// `key` is its full path.
pub(crate) fn outside_repositories(key: &Path) -> Result<(), String> {
    match key.ancestors().find(|d| d.join(".git").exists()) {
        Some(repo) => Err(format!("the key is in the git repository {}; keep it outside", repo.display())),
        None => Ok(()),
    }
}

/// What to sign, and with which keys the result must be good.
pub struct Release<'a> {
    pub folder: &'a Path,
    pub channel: Channel,
    pub version: Version,
    /// The newest version released so far, `NONE` for the first.
    pub after: Version,
    /// Of the plugin pack.
    pub interface: Option<u32>,
    /// The keys that this version trusts.
    pub keys: &'a Keys,
    /// This version brings new keys, and is signed with one of the old ones.
    pub new_keys: bool,
}

impl Release<'_> {
    /// Writes `manifest.json` and `manifest.json.sig` for all files of the
    /// folder.
    pub fn sign(&self, key: &SecretKey) -> Result<Manifest, String> {
        let at = |p: &Path| { let p = p.display().to_string(); move |e: std::io::Error| format!("{p}: {e}") };
        if self.keys.contain(&key.public_key()) == self.new_keys {
            return Err(match self.new_keys {
                true => "the key is one of the new ones; installed versions only trust the old ones".into(),
                false => "the key is not one of the two in this build, so nobody could use the release".into(),
            });
        }
        self.version.may_follow(self.after).map_err(|e| format!("updaters would refuse this version: {e}"))?;
        let outputs = [MANIFEST, SIGNATURE].map(|n| self.folder.join(n));
        // If this fails, no signature of an earlier try is left to be published.
        for old in outputs.iter().filter(|p| p.exists()) {
            fs::remove_file(old).map_err(at(old))?;
        }
        let mut files = Vec::new();
        for e in fs::read_dir(self.folder).map_err(at(self.folder))? {
            let path = e.map_err(at(self.folder))?.path();
            if !path.is_file() {
                return Err(format!("{} is not a file; a release has no folders", path.display()));
            }
            let (size, sha256) = hash::of_file(&path, MAX_FILE).map_err(|e| e.to_string())?;
            files.push(File { name: path.file_name().unwrap_or_default().to_string_lossy().into(), size, sha256 });
        }
        files.sort_by(|a, b| a.name.cmp(&b.name));
        let manifest = Manifest { format: FORMAT, channel: self.channel, version: self.version, interface: self.interface, files, info: Default::default() };
        manifest.check().map_err(|e| e.to_string())?;
        let text = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
        let signature = key.sign(&text, None).to_vec();
        if !self.new_keys {
            Signed::open(self.keys, self.channel, text.clone(), signature.clone()).map_err(|e| e.to_string())?;
        }
        for (path, bytes) in outputs.iter().zip([text, signature]) {
            swap::write(path, &bytes).map_err(at(path))?;
        }
        Ok(manifest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{key, keys, tempdir, TestDir};

    fn folder(files: &[(&str, &str)]) -> TestDir {
        let d = tempdir();
        for (name, text) in files {
            fs::write(d.path().join(name), text).unwrap();
        }
        d
    }

    fn release<'a>(d: &'a TestDir, keys: &'a Keys) -> Release<'a> {
        Release { folder: d.path(), channel: Channel::Ruscord, version: Version(1, 2, 3), after: Version(1, 2, 2), interface: None, keys, new_keys: false }
    }

    const FILES: &[(&str, &str)] = &[("ruscord.exe", "exe"), ("ruscord.dll", "dll"), ("RuscordInstaller.exe", "installer")];

    #[test]
    fn what_it_signs_the_updater_opens() {
        let (d, k) = (folder(FILES), keys());
        // Twice: the files of the first time are not part of the release.
        for by in [1, 2] {
            let m = release(&d, &k).sign(&key(by).sk).unwrap();
            let names: Vec<_> = m.files.iter().map(|f| f.name.as_str()).collect();
            assert_eq!(names, ["RuscordInstaller.exe", "ruscord.dll", "ruscord.exe"]);
            let read = |n| fs::read(d.path().join(n)).unwrap();
            let signed = Signed::open(&k, Channel::Ruscord, read(MANIFEST), read(SIGNATURE)).unwrap();
            assert_eq!(*signed.manifest(), m);
        }
    }

    #[test]
    fn a_release_nobody_could_use_is_not_signed() {
        let k = keys();
        let nothing_written = |d: &TestDir| assert!(!d.path().join(MANIFEST).exists() && !d.path().join(SIGNATURE).exists());
        let d = folder(&FILES[..1]);
        assert!(release(&d, &k).sign(&key(1).sk).unwrap_err().contains("ruscord.dll"));
        nothing_written(&d);
        let d = folder(FILES);
        fs::write(d.path().join("empty.txt"), "").unwrap();
        assert!(release(&d, &k).sign(&key(1).sk).unwrap_err().contains("empty.txt"));
        nothing_written(&d);
        let d = folder(FILES);
        fs::create_dir(d.path().join("sub")).unwrap();
        assert!(release(&d, &k).sign(&key(1).sk).unwrap_err().contains("sub"));
        nothing_written(&d);
        let d = folder(FILES);
        assert!(Release { version: Version::NONE, ..release(&d, &k) }.sign(&key(1).sk).is_err());
        assert!(Release { interface: Some(1), ..release(&d, &k) }.sign(&key(1).sk).is_err());
        nothing_written(&d);
    }

    #[test]
    fn a_version_that_updaters_refuse_is_not_signed() {
        let (d, k) = (folder(FILES), keys());
        for (version, after) in [((1, 2, 2), (1, 2, 2)), ((1, 2, 1), (1, 2, 2)), ((3, 0, 0), (1, 2, 2))] {
            let v = |(a, b, c)| Version(a, b, c);
            let e = Release { version: v(version), after: v(after), ..release(&d, &k) }.sign(&key(1).sk).unwrap_err();
            assert!(e.contains(&v(version).to_string()), "{e}");
            assert!(!d.path().join(MANIFEST).exists());
        }
    }

    #[test]
    fn a_strange_key_only_on_purpose() {
        let (d, k) = (folder(FILES), keys());
        assert!(release(&d, &k).sign(&key(3).sk).unwrap_err().contains("key"));
        let r = Release { new_keys: true, ..release(&d, &k) };
        assert!(r.sign(&key(3).sk).is_ok());
        // Then it must be an old one, not by mistake a new one.
        assert!(r.sign(&key(1).sk).is_err());
    }

    #[test]
    fn reads_openssl_keys() {
        let (d, release) = (tempdir(), tempdir());
        let file = d.path().join("key.pem");
        fs::write(&file, key(1).sk.to_pem()).unwrap();
        assert!(*read_key(&file, Some(release.path()), || panic!("it is not locked")).unwrap() == *key(1).sk);
        // As openssl writes it, with the line ends of Windows.
        let openssl = "-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEIAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEB\n-----END PRIVATE KEY-----\n";
        fs::write(&file, openssl.replace('\n', "\r\n")).unwrap();
        assert!(*read_key(&file, Some(release.path()), || panic!("it is not locked")).unwrap() == *key(1).sk);
    }

    #[test]
    fn errors_do_not_show_the_key() {
        let (d, release) = (tempdir(), tempdir());
        let file = d.path().join("key.pem");
        assert!(read_key(&file, Some(release.path()), || panic!("it is not locked")).is_err());
        for text in ["SECRET", "-----BEGIN PRIVATE KEY-----\nSECRET\n-----END PRIVATE KEY-----"] {
            fs::write(&file, text).unwrap();
            let e = read_key(&file, Some(release.path()), || panic!("it is not locked")).unwrap_err();
            assert!(!e.contains("SECRET") && e.contains("key.pem"), "{e}");
        }
    }

    #[test]
    fn a_key_about_to_be_published_is_refused() {
        let d = tempdir();
        let release = d.path().join("release");
        let inside = release.join("a");
        fs::create_dir_all(&inside).unwrap();
        fs::write(inside.join("key.pem"), key(1).sk.to_pem()).unwrap();
        // Also by another spelling of the same folder.
        for r in [release.clone(), inside.join("..")] {
            assert!(read_key(&inside.join("key.pem"), Some(&r), || panic!("it is not locked")).unwrap_err().contains("release"));
        }
        let repo = d.path().join("repo");
        fs::create_dir_all(repo.join("sub")).unwrap();
        fs::write(repo.join("sub/key.pem"), key(1).sk.to_pem()).unwrap();
        assert!(read_key(&repo.join("sub/key.pem"), Some(&release), || panic!("it is not locked")).is_ok());
        // A worktree has a file there, not a folder.
        fs::write(repo.join(".git"), "").unwrap();
        assert!(read_key(&repo.join("sub/key.pem"), Some(&release), || panic!("it is not locked")).unwrap_err().contains("git"));
    }
}
