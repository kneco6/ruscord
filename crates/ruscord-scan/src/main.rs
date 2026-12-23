//! `ruscord-scan <exe> [--json]`: report which Ruscord anchors and
//! functions a Phoenix build has.
//! `ruscord-scan refs <exe> <text>`: list the functions that use a string.
//! `ruscord-scan func <exe> <rva-hex>`: disassemble the function containing an RVA.
//! `ruscord-scan callers <exe> <rva-hex>`: list the direct callers of a function.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use ruscord_scan::disasm::{callers, funcs_referencing, listing};
use ruscord_scan::pdata::Pdata;
use ruscord_scan::pe::PeImage;
use ruscord_scan::report::{scan, Status};

const USAGE: &str = "usage: ruscord-scan <exe> [--json] | ruscord-scan refs <exe> <text> | ruscord-scan func|callers <exe> <rva-hex>";

/// `refs`, `func` and `callers`: recon helpers over a read-only map of the exe.
fn recon(cmd: &str, exe: &str, arg: &str) -> Result<String, String> {
    let file = std::fs::File::open(exe).map_err(|e| format!("{exe}: {e}"))?;
    // SAFETY: read-only map; a file changing underneath only gives wrong output.
    let map = unsafe { memmap2::Mmap::map(&file) }.map_err(|e| e.to_string())?;
    let pe = PeImage::parse(&map).map_err(|e| e.to_string())?;
    let pdata = Pdata::parse(&pe).map_err(|e| e.to_string())?;
    match cmd {
        "refs" => Ok(funcs_referencing(&pe, &pdata, arg)
            .iter()
            .map(|f| format!("{:#x}..{:#x} ({} bytes)\n", f.begin, f.end, f.end - f.begin))
            .collect()),
        _ => {
            let rva = u32::from_str_radix(arg.trim_start_matches("0x"), 16).map_err(|e| format!("{arg}: {e}"))?;
            if cmd == "callers" {
                return Ok(callers(&pe, &pdata, rva)
                    .iter()
                    .map(|(at, f)| format!("{at:#x} in {:#x}..{:#x} ({} bytes)\n", f.begin, f.end, f.end - f.begin))
                    .collect());
            }
            let f = pdata.containing(rva).ok_or(format!("no function contains {rva:#x}"))?;
            Ok(format!("; {:#x}..{:#x}\n{}", f.begin, f.end, listing(&pe, f)))
        }
    }
}

fn label(status: Status) -> &'static str {
    match status {
        Status::Found => "FOUND",
        Status::Missing => "MISSING",
        Status::Ambiguous => "AMBIG",
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [cmd, exe, arg] = args.as_slice() {
        if ["refs", "func", "callers"].contains(&cmd.as_str()) {
            return match recon(cmd, exe, arg) {
                Ok(out) => {
                    print!("{out}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("ruscord-scan: {e}");
                    ExitCode::from(2)
                }
            };
        }
    }
    let mut json = false;
    let mut path: Option<PathBuf> = None;
    for arg in std::env::args_os().skip(1) {
        if arg == "--json" {
            json = true;
        } else if path.is_none() {
            path = Some(arg.into());
        } else {
            eprintln!("{USAGE}");
            return ExitCode::from(1);
        }
    }
    let Some(path) = path else {
        eprintln!("{USAGE}");
        return ExitCode::from(1);
    };

    let t = Instant::now();
    let rep = match scan(&path) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("ruscord-scan: {}: {e}", path.display());
            return ExitCode::from(2);
        }
    };
    let took = t.elapsed();

    if json {
        println!("{}", serde_json::to_string_pretty(&rep).expect("report serializes"));
        return ExitCode::SUCCESS;
    }
    println!("{}  ({} bytes, .text {:#x}, {} functions)", rep.file, rep.file_size, rep.text_size, rep.pdata_entries);
    for a in &rep.anchors {
        let status = label(a.status);
        let funcs: Vec<String> = a
            .code_refs
            .iter()
            .map(|r| match r.func {
                Some((b, e)) => format!("{:#x}..{:#x}{}", b, e, if r.via_slot { "*" } else { "" }),
                None => format!("@{:#x}(no fn)", r.insn_rva),
            })
            .collect();
        println!(
            "{status:<8} {:<32} {} string, {} slot, {} ref  {}",
            a.name,
            a.string_rvas.len(),
            a.slot_rvas.len(),
            a.code_refs.len(),
            funcs.join(" ")
        );
    }
    for f in &rep.functions {
        let place = match (f.rva, f.size) {
            (Some(rva), Some(size)) => format!("{rva:#x} ({size} bytes)"),
            (Some(rva), None) => format!("{rva:#x} (leaf)"),
            _ => String::new(),
        };
        println!("{:<8} {:<32} {place}", label(f.status), f.name);
    }
    for (name, value) in &rep.constants {
        println!("{:<8} {name:<32} {value:#x}", "CONST");
    }
    println!("(* = via &str slot)  scanned in {:.2?}", took);
    ExitCode::SUCCESS
}
