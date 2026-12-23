//! NoTrack: Discord doesn't queue the usage events it makes by itself.

use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

use super::{Origin, Plugin};
use crate::host::Host;

pub const NO_TRACK: Plugin = Plugin {
    id: "no-track",
    name: "NoTrack",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/blob/main/src/plugins/_core/noTrack.ts", &["Cynosphere", "V (Vendicated)", "Nuckyz", "arrow", "Cramber"]),
    description: "Stops most of the usage events Discord sends by itself. Reports and feedback you send still go through.",
    needs: &["analytics.enqueue"],
    notice: None,
    options: &[],
    start,
    status: Some(status),
};

type Enqueue = unsafe extern "C-unwind" fn(usize, usize, usize, usize, usize, usize, usize, usize, usize, usize, usize, usize, usize) -> usize;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
/// How many events were dropped.
static STOPPED: AtomicUsize = AtomicUsize::new(0);

/// Whether usage events are being stopped, for plugins that rely on it.
pub(super) fn is_running() -> bool {
    ORIGINAL.load(Ordering::Acquire) != 0
}

fn status() -> String {
    format!("stopped {} usage events", STOPPED.load(Ordering::Relaxed))
}

/// Stands in for Discord's analytics client. Its "tracking is on" byte is 0,
/// like all others, so Discord frees the event and goes on. It reads nothing
/// else on that way. Writable, so that even a write there would be harmless.
static TRACKING_OFF: [AtomicU8; 0x1000] = [const { AtomicU8::new(0) }; 0x1000];

fn start(host: &Host) -> Result<(), String> {
    let at = host.constant("analytics.enabled")?;
    if at >= 0xFF8 {
        return Err(format!("analytics.enabled is too far in: {at:#x}"));
    }
    // SAFETY: plugins start before Discord's own code. The hook stays in.
    unsafe { host.hook("analytics.enqueue", enqueue as Enqueue as usize, &ORIGINAL) }.map(|_| ())
}

/// Parts of the names of events that a person sends: feedback, surveys and
/// reports. A few that Discord sends by itself fit too. That is better than
/// to lose what somebody wrote.
const ON_PURPOSE: [&[u8]; 6] = [b"feedback", b"survey", b"report_problem", b"bug_report", b"report_submitted", b"report_incorrect"];

/// Far longer than any name.
const MAX_NAME: usize = 256;

unsafe fn sent_on_purpose(name: usize, len: usize) -> bool {
    if name == 0 || len > MAX_NAME {
        return false;
    }
    let name = std::slice::from_raw_parts(name as *const u8, len);
    ON_PURPOSE.iter().any(|part| name.windows(part.len()).any(|w| w == *part))
}

/// Every usage event comes through here, very often and on any thread.
///
/// Some callers leave parts of the last arguments unset, so all are passed on
/// as they are and only the name is read.
unsafe extern "C-unwind" fn enqueue(
    out: usize,
    this: usize,
    kind: usize,
    name: usize,
    name_len: usize,
    props: usize,
    a7: usize,
    a8: usize,
    a9: usize,
    a10: usize,
    a11: usize,
    a12: usize,
    a13: usize,
) -> usize {
    let original: Enqueue = std::mem::transmute(ORIGINAL.load(Ordering::Acquire));
    let this = if sent_on_purpose(name, name_len) {
        this
    } else {
        STOPPED.fetch_add(1, Ordering::Relaxed);
        TRACKING_OFF.as_ptr() as usize
    };
    original(out, this, kind, name, name_len, props, a7, a8, a9, a10, a11, a12, a13)
}

#[cfg(test)]
pub(super) mod testing {
    use super::*;
    use std::sync::{Mutex, MutexGuard, PoisonError};

    /// `ORIGINAL` belongs to one test at a time.
    static ONE: Mutex<()> = Mutex::new(());

    pub fn alone() -> MutexGuard<'static, ()> {
        ONE.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes the plugin look on or off to others, as long as the result lives.
    /// Nothing is hooked.
    pub fn running(on: bool) -> MutexGuard<'static, ()> {
        let one = alone();
        ORIGINAL.store(on as usize, Ordering::Release);
        one
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use std::cell::Cell;
    use std::sync::Arc;
    use testing::alone;

    const GATE: usize = 0x6E5;

    thread_local!(static SEEN: Cell<[usize; 13]> = const { Cell::new([0; 13]) });

