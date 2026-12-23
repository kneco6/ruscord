//! Ruscord's installer: takes over how Discord is started, and gives it back.

pub mod checks;
pub mod fake;
pub mod look;
mod paint;
mod popup;
pub mod run;
pub mod shortcut;
pub mod steps;
pub mod takeover;
pub mod view;
pub mod window;
pub mod work;

pub(crate) mod reg;
#[cfg(test)]
mod factory;
#[cfg(test)]
pub(crate) mod testdir;
#[cfg(test)]
pub(crate) mod testpc;
