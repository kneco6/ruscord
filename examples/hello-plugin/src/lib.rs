//! The smallest custom plugin: it writes a line to Ruscord's log.

use ruscord_plugin::Host;

ruscord_plugin::export!(start);

fn start(host: &Host) -> Result<(), String> {
    host.log("hello from a custom plugin");
    Ok(())
}
