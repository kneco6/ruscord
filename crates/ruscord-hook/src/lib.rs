//! Inline detours: a function's first instructions are replaced by a jump to
//! ours, and moved to a trampoline that still runs the original.
//!
//! Nothing is written unless the target holds exactly the bytes the caller
//! expects and the instructions can be moved safely.

mod near;
mod relocate;

use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::System::Diagnostics::Debug::{FlushInstructionCache, RtlLookupFunctionEntry};
use windows_sys::Win32::System::Memory::{
    VirtualFree, VirtualProtect, VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_RELEASE, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Why a hook was not installed or not removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookError {
    /// The target is unreadable or does not hold the expected bytes.
    BytesDiffer,
    /// The first instructions cannot be moved safely; says why.
    Unrelocatable(String),
    /// No free memory within 2 GiB of the target.
    NoTrampolineSpace,
    /// Changing page protection failed, with this Windows error code.
    Protect(u32),
}

impl fmt::Display for HookError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HookError::BytesDiffer => write!(f, "the target does not hold the expected bytes"),
            HookError::Unrelocatable(why) => write!(f, "the first instructions cannot be moved: {why}"),
            HookError::NoTrampolineSpace => write!(f, "no free memory within 2 GiB of the target"),
            HookError::Protect(code) => write!(f, "changing page protection failed (error {code})"),
        }
    }
}

impl std::error::Error for HookError {}

const PAGE: usize = 0x1000;
/// `jmp [rip+0]` and the 8-byte address it loads.
const JUMP_LEN: usize = 14;
/// Far more than 14 bytes of moved instructions can grow to.
const TRAMPOLINE_SIZE: usize = PAGE;

/// Copies `len` bytes at `addr` if every page they touch can be read.
fn read_live(addr: usize, len: usize) -> Option<Vec<u8>> {
    const READ: u32 = PAGE_READONLY
        | PAGE_READWRITE
        | PAGE_WRITECOPY
        | PAGE_EXECUTE_READ
        | PAGE_EXECUTE_READWRITE
        | PAGE_EXECUTE_WRITECOPY;
    let end = addr.checked_add(len)?;
    let mut at = addr;
    while at < end {
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let n = unsafe { VirtualQuery(at as *const _, &mut info, std::mem::size_of_val(&info)) };
        if n == 0 || info.State != MEM_COMMIT || info.Protect & PAGE_GUARD != 0 || info.Protect & READ == 0 {
            return None;
        }
        at = (info.BaseAddress as usize).checked_add(info.RegionSize)?;
    }
    let mut out = vec![0u8; len];
    // SAFETY: every page in addr..end was just seen committed and readable.
    unsafe { std::ptr::copy_nonoverlapping(addr as *const u8, out.as_mut_ptr(), len) };
    Some(out)
}

/// Bytes from `target` to the end of its function, from the unwind tables.
/// `None` when it has no entry there (leaf functions, generated code).
fn function_len(target: usize) -> Option<usize> {
    let mut image = 0u64;
    let entry = unsafe { RtlLookupFunctionEntry(target as u64, &mut image, std::ptr::null_mut()) };
    // SAFETY: a non-null entry points into a loaded module's (or a registered) function table.
    let end = image as usize + unsafe { entry.as_ref() }?.EndAddress as usize;
    end.checked_sub(target)
}

unsafe fn set_protection(addr: usize, len: usize, to: u32) -> Result<u32, u32> {
    let mut old = 0;
    if VirtualProtect(addr as *const _, len, to, &mut old) == 0 {
        return Err(GetLastError());
    }
    Ok(old)
}

unsafe fn flush(addr: usize, len: usize) {
    FlushInstructionCache(GetCurrentProcess(), addr as *const _, len);
}

struct WriteError {
    code: u32,
    /// The bytes are in place, but a page kept its write access.
    written: bool,
}

