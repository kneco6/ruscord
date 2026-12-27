//! Uses everything that Ruscord offers.

use ruscord_plugin::{safely, Host, Original};

ruscord_plugin::export!(start);

type Number = unsafe extern "C-unwind" fn() -> u32;

static ORIGINAL: Original<Number> = Original::new();
static SECOND: Original<Number> = Original::new();

unsafe extern "C-unwind" fn detour() -> u32 {
    let _ = safely("the detour", || panic!("on purpose"));
    unsafe { ORIGINAL.get().unwrap()() + 1 }
}

fn start(host: &Host) -> Result<(), String> {
    let gone = host.address("test.gone").unwrap_err();
    let before = unsafe { host.function::<Number>("test.number")?() };
    unsafe { host.hook("test.number", detour as Number, &ORIGINAL)? };
    let again = unsafe { host.hook("test.number", detour as Number, &SECOND) }.unwrap_err();
    host.log(&format!("before {before}, constant {}, {gone}, {again}", host.constant("test.constant")?));
    // As a plugin that works on after its start.
    let _ = std::thread::spawn(|| ruscord_plugin::log("from a thread")).join();
    Ok(())
}
