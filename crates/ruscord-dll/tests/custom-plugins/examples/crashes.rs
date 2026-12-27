ruscord_plugin::export!(start);

fn start(_: &ruscord_plugin::Host) -> Result<(), String> {
    unsafe { (std::hint::black_box(0x10usize) as *mut u32).write_volatile(1) };
    Ok(())
}
