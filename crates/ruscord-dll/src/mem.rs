//! Reading the live process image without touching a page that would fault.
//!
//! `catch_unwind` does not catch access violations, so a stale report whose
//! RVA lands on a no-access or guard page must be rejected before the read.

use windows_sys::Win32::System::Memory::{
    VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
    PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY,
};

fn readable(info: &MEMORY_BASIC_INFORMATION) -> bool {
    const READ: u32 =
        PAGE_READONLY | PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY;
    info.State == MEM_COMMIT && info.Protect & PAGE_GUARD == 0 && info.Protect & READ != 0
}

fn writable(info: &MEMORY_BASIC_INFORMATION) -> bool {
    readable(info) && info.Protect & (PAGE_READWRITE | PAGE_EXECUTE_READWRITE) != 0
}

/// Whether every page of the `len` bytes at `addr` is committed and readable
/// (and not a guard page). Touches none of them.
pub fn readable_at(addr: usize, len: usize) -> bool {
    all_pages(addr, len, readable)
}

/// The same for memory of the process's own that may be written, too.
pub fn writable_at(addr: usize, len: usize) -> bool {
    all_pages(addr, len, writable)
}

fn all_pages(addr: usize, len: usize, fits: impl Fn(&MEMORY_BASIC_INFORMATION) -> bool) -> bool {
    let Some(end) = addr.checked_add(len) else { return false };
    if addr == 0 || len == 0 {
        return false;
    }
    let mut at = addr;
    while at < end {
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let n = unsafe { VirtualQuery(at as *const _, &mut info, std::mem::size_of_val(&info)) };
        if n == 0 || !fits(&info) {
            return false;
        }
        let Some(next) = (info.BaseAddress as usize).checked_add(info.RegionSize) else { return false };
        at = next;
    }
    true
}

/// Copies `len` bytes at `addr` if they are readable. Otherwise `None`,
/// without touching them.
pub fn read_live(addr: usize, len: usize) -> Option<Vec<u8>> {
    if !readable_at(addr, len) {
        return None;
    }
    let mut out = vec![0u8; len];
    // SAFETY: every page in this range was just seen committed and readable.
    unsafe { std::ptr::copy_nonoverlapping(addr as *const u8, out.as_mut_ptr(), len) };
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_GUARD,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };

    const PAGE: usize = 0x1000;

    /// Three pages: readable, then `second`, then reserved but not committed.
    fn pages(second: u32) -> usize {
        unsafe {
            let base = VirtualAlloc(std::ptr::null(), 3 * PAGE, MEM_RESERVE, PAGE_NOACCESS) as usize;
            assert_ne!(base, 0);
            VirtualAlloc(base as *const _, 2 * PAGE, MEM_COMMIT, PAGE_READWRITE);
            std::ptr::copy_nonoverlapping(b"hello".as_ptr(), base as *mut u8, 5);
            let mut old = 0;
            VirtualProtect((base + PAGE) as *const _, PAGE, second, &mut old);
            base
        }
    }

    fn free(base: usize) {
        unsafe { VirtualFree(base as *mut _, 0, MEM_RELEASE) };
    }

    #[test]
    fn reads_committed_readable_bytes() {
        let base = pages(PAGE_READONLY);
        assert_eq!(read_live(base, 5).as_deref(), Some(&b"hello"[..]));
        // Spanning two readable regions with different protections is fine.
        assert_eq!(read_live(base + PAGE - 2, 4).map(|v| v.len()), Some(4));
        free(base);
    }

    #[test]
    fn knows_what_may_be_written() {
        let base = pages(PAGE_READONLY);
        assert_eq!([(0, 8), (PAGE - 2, 4), (PAGE, 4)].map(|(at, len)| writable_at(base + at, len)), [true, false, false]);
        free(base);
    }

    #[test]
    fn refuses_no_access_guard_and_uncommitted_pages() {
        for second in [PAGE_NOACCESS, PAGE_READWRITE | PAGE_GUARD] {
            let base = pages(second);
            assert_eq!(read_live(base + PAGE, 4), None, "protect {second:#x}");
            assert_eq!(read_live(base + PAGE - 2, 4), None, "spanning into {second:#x}");
            free(base);
        }
        let base = pages(PAGE_READONLY);
        assert_eq!(read_live(base + 2 * PAGE, 4), None, "reserved only");
        assert_eq!(read_live(base + PAGE * 2 - 1, 2), None, "spanning into reserved");
        free(base);
    }

    #[test]
    fn refuses_empty_and_wrapping_ranges() {
        assert_eq!(read_live(0, 4), None);
        assert_eq!(read_live(usize::MAX - 1, 4), None);
    }
}
