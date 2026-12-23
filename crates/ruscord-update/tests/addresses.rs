//! The installer, `ruscord.exe` and the updater talk to GitHub and to nobody
//! else.

use std::path::{Path, PathBuf};

fn sources(folder: &Path, all: &mut Vec<PathBuf>) {
    for p in std::fs::read_dir(folder).unwrap().map(|e| e.unwrap().path()) {
        if p.is_dir() {
            sources(&p, all);
        } else if p.extension().is_some_and(|x| x == "rs") {
            all.push(p);
        }
    }
}

#[test]
fn only_github_is_ever_asked() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut addresses = Vec::new();
    for name in ["ruscord-launcher", "ruscord-scan", "ruscord-setup", "ruscord-update"] {
        let mut files = Vec::new();
        sources(&crates.join(name).join("src"), &mut files);
        assert!(!files.is_empty(), "{name}");
        for file in files {
            // Only for tests.
            if file.ends_with("testing.rs") || file.ends_with("testpc.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&file).unwrap();
            let text = text.split("mod tests {").next().unwrap();
            // One place that downloads, which has the list of servers.
            let net = ["Networking", "std::net", "WinInet", "URLDownload"].iter().any(|n| text.contains(n));
            assert_eq!(net, file.ends_with("ruscord-update/src/http.rs"), "{}", file.display());
            for part in text.split("https://").skip(1).chain(text.split("http://").skip(1)) {
                let host: String = part.chars().take_while(|c| !matches!(c, '/' | '"')).collect();
                addresses.push((file.file_name().unwrap().to_string_lossy().into_owned(), host));
            }
        }
    }
    addresses.sort();
    addresses.dedup();
    let known = [("github.rs", "api.github.com"), ("github.rs", "github.com"), ("http.rs", "")].map(|(f, h)| (f.to_owned(), h.to_owned()));
    assert_eq!(addresses, known);
}
