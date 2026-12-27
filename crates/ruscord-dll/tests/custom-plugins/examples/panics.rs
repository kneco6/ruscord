ruscord_plugin::export!(start);

fn start(_: &ruscord_plugin::Host) -> Result<(), String> {
    panic!("on purpose")
}