/// Writes over code, then puts back the protection of each page it touched.
unsafe fn write_code(addr: usize, bytes: &[u8]) -> Result<(), WriteError> {
    let first = addr - addr % PAGE;
    let mut opened: Vec<(usize, u32)> = Vec::with_capacity(2);
    // Page by page: one call over two pages reports only the first one's
    // old protection.
    for page in (first..addr + bytes.len()).step_by(PAGE) {
        match set_protection(page, PAGE, PAGE_EXECUTE_READWRITE) {
            Ok(old) => opened.push((page, old)),
            Err(code) => {
                for (page, old) in opened {
                    let _ = set_protection(page, PAGE, old);
                }
                return Err(WriteError { code, written: false });
            }
        }
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, bytes.len());
    let mut result = Ok(());
    for (page, old) in opened {
        if let Err(code) = set_protection(page, PAGE, old) {
            result = Err(WriteError { code, written: true });
        }
    }
    flush(addr, bytes.len());
    result
}

/// A finished, published trampoline whose target is not patched yet.
#[derive(Debug)]
struct Prepared {
    target: usize,
    original: Vec<u8>,
    patch: Vec<u8>,
    trampoline: usize,
    slot: Option<&'static AtomicUsize>,
}

unsafe fn prepare(
    target: usize,
    expected: &[u8],
    detour: usize,
    slot: Option<&'static AtomicUsize>,
) -> Result<Prepared, HookError> {
    // The whole function if its end is known, to see every branch in it.
    let len = expected.len().max(function_len(target).unwrap_or(0));
    let code = read_live(target, len).ok_or(HookError::BytesDiffer)?;
    if !code.starts_with(expected) {
        return Err(HookError::BytesDiffer);
    }

    let memory = near::alloc_near(target, TRAMPOLINE_SIZE).ok_or(HookError::NoTrampolineSpace)?;
    let built = build_trampoline(&code, expected.len(), target, memory);
    let stolen = match built {
        Ok(stolen) => stolen,
        Err(e) => {
            // Nobody has seen this memory yet.
            VirtualFree(memory.cast(), 0, MEM_RELEASE);
            return Err(e);
        }
    };

    let mut patch = vec![0xFF, 0x25, 0, 0, 0, 0];
    patch.extend_from_slice(&detour.to_le_bytes());
    patch.resize(stolen, 0x90);
    let trampoline = memory as usize;
    if let Some(slot) = slot {
        slot.store(trampoline, Ordering::Release);
    }
    Ok(Prepared { target, original: code[..stolen].to_vec(), patch, trampoline, slot })
}

/// Fills `memory` and makes it execute-read. Returns the stolen length.
unsafe fn build_trampoline(
    code: &[u8],
    checked: usize,
    target: usize,
    memory: *mut u8,
) -> Result<usize, HookError> {
    let (body, stolen) = relocate::relocate(code, target as u64, memory as u64, JUMP_LEN)?;
    if stolen > checked {
        return Err(HookError::Unrelocatable(format!("needs {stolen} expected bytes, got {checked}")));
    }
    if body.len() > TRAMPOLINE_SIZE {
        return Err(HookError::Unrelocatable(format!("the trampoline would take {} bytes", body.len())));
    }
    std::ptr::copy_nonoverlapping(body.as_ptr(), memory, body.len());
    set_protection(memory as usize, TRAMPOLINE_SIZE, PAGE_EXECUTE_READ).map_err(HookError::Protect)?;
    flush(memory as usize, body.len());
    Ok(stolen)
}

/// Unpublishes and frees a trampoline that no patched code leads to.
unsafe fn discard(trampoline: usize, slot: Option<&'static AtomicUsize>) {
    if let Some(slot) = slot {
        slot.store(0, Ordering::Release);
    }
    VirtualFree(trampoline as *mut _, 0, MEM_RELEASE);
}

impl Prepared {
    unsafe fn patch(self) -> Result<Hook, HookError> {
        match write_code(self.target, &self.patch) {
            Ok(()) => Ok(Hook(self)),
            Err(WriteError { code, written: false }) => {
                discard(self.trampoline, self.slot);
                Err(HookError::Protect(code))
            }
            Err(WriteError { code, written: true }) => {
                // The hook was live for a moment, so the trampoline may be in
                // use: undo the patch, but leave the trampoline and its slot.
                let _ = write_code(self.target, &self.original);
                Err(HookError::Protect(code))
            }
        }
    }
}

