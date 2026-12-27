//! Its hook must be gone again.

use ruscord_plugin::{Host, Original};

ruscord_plugin::export!(start);

type Number = unsafe extern "C-unwind" fn() -> u32;

static ORIGINAL: Original<Number> = Original::new();

unsafe extern "C-unwind" fn detour() -> u32 {
    0
}

fn start(host: &Host) -> Result<(), String> {
    unsafe { host.hook("test.other", detour as Number, &ORIGINAL)? };
    Err("no luck".into())
}
