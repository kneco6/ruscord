//! What a release consists of. Nothing in a manifest is looked at before its
//! signature was checked.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{refused, Error};
use crate::hash::Sha256;
use crate::keys::Keys;
use crate::version::Version;

pub const MANIFEST: &str = "manifest.json";
pub const SIGNATURE: &str = "manifest.json.sig";
pub const FORMAT: u32 = 1;

pub const MAX_MANIFEST: u64 = 64 << 10;
pub const MAX_FILES: usize = 16;
pub const MAX_FILE: u64 = 64 << 20;
pub const MAX_TOTAL: u64 = 128 << 20;

/// The two things that are updated, each with its own versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    /// `ruscord.exe` and what belongs to it. Only after the person agreed.
    Ruscord,
    /// The plugin pack. Updates by itself.
    Plugins,
}

impl Channel {
    pub fn name(self) -> &'static str {
        match self {
            Channel::Ruscord => "ruscord",
            Channel::Plugins => "plugins",
        }
    }

    /// Files a release of this channel cannot be without.
    pub fn needs(self) -> &'static [&'static str] {
        match self {
            Channel::Ruscord => &["ruscord.exe", "ruscord.dll"],
            Channel::Plugins => &[PLUGIN_PACK],
        }
    }
}

pub const PLUGIN_PACK: &str = "ruscord-plugins.dll";

/// A field this version does not know refuses the whole manifest, because it
/// may be a condition. What an older version may safely miss goes into `info`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: u32,
    pub channel: Channel,
    pub version: Version,
    /// For the plugin pack: the version of the interface it talks to Ruscord
    /// through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<u32>,
    pub files: Vec<File>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub info: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct File {
    pub name: String,
    pub size: u64,
    pub sha256: Sha256,
}

impl Manifest {
    /// Everything that can be wrong with a manifest by itself.
    pub fn check(&self) -> Result<(), Error> {
        if self.format != FORMAT {
            return refused(format!("manifest format {}", self.format));
        }
        if self.interface.is_some() != (self.channel == Channel::Plugins) {
            return refused("an interface belongs to the plugin pack, and only to it");
        }
        if self.files.len() > MAX_FILES {
            return refused(format!("{} files", self.files.len()));
        }
        let mut names = Vec::new();
        for f in &self.files {
            check_name(&f.name)?;
            let name = f.name.to_ascii_lowercase();
            if names.contains(&name) {
                return refused(format!("{} is there twice", f.name));
            }
            names.push(name);
            if f.size == 0 || f.size > MAX_FILE {
                return refused(format!("{} has {} bytes", f.name, f.size));
            }
        }
        // No overflow: few files, each with a limit.
        let total: u64 = self.files.iter().map(|f| f.size).sum();
        if total > MAX_TOTAL {
            return refused(format!("{total} bytes together"));
        }
        match self.channel.needs().iter().find(|n| !self.files.iter().any(|f| f.name == **n)) {
            Some(missing) => refused(format!("{missing} is missing")),
            None => Ok(()),
        }
    }
}

/// A manifest whose signature was checked.
#[derive(Debug, Clone)]
pub struct Signed {
    manifest: Manifest,
    text: Vec<u8>,
    signature: Vec<u8>,
}

