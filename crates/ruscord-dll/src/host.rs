//! Discord's functions in the running image, for the settings and for
//! plugins. Each is used only if its first bytes are those that the scanner
//! read from the exe file.

use std::sync::atomic::AtomicUsize;

use ruscord_hook::{install_with_slot, Hook};
use ruscord_scan::report::{ScanReport, Status};

use crate::mem;

pub struct Host<'a> {
    pub report: &'a ScanReport,
    /// Where the image that `report` describes is loaded.
    pub base: usize,
}

impl Host<'_> {
    /// Address and first bytes of `role`, if the image holds those bytes.
    pub fn get(&self, role: &str) -> Result<(usize, &[u8]), String> {
        let f = self.report.functions.iter().find(|f| f.name == role && f.status == Status::Found);
        let (f, rva) = f.and_then(|f| Some((f, f.rva?))).ok_or(format!("{role} was not found"))?;
        let addr = self.base + rva as usize;
        if f.prologue.is_empty() || mem::read_live(addr, f.prologue.len()).as_deref() != Some(&f.prologue[..]) {
            return Err(format!("{role} differs from the scanned file"));
        }
        Ok((addr, &f.prologue))
    }

    /// # Safety
    ///
    /// `F` must be the function pointer type of `role`.
    pub unsafe fn call<F: Copy>(&self, role: &str) -> Result<F, String> {
        const { assert!(size_of::<F>() == size_of::<usize>()) };
        self.get(role).map(|(addr, _)| std::mem::transmute_copy(&addr))
    }

    pub fn constant(&self, name: &str) -> Result<u32, String> {
        self.report.constants.get(name).copied().ok_or(format!("{name} was not found"))
    }

    /// Makes `role` jump to `detour`, which finds the original in `slot`.
    /// Dropping the result leaves the hook in.
    ///
    /// # Safety
    ///
    /// `detour` must be a function of the type of `role`, and Discord must
    /// not be running yet.
    pub unsafe fn hook(&self, role: &str, detour: usize, slot: &'static AtomicUsize) -> Result<Hook, String> {
        let (target, bytes) = self.get(role)?;
        install_with_slot(target, bytes, detour, slot).map_err(|e| format!("{role}: {e}"))
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use ruscord_scan::locate::FunctionReport;
    use windows_sys::Win32::System::Memory::{VirtualAlloc, MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE};

    /// A small image with these functions, 32 bytes each, and its report.
    /// Each runs its code, then returns.
    pub fn image(functions: &[(&str, &[u8])]) -> (ScanReport, usize) {
        const SIZE: usize = 32;
        let base = unsafe { VirtualAlloc(std::ptr::null(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) } as usize;
        assert!(base != 0 && functions.len() <= 0x1000 / SIZE);
        let functions = functions.iter().enumerate().map(|(i, (name, code))| {
            let mut bytes = [0x90; SIZE];
            bytes[..code.len()].copy_from_slice(code);
            bytes[SIZE - 1] = 0xC3;
            unsafe { ((base + i * SIZE) as *mut [u8; SIZE]).write(bytes) };
            FunctionReport {
                name: name.to_string(),
                status: Status::Found,
                rva: Some((i * SIZE) as u32),
                size: Some(SIZE as u32),
                prologue: bytes.to_vec(),
            }
        });
        let report = ScanReport {
            file: "x".into(),
            file_size: 0,
            version: None,
            text_size: 0,
            pdata_entries: 0,
            anchors: vec![],
            functions: functions.collect(),
            constants: Default::default(),
        };
        (report, base)
    }
}
