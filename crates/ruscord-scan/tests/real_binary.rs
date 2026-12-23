//! Scans a real Phoenix build. Runs only when RUSCORD_TEST_EXE points at one.

use std::collections::BTreeSet;

use ruscord_scan::locate::EXPECTED;
use ruscord_scan::report::{scan, ScanReport, Status};

fn scan_test_exe() -> Option<ScanReport> {
    let Ok(path) = std::env::var("RUSCORD_TEST_EXE") else {
        eprintln!("RUSCORD_TEST_EXE not set; skipping");
        return None;
    };
    Some(scan(std::path::Path::new(&path)).unwrap())
}

#[test]
fn scans_phoenix_build() {
    let Some(rep) = scan_test_exe() else { return };
    assert!(rep.pdata_entries > 1_000_000, "pdata_entries = {}", rep.pdata_entries);
    let logout = rep.anchors.iter().find(|a| a.name == "us-logout").unwrap();
    assert_ne!(logout.status, Status::Missing);
}

/// Where 2.0.101989 has each function, from reading its disassembly. Another
/// build may move them: then this table, and `EXPECTED` of each area in
/// locate/plugins, need that build's addresses.
#[test]
fn real_build_has_every_role_and_constant() {
    let Some(rep) = scan_test_exe() else { return };
    // Those of the settings; each area of plugins has its own.
    let common = [
        ("settings.categories", 0x256368),
        ("list.grow", 0x25F600),
        ("settings.placeholder", 0x7888F76),
        ("kit.new", 0x6C3F7F0),
        ("kit.id", 0xAB55530),
        ("kit.flex", 0xB0CB270),
        ("kit.flex_col", 0xB0CC460),
        ("kit.px", 0xD3B3358),
        ("kit.gap", 0xAD3CA50),
        ("kit.role", 0xAE32120),
        ("kit.attr", 0xAB70DC0),
        ("kit.text_style", 0xB0CD100),
        ("kit.text_color", 0xB0CD020),
        ("kit.text", 0xAB56160),
        ("kit.child", 0xAB55680),
        ("kit.items_start", 0xB0CA010),
        ("kit.justify_center", 0xB0CAAA0),
        ("kit.justify_between", 0xB0CAB70),
        ("kit.min_w_0", 0xB0CBDA0),
        ("kit.flex_none", 0xB0CC9F0),
        ("kit.flex_1", 0xB0CC6F0),
        ("kit.padding", 0xAD3BC00),
        ("kit.rounded", 0xAD3DA30),
        ("kit.border_width", 0xAD3D740),
        ("kit.min_height", 0xAD3D470),
        ("kit.line_clamp", 0xB0C9910),
        ("kit.ellipsis", 0xB0CA770),
        ("settings.page_view", 0x95E87),
        ("settings.set_page", 0x13CF41),
        ("app.notify", 0xB929330),
        ("kit.page_frame", 0x97D0D),
        ("settings.row_click", 0x242E50),
        ("kit.switch_row", 0xAEECBC0),
        ("settings.message", 0xEB740),
        ("kit.on_click", 0xAEB3FC0),
        ("kit.cursor_pointer", 0xB0CA9D0),
        ("kit.opacity", 0xB0CBF40),
        ("analytics.enqueue", 0xFF7C887),
        ("settings.header", 0x9718D),
    ];
    let areas = || EXPECTED.iter();
    let want = common.iter().chain(areas().flat_map(|a| a.functions)).map(|&(name, rva)| (name, Status::Found, Some(rva)));
    let got: Vec<_> = rep.functions.iter().map(|f| (f.name.as_str(), f.status, f.rva)).collect();
    let want: Vec<_> = want.collect();
    let wrong: Vec<_> = got.iter().zip(&want).filter(|(g, w)| g != w).collect();
    assert!(wrong.is_empty(), "{wrong:x?}");
    assert_eq!(got.len(), want.len());

    let get = |name: &str| rep.functions.iter().find(|f| f.name == name).unwrap();
    assert!(rep.functions.iter().all(|f| f.prologue.len() == 32));
    assert_eq!(get("settings.categories").size, Some(234));
    assert_eq!(get("settings.categories").prologue[..11], [0x55, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xA8, 0, 0, 0]);
    // The leaves: a `jmp` to the real constructor, `px`, and small helpers.
    let leaves: BTreeSet<_> = rep.functions.iter().filter(|f| f.size.is_none()).map(|f| f.name.as_str()).collect();
    let want = ["kit.new", "kit.px"].iter().chain(areas().flat_map(|a| a.leaves)).copied();
    assert_eq!(leaves, want.collect());

    // Two areas may use the same icon.
    let constants: BTreeSet<_> = rep.constants.iter().map(|(name, v)| (name.as_str(), *v)).collect();
    let common = [
        ("analytics.enabled", 0x6E5),
        ("icon.CircleInformation", 0x7B),
        ("icon.PaintPalette", 0x1B5),
        ("icon.PuzzlePiece", 0x201),
        ("theme.text_muted", 0xAD0),
        ("theme.text_strong", 0xAEC),
    ];
    assert_eq!(constants, common.iter().chain(areas().flat_map(|a| a.constants)).copied().collect());
}