    /// As Discord does it: the properties are freed in any case, and with
    /// tracking off there is no id (-1).
    #[rustfmt::skip]
    unsafe extern "C-unwind" fn discord(out: usize, this: usize, a3: usize, a4: usize, a5: usize, props: usize, a7: usize, a8: usize, a9: usize, a10: usize, a11: usize, a12: usize, a13: usize) -> usize {
        SEEN.set([out, this, a3, a4, a5, props, a7, a8, a9, a10, a11, a12, a13]);
        let on = *((this + GATE) as *const u8) != 0;
        *(out as *mut isize) = if on { 24 } else { -1 };
        drop(Arc::from_raw(props as *const u8));
        out
    }

    /// Sends an event with tracking on. True if it was queued.
    fn send(name: usize, len: usize) -> bool {
        let client = [1u8; 0x1000];
        let props = Arc::new(5u8);
        let mut out = 0isize;
        let out_at = &mut out as *mut isize as usize;
        let mut args = [out_at, client.as_ptr() as usize, 0xDEAD_0003, name, len, Arc::into_raw(props.clone()) as usize, 0xDEAD_0007, 8, 9, 0, 0xDEAD_000B, 0, 0xDEAD_000D];
        let [a, b, c, d, e, f, g, h, i, j, k, l, m] = args;
        assert_eq!(unsafe { enqueue(a, b, c, d, e, f, g, h, i, j, k, l, m) }, out_at);
        assert_eq!(Arc::strong_count(&props), 1, "the properties are freed once");
        let mut seen = SEEN.get();
        (args[1], seen[1]) = (0, 0);
        assert_eq!(seen, args, "all else is passed on as it came");
        out != -1
    }

    fn send_named(name: &str) -> bool {
        send(name.as_ptr() as usize, name.len())
    }

    #[test]
    fn no_track_drops_events_and_frees_them() {
        let _one = alone();
        ORIGINAL.store(discord as Enqueue as usize, Ordering::Release);
        let before = STOPPED.load(Ordering::Relaxed);
        for name in ["settings_pane_viewed", "channel_opened", "voice_quality_periodic_stats", "problem", ""] {
            assert!(!send_named(name), "{name}");
        }
        // Not a name at all: must not be read.
        assert!(!send(8, usize::MAX));
        assert!(!send(0, 0));
        assert_eq!(STOPPED.load(Ordering::Relaxed) - before, 7);
        assert_eq!(status(), format!("stopped {} usage events", before + 7));
    }

    #[test]
    fn what_the_person_sends_goes_through() {
        let _one = alone();
        ORIGINAL.store(discord as Enqueue as usize, Ordering::Release);
        let before = STOPPED.load(Ordering::Relaxed);
        for name in ["call_report_problem", "overlay_bug_report", "iar_feedback_submitted", "premium_app_cancellation_survey_submitted", "video_background_feedback", "game_profile_feedback", "smart_search_feedback_given", "tns_sku_report_submitted", "overlay_disabled_survey", "sentiment_survey_actioned", "user_settings_report_incorrect_game_detection"] {
            assert!(send_named(name), "{name}");
        }
        assert_eq!(STOPPED.load(Ordering::Relaxed), before, "nothing the person sent is counted");
    }

    /// `mov rax, rdx`: returns the client it was called with.
    const RETURNS_THIS: &[u8] = &[0x48, 0x89, 0xD0];

    #[test]
    fn start_hooks_the_queue_and_checks_the_gate() {
        let _one = alone();
        let call = |base: usize, name: &str| {
            let f: Enqueue = unsafe { std::mem::transmute(base) };
            unsafe { f(1, 77, 0, name.as_ptr() as usize, name.len(), 0, 0, 0, 0, 0, 0, 0, 0) }
        };
        // Without a gate inside our stand-in, Discord would read past it.
        for gate in [None, Some(0xFF8)] {
            let (mut report, base) = image(&[("analytics.enqueue", RETURNS_THIS)]);
            report.constants.extend(gate.map(|g| ("analytics.enabled".to_string(), g)));
            let e = start(&Host { report: &report, base }).unwrap_err();
            assert!(e.contains("analytics.enabled"), "{e}");
            assert_eq!(call(base, "x"), 77, "not hooked");
        }
        let (mut report, base) = image(&[("analytics.enqueue", RETURNS_THIS)]);
        report.constants.insert("analytics.enabled".into(), 0xFF7);
        start(&Host { report: &report, base }).unwrap();
        assert_eq!(call(base, "call_report_problem"), 77);
        let stand_in = call(base, "channel_opened");
        assert_ne!(stand_in, 77);
        assert_eq!(unsafe { *(stand_in as *const [u8; 0x1000]) }, [0; 0x1000]);
    }
}
