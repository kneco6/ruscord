//! What Ruscord and a plugin's DLL agree on. Plain C, so that it stays the same
//! whatever Rust either of them was built with.
//!
//! A new version may add functions at the end of [`RuscordHost`] and keep the
//! number. Anything else gets a new number.

use std::ffi::c_void;
use std::sync::atomic::AtomicUsize;

/// The number in `plugin.json` and in [`RuscordHost::interface`].
pub const INTERFACE: u32 = 1;

/// The one function that a plugin's DLL exports, a [`Start`].
pub const START: &str = "ruscord_plugin_start";

/// Called once, on Discord's main thread, before any of Discord's own code.
/// It gives 0 if the plugin runs. No panic may leave it.
pub type Start = unsafe extern "C" fn(host: *const RuscordHost) -> i32;

/// What a plugin's start gives if it panicked, or if this Ruscord is not the
/// one it was built for. Any other number but 0 is an error of its own.
pub const PANICKED: i32 = -1;
pub const WRONG_HOST: i32 = -2;

/// What Ruscord does for a plugin. Each plugin gets a table of its own, which
/// stays where it is until Discord ends. Every function takes that table first.
/// Texts are UTF-8 with a length, without a zero at the end, and are only read
/// during the call. No function panics or unwinds.
///
/// `find`, `constant` and `hook` work **only during the start, on its thread**.
/// Later they give their error.
#[repr(C)]
pub struct RuscordHost {
    /// Bytes of this table. More than the plugin knows is fine.
    pub size: u32,
    pub interface: u32,
    /// Address of the Discord function with this role; it stays valid until
    /// Discord ends. 0 if there is none, or if it is not the one that the scan
    /// saw, for example because something else hooked it.
    pub find: unsafe extern "C" fn(host: *const RuscordHost, role: *const u8, len: usize) -> usize,
    /// Writes a number that the scan found to `out`, and gives 0. Otherwise
    /// `out` stays as it is.
    pub constant: unsafe extern "C" fn(host: *const RuscordHost, name: *const u8, len: usize, out: *mut u32) -> i32,
    /// Makes the function with this role jump to `detour`, a function of the
    /// same type, and gives 0. `original` gets the address that still runs the
    /// original, before the first jump can happen. Both must stay until Discord
    /// ends, so `original` is a `static`. If the start gives an error, its hooks
    /// are taken out again.
    pub hook: unsafe extern "C" fn(host: *const RuscordHost, role: *const u8, len: usize, detour: *const c_void, original: *const AtomicUsize) -> i32,
    /// Writes a line to Ruscord's log, with the plugin's id before it. From any
    /// thread, until Discord ends.
    pub log: unsafe extern "C" fn(host: *const RuscordHost, text: *const u8, len: usize),
    /// Why the last call on this thread gave its error. Copies up to `room`
    /// bytes to `buffer` and gives the length of the whole text. From any
    /// thread, until Discord ends.
    pub last_error: unsafe extern "C" fn(host: *const RuscordHost, buffer: *mut u8, room: usize) -> usize,
}
