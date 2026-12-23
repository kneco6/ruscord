//! What each Ruscord settings page says, independent of how it is drawn.

use std::path::PathBuf;

use super::message::Action;
use crate::verify::AnchorCheck;

pub const CATEGORY: &str = "RUSCORD";
pub const PAGES: [&str; 3] = ["Themes", "Plugins", "About"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Heading(String),
    Row { label: String, value: String },
    Text(String),
    Link { text: String, action: Action },
}

pub struct AboutInfo {
    pub ruscord: String,
    /// The Discord build, if the report names one.
    pub discord: Option<String>,
    pub anchors: Vec<(String, AnchorCheck)>,
    pub log: PathBuf,
}

pub fn about(i: &AboutInfo) -> Vec<Block> {
    let row = |label: &str, value: String| Block::Row { label: label.to_owned(), value };
    let ok = i.anchors.iter().filter(|(_, c)| *c == AnchorCheck::Ok).count();
    let mut page = vec![
        Block::Heading(PAGES[2].into()),
        row("Ruscord", i.ruscord.clone()),
        row("Discord", i.discord.clone().unwrap_or_else(|| "unknown build".into())),
        row("License", "GPL-3.0".into()),
        row("Checks", format!("{ok} of {} Ok", i.anchors.len())),
    ];
    page.extend(i.anchors.iter().filter_map(|(name, check)| {
        let result = match check {
            AnchorCheck::Ok => return None,
            AnchorCheck::Missing => "Missing".into(),
            AnchorCheck::Mismatch { rva } => format!("Mismatch at {rva:#x}"),
            AnchorCheck::Unknown => "Unknown".into(),
        };
        Some(row(name, result))
    }));
    page.push(row("Log", i.log.display().to_string()));
    page.push(Block::Link { text: "Open log folder".into(), action: Action::OpenLogFolder });
    page
}

pub fn themes() -> Vec<Block> {
    vec![Block::Heading(PAGES[0].into()), Block::Text("No themes yet.".into())]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(label: &str, value: &str) -> Block {
        Block::Row { label: label.into(), value: value.into() }
    }

    fn info(log: &str) -> AboutInfo {
        AboutInfo {
            ruscord: "0.1.0".into(),
            discord: Some("2.0.101989".into()),
            anchors: vec![
                ("us-logout".into(), AnchorCheck::Ok),
                ("ack-bulk".into(), AnchorCheck::Mismatch { rva: 0x2000 }),
            ],
            log: log.into(),
        }
    }

    #[test]
    fn about_lists_versions_license_checks_and_log() {
        assert_eq!(
            about(&info(r"C:\R\logs\ruscord.log")),
            [
                Block::Heading("About".into()),
                row("Ruscord", "0.1.0"),
                row("Discord", "2.0.101989"),
                row("License", "GPL-3.0"),
                row("Checks", "1 of 2 Ok"),
                row("ack-bulk", "Mismatch at 0x2000"),
                row("Log", r"C:\R\logs\ruscord.log"),
                Block::Link { text: "Open log folder".into(), action: Action::OpenLogFolder },
            ]
        );
    }

    #[test]
    fn about_names_every_check_result() {
        let mut i = info("x");
        i.anchors = vec![("a".into(), AnchorCheck::Missing), ("b".into(), AnchorCheck::Unknown)];
        let page = about(&i);
        assert!(page.contains(&row("Checks", "0 of 2 Ok")));
        assert!(page.contains(&row("a", "Missing")));
        assert!(page.contains(&row("b", "Unknown")));
    }

    #[test]
    fn about_without_build_says_unknown_build() {
        let mut i = info("x");
        i.discord = None;
        assert!(about(&i).contains(&row("Discord", "unknown build")));
    }

    #[test]
    fn about_keeps_non_ascii_log_path() {
        let path = r"C:\Users\Zoë\AppData\Local\Ruscord\logs\ruscord.log";
        assert!(about(&info(path)).contains(&row("Log", path)));
    }

    #[test]
    fn themes_text_and_page_names() {
        assert_eq!(themes(), vec![Block::Heading("Themes".into()), Block::Text("No themes yet.".into())]);
        assert_eq!((CATEGORY, PAGES), ("RUSCORD", ["Themes", "Plugins", "About"]));
    }
}