/// An installed detour. Dropping it leaves the detour in place for good;
/// only [`Hook::remove`] takes it out.
#[derive(Debug)]
pub struct Hook(Prepared);

/// Makes `target` jump to `detour`. The original stays callable through
/// [`Hook::trampoline`].
///
/// `expected` is what the start of the function must hold: at least the bytes
/// that get overwritten (14, rounded up to whole instructions; 32 always
/// covers it). Nothing is written if a byte differs.
///
/// The `Hook` exists only once the target is patched, so a detour that can
/// run before the caller has stored it needs [`install_with_slot`].
///
/// # Safety
///
/// - `detour` must have exactly the target's calling convention and
///   signature. It may let the original's panics through (`C-unwind`), but
///   must not start one of its own.
/// - No thread may be running the target's first bytes, or enter the target,
///   while this call writes them: the write is not atomic.
/// - `target` must be the start of a function. Branches into its first bytes
///   are only seen in `expected` and up to the end its unwind entry gives.
/// - Nothing may unwind through a `call` among the overwritten instructions:
///   the trampoline has no unwind information.
pub unsafe fn install(target: usize, expected: &[u8], detour: usize) -> Result<Hook, HookError> {
    prepare(target, expected, detour, None)?.patch()
}

/// [`install`], which also stores the trampoline's address in `slot` before
/// the target is patched, so the detour's very first call can read it (load
/// it with `Acquire`). The slot goes back to 0 when the hook is removed or
/// cannot be installed.
///
/// # Safety
///
/// As for [`install`]. Use a separate slot for each hook.
pub unsafe fn install_with_slot(
    target: usize,
    expected: &[u8],
    detour: usize,
    slot: &'static AtomicUsize,
) -> Result<Hook, HookError> {
    prepare(target, expected, detour, Some(slot))?.patch()
}

impl Hook {
    /// Address that runs the original function.
    pub fn trampoline(&self) -> usize {
        self.0.trampoline
    }

    /// Puts the original bytes back and frees the trampoline.
    ///
    /// On an error the trampoline is leaked, never freed, because code may
    /// still jump into it. `BytesDiffer` means the target no longer holds our
    /// jump (someone else patched it too), and it is left as it is.
    ///
    /// # Safety
    ///
    /// No thread may be running the target's first bytes, the detour or the
    /// trampoline, or use the trampoline's address afterwards.
    pub unsafe fn remove(self) -> Result<(), HookError> {
        let Prepared { target, original, patch, trampoline, slot } = self.0;
        if read_live(target, patch.len()).as_deref() != Some(&patch[..]) {
            return Err(HookError::BytesDiffer);
        }
        write_code(target, &original).map_err(|e| HookError::Protect(e.code))?;
        discard(trampoline, slot);
        Ok(())
    }
}

