//! Options of a plugin: what the person can set in the plugin's window.
//!
//! An option is a `static`, listed in `Plugin::options`:
//!
//! ```ignore
//! static LOG_EDITS: Opt = Opt::switch("log-edits", "Log Edits", "Keeps the old text of edited messages.", true);
//! static STYLE: Opt = Opt::choice("style", "Delete Style", "How deleted messages look.", &[("text", "Red text"), ("overlay", "Red overlay")], 0);
//! static ZOOM: Opt = Opt::number("zoom", "Zoom", "How much larger.", Range { min: 1.0, max: 50.0, step: 0.5 }, 2.0);
//! static SIZE: Opt = Opt::slider("size", "Lens Size", "How wide the lens is.", &[50.0, 100.0, 150.0, 200.0], 100.0);
//! static IGNORED: Opt = Opt::text("ignored", "Ignore Users", "Ids of users, with commas between them.", "");
//! ```
//!
//! `LOG_EDITS.on()`, `STYLE.chosen()`, `ZOOM.value()` and `IGNORED.typed()` give
//! what is set now, from any thread. Read them when they are needed: a change
//! counts at once. If it can't, add `.at_restart()`.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};

use serde_json::Value;

/// Longest text that is kept.
pub const MAX_TEXT: usize = 2000;
/// More would be too close together to click.
const MAX_MARKS: usize = 26;

pub struct Opt {
    /// Name in `ruscord.json`; never changes.
    pub key: &'static str,
    pub name: &'static str,
    /// Below the name; may be empty.
    pub description: &'static str,
    pub kind: Kind,
    /// A change counts from the next start on.
    pub restart: bool,
    /// On or off, the number of the choice, or the bits of the number.
    now: AtomicU64,
    /// Nothing means the default.
    text: Mutex<Option<String>>,
}

