//! For tests: a heap as strict as Discord's, and how Discord lets go of what it
//! was given. A fake that takes something over drops it with these, so a block
//! that is not Discord's, or is freed twice or as another size, fails the test
//! instead of ending Discord.

use std::alloc::Layout;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

thread_local!(static BLOCKS: RefCell<HashMap<usize, Layout>> = RefCell::new(HashMap::new()));

pub fn alloc(size: usize, align: usize) -> *mut u8 {
    let layout = Layout::from_size_align(size, align).unwrap();
    let new = unsafe { std::alloc::alloc(layout) };
    BLOCKS.with_borrow_mut(|b| b.insert(new as usize, layout));
    new
}

pub unsafe fn free(block: *mut u8, size: usize, align: usize) {
    let layout = BLOCKS.with_borrow_mut(|b| b.remove(&(block as usize)));
    let layout = layout.unwrap_or_else(|| panic!("heap corruption: {block:p} is no block of Discord's, or was freed before"));
    assert_eq!((layout.size(), layout.align()), (size, align), "freed as another size than it was made with");
    std::alloc::dealloc(block, layout);
}

/// Blocks that nobody freed yet.
pub fn left() -> usize {
    BLOCKS.with_borrow(HashMap::len)
}

/// Rust's `String` as Discord's build lays it out: capacity, address, length.
pub fn string(s: &str) -> [usize; 3] {
    if s.is_empty() {
        return [0, 1, 0];
    }
    let new = alloc(s.len(), 1);
    unsafe { new.copy_from_nonoverlapping(s.as_ptr(), s.len()) };
    [s.len(), new as usize, s.len()]
}

pub unsafe fn drop_string(at: *const u8) {
    let [cap, start, _] = (at as *const [usize; 3]).read_unaligned();
    if cap != 0 {
        free(start as *mut u8, cap, 1);
    }
}

/// Discord's `SmolStr`: inline up to 0x17, static at 0x18, counted at 0x19, and
/// none at 0xFF.
pub unsafe fn drop_smol(at: *const u8) {
    match *at {
        0..=0x18 | 0xFF => {}
        0x19 => {
            let [_, counted, len] = (at as *const [usize; 3]).read_unaligned();
            let strong = counted as *mut usize;
            *strong -= 1;
            if *strong == 0 {
                free(counted as *mut u8, (0x10 + len).next_multiple_of(8), 8);
            }
        }
        tag => panic!("no SmolStr: its tag is {tag:#x}"),
    }
}

/// Gives back one count of an `Rc<dyn _>`; the value ends with the last one.
pub unsafe fn drop_rc(rc: *const u8, vtable: *const u8) {
    // Ours are counted in several tests at once.
    let count = |n: usize| (*(rc as *const AtomicUsize).add(n)).fetch_sub(1, Ordering::Relaxed);
    let before = count(0);
    assert_ne!(before, 0, "dropped too often");
    if before != 1 {
        return;
    }
    let [drop, size, align] = (vtable as *const [usize; 3]).read();
    let align = align.max(8);
    let start = 0x10usize.next_multiple_of(align);
    if drop != 0 {
        std::mem::transmute::<usize, unsafe extern "C-unwind" fn(*mut u8)>(drop)(rc.add(start) as *mut u8);
    }
    if count(1) == 1 {
        free(rc as *mut u8, (start + size).next_multiple_of(align), align);
    }
}

#[test]
fn only_what_was_made_can_be_freed_once() {
    let fails = |f: &dyn Fn()| std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_err();
    static OURS: u8 = 0;
    let text = string("abc");
    assert!(fails(&|| unsafe { free(&raw const OURS as *mut u8, 1, 1) }), "not from this heap");
    unsafe { drop_string(text.as_ptr().cast()) };
    assert!(fails(&|| unsafe { drop_string(text.as_ptr().cast()) }), "twice");
    let block = alloc(0x20, 8);
    assert!(fails(&|| unsafe { free(block, 0x18, 8) }), "another size");
}
