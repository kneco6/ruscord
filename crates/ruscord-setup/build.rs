//! What Windows shows about the programs, put into them without windres,
//! which the pinned GNU toolchain lacks.

use std::path::Path;

fn main() {
    // The defaults are what the installer needs: runs without admin rights
    // whatever its name, sharp on every screen, common controls 6.
    embed_manifest::embed_manifest(embed_manifest::new_manifest("Ruscord.Installer")).expect("the manifest is embedded");
    let out = std::env::var("OUT_DIR").unwrap();
    // For `system_dlls.rs`: the pinned GNU ld ignores what that says, the LLVM
    // one beside it does not. The pinned gcc runs whatever is called `ld`.
    let rustc = std::process::Command::new(std::env::var("RUSTC").unwrap()).args(["--print", "sysroot"]).output().expect("rustc runs");
    let sysroot = String::from_utf8(rustc.stdout).unwrap();
    let lld = Path::new(sysroot.trim()).join("lib/rustlib/x86_64-pc-windows-gnu/bin/rust-lld.exe");
    let linker = Path::new(&out).join("linker");
    std::fs::create_dir_all(&linker).unwrap();
    let ld = linker.join("ld.exe");
    if !ld.exists() {
        // It is big, so a second name for it is better than a copy.
        std::fs::hard_link(&lld, &ld).or_else(|_| std::fs::copy(&lld, &ld).map(|_| ())).expect("the toolchain has rust-lld.exe");
    }
    for (bin, about) in [("RuscordInstaller", "Ruscord installer"), ("ruscord", "Ruscord")] {
        let file = Path::new(&out).join(format!("{bin}-version.o"));
        std::fs::write(&file, object(&version_info(bin, about))).expect("the version details are written");
        println!("cargo:rustc-link-arg-bin={bin}={}", file.display());
        println!("cargo:rustc-link-arg-bin={bin}=-B{}", linker.display());
    }
    std::fs::write(Path::new(&out).join("files.rs"), files()).unwrap();
    println!("cargo:rerun-if-changed=build.rs");
}

/// What the installer installs. tools/package.ps1 names the folder with the
/// finished `ruscord.exe` and `ruscord.dll`; other builds install nothing.
fn files() -> String {
    println!("cargo:rerun-if-env-changed=RUSCORD_FILES");
    let bytes = |name: &str| match std::env::var("RUSCORD_FILES") {
        Ok(folder) => {
            let file = Path::new(&folder).join(name);
            assert!(file.is_file(), "{} is missing", file.display());
            println!("cargo:rerun-if-changed={}", file.display());
            format!("include_bytes!({:?})", file.display().to_string())
        }
        Err(_) => "&[]".into(),
    };
    format!("const FILES: Inside = Inside {{ exe: {}, dll: {} }};\n", bytes("ruscord.exe"), bytes("ruscord.dll"))
}

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

fn pad(b: &mut Vec<u8>) {
    b.resize(b.len().next_multiple_of(4), 0);
}

/// One block of a VERSIONINFO resource. `chars`: the length of a text value.
fn block(key: &str, value: &[u8], chars: Option<usize>, children: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![0; 2];
    b.extend((chars.unwrap_or(value.len()) as u16).to_le_bytes());
    // Text or binary.
    b.extend(u16::from(chars.is_some() || value.is_empty()).to_le_bytes());
    b.extend(wide(key));
    pad(&mut b);
    b.extend(value);
    for c in children {
        pad(&mut b);
        b.extend(c);
    }
    let len = b.len() as u16;
    b[..2].copy_from_slice(&len.to_le_bytes());
    b
}

fn version_info(bin: &str, about: &str) -> Vec<u8> {
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let part = |name: &str| std::env::var(format!("CARGO_PKG_VERSION_{name}")).unwrap().parse::<u32>().unwrap();
    let (high, low) = (part("MAJOR") << 16 | part("MINOR"), part("PATCH") << 16);
    // VS_FIXEDFILEINFO: signature, its version, file and product version,
    // flags mask, flags, Windows NT, an application, no subtype, no date.
    let fixed = [0xFEEF_04BD, 0x1_0000, high, low, high, low, 0x3F, 0, 0x4_0004, 1, 0, 0, 0];
    let fixed: Vec<u8> = fixed.into_iter().flat_map(u32::to_le_bytes).collect();
    let texts: Vec<_> = [
        ("CompanyName", "Ruscord"),
        ("FileDescription", about),
        ("FileVersion", &version),
        ("InternalName", bin),
        ("OriginalFilename", &format!("{bin}.exe")),
        ("ProductName", "Ruscord"),
        ("ProductVersion", &version),
    ]
    .iter()
    .map(|(k, v)| block(k, &wide(v), Some(v.encode_utf16().count() + 1), &[]))
    .collect();
    // US English, Unicode.
    let strings = block("StringFileInfo", &[], None, &[block("040904b0", &[], None, &texts)]);
    let language = block("VarFileInfo", &[], None, &[block("Translation", &[0x09, 0x04, 0xB0, 0x04], None, &[])]);
    block("VS_VERSION_INFO", &fixed, None, &[strings, language])
}

/// An object file for the linker with one resource: type 16 (version), name 1.
fn object(data: &[u8]) -> Vec<u8> {
    const DATA_AT: u32 = 3 * 24 + 16;
    let mut section = Vec::new();
    // Type, name and language: a folder with one entry each.
    for (id, next) in [(16u32, 0x8000_0000u32 | 24), (1, 0x8000_0000 | 48), (0x409, 72)] {
        section.extend([0; 12]);
        section.extend([0, 0, 1, 0]);
        section.extend(id.to_le_bytes());
        section.extend(next.to_le_bytes());
    }
    // Where the data is (filled in by the linker), its size, code page 0.
    section.extend([DATA_AT, data.len() as u32, 0, 0].into_iter().flat_map(u32::to_le_bytes));
    section.extend(data);
    pad(&mut section);

    let raw_at = 20 + 40u32;
    let relocation_at = raw_at + section.len() as u32;
    let symbols_at = relocation_at + 10;
    let mut o = Vec::new();
    // File header: x64, one section, one symbol.
    o.extend([0x8664u16, 1].into_iter().flat_map(u16::to_le_bytes));
    o.extend([0, symbols_at, 1, 0].into_iter().flat_map(u32::to_le_bytes));
    // Section header: initialised data, readable, on 4 bytes.
    o.extend(b".rsrc\0\0\0");
    o.extend([0, 0, section.len() as u32, raw_at, relocation_at, 0].into_iter().flat_map(u32::to_le_bytes));
    o.extend([1, 0, 0, 0]);
    o.extend(0x4030_0040u32.to_le_bytes());
    o.extend(section);
    // Relocation: the data's address, relative to the image (ADDR32NB).
    o.extend(72u32.to_le_bytes());
    o.extend(0u32.to_le_bytes());
    o.extend(3u16.to_le_bytes());
    // Symbol: the section itself, static. Then an empty string table.
    o.extend(b".rsrc\0\0\0");
    o.extend(0u32.to_le_bytes());
    o.extend([1u16, 0].into_iter().flat_map(u16::to_le_bytes));
    o.extend([3, 0]);
    o.extend(4u32.to_le_bytes());
    o
}
