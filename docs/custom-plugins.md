# Custom plugins

You can write a plugin for Ruscord in Rust and use it without changing Ruscord. A custom plugin is a small DLL with a file that describes it.

> [!CAUTION]
> A custom plugin runs as part of Discord. It can read and do everything Discord can, also with your account. Ruscord does not check what it does. Only use one if you trust who made it, or if you read and built its code yourself.

## Install one

1. On Ruscord's Plugins page, open the plugins folder. It is `%LOCALAPPDATA%\Ruscord\plugins`.
2. Put the plugin's folder in there. It holds `plugin.json` and the `.dll` file:

   ```text
   plugins\
     hello\
       plugin.json
       hello_plugin.dll
   ```

3. Click **Reload** on the Plugins page. Ruscord looks for new and changed folders and shows them. It does not run anything yet.
4. Turn the plugin on, read the warning, and restart Discord. A plugin only ever starts together with Discord.

If a plugin does not show up, `logs\ruscord.log` in Ruscord's folder says why.

**New version of a plugin:** the warning names the start of the file's SHA-256. If the DLL changes, the plugin is paused until you turn it on again. While Discord runs a plugin, Windows does not let anybody replace its DLL, so quit Discord first.

**Remove one:** turn it off, quit Discord and delete its folder.

## Write one

You need Rust on Windows (64-bit). The finished example is in [`examples/hello-plugin`](../examples/hello-plugin). It writes one line to the log.

`Cargo.toml`:

```toml
[package]
name = "hello-plugin"
version = "1.0.0"
edition = "2021"
license = "GPL-3.0-or-later"

[lib]
crate-type = ["cdylib"]

[dependencies]
ruscord-plugin = { git = "https://github.com/kneco6/ruscord" }
```

`src/lib.rs`:

```rust
use ruscord_plugin::Host;

ruscord_plugin::export!(start);

fn start(host: &Host) -> Result<(), String> {
    host.log("hello from a custom plugin");
    Ok(())
}
```

Build it with `cargo build --release`. The DLL is `target\release\hello_plugin.dll`. Copy it into the plugin's folder, next to `plugin.json`.

### plugin.json

```json
{
  "id": "hello",
  "name": "Hello",
  "description": "Writes a line to Ruscord's log when Discord starts.",
  "author": "Your name",
  "link": "https://github.com/you/hello-plugin",
  "tags": ["Example"],
  "needs": [],
  "dll": "hello_plugin.dll",
  "interface": 1
}
```

| Field | What it is |
|---|---|
| `id` | Up to 40 of a-z, 0-9 and `-`. Never change it: the person's choice is saved under it. It must not be the id of a plugin in Ruscord or of another custom one |
| `name` | Up to 40 characters |
| `description` | What it does, up to 300 characters |
| `author` | Your name. For several people, use `"authors": ["Ann", "Bo"]` instead, up to 5 |
| `link` | Optional. Where the code is, starting with `https://` |
| `tags` | Optional. Up to 5 short words |
| `needs` | Optional. Roles of the Discord functions it cannot work without. If one is missing, the plugin does not start |
| `dll` | Name of the DLL in the same folder, with only letters, digits, `-` and `_` before `.dll` |
| `interface` | The version of the interface between Ruscord and the plugin, now `1` |

All other fields are errors, so that a typing mistake does not go unnoticed.

### What Ruscord gives you

`start` runs once, on Discord's main thread, before any of Discord's own code. Use it to put in your hooks. `Host` only works in there:

| | |
|---|---|
| `host.address("role")` | The address of a Discord function |
| `host.function::<F>("role")` | The same, to call it |
| `host.constant("name")` | A number that Ruscord found, such as the place of a field |
| `host.hook("role", detour, &ORIGINAL)` | Your function runs instead of Discord's. `ORIGINAL.get()` leads to Discord's |
| `host.log("text")` | Writes a line to Ruscord's log. Later, and from any thread, use `ruscord_plugin::log("text")` |

A hook looks like this. The role and the type are made up:

```rust
use ruscord_plugin::{safely, Host, Original};

type Notify = unsafe extern "C-unwind" fn(app: usize, id: u64);

static ORIGINAL: Original<Notify> = Original::new();

unsafe extern "C-unwind" fn detour(app: usize, id: u64) {
    safely("notify", || ruscord_plugin::log(&format!("it is {id}")));
    if let Some(original) = ORIGINAL.get() {
        unsafe { original(app, id) }
    }
}

fn start(host: &Host) -> Result<(), String> {
    // SAFETY: that is the type of this function.
    unsafe { host.hook("some.role", detour as Notify, &ORIGINAL) }
}
```

**Good to know**
- A **role** is Ruscord's name for a function in Discord. Ruscord finds them again in each version of Discord by how they look. The roles are in [`crates/ruscord-scan/src/locate`](../crates/ruscord-scan/src/locate). You can only use those: there is no search for others.
- **Roles change.** A new version of Discord can take one away or change the type of its function, and a new version of Ruscord can rename or remove one. Then your plugin no longer starts, or it has to be changed. Nobody promises that a role stays.
- Only one hook fits into a function. If a plugin in Ruscord hooked it already, `host.hook` gives an error. Custom plugins start last, in the order of their names.
- A wrong type for a function crashes Discord. After a crash, all plugins stay off for one start.
- No panic may leave a detour, or Discord ends. Put your own code into `safely`. A panic or an error in `start` only means that the plugin did not start. Its hooks are then taken out again.
- Your DLL is never unloaded while Discord runs.
- It must be **one** DLL. Ruscord does not load others from the plugin's folder, because their changes would not be noticed. Windows' own are fine. With Rust's MSVC toolchain, build with `RUSTFLAGS=-C target-feature=+crt-static`, so that it does not need Microsoft's runtime.
- A plugin may write up to 1000 lines to the log in one run.

### Without the crate

The interface is plain C, in [`crates/ruscord-plugin/src/abi.rs`](../crates/ruscord-plugin/src/abi.rs): the DLL exports `ruscord_plugin_start`, which gets a table of functions and gives 0 if all went well. If the interface changes in a way that breaks plugins, its number goes up, and Ruscord says in the log that the plugin is made for another one.

## License

Ruscord is free software under GPL-3.0-or-later, and so is the crate `ruscord-plugin`, which becomes part of your DLL. If you pass on a plugin that uses it, the plugin has to be under a license that fits, such as GPL-3.0-or-later, and people must be able to get its code.
