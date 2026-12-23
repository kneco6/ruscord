//! Runs the scan pipeline and builds the report: anchors, functions, constants.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::anchors::{Anchor, ANCHORS};
use crate::locate::{self, FunctionReport};
use crate::pdata::{Func, Pdata};
use crate::pe::{PeImage, ScanError};
use crate::xref::StringRefs;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    /// Referenced from exactly one function, or the one function of its role.
    Found,
    /// Not referenced from any code, or no function proven to have the role.
    Missing,
    /// More than one function fits. An anchor report lists every candidate.
    Ambiguous,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeRef {
    pub insn_rva: u32,
    /// True when the code loads a `&str` slot rather than the bytes directly.
    pub via_slot: bool,
    /// The containing function `(begin, end)`, if `.pdata` covers it.
    pub func: Option<(u32, u32)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnchorReport {
    pub name: String,
    pub purpose: String,
    pub status: Status,
    pub string_rvas: Vec<u32>,
    pub slot_rvas: Vec<u32>,
    pub code_refs: Vec<CodeRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanReport {
    pub file: String,
    pub file_size: u64,
    /// Filled in by the launcher milestone (version resource); `None` here.
    pub version: Option<String>,
    pub text_size: u32,
    pub pdata_entries: usize,
    pub anchors: Vec<AnchorReport>,
    /// Discord functions Ruscord calls or hooks: one per `locate::ROLES`.
    #[serde(default)]
    pub functions: Vec<FunctionReport>,
    /// Struct offsets in Discord's memory, by name; absent if not established.
    #[serde(default)]
    pub constants: BTreeMap<String, u32>,
}

/// Bump when a scan of the same exe can give a different report (scanner
/// logic or report format), so the launcher's cached reports are redone.
pub const REPORT_REVISION: u32 = 62;

pub fn status_of(refs: &[CodeRef]) -> Status {
    // A ref outside every known function is its own place, keyed by its rva.
    let funcs: BTreeSet<(u32, u32)> =
        refs.iter().map(|r| r.func.unwrap_or((r.insn_rva, r.insn_rva))).collect();
    match funcs.len() {
        0 => Status::Missing,
        1 => Status::Found,
        _ => Status::Ambiguous,
    }
}

/// Memory-maps `path` read-only and scans it.
pub fn scan(path: &Path) -> Result<ScanReport, Box<dyn std::error::Error>> {
    let file = std::fs::File::open(path)?;
    // SAFETY: read-only map; the file may change underneath us, which can only
    // produce a wrong report, never memory unsafety in safe slice reads here
    // beyond what the OS guarantees for mapped files.
    let map = unsafe { memmap2::Mmap::map(&file)? };
    Ok(scan_bytes(path.display().to_string(), &map)?)
}

pub fn scan_bytes(file: String, bytes: &[u8]) -> Result<ScanReport, ScanError> {
    let pe = PeImage::parse(bytes)?;
    let pdata = Pdata::parse(&pe)?;

    let mut texts = locate::strings();
    texts.extend(ANCHORS.iter().map(|a| a.text));
    let refs = StringRefs::collect(&pe, &texts);

    let anchors = ANCHORS
        .iter()
        .map(|a| anchor_report(a, refs.strings(a.text), &refs.slots, &refs.refs, &pdata))
        .collect();
    let located = locate::locate_with(&pe, &pdata, &refs);

    Ok(ScanReport {
        file,
        file_size: bytes.len() as u64,
        version: None,
        text_size: pe.section(".text").map_or(0, |s| s.vsize),
        pdata_entries: pdata.len(),
        anchors,
        functions: located.functions,
        constants: located.constants,
    })
}

fn anchor_report(
    a: &Anchor,
    string_rvas: &[u32],
    slots: &[(u32, u32)],
    refs: &[(u32, u32)],
    pdata: &Pdata,
) -> AnchorReport {
    let mine: HashSet<u32> = string_rvas.iter().copied().collect();
    let slot_rvas: Vec<u32> =
        slots.iter().filter(|(_, t)| mine.contains(t)).map(|&(s, _)| s).collect();
    let my_slots: HashSet<u32> = slot_rvas.iter().copied().collect();
    let code_refs: Vec<CodeRef> = refs
        .iter()
        .filter_map(|&(insn, target)| {
            let via_slot = my_slots.contains(&target);
            (via_slot || mine.contains(&target)).then(|| CodeRef {
                insn_rva: insn,
                via_slot,
                func: pdata.containing(insn).map(|Func { begin, end }| (begin, end)),
            })
        })
        .collect();
    AnchorReport {
        name: a.name.to_string(),
        purpose: a.purpose.to_string(),
        status: status_of(&code_refs),
        string_rvas: string_rvas.to_vec(),
        slot_rvas,
        code_refs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testpe::{build_pe, IMAGE_BASE};

    fn r(insn: u32, func: Option<(u32, u32)>) -> CodeRef {
        CodeRef { insn_rva: insn, via_slot: false, func }
    }

    #[test]
    fn status_rules() {
        assert_eq!(status_of(&[]), Status::Missing);
        assert_eq!(
            status_of(&[r(0x1010, Some((0x1000, 0x1100))), r(0x1020, Some((0x1000, 0x1100)))]),
            Status::Found
        );
        assert_eq!(
            status_of(&[r(0x1010, Some((0x1000, 0x1100))), r(0x2010, Some((0x2000, 0x2100)))]),
            Status::Ambiguous
        );
    }

    #[test]
    fn refs_without_function_count_as_separate_places() {
        assert_eq!(status_of(&[r(0x1010, None)]), Status::Found);
        assert_eq!(status_of(&[r(0x1010, None), r(0x5010, None)]), Status::Ambiguous);
        assert_eq!(
            status_of(&[r(0x1010, Some((0x1000, 0x1100))), r(0x5010, None)]),
            Status::Ambiguous
        );
    }

    #[test]
    fn report_round_trips_json() {
        let bytes = build_pe(&[(".rdata", 0x2000, b"us-logout")], (0, 0));
        let rep = scan_bytes("x.exe".into(), &bytes).unwrap();
        let json = serde_json::to_string(&rep).unwrap();
        let back: ScanReport = serde_json::from_str(&json).unwrap();
        assert_eq!(back.anchors.len(), rep.anchors.len());
        assert_eq!(back.anchors[0].name, rep.anchors[0].name);
        assert_eq!(back.anchors[0].status, rep.anchors[0].status);
        assert_eq!(back.anchors[0].string_rvas, vec![0x2000]);
    }

    #[test]
    fn report_lists_every_role_once_in_order() {
        let bytes = build_pe(&[(".rdata", 0x2000, b"us-logout")], (0, 0));
        let rep = scan_bytes("x.exe".into(), &bytes).unwrap();
        let names: Vec<_> = rep.functions.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, locate::ROLES);
        assert!(rep.functions.iter().all(|f| f.status == Status::Missing && f.rva.is_none() && f.prologue.is_empty()));
        assert!(rep.constants.is_empty());
    }

    #[test]
    fn report_from_before_functions_still_loads() {
        let json = r#"{"file":"x","file_size":1,"version":null,"text_size":1,"pdata_entries":0,"anchors":[]}"#;
        let rep: ScanReport = serde_json::from_str(json).unwrap();
        assert!(rep.functions.is_empty() && rep.constants.is_empty());
    }

    #[test]
    fn anchor_list_has_core_entries() {
        let names: Vec<_> = ANCHORS.iter().map(|a| a.name).collect();
        for want in ["us-logout", "chat::EditLastMessage", "ack-bulk"] {
            assert!(names.contains(&want), "missing anchor {want}");
        }
    }

    /// `.text` references "us-logout" directly and "ack-bulk" through a slot;
    /// `.pdata` covers both references with one function each.
    #[test]
    fn scan_bytes_end_to_end() {
        let mut rdata = vec![0u8; 64];
        rdata[0..9].copy_from_slice(b"us-logout");
        rdata[16..24].copy_from_slice(b"ack-bulk");
        rdata[32..40].copy_from_slice(&(IMAGE_BASE + 0x2010).to_le_bytes());
        rdata[40..48].copy_from_slice(&8u64.to_le_bytes());

        let mut text = vec![0x90u8; 0x40];
        let lea = |code: &mut Vec<u8>, at: usize, target: u32| {
            let disp = (target as i64 - (0x1000 + at as i64 + 7)) as i32;
            code[at..at + 3].copy_from_slice(&[0x48, 0x8D, 0x0D]);
            code[at + 3..at + 7].copy_from_slice(&disp.to_le_bytes());
        };
        lea(&mut text, 0x04, 0x2000); // -> "us-logout"
        lea(&mut text, 0x24, 0x2020); // -> slot for "ack-bulk"

        let mut pdata = Vec::new();
        for (b, e) in [(0x1000u32, 0x1020u32), (0x1020, 0x1040)] {
            pdata.extend_from_slice(&b.to_le_bytes());
            pdata.extend_from_slice(&e.to_le_bytes());
            pdata.extend_from_slice(&0u32.to_le_bytes());
        }
        let bytes = build_pe(
            &[(".text", 0x1000, &text), (".rdata", 0x2000, &rdata), (".pdata", 0x3000, &pdata)],
            (0x3000, pdata.len() as u32),
        );

        let rep = scan_bytes("test.exe".into(), &bytes).unwrap();
        assert_eq!(rep.pdata_entries, 2);
        let get = |n: &str| rep.anchors.iter().find(|a| a.name == n).unwrap();

        let logout = get("us-logout");
        assert_eq!(logout.status, Status::Found);
        assert_eq!(logout.string_rvas, vec![0x2000]);
        assert_eq!(logout.code_refs, vec![CodeRef { insn_rva: 0x1004, via_slot: false, func: Some((0x1000, 0x1020)) }]);

        let ack = get("ack-bulk");
        assert_eq!(ack.status, Status::Found);
        assert_eq!(ack.slot_rvas, vec![0x2020]);
        assert_eq!(ack.code_refs, vec![CodeRef { insn_rva: 0x1024, via_slot: true, func: Some((0x1020, 0x1040)) }]);

        assert_eq!(get("chat::EditLastMessage").status, Status::Missing);
    }

    #[test]
    fn scan_bytes_rejects_zip() {
        let mut zip = vec![0u8; 0x400];
        zip[..4].copy_from_slice(b"PK\x03\x04");
        assert!(matches!(scan_bytes("x.zip".into(), &zip), Err(ScanError::NotPe(_))));
    }
}
