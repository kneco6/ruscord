//! Deciding, from what the scanner found, how much of the category to show.

use ruscord_scan::locate::FunctionReport;
use ruscord_scan::report::Status;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CategoryPlan {
    /// No category, and why.
    Off(String),
    /// The category, whose pages say they aren't available here yet.
    Placeholder { missing: Vec<&'static str> },
    /// The category and its pages, without the parts listed.
    Native { missing: Vec<&'static str> },
}

/// Without any one of these, a row could not be shown, clicked or left again.
const NEEDED: &[&str] = &[
    "settings.categories",
    "list.grow",
    "settings.page_view",
    "settings.set_page",
    "app.notify",
    "settings.row_click",
    "kit.page_frame",
    // Proves the form of string that the rows are written with.
    "kit.text",
];

/// Without these there is no page of our own.
const DRAWING: &[&str] = &[
    "kit.new",
    "kit.flex",
    "kit.flex_col",
    "kit.px",
    "kit.gap",
    "kit.text_style",
    "kit.text_color",
    "kit.child",
];

/// Without these a page only looks plainer.
const OPTIONAL: &[&str] = &[
    "kit.id",
    "kit.role",
    "kit.attr",
    "kit.items_start",
    "kit.justify_between",
    "kit.min_w_0",
    "kit.flex_none",
    // Without the first two, plugins are listed without switches.
    "kit.switch_row",
    "settings.message",
    "kit.on_click",
    "kit.cursor_pointer",
    "look.press",
    // Without these three there is no search.
    "look.search_new",
    "look.search_on_clear",
    "look.search_build",
    // Without these there are no cards.
    "kit.flex_1",
    "kit.padding",
    "kit.rounded",
    "kit.border_width",
    "look.border_color",
    // Cards then show whole texts, and none is dimmed.
    "kit.line_clamp",
    "kit.ellipsis",
    "kit.min_height",
    "lists.truncate",
    "kit.opacity",
    // The open list of filters then pushes the page down.
    "modal.absolute",
    "modal.full_width",
    // Without the first, a word opens a plugin's window, and without the
    // others nothing does.
    "presence.icon",
    "modal.open",
    "modal.receive",
    // The bar at the top then names Discord's page.
    "settings.header",
];

/// `guard_ok` is false after a crash with the category on in this build.
pub fn decide(fns: &[FunctionReport], guard_ok: bool) -> CategoryPlan {
    let lacking = |roles: &[&'static str]| -> Vec<&'static str> {
        let found = |r: &str| fns.iter().any(|f| f.name == r && f.status == Status::Found && f.rva.is_some());
        roles.iter().copied().filter(|r| !found(r)).collect()
    };
    if !guard_ok {
        return CategoryPlan::Off("Discord crashed with it on in this build".into());
    }
    let needed = lacking(NEEDED);
    if !needed.is_empty() {
        return CategoryPlan::Off(format!("not found in this build: {}", needed.join(", ")));
    }
    let drawing = lacking(DRAWING);
    if drawing.is_empty() {
        return CategoryPlan::Native { missing: lacking(OPTIONAL) };
    }
    if !lacking(&["settings.placeholder"]).is_empty() {
        return CategoryPlan::Off(format!("not found in this build: settings.placeholder, {}", drawing.join(", ")));
    }
    CategoryPlan::Placeholder { missing: drawing }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruscord_scan::locate::ROLES;

    fn all_but(missing: &[&str]) -> Vec<FunctionReport> {
        ROLES
            .iter()
            .map(|r| {
                let found = !missing.contains(r);
                FunctionReport {
                    name: r.to_string(),
                    status: if found { Status::Found } else { Status::Missing },
                    rva: found.then_some(0x1000),
                    size: None,
                    prologue: vec![],
                }
            })
            .collect()
    }

    #[test]
    fn everything_found_is_native() {
        assert_eq!(decide(&all_but(&[]), true), CategoryPlan::Native { missing: vec![] });
    }

    #[test]
    fn category_list_missing_turns_category_off() {
        for role in ["settings.categories", "list.grow", "settings.page_view", "settings.set_page", "app.notify", "settings.row_click", "kit.page_frame", "kit.text"] {
            let CategoryPlan::Off(why) = decide(&all_but(&[role]), true) else { panic!("{role} is not optional") };
            assert!(why.contains(role), "{why}");
        }
    }

    #[test]
    fn guard_blocked_turns_category_off() {
        let CategoryPlan::Off(why) = decide(&all_but(&[]), false) else { panic!() };
        assert!(why.contains("crash"), "{why}");
    }

    #[test]
    fn page_parts_missing_use_placeholder() {
        assert_eq!(decide(&all_but(&["kit.gap"]), true), CategoryPlan::Placeholder { missing: vec!["kit.gap"] });
        let both = decide(&all_but(&["kit.gap", "settings.placeholder"]), true);
        assert!(matches!(both, CategoryPlan::Off(_)), "{both:?}");
    }

    #[test]
    fn missing_kit_parts_are_listed() {
        assert_eq!(decide(&all_but(&["kit.min_w_0", "kit.role"]), true), CategoryPlan::Native { missing: vec!["kit.role", "kit.min_w_0"] });
    }

    #[test]
    fn no_report_turns_category_off() {
        assert!(matches!(decide(&[], true), CategoryPlan::Off(_)));
    }

    #[test]
    fn every_role_used_is_one_the_scanner_knows() {
        for r in NEEDED.iter().chain(DRAWING).chain(OPTIONAL) {
            assert!(ROLES.contains(r), "{r}");
        }
    }
}
