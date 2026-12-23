//! Leaving word for the installer about how the start went.

use ruscord_scan::status::Status;

use crate::log;

/// How far the DLL got. `Err` says why something is missing.
pub struct Start {
    pub discord: Option<String>,
    pub loaded: bool,
    pub category: Result<(), String>,
}

pub fn status(pid: u32, start: Start) -> Status {
    Status {
        pid,
        ruscord: env!("CARGO_PKG_VERSION").into(),
        discord: start.discord,
        loaded: start.loaded,
        category: start.loaded && start.category.is_ok(),
        reason: start.category.err(),
    }
}

/// Best effort, like the log.
pub fn write(start: Start) {
    if let Err(e) = status(std::process::id(), start).write(&log::home()) {
        log::append(&format!("could not write the status file: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reason_goes_with_what_is_missing() {
        let of = |loaded, category: Result<(), &str>| {
            let s = status(7, Start { discord: Some("2".into()), loaded, category: category.map_err(Into::into) });
            assert_eq!((s.pid, s.discord.as_deref()), (7, Some("2")));
            (s.loaded, s.category, s.reason)
        };
        assert_eq!(of(true, Ok(())), (true, true, None));
        assert_eq!(of(true, Err("why")), (true, false, Some("why".into())));
        assert_eq!(of(false, Err("panic")), (false, false, Some("panic".into())));
    }
}