/// Executable pages for the tests, so they never patch real code.
#[cfg(test)]
mod testing {
    use windows_sys::Win32::System::Memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_RELEASE,
        MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_READWRITE,
    };

    use super::PAGE;

    /// Two committed pages, then a reserved one. `code` starts at `offset`,
    /// the rest is `int3`, and both pages are execute-read.
    pub fn code_pages(offset: usize, code: &[u8]) -> usize {
        unsafe {
            let base = VirtualAlloc(std::ptr::null(), 3 * PAGE, MEM_RESERVE, PAGE_READWRITE) as usize;
            assert_ne!(base, 0);
            assert!(!VirtualAlloc(base as _, 2 * PAGE, MEM_COMMIT, PAGE_READWRITE).is_null());
            std::ptr::write_bytes(base as *mut u8, 0xCC, 2 * PAGE);
            std::ptr::copy_nonoverlapping(code.as_ptr(), (base + offset) as *mut u8, code.len());
            protect(base, 2 * PAGE, PAGE_EXECUTE_READ);
            base
        }
    }

    pub fn protect(addr: usize, len: usize, to: u32) {
        let mut old = 0;
        assert_ne!(unsafe { VirtualProtect(addr as _, len, to, &mut old) }, 0);
    }

    pub fn protection(addr: usize) -> u32 {
        unsafe {
            let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            assert_ne!(VirtualQuery(addr as _, &mut info, std::mem::size_of_val(&info)), 0);
            info.Protect
        }
    }

    pub fn bytes(addr: usize, len: usize) -> Vec<u8> {
        unsafe { std::slice::from_raw_parts(addr as *const u8, len) }.to_vec()
    }

    pub fn free(base: usize) {
        assert_ne!(unsafe { VirtualFree(base as _, 0, MEM_RELEASE) }, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use std::sync::Mutex;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::Debug::{
        RtlAddFunctionTable, RtlDeleteFunctionTable, IMAGE_RUNTIME_FUNCTION_ENTRY, IMAGE_RUNTIME_FUNCTION_ENTRY_0,
    };
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_READ, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
        PAGE_READONLY,
    };

    /// `mov eax,1; ret`, padded with `int3` to 32 bytes.
    const RETURNS_1: [u8; 32] = {
        let mut c = [0xCC; 32];
        c[0] = 0xB8;
        c[1] = 1;
        c[2] = 0;
        c[3] = 0;
        c[4] = 0;
        c[5] = 0xC3;
        c
    };

    extern "system" fn returns_2() -> u32 {
        2
    }

    fn call(addr: usize) -> u32 {
        let f: extern "system" fn() -> u32 = unsafe { std::mem::transmute(addr) };
        f()
    }

    fn call_with(addr: usize, arg: u32) -> u32 {
        let f: extern "system" fn(u32) -> u32 = unsafe { std::mem::transmute(addr) };
        f(arg)
    }

    #[test]
    fn install_and_call() {
        let target = code_pages(0, &RETURNS_1);
        assert_eq!(call(target), 1);
        unsafe {
            let hook = install(target, &RETURNS_1, returns_2 as *const () as usize).unwrap();
            assert_eq!(call(target), 2);
            assert_eq!(call(hook.trampoline()), 1);
            // The jump, its address, and nothing past the stolen bytes.
            assert_eq!(bytes(target, 6), [0xFF, 0x25, 0, 0, 0, 0]);
            assert_eq!(bytes(target + 6, 8), (returns_2 as *const () as usize).to_le_bytes());
            assert_eq!(bytes(target + 14, 18), RETURNS_1[14..]);
            hook.remove().unwrap();
        }
        assert_eq!(call(target), 1);
        assert_eq!(bytes(target, 32), RETURNS_1);
        free(target);
    }

    #[test]
    fn install_refuses_when_bytes_differ() {
        let target = code_pages(0, &RETURNS_1);
        for at in [1, 31] {
            let mut expected = RETURNS_1;
            expected[at] ^= 1;
            let got = unsafe { install(target, &expected, returns_2 as *const () as usize) };
            assert_eq!(got.unwrap_err(), HookError::BytesDiffer);
            assert_eq!(bytes(target, 32), RETURNS_1);
            assert_eq!(protection(target), PAGE_EXECUTE_READ);
        }
        free(target);
    }

    #[test]
    fn install_publishes_trampoline_before_patch() {
        static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
        extern "system" fn detour() -> u32 {
            10 + call(ORIGINAL.load(Ordering::Acquire))
        }
        let target = code_pages(0, &RETURNS_1);
        unsafe {
            // Everything up to the patch: published and callable, target untouched.
            let prepared = prepare(target, &RETURNS_1, detour as *const () as usize, Some(&ORIGINAL)).unwrap();
            assert_eq!(call(ORIGINAL.load(Ordering::Acquire)), 1);
            assert_eq!(bytes(target, 32), RETURNS_1);
            // Then the patch: the detour's first call finds the trampoline.
            let hook = prepared.patch().unwrap();
            assert_eq!(call(target), 11);
            assert_eq!(ORIGINAL.load(Ordering::Acquire), hook.trampoline());
            hook.remove().unwrap();
        }
        assert_eq!(ORIGINAL.load(Ordering::Acquire), 0);
        free(target);
    }

    #[test]
    fn install_with_slot_calls_through() {
        static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
        static SEEN: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        extern "system" fn detour(x: u32) -> u32 {
            SEEN.lock().unwrap().push(x);
            100 + call_with(ORIGINAL.load(Ordering::Acquire), x)
        }
        // lea rax,[rip+0x39] (to 0x40); test ecx,ecx; je +5 (to 0x10);
        // mov eax,[rax]; add eax,ecx; ret; xor eax,eax (at 0x10); ret
        let mut code = [0xCC; 0x44];
        code[..11].copy_from_slice(&[0x48, 0x8D, 0x05, 0x39, 0, 0, 0, 0x85, 0xC9, 0x74, 0x05]);
        code[11..16].copy_from_slice(&[0x8B, 0x00, 0x01, 0xC8, 0xC3]);
        code[16..19].copy_from_slice(&[0x31, 0xC0, 0xC3]);
        code[0x40..].copy_from_slice(&7u32.to_le_bytes());
        let target = code_pages(0, &code);
        assert_eq!((call_with(target, 0), call_with(target, 5)), (0, 12));
        unsafe {
            let hook = install_with_slot(target, &code[..32], detour as *const () as usize, &ORIGINAL).unwrap();
            assert_eq!((call_with(target, 0), call_with(target, 5)), (100, 112));
            assert_eq!(*SEEN.lock().unwrap(), [0, 5]);
            hook.remove().unwrap();
        }
        assert_eq!((call_with(target, 0), call_with(target, 5)), (0, 12));
        free(target);
    }

    #[test]
    fn install_refuses_expected_shorter_than_stolen() {
        // sub rsp,0x28; add rsp,0x28; sub rsp,0x100 (over byte 14); ...
        let mut code = [0xCC; 32];
        code[..15].copy_from_slice(&[0x48, 0x83, 0xEC, 0x28, 0x48, 0x83, 0xC4, 0x28, 0x48, 0x81, 0xEC, 0, 1, 0, 0]);
        code[15] = 0xC3;
        let target = code_pages(0, &code);
        for len in [0, 13, 14] {
            let got = unsafe { install(target, &code[..len], returns_2 as *const () as usize) };
            assert!(matches!(got, Err(HookError::Unrelocatable(_))), "{len}: {got:?}");
            assert_eq!(bytes(target, 32), code);
        }
        let hook = unsafe { install(target, &code[..15], returns_2 as *const () as usize) }.unwrap();
        assert_eq!(bytes(target + 14, 2), [0x90, 0xC3]);
        unsafe { hook.remove() }.unwrap();
        free(target);
    }

    #[test]
    fn install_refuses_unreadable_target() {
        // The function's last 6 bytes would lie on the uncommitted page.
        let base = code_pages(2 * PAGE - 26, &RETURNS_1[..26]);
        let got = unsafe { install(base + 2 * PAGE - 26, &RETURNS_1, returns_2 as *const () as usize) };
        assert_eq!(got.unwrap_err(), HookError::BytesDiffer);
        // Within the readable part it works, right up to the edge.
        let hook = unsafe { install(base + 2 * PAGE - 26, &RETURNS_1[..26], returns_2 as *const () as usize) }.unwrap();
        unsafe { hook.remove() }.unwrap();
        for bad in [0, usize::MAX - 4] {
            let got = unsafe { install(bad, &RETURNS_1, returns_2 as *const () as usize) };
            assert_eq!(got.unwrap_err(), HookError::BytesDiffer);
        }
        free(base);
    }

    #[test]
    fn install_restores_each_page_protection() {
        // The stolen bytes straddle two pages with different protections.
        let base = code_pages(PAGE - 5, &RETURNS_1);
        let target = base + PAGE - 5;
        protect(base + PAGE, PAGE, PAGE_EXECUTE_READWRITE);
        let both = || (protection(base), protection(base + PAGE));
        let before = both();
        assert_eq!(before, (PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE));
        unsafe {
            let hook = install(target, &RETURNS_1, returns_2 as *const () as usize).unwrap();
            assert_eq!(both(), before);
            assert_eq!((call(target), call(hook.trampoline())), (2, 1));
            assert_eq!(protection(hook.trampoline()), PAGE_EXECUTE_READ);
            hook.remove().unwrap();
        }
        assert_eq!(both(), before);
        assert_eq!(call(target), 1);
        free(base);
    }

    #[test]
    fn install_leaves_nothing_behind_when_protect_fails() {
        static SLOT: AtomicUsize = AtomicUsize::new(0);
        unsafe {
            // A view mapped read-only cannot be made executable.
            let map = CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READONLY, 0, 0x1000, std::ptr::null());
            let view = MapViewOfFile(map, FILE_MAP_READ, 0, 0, 0);
            let target = view.Value as usize;
            assert_ne!(target, 0);
            let zeros = [0u8; 32];
            let got = install_with_slot(target, &zeros, returns_2 as *const () as usize, &SLOT);
            assert!(matches!(got, Err(HookError::Protect(code)) if code != 0), "{got:?}");
            assert_eq!(SLOT.load(Ordering::Acquire), 0);
            assert_eq!(bytes(target, 32), zeros);
            assert_eq!(protection(target), PAGE_READONLY);
            UnmapViewOfFile(view);
            CloseHandle(map);
        }
    }

    #[test]
    fn install_sees_branches_past_the_expected_bytes() {
        // 14 bytes of prologue, nops, and at 0x40 a `jne` back to offset 4.
        // Only the function table says the function reaches that far.
        let mut code = [0x90; 0x50];
        code[..14].copy_from_slice(&[0x48, 0x83, 0xEC, 0x28, 0x48, 0x89, 0x4C, 0x24, 0x08, 0x48, 0x89, 0x54, 0x24, 0x10]);
        code[0x40..0x42].copy_from_slice(&[0x75, (4i8 - 0x42) as u8]);
        let target = code_pages(0, &code);
        let table = [IMAGE_RUNTIME_FUNCTION_ENTRY {
            BeginAddress: 0,
            EndAddress: 0x50,
            Anonymous: IMAGE_RUNTIME_FUNCTION_ENTRY_0 { UnwindData: 0x1000 },
        }];
        unsafe {
            assert_ne!(RtlAddFunctionTable(table.as_ptr(), 1, target as u64), 0);
            let got = install(target, &code[..32], returns_2 as *const () as usize);
            assert!(matches!(&got, Err(HookError::Unrelocatable(why)) if why.contains("+0x40 goes into")), "{got:?}");
            assert_eq!(bytes(target, 0x50), code);
            assert_ne!(RtlDeleteFunctionTable(table.as_ptr()), 0);
        }
        free(target);
    }

    #[test]
    fn remove_leaks_the_trampoline_when_the_patch_was_changed() {
        let target = code_pages(0, &RETURNS_1);
        let hook = unsafe { install(target, &RETURNS_1, returns_2 as *const () as usize) }.unwrap();
        let trampoline = hook.trampoline();
        // Somebody else patches over our patch.
        protect(target, PAGE, PAGE_EXECUTE_READWRITE);
        unsafe { *(target as *mut u8) = 0xCC };
        protect(target, PAGE, PAGE_EXECUTE_READ);
        let before = bytes(target, 32);
        assert_eq!(unsafe { hook.remove() }.unwrap_err(), HookError::BytesDiffer);
        assert_eq!(bytes(target, 32), before);
        assert_eq!(call(trampoline), 1);
        free(target);
    }

    #[test]
    fn errors_say_what_happened() {
        assert_eq!(HookError::Protect(5).to_string(), "changing page protection failed (error 5)");
        assert!(HookError::Unrelocatable("why".into()).to_string().ends_with(": why"));
    }
}
