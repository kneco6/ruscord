//! Who made a plugin first. Ruscord writes them anew, but the ideas are theirs.

/// Where a plugin comes from. Every plugin says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Origin {
    /// The mod it was for. Empty for a custom plugin, which has no original.
    pub home: &'static str,
    pub authors: &'static [&'static str],
    /// Address of the original, or of a custom plugin's own code. Only a custom
    /// one may have none; then it is empty.
    pub source: &'static str,
    /// A second original that ours also takes something from.
    pub also: Option<&'static Origin>,
}

pub const VENCORD: &str = "Vencord";
pub const BETTER_DISCORD: &str = "BetterDiscord";

impl Origin {
    pub const fn vencord(source: &'static str, authors: &'static [&'static str]) -> Origin {
        Origin { home: VENCORD, authors, source, also: None }
    }

    pub const fn better_discord(source: &'static str, authors: &'static [&'static str]) -> Origin {
        Origin { home: BETTER_DISCORD, authors, source, also: None }
    }

    /// For a plugin that somebody made for Ruscord itself.
    pub const fn custom(source: &'static str, authors: &'static [&'static str]) -> Origin {
        Origin { home: "", authors, source, also: None }
    }

    pub const fn is_custom(&self) -> bool {
        self.home.is_empty()
    }

    pub const fn and(self, also: &'static Origin) -> Origin {
        Origin { also: Some(also), ..self }
    }

    /// The first original, and the second if there is one.
    pub fn all(&self) -> impl Iterator<Item = &Origin> {
        std::iter::once(self).chain(self.also)
    }

    /// Such as "A, B and C, for Vencord", or only the names.
    pub fn by(&self) -> String {
        let names = match self.authors {
            [first @ .., last] if !first.is_empty() => format!("{} and {last}", first.join(", ")),
            names => names.concat(),
        };
        if self.is_custom() {
            return names;
        }
        format!("{names}, for {}", self.home)
    }

    #[cfg(test)]
    pub const TEST: Origin = Origin::vencord("https://github.com/x/y", &["Ann", "Bo"]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::PLUGINS;

    #[test]
    fn every_plugin_names_who_made_it_first() {
        for p in PLUGINS {
            for o in p.origin.all() {
                assert!([VENCORD, BETTER_DISCORD].contains(&o.home), "{}", p.id);
                assert!(!o.authors.is_empty() && o.authors.iter().all(|a| !a.trim().is_empty()), "{}", p.id);
                let names: std::collections::BTreeSet<_> = o.authors.iter().collect();
                assert_eq!(names.len(), o.authors.len(), "{}", p.id);
                assert!(o.source.starts_with("https://github.com/") && !o.source.contains(char::is_whitespace), "{}", p.id);
                assert_eq!(o.home == VENCORD, o.source.starts_with("https://github.com/Vendicated/Vencord/"), "{}", p.id);
            }
            assert!(p.origin.also.is_none_or(|o| o.also.is_none()), "{}: only two are shown", p.id);
        }
    }

    #[test]
    fn names_are_joined_as_in_a_sentence() {
        let by = |authors| Origin::vencord("", authors).by();
        assert_eq!([by(&["A"]), by(&["A", "B"]), by(&["A", "B", "C"])], ["A, for Vencord", "A and B, for Vencord", "A, B and C, for Vencord"]);
        assert_eq!(Origin::custom("", &["A", "B"]).by(), "A and B");
    }

    // What `CREDITS.md` says besides the list.
    const THANKS: &str = "Thank you to the developers of Vencord and BetterDiscord, and to everyone who made the plugins below. Ruscord's plugins are written anew, but the ideas are theirs, and without their years of work Ruscord would not exist.";
    const NOT_THEIRS: &str = "Ruscord is not made or endorsed by them. If something in Ruscord does not work, please don't ask them for help.";
    const LICENSE: &str = "Free software under the GPL-3.0 license.";
    const LICENSES: &str = "Ruscord is written anew in Rust after these originals. Its license is GPL-3.0-or-later, see `LICENSE`. Vencord's license is GPL-3.0-or-later too, see https://github.com/Vendicated/Vencord/blob/main/LICENSE.";

    #[test]
    fn the_license_is_the_one_of_the_package() {
        assert_eq!(env!("CARGO_PKG_LICENSE"), "GPL-3.0-or-later");
        assert!(LICENSE.contains("GPL-3.0"));
    }

    /// What the file must say. If this fails, the text it wants is in the
    /// message.
    #[test]
    fn the_credits_file_fits_the_plugins() {
        let mut want = format!("# Credits\n\n{THANKS}\n\n{NOT_THEIRS}\n\n## License\n\n{LICENSE} {LICENSES}\n\n## Plugins\n\n| Plugin | Original by | Source |\n|---|---|---|\n");
        for p in PLUGINS {
            for o in p.origin.all() {
                want += &format!("| {} | {} | {} |\n", p.name, o.by(), o.source);
            }
        }
        let file = include_str!("../../../../CREDITS.md").replace("\r\n", "\n");
        assert!(file == want, "CREDITS.md should say:\n{want}");
    }
}
