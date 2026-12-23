//! Executable memory close to a given address, so moved instructions can
//! still reach their RIP-relative operands and branch targets.

use windows_sys::Win32::System::Memory::{
    VirtualAlloc, VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_FREE, MEM_RESERVE, PAGE_EXECUTE_READWRITE,
};
use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};

/// A little under 2 GiB, so the first bytes after `addr` are in reach too.
const REACH: usize = 0x7FFF_0000;

/// Allocates `size` bytes of execute-read-write memory that lie wholly within
/// 2 GiB of `addr`, as close to it as free memory allows.
pub(crate) fn alloc_near(addr: usize, size: usize) -> Option<*mut u8> {
    if size == 0 {
        return None;
    }
    let mut sys: SYSTEM_INFO = unsafe { std::mem::zeroed() };
    unsafe { GetSystemInfo(&mut sys) };
    let range = Range {
        step: sys.dwAllocationGranularity as usize,
        size,
        low: addr.saturating_sub(REACH).max(sys.lpMinimumApplicationAddress as usize),
        high: addr.saturating_add(REACH).min(sys.lpMaximumApplicationAddress as usize),
    };
    let start = addr - addr % range.step;
    let mut below = range.free_below(start);
    let mut above = range.free_above(start.checked_add(range.step));
    loop {
        let (at, went_below) = match (below, above) {
            (Some(b), Some(a)) if addr - b <= a - addr => (b, true),
            (_, Some(a)) => (a, false),
            (Some(b), None) => (b, true),
            (None, None) => return None,
        };
        let p = unsafe { VirtualAlloc(at as *const _, size, MEM_RESERVE | MEM_COMMIT, PAGE_EXECUTE_READWRITE) };
        if !p.is_null() {
            return Some(p.cast());
        }
        // Another thread took it, or it cannot be used: try the next one out.
        if went_below {
            below = at.checked_sub(range.step).and_then(|at| range.free_below(at));
        } else {
            above = range.free_above(at.checked_add(range.step));
        }
    }
}

/// Where to look: `size` free bytes in `low..=high`, at multiples of `step`.
struct Range {
    step: usize,
    size: usize,
    low: usize,
    high: usize,
}

impl Range {
    /// Whether `size` bytes fit at `at`, and the memory region it lies in.
    fn look(&self, at: usize) -> Option<(bool, MEMORY_BASIC_INFORMATION)> {
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let n = unsafe { VirtualQuery(at as *const _, &mut info, std::mem::size_of_val(&info)) };
        let fits = info.State == MEM_FREE
            && (info.BaseAddress as usize + info.RegionSize) - at >= self.size
            && at.checked_add(self.size).is_some_and(|end| end <= self.high);
        (n != 0).then_some((fits, info))
    }

    /// The highest usable address at or below `at` (a multiple of `step`).
    fn free_below(&self, mut at: usize) -> Option<usize> {
        while at >= self.low {
            let (fits, info) = self.look(at)?;
            if fits {
                return Some(at);
            }
            // Skip a taken allocation whole; its base is a multiple of `step`.
            let base = if info.State == MEM_FREE { at } else { info.AllocationBase as usize };
            at = base.checked_sub(self.step)?;
        }
        None
    }

    /// The lowest usable address at or above `at` (a multiple of `step`).
    fn free_above(&self, at: Option<usize>) -> Option<usize> {
        let mut at = at?;
        while at >= self.low && at < self.high {
            let (fits, info) = self.look(at)?;
            if fits {
                return Some(at);
            }
            at = (info.BaseAddress as usize).checked_add(info.RegionSize)?.checked_next_multiple_of(self.step)?;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{free, protection};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleA;
    use windows_sys::Win32::System::Memory::PAGE_EXECUTE_READWRITE;

    #[test]
    fn alloc_near_is_within_2gib() {
        // Near our own code, and near a system DLL high in the address space.
        let dll = unsafe { GetModuleHandleA(c"kernel32.dll".as_ptr().cast()) } as usize;
        assert_ne!(dll, 0);
        for addr in [alloc_near_is_within_2gib as *const () as usize, dll] {
            let p = alloc_near(addr, 0x1000).expect("room near the image") as usize;
            assert!(p.abs_diff(addr) < 1 << 31, "{p:#x} is too far from {addr:#x}");
            assert!((p + 0x1000).abs_diff(addr) < 1 << 31);
            assert_eq!(protection(p), PAGE_EXECUTE_READWRITE);
            free(p);
        }
    }

    #[test]
    fn alloc_near_never_reuses_taken_memory() {
        let addr = alloc_near_never_reuses_taken_memory as *const () as usize;
        let got: Vec<usize> = (0..8).map(|_| alloc_near(addr, 0x11000).unwrap() as usize).collect();
        for (i, a) in got.iter().enumerate() {
            assert!(got[i + 1..].iter().all(|b| a.abs_diff(*b) >= 0x11000), "{got:x?}");
        }
        got.into_iter().for_each(free);
    }

    #[test]
    fn alloc_near_refuses_impossible_requests() {
        assert_eq!(alloc_near(alloc_near_refuses_impossible_requests as *const () as usize, 0), None);
        assert_eq!(alloc_near(alloc_near_refuses_impossible_requests as *const () as usize, 1 << 40), None);
        assert_eq!(alloc_near(usize::MAX - 0x1000, 0x1000), None);
    }
}