pub enum Kind {
    Switch { default: bool },
    /// Each choice's name in `ruscord.json`, and the one the person reads.
    Choice { choices: &'static [(&'static str, &'static str)], default: usize },
    Number { range: Range, default: f64 },
    /// From the lowest mark up. If it `sticks`, there is nothing between them.
    Slider { marks: &'static [f64], default: f64, sticks: bool },
    Text { default: &'static str },
}

#[derive(Clone, Copy)]
pub struct Range {
    pub min: f64,
    pub max: f64,
    /// Only for the control; a value between two steps is fine.
    pub step: f64,
}

impl Opt {
    pub const fn switch(key: &'static str, name: &'static str, description: &'static str, default: bool) -> Opt {
        Opt::new(key, name, description, Kind::Switch { default })
    }

    pub const fn choice(key: &'static str, name: &'static str, description: &'static str, choices: &'static [(&'static str, &'static str)], default: usize) -> Opt {
        assert!(default < choices.len());
        Opt::new(key, name, description, Kind::Choice { choices, default })
    }

    pub const fn number(key: &'static str, name: &'static str, description: &'static str, range: Range, default: f64) -> Opt {
        assert!(range.min <= default && default <= range.max && range.step > 0.0);
        Opt::new(key, name, description, Kind::Number { range, default })
    }

    /// Where the original has a slider. It is dragged or clicked, from mark to
    /// mark.
    pub const fn slider(key: &'static str, name: &'static str, description: &'static str, marks: &'static [f64], default: f64) -> Opt {
        assert!(marks.len() >= 2 && marks.len() <= MAX_MARKS);
        let (mut n, mut found) = (0, false);
        while n < marks.len() {
            assert!(n == 0 || marks[n - 1] < marks[n]);
            found = found || marks[n] == default;
            n += 1;
        }
        assert!(found);
        Opt::new(key, name, description, Kind::Slider { marks, default, sticks: true })
    }

    /// A slider that also takes what is between its marks, from elsewhere.
    pub const fn between(mut self) -> Opt {
        if let Kind::Slider { sticks, .. } = &mut self.kind {
            *sticks = false;
        }
        self
    }

    pub const fn text(key: &'static str, name: &'static str, description: &'static str, default: &'static str) -> Opt {
        Opt::new(key, name, description, Kind::Text { default })
    }

    const fn new(key: &'static str, name: &'static str, description: &'static str, kind: Kind) -> Opt {
        let now = AtomicU64::new(first(&kind));
        Opt { key, name, description, kind, restart: false, now, text: Mutex::new(None) }
    }

    /// For what is only read when the plugin starts.
    pub const fn at_restart(mut self) -> Opt {
        self.restart = true;
        self
    }

    /// Whether a switch is on.
    pub fn on(&self) -> bool {
        matches!(self.kind, Kind::Switch { .. }) && self.now.load(Relaxed) != 0
    }

    /// Which choice is made, counted from 0.
    pub fn chosen(&self) -> usize {
        if let Kind::Choice { .. } = self.kind { self.now.load(Relaxed) as usize } else { 0 }
    }

    /// The number that is set.
    pub fn value(&self) -> f64 {
        if let Kind::Number { .. } | Kind::Slider { .. } = self.kind { f64::from_bits(self.now.load(Relaxed)) } else { 0.0 }
    }

    /// The text that is set.
    pub fn typed(&self) -> String {
        let Kind::Text { default } = self.kind else { return String::new() };
        self.text.lock().unwrap_or_else(PoisonError::into_inner).clone().unwrap_or_else(|| default.into())
    }

    /// What is set now, as it is saved.
    pub fn json(&self) -> Value {
        match self.kind {
            Kind::Switch { .. } => self.on().into(),
            Kind::Choice { choices, .. } => choices[self.chosen()].0.into(),
            Kind::Number { .. } | Kind::Slider { .. } => self.value().into(),
            Kind::Text { .. } => self.typed().into(),
        }
    }

    /// Whether `value` can be set.
    pub fn takes(&self, value: &Value) -> bool {
        matches!(self.kind, Kind::Text { .. }) && value.as_str().is_some_and(|t| t.len() <= MAX_TEXT) || self.bits(value).is_some()
    }

    /// Sets it for this run only; `Choices::set_option` also saves it. False
    /// if the value does not fit, and then nothing changes.
    pub(super) fn set_json(&self, value: &Value) -> bool {
        if !self.takes(value) {
            return false;
        }
        match self.bits(value) {
            Some(bits) => self.now.store(bits, Relaxed),
            None => *self.text.lock().unwrap_or_else(PoisonError::into_inner) = value.as_str().map(String::from),
        }
        true
    }

    pub(super) fn reset(&self) {
        self.now.store(first(&self.kind), Relaxed);
        *self.text.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    fn bits(&self, value: &Value) -> Option<u64> {
        match self.kind {
            Kind::Switch { .. } => value.as_bool().map(u64::from),
            Kind::Choice { choices, .. } => choices.iter().position(|c| value == c.0).map(|n| n as u64),
            Kind::Number { range, .. } => value.as_f64().filter(|n| (range.min..=range.max).contains(n)).map(f64::to_bits),
            Kind::Slider { marks, sticks, .. } => value.as_f64().filter(|n| marks.contains(n) || (!sticks && *n > marks[0] && *n < marks[marks.len() - 1])).map(f64::to_bits),
            Kind::Text { .. } => None,
        }
    }
}

const fn first(kind: &Kind) -> u64 {
    match kind {
        Kind::Switch { default } => *default as u64,
        Kind::Choice { default, .. } => *default as u64,
        Kind::Number { default, .. } | Kind::Slider { default, .. } => default.to_bits(),
        Kind::Text { .. } => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn switch() -> Opt {
        Opt::switch("s", "S", "", true)
    }
    fn choice() -> Opt {
        Opt::choice("c", "C", "", &[("red", "Red text"), ("bar", "Red bar")], 1)
    }
    fn number() -> Opt {
        Opt::number("n", "N", "", Range { min: 1.0, max: 5.0, step: 0.5 }, 2.0)
    }
    fn text() -> Opt {
        Opt::text("t", "T", "", "old")
    }

    #[test]
    fn an_option_starts_with_its_default() {
        assert!(switch().on());
        assert!(!Opt::switch("s", "S", "", false).on());
        assert_eq!(choice().chosen(), 1);
        assert_eq!(number().value(), 2.0);
        assert_eq!(text().typed(), "old");
        assert_eq!([switch().json(), choice().json(), number().json(), text().json()], [json!(true), json!("bar"), json!(2.0), json!("old")]);
    }

    #[test]
    fn what_was_saved_comes_back() {
        for (opt, new) in [(switch(), json!(false)), (choice(), json!("red")), (number(), json!(4.5)), (text(), json!("new"))] {
            assert!(opt.set_json(&new));
            assert_eq!(opt.json(), new);
        }
        let n = number();
        assert!(n.set_json(&json!(3)), "a person may write it without a point");
        assert_eq!(n.value(), 3.0);
    }

    #[test]
    fn a_value_that_does_not_fit_changes_nothing() {
        let bad = [json!(null), json!([]), json!("blue"), json!(0), json!(5.5), json!(-1), json!(1e300)];
        for opt in [switch(), choice(), number()] {
            let before = opt.json();
            for value in &bad {
                assert!(!opt.set_json(value), "{} {value}", opt.key);
            }
            assert_eq!(opt.json(), before);
        }
        assert!(!text().set_json(&json!(5)));
        assert!(!text().set_json(&json!("x".repeat(MAX_TEXT + 1))));
    }

    #[test]
    fn a_slider_only_takes_its_marks() {
        let s = Opt::slider("z", "Z", "", &[1.0, 1.5, 4.0], 1.5);
        assert_eq!((s.value(), s.json()), (1.5, json!(1.5)));
        for bad in [json!(2), json!(0), json!("1"), json!(null)] {
            assert!(!s.set_json(&bad) && s.value() == 1.5);
        }
        assert!(s.set_json(&json!(4)) && s.value() == 4.0);
        s.reset();
        assert_eq!(s.value(), 1.5);
        let free = Opt::slider("z", "Z", "", &[1.0, 1.5, 4.0], 1.5).between();
        assert_eq!([1.0, 1.3, 4.0].map(|n| free.takes(&json!(n))), [true; 3]);
        assert_eq!([0.9, 4.1].map(|n| free.takes(&json!(n))), [false; 2]);
    }

    #[test]
    fn reset_brings_the_default_back() {
        for (opt, new) in [(switch(), json!(false)), (choice(), json!("red")), (number(), json!(4.5)), (text(), json!("new"))] {
            let before = opt.json();
            opt.set_json(&new);
            opt.reset();
            assert_eq!(opt.json(), before);
        }
    }

    #[test]
    fn only_some_wait_for_a_restart() {
        assert!(!switch().restart);
        assert!(switch().at_restart().restart);
    }
}
