// Included by both programs, because the linker looks for the name in them.
//
// Windows looks for most DLLs beside a program first. The installer lies in
// Downloads, where any web page can put a `version.dll`.

use windows_sys::Win32::System::Diagnostics::Debug::IMAGE_LOAD_CONFIG_DIRECTORY64;
use windows_sys::Win32::System::LibraryLoader::{SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32};

/// Windows wants it on 8 bytes; the type alone is on 4.
#[repr(C, align(8))]
struct Aligned(IMAGE_LOAD_CONFIG_DIRECTORY64);

/// For what the program itself needs, which is loaded before any code runs.
#[used]
#[no_mangle]
#[allow(non_upper_case_globals)]
static _load_config_used: Aligned = {
    let mut c: IMAGE_LOAD_CONFIG_DIRECTORY64 = unsafe { std::mem::zeroed() };
    c.Size = std::mem::size_of::<IMAGE_LOAD_CONFIG_DIRECTORY64>() as u32;
    c.DependentLoadFlags = LOAD_LIBRARY_SEARCH_SYSTEM32 as u16;
    Aligned(c)
};

/// For everything loaded later.
fn only_system_dlls() {
    unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
}
