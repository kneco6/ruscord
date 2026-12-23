//! Ruscord launcher: finds a Phoenix install and starts it with ruscord.dll.

pub(crate) mod boot;
pub mod cache;
pub mod cli;
pub mod discord;
pub mod guard;
pub mod hook;
pub mod inject;
pub mod install;
pub mod log;
pub mod procs;
pub mod restart;
pub mod start;
#[cfg(test)]
pub(crate) mod testdir;
pub mod watch;
pub mod winver;
