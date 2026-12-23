//! The strings Ruscord anchors on, and what each one leads to.

pub struct Anchor {
    pub name: &'static str,
    pub text: &'static str,
    pub purpose: &'static str,
}

/// Anchors scanned in milestone 1. Strings are UI ids and action names that
/// Discord's own code references.
pub const ANCHORS: &[Anchor] = &[
    Anchor { name: "us-logout", text: "us-logout", purpose: "settings sidebar: logout row" },
    Anchor { name: "user-settings-sidebar-landmark", text: "user-settings-sidebar-landmark", purpose: "settings sidebar" },
    Anchor { name: "chat::EditLastMessage", text: "chat::EditLastMessage", purpose: "action: edit last message" },
    Anchor { name: "chat::ChatStartEdit", text: "chat::ChatStartEdit", purpose: "action: start editing a message" },
    Anchor { name: "read-states", text: "read-states", purpose: "read state store" },
    Anchor { name: "ack-bulk", text: "ack-bulk", purpose: "bulk acknowledge (read all)" },
    Anchor { name: "phoenix-upload-logs", text: "phoenix-upload-logs", purpose: "dev/support menu" },
    Anchor { name: "favorites-cleanup", text: "favorites-cleanup", purpose: "favorites" },
];