impl Signed {
    pub fn open(keys: &Keys, channel: Channel, text: Vec<u8>, signature: Vec<u8>) -> Result<Signed, Error> {
        if text.len() as u64 > MAX_MANIFEST {
            return refused("the manifest is too big");
        }
        keys.check(&text, &signature)?;
        let manifest: Manifest = serde_json::from_slice(&text).map_err(|e| Error::Refused(format!("manifest: {e}")))?;
        if manifest.channel != channel {
            return refused(format!("a release of {}, not of {}", manifest.channel.name(), channel.name()));
        }
        manifest.check()?;
        Ok(Signed { manifest, text, signature })
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// As it was signed, to keep beside the files.
    pub fn text(&self) -> &[u8] {
        &self.text
    }

    pub fn signature(&self) -> &[u8] {
        &self.signature
    }
}

/// A plain file name that means the same file on every Windows: no folders,
/// no streams (`a:b`), no devices (`con`), and none that Windows would shorten.
pub fn check_name(name: &str) -> Result<(), Error> {
    let lower = name.to_ascii_lowercase();
    let stem = lower.split('.').next().unwrap_or_default();
    let numbered = |p: &str| stem.strip_prefix(p).is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit());
    let device = matches!(stem, "con" | "prn" | "aux" | "nul") || numbered("com") || numbered("lpt");
    let plain = name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    let ours = lower == MANIFEST || lower == SIGNATURE;
    if name.is_empty() || name.len() > 64 || !plain || name.starts_with('.') || name.ends_with('.') || device || ours {
        return refused(format!("the file name {name:?}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{key, keys, manifest};
    use serde_json::json;

    const FILES: &[(&str, &[u8])] = &[("ruscord.exe", b"exe"), ("ruscord.dll", b"dll")];

    fn open(channel: Channel, m: &Value) -> Result<Signed, Error> {
        let text = serde_json::to_vec(m).unwrap();
        let sig = key(1).sk.sign(&text, None).to_vec();
        Signed::open(&keys(), channel, text, sig)
    }

    fn why(m: &Value) -> String {
        match open(Channel::Ruscord, m) {
            Err(Error::Refused(why)) => why,
            r => panic!("{m}: {r:?}"),
        }
    }

    #[test]
    fn a_signed_manifest_opens() {
        let m = open(Channel::Ruscord, &manifest("ruscord", "1.2.3", FILES)).unwrap();
        assert_eq!(m.manifest().version, Version(1, 2, 3));
        assert_eq!((m.manifest().files[1].name.as_str(), m.manifest().files[1].size), ("ruscord.dll", 3));
        let m = open(Channel::Plugins, &manifest("plugins", "7.0.0", &[(PLUGIN_PACK, b"x")])).unwrap();
        assert_eq!(m.manifest().interface, Some(1));
    }

    #[test]
    fn the_signature_comes_before_the_text() {
        // The text is not even JSON, but what is wrong is the signature.
        let e = Signed::open(&keys(), Channel::Ruscord, b"{".to_vec(), vec![0; 64]).unwrap_err();
        assert!(e.to_string().contains("signature"), "{e}");
    }

    #[test]
    fn a_pack_is_not_an_update_of_ruscord() {
        let e = open(Channel::Ruscord, &manifest("plugins", "9.0.0", &[(PLUGIN_PACK, b"x")])).unwrap_err();
        assert!(e.to_string().contains("plugins"), "{e}");
        assert!(open(Channel::Plugins, &manifest("ruscord", "9.0.0", FILES)).is_err());
    }

    #[test]
    fn unknown_fields_are_refused_except_in_info() {
        let ok = manifest("ruscord", "1.0.0", FILES);
        let mut m = ok.clone();
        m["info"] = json!({ "built": "today", "anything": [1] });
        assert!(open(Channel::Ruscord, &m).is_ok());
        let mut m = ok.clone();
        m["only_after"] = "2.0.0".into();
        assert!(why(&m).contains("only_after"));
        let mut m = ok.clone();
        m["files"][0]["run"] = true.into();
        assert!(why(&m).contains("run"));
        let mut m = ok.clone();
        m["format"] = 2.into();
        assert!(why(&m).contains("format"));
    }

    #[test]
    fn a_field_given_twice_is_refused() {
        let text = serde_json::to_string(&manifest("ruscord", "1.0.0", FILES)).unwrap().replacen('{', r#"{"version":"9.0.0","#, 1);
        let sig = key(1).sk.sign(&text, None).to_vec();
        let e = Signed::open(&keys(), Channel::Ruscord, text.into_bytes(), sig).unwrap_err();
        assert!(e.to_string().contains("version"), "{e}");
    }

    #[test]
    fn sizes_have_limits() {
        let ok = manifest("ruscord", "1.0.0", FILES);
        for size in [json!(0), json!(-1), json!(1.5), json!(MAX_FILE + 1), json!(u64::MAX)] {
            let mut m = ok.clone();
            m["files"][0]["size"] = size;
            why(&m);
        }
        let mut m = ok.clone();
        m["files"][0]["size"] = MAX_FILE.into();
        assert!(open(Channel::Ruscord, &m).is_ok());
        for i in 0..2 {
            m["files"].as_array_mut().unwrap().push(json!({ "name": format!("{i}.dll"), "size": MAX_FILE, "sha256": "0".repeat(64) }));
        }
        assert!(why(&m).contains("together"));
        let many: Vec<_> = (0..=MAX_FILES).map(|i| format!("{i}.dll")).collect();
        let mut files = FILES.to_vec();
        files.extend(many.iter().map(|n| (n.as_str(), &b"x"[..])));
        assert!(why(&manifest("ruscord", "1.0.0", &files)).contains("files"));
        let big = vec![b' '; MAX_MANIFEST as usize + 1];
        let sig = key(1).sk.sign(&big, None).to_vec();
        assert!(Signed::open(&keys(), Channel::Ruscord, big, sig).is_err());
    }

    #[test]
    fn needed_files_must_be_there_once() {
        assert!(why(&manifest("ruscord", "1.0.0", &FILES[..1])).contains("ruscord.dll"));
        let twice = [FILES[0], FILES[1], ("Ruscord.EXE", b"other")];
        assert!(why(&manifest("ruscord", "1.0.0", &twice)).contains("twice"));
    }

    #[test]
    fn a_pack_names_its_interface() {
        let mut m = manifest("plugins", "1.0.0", &[(PLUGIN_PACK, b"x")]);
        m.as_object_mut().unwrap().remove("interface");
        assert!(open(Channel::Plugins, &m).is_err());
        let mut m = manifest("ruscord", "1.0.0", FILES);
        m["interface"] = 1.into();
        assert!(why(&m).contains("interface"));
    }

    #[test]
    fn only_plain_names() {
        for good in ["ruscord.exe", "ruscord-plugins.dll", "RuscordInstaller.exe", "LICENSE", "a_b-1.2.txt", "console.txt"] {
            assert_eq!(check_name(good), Ok(()), "{good}");
        }
        for bad in [
            "", ".", "..", r"..\evil.dll", "../evil.dll", r"C:\evil.dll", "C:evil.dll", r"\\host\evil.dll", "sub/evil.dll", r"sub\evil.dll",
            "ruscord.exe:stream", "ruscord.exe.", "ruscord.exe ", ".hidden", "con", "NUL.dll", "Com1.txt", "lpt9", "a\0b", "a\nb", "\u{e4}.dll", "a*b",
            "manifest.json", "Manifest.json.sig", &"a".repeat(65),
        ] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        assert!(why(&manifest("ruscord", "1.0.0", &[FILES[0], FILES[1], (r"..\evil.dll", b"x")])).contains("evil"));
    }
}
