//! Offline scanner for Discord Phoenix builds: finds anchor strings, the
//! code that references them, and the functions that code lives in.
//! Read-only: never writes to or runs the target file.

pub mod anchors;
pub mod disasm;
pub mod locate;
pub mod pdata;
pub mod pe;
pub mod report;
pub mod status;
pub mod strings;
pub mod xref;

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod testpe;

pub use pe::{PeImage, ScanError, Section};
