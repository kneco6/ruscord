//! Experiments: lists Discord's own Experiments page in the settings, to look
//! at only. It says nothing else about the account, to nobody.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use super::{no_track, Origin, Plugin};
use crate::host::Host;

pub const EXPERIMENTS: Plugin = Plugin {
    id: "experiments",
    name: "Experiments",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/experiments", &["Megumin", "V (Vendicated)", "Nickyux", "BanTheNons", "Nuckyz"]),
    description: "Shows Discord's hidden Experiments page, only to look at: changes there do nothing. Works only while NoTrack is on.",
    needs: &["navigation.page_visible", "navigation.set_override"],
    notice: None,
    options: &[],
    start,
    status: Some(status),
};

/// `(page, what the account may see) -> 0 or 1`
type Visible = unsafe extern "C-unwind" fn(u8, u64) -> u8;
/// `(client, name, its length, bucket, variant)`, all borrowed or numbers.
type SetOverride = unsafe extern "C-unwind" fn(usize, usize, usize, u32, u32);

static VISIBLE: AtomicUsize = AtomicUsize::new(0);
static SET_OVERRIDE: AtomicUsize = AtomicUsize::new(0);
/// The page's number.
static PAGE: AtomicU32 = AtomicU32::new(u32::MAX);
/// How many changes were ignored.
static IGNORED: AtomicUsize = AtomicUsize::new(0);

fn status() -> String {
    match no_track::is_running() {
        true => format!("page shown, ignored {} changes", IGNORED.load(Ordering::Relaxed)),
        false => "page hidden, because NoTrack is not running".into(),
    }
}

fn start(host: &Host) -> Result<(), String> {
    let page = host.constant("navigation.experiments_page")?;
    if page > u8::MAX as u32 {
        return Err(format!("navigation.experiments_page is no page: {page:#x}"));
    }
    PAGE.store(page, Ordering::Release);
    // SAFETY: the types fit, and plugins start before Discord's own code. The
    // page must not be there without the hook that makes it harmless.
    unsafe {
        let harmless = host.hook("navigation.set_override", set_override as SetOverride as usize, &SET_OVERRIDE)?;
        let shown = host.hook("navigation.page_visible", visible as Visible as usize, &VISIBLE);
        shown.map(|_| ()).map_err(|e| match harmless.remove() {
            Ok(()) => e,
            Err(left) => format!("{e}; and navigation.set_override stays off: {left}"),
        })
    }
}

/// Asked for every page of the settings, in the list, the search and the menu.
///
/// Opening the page makes Discord send a usage event with its name, so it is
/// shown only while NoTrack stops those. NoTrack starts after this plugin, so
/// that can be asked only here.
unsafe extern "C-unwind" fn visible(page: u8, flags: u64) -> u8 {
    if page as u32 == PAGE.load(Ordering::Acquire) && no_track::is_running() {
        return 1;
    }
    let original: Visible = std::mem::transmute(VISIBLE.load(Ordering::Acquire));
    original(page, flags)
}

/// Discord would store the choice and act on it. Nothing is handed over here,
/// so there is nothing to free.
unsafe extern "C-unwind" fn set_override(_client: usize, _name: usize, _len: usize, _bucket: u32, _variant: u32) {
    IGNORED.fetch_add(1, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use no_track::testing::running;

    const NEVER: &[u8] = &[0x31, 0xC0]; // xor eax,eax
    /// `mov [rcx],r9d`: what must not happen.
    const STORES: &[u8] = &[0x44, 0x89, 0x09];
    /// `jmp` back to itself: cannot be hooked.
    const FIXED: &[u8] = &[0xEB, 0xFE];

    unsafe fn ask(base: usize, page: u8) -> u8 {
        let f: Visible = std::mem::transmute(base);
        f(page, 0)
    }

    unsafe fn change(at: usize) -> u32 {
        let f: SetOverride = std::mem::transmute(at);
        let mut stored = 0u32;
        f(&mut stored as *mut u32 as usize, 0, 0, 7, 0);
        stored
    }

    #[test]
    fn shows_one_page_only_with_no_track() {
        let no_track = running(true);
        let (mut report, base) = image(&[("navigation.page_visible", NEVER), ("navigation.set_override", STORES)]);
        report.constants.insert("navigation.experiments_page".into(), 0x16);
        let host = Host { report: &report, base };
        unsafe {
            assert_eq!((ask(base, 0x16), change(base + 32)), (0, 7));
            start(&host).unwrap();
            let pages: Vec<u8> = (0..=u8::MAX).filter(|&p| ask(base, p) != 0).collect();
            assert_eq!(pages, [0x16]);
            let before = IGNORED.load(Ordering::Relaxed);
            assert_eq!(change(base + 32), 0, "a change does nothing");
            assert_eq!(status(), format!("page shown, ignored {} changes", before + 1));
            drop(no_track);

            let _no_track = running(false);
            assert_eq!(ask(base, 0x16), 0);
            assert!(status().contains("NoTrack is not running"));
        }

        // Both or none, in this one test because of the statics.
        let start_with = |visible, set_override, page: Option<u32>| {
            let _no_track = running(true);
            let (mut report, base) = image(&[("navigation.page_visible", visible), ("navigation.set_override", set_override)]);
            report.constants.extend(page.map(|p| ("navigation.experiments_page".to_string(), p)));
            let e = start(&Host { report: &report, base }).unwrap_err();
            let code = |at: usize| unsafe { std::slice::from_raw_parts(at as *const u8, 32) }.to_vec();
            for (n, f) in report.functions.iter().enumerate() {
                assert_eq!(code(base + n * 32), f.prologue, "{} is as it was", f.name);
            }
            e
        };
        for (visible, set_override, page, why) in [
            (NEVER, STORES, None, "experiments_page"),
            (NEVER, STORES, Some(0x100), "experiments_page"),
            (FIXED, STORES, Some(0x16), "navigation.page_visible"),
            (NEVER, FIXED, Some(0x16), "navigation.set_override"),
        ] {
            let e = start_with(visible, set_override, page);
            assert!(e.contains(why), "{e}");
        }
    }
}
