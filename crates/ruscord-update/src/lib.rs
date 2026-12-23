//! Signed updates from GitHub, for Ruscord itself and for its plugin pack.
//!
//! Everything goes through [`updater::Updater`], and there is none without
//! real release keys in the build.

pub mod error;
pub mod github;
pub mod hash;
pub mod http;
pub mod keys;
pub mod locked;
pub mod manifest;
pub mod sign;
pub mod store;
pub mod swap;
#[cfg(test)]
pub(crate) mod testing;
pub mod updater;
pub mod version;

pub use error::Error;
pub use github::Repo;
pub use manifest::Channel;
pub use updater::{installer_was_here, Agreed, Offer, Pack, Plugins, Updater, WentBack};
pub use version::Version;
