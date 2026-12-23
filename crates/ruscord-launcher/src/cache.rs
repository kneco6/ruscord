//! Scan reports cached per Discord build under `<home>/cache`.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use ruscord_scan::anchors::{Anchor, ANCHORS};
use ruscord_scan::report::{scan, ScanReport, REPORT_REVISION};

/// `RUSCORD_HOME`, else `%LOCALAPPDATA%\Ruscord`.
pub fn home() -> PathBuf {
    home_from(std::env::var_os("RUSCORD_HOME").map(Into::into), std::env::var_os("LOCALAPPDATA").map(Into::into))
}

pub(crate) fn home_from(over: Option<PathBuf>, local_app_data: Option<PathBuf>) -> PathBuf {
    over.unwrap_or_else(|| local_app_data.unwrap_or_else(std::env::temp_dir).join("Ruscord"))
}

pub fn cached_report(exe: &Path, version: Option<String>) -> Result<(PathBuf, ScanReport), String> {
    cached_report_in(&home(), exe, version)
}

/// Reuses `<home>/cache/{version}-{size}-{mtime}-{fp}.json` if it
/// parses, else scans `exe`, stamps `version`, and writes that file.
/// `{fp}` fingerprints the report revision and the anchor table, so a report
/// cached by an older Ruscord is never reused.
pub fn cached_report_in(home: &Path, exe: &Path, version: Option<String>) -> Result<(PathBuf, ScanReport), String> {
    let meta = std::fs::metadata(exe).map_err(|e| format!("{}: {e}", exe.display()))?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    let key = format!(
        "{}-{}-{}-{}.json",
        file_safe(version.as_deref().unwrap_or("unknown")),
        meta.len(),
        mtime,
        fingerprint(REPORT_REVISION, ANCHORS)
    );
    let dir = home.join("cache");
    let path = dir.join(key);

    if let Some(rep) = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<ScanReport>(&b).ok()) {
        return Ok((path, rep));
    }
    let mut rep = scan(exe).map_err(|e| format!("scan of {} failed: {e}", exe.display()))?;
    rep.version = version;
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let json = serde_json::to_vec_pretty(&rep).expect("report serializes");
    std::fs::write(&path, json).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((path, rep))
}

/// FNV-1a over the report revision and every anchor name and text, as 16
/// hex digits.
pub fn fingerprint(revision: u32, anchors: &[Anchor]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in revision.to_le_bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    for a in anchors {
        for b in a.name.bytes().chain([0]).chain(a.text.bytes()).chain([0]) {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("{h:016x}")
}

/// Keeps a version string usable as part of one file name.
pub(crate) fn file_safe(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || ".-_".contains(c) { c } else { '_' }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruscord_scan::testpe::build_pe;

    fn fake_exe(dir: &Path) -> PathBuf {
        let exe = dir.join("Discord.exe");
        std::fs::write(&exe, build_pe(&[(".rdata", 0x2000, b"us-logout")], (0, 0))).unwrap();
        exe
    }

    #[test]
    fn cache_writes_report_with_version() {
        let d = crate::testdir::tempdir();
        let exe = fake_exe(d.path());
        let home = d.path().join("home");
        let (path, rep) = cached_report_in(&home, &exe, Some("2.0.1".into())).unwrap();
        assert!(path.starts_with(home.join("cache")));
        assert!(path.file_name().unwrap().to_string_lossy().starts_with("2.0.1-"));
        assert_eq!(rep.version.as_deref(), Some("2.0.1"));
        assert!(path.is_file());
    }

    #[test]
    fn cache_reuses_existing_file() {
        let d = crate::testdir::tempdir();
        let exe = fake_exe(d.path());
        let home = d.path().join("home");
        let (p1, _) = cached_report_in(&home, &exe, Some("2.0.1".into())).unwrap();
        let t1 = std::fs::metadata(&p1).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let (p2, rep) = cached_report_in(&home, &exe, Some("2.0.1".into())).unwrap();
        assert_eq!(p1, p2);
        assert_eq!(std::fs::metadata(&p2).unwrap().modified().unwrap(), t1);
        assert_eq!(rep.version.as_deref(), Some("2.0.1"));
    }

    #[test]
    fn cache_rescans_corrupt_file() {
        let d = crate::testdir::tempdir();
        let exe = fake_exe(d.path());
        let home = d.path().join("home");
        let (p, _) = cached_report_in(&home, &exe, None).unwrap();
        std::fs::write(&p, b"not json").unwrap();
        let (_, rep) = cached_report_in(&home, &exe, None).unwrap();
        assert!(!rep.anchors.is_empty());
    }

    #[test]
    fn fingerprint_changes_with_anchor_set() {
        use ruscord_scan::anchors::{Anchor, ANCHORS};
        let base = fingerprint(REPORT_REVISION, ANCHORS);
        assert_eq!(base, fingerprint(REPORT_REVISION, ANCHORS));
        assert_ne!(base, fingerprint(REPORT_REVISION, &ANCHORS[1..]));
        let mut edited: Vec<Anchor> =
            ANCHORS.iter().map(|a| Anchor { name: a.name, text: a.text, purpose: a.purpose }).collect();
        edited[0].text = "us-logout2";
        assert_ne!(base, fingerprint(REPORT_REVISION, &edited));
    }

    #[test]
    fn fingerprint_changes_with_report_revision() {
        use ruscord_scan::anchors::ANCHORS;
        assert_ne!(fingerprint(1, ANCHORS), fingerprint(2, ANCHORS));
    }

    #[test]
    fn cache_key_includes_anchor_fingerprint() {
        // A report cached before the anchor list changed must not be reused.
        let d = crate::testdir::tempdir();
        let exe = fake_exe(d.path());
        let (path, _) = cached_report_in(&d.path().join("home"), &exe, Some("2.0.1".into())).unwrap();
        let fp = fingerprint(REPORT_REVISION, ruscord_scan::anchors::ANCHORS);
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.ends_with(&format!("-{fp}.json")), "{name}");
    }

    #[test]
    fn cache_key_sanitizes_version() {
        let d = crate::testdir::tempdir();
        let exe = fake_exe(d.path());
        let home = d.path().join("home");
        let (path, rep) = cached_report_in(&home, &exe, Some(r"2.0\..\x:y".into())).unwrap();
        assert_eq!(path.parent(), Some(home.join("cache").as_path()));
        assert!(path.file_name().unwrap().to_string_lossy().starts_with("2.0_.._x_y-"), "{}", path.display());
        assert_eq!(rep.version.as_deref(), Some(r"2.0\..\x:y"));
    }

    #[test]
    fn home_honours_override() {
        // Only checks the resolution rule; does not touch the process env.
        assert_eq!(home_from(Some("C:/x".into()), Some("C:/la".into())), PathBuf::from("C:/x"));
        assert_eq!(home_from(None, Some("C:/la".into())), PathBuf::from("C:/la").join("Ruscord"));
    }
}
