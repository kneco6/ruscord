//! Checks that a scan report's anchor RVAs hold the anchor text in the live image.

use ruscord_scan::anchors::ANCHORS;
use ruscord_scan::report::ScanReport;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnchorCheck {
    /// Every string RVA holds the anchor's text.
    Ok,
    /// The report found no string for this anchor.
    Missing,
    /// The first RVA whose bytes differ or fall outside the image.
    Mismatch { rva: u32 },
    /// The report names an anchor this DLL doesn't know (report from another version).
    Unknown,
}

/// `read(rva, len)` returns the live module's bytes at `rva`, or `None` when
/// they are outside the image or not safely readable.
pub fn verify(read: impl Fn(u32, usize) -> Option<Vec<u8>>, report: &ScanReport) -> Vec<(String, AnchorCheck)> {
    report
        .anchors
        .iter()
        .map(|a| {
            let check = match ANCHORS.iter().find(|k| k.name == a.name) {
                None => AnchorCheck::Unknown,
                Some(_) if a.string_rvas.is_empty() => AnchorCheck::Missing,
                Some(k) => a
                    .string_rvas
                    .iter()
                    .find(|&&rva| read(rva, k.text.len()).as_deref() != Some(k.text.as_bytes()))
                    .map_or(AnchorCheck::Ok, |&rva| AnchorCheck::Mismatch { rva }),
            };
            (a.name.clone(), check)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruscord_scan::report::scan_bytes;
    use ruscord_scan::testpe::build_pe;

    /// A report for an image whose `.rdata` (rva 0x2000) holds "us-logout",
    /// and a fake live image laid out by rva with the same bytes.
    fn setup() -> (ScanReport, Vec<u8>) {
        let file = build_pe(&[(".rdata", 0x2000, b"us-logout")], (0, 0));
        let rep = scan_bytes("x.exe".into(), &file).unwrap();
        let mut image = vec![0u8; 0x3000];
        image[0x2000..0x2009].copy_from_slice(b"us-logout");
        (rep, image)
    }

    /// A reader over a fake image, like the live one: None past the end.
    fn reader(image: &[u8]) -> impl Fn(u32, usize) -> Option<Vec<u8>> + '_ {
        move |rva, len| image.get(rva as usize..(rva as usize).checked_add(len)?).map(<[u8]>::to_vec)
    }

    fn check<'a>(res: &'a [(String, AnchorCheck)], name: &str) -> &'a AnchorCheck {
        &res.iter().find(|(n, _)| n == name).unwrap().1
    }

    #[test]
    fn verify_ok_when_bytes_match() {
        let (rep, image) = setup();
        let res = verify(reader(&image), &rep);
        assert_eq!(check(&res, "us-logout"), &AnchorCheck::Ok);
        assert_eq!(check(&res, "ack-bulk"), &AnchorCheck::Missing);
    }

    #[test]
    fn verify_reports_mismatch() {
        let (rep, mut image) = setup();
        image[0x2000] = b'X';
        assert_eq!(check(&verify(reader(&image), &rep), "us-logout"), &AnchorCheck::Mismatch { rva: 0x2000 });
    }

    #[test]
    fn verify_out_of_range_is_mismatch() {
        let (rep, image) = setup();
        assert_eq!(check(&verify(reader(&image[..0x2004]), &rep), "us-logout"), &AnchorCheck::Mismatch { rva: 0x2000 });
    }

    #[test]
    fn verify_unreadable_is_mismatch() {
        let (rep, _) = setup();
        let res = verify(|_, _| None, &rep);
        assert_eq!(check(&res, "us-logout"), &AnchorCheck::Mismatch { rva: 0x2000 });
    }

    #[test]
    fn verify_unknown_anchor_name_is_mismatch_free() {
        let (mut rep, image) = setup();
        rep.anchors[0].name = "not-an-anchor".into();
        let res = verify(reader(&image), &rep);
        assert_eq!(check(&res, "not-an-anchor"), &AnchorCheck::Unknown);
    }
}
