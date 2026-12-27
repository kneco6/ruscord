//! What the Plugins page can be filtered by. The names are Vencord's; a plugin
//! that comes from elsewhere has the ones that fit.

use std::sync::{Mutex, PoisonError};

/// By plugin id, sorted.
const TAGS: &[(&str, &[&str])] = &[
    ("better-formatting", &["Chat", "Appearance"]),
    ("better-friend-list", &["Friends", "Organisation"]),
    ("bigger-stream-preview", &["Media", "Appearance"]),
    ("call-timer", &["Voice", "Utility"]),
    ("collapsible-ui", &["Appearance", "Organisation"]),
    ("experiments", &["Developers", "Utility"]),
    ("game-activity-toggle", &["Activity", "Shortcuts"]),
    ("image-details", &["Media", "Utility"]),
    ("image-zoom", &["Media", "Utility"]),
    ("jump-to-top", &["Chat", "Shortcuts"]),
    ("message-click-actions", &["Chat", "Shortcuts"]),
    ("message-logger", &["Chat", "Utility"]),
    ("music-controls", &["Media", "Activity"]),
    ("no-track", &["Privacy"]),
    ("permissions-viewer", &["Servers", "Roles", "Utility"]),
    ("pin-dms", &["Friends", "Organisation"]),
    ("platform-indicators", &["Appearance"]),
    ("quick-mention", &["Chat", "Shortcuts"]),
    ("quick-reply", &["Chat", "Shortcuts"]),
    ("read-all-notifications-button", &["Notifications", "Shortcuts"]),
    ("removed-connection-alerts", &["Friends", "Notifications"]),
    ("reverse-image-search", &["Media", "Utility"]),
    ("server-info", &["Servers", "Utility"]),
    ("split-large-messages", &["Chat", "Utility"]),
    ("uncompressed-images", &["Media", "Appearance"]),
    ("view-icons", &["Media", "Servers", "Appearance"]),
    ("volume-booster", &["Voice", "Utility"]),
    ("xs-overlay", &["Notifications", "Utility"]),
];

/// The tags of a plugin that is built in; none for others.
pub fn of(id: &str) -> &'static [&'static str] {
    TAGS.iter().find(|t| t.0 == id).map_or(&[], |t| t.1)
}

/// The tags that were on the page so far, so that a click can carry one.
static SEEN: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// From 1 on, and always the same for the same tag.
pub fn number(tag: &'static str) -> usize {
    let mut seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    let at = seen.iter().position(|t| *t == tag).unwrap_or_else(|| {
        seen.push(tag);
        seen.len() - 1
    });
    at + 1
}

/// The tag with this number. 0 is none.
pub fn named(number: usize) -> Option<&'static str> {
    SEEN.lock().unwrap_or_else(PoisonError::into_inner).get(number.checked_sub(1)?).copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::PLUGINS;

    #[test]
    fn every_plugin_has_tags_and_every_entry_a_plugin() {
        let mut ids: Vec<_> = PLUGINS.iter().map(|p| p.id).collect();
        ids.sort();
        assert_eq!(TAGS.iter().map(|t| t.0).collect::<Vec<_>>(), ids);
        assert!(TAGS.iter().all(|t| !t.1.is_empty() && t.1.len() <= 3));
        assert_eq!(of("no-track"), ["Privacy"]);
        assert!(of("not-ours").is_empty());
    }

    #[test]
    fn a_number_leads_back_to_its_tag() {
        let (a, b) = (number("Test A"), number("Test B"));
        assert!(a != b && a > 0 && b > 0);
        assert_eq!((number("Test A"), named(a), named(b)), (a, Some("Test A"), Some("Test B")));
        assert_eq!((named(0), named(usize::MAX)), (None, None));
    }
}
