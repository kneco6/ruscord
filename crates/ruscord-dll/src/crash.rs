//! Writes down where Discord crashed, then lets Discord's own handler go on.
//!
//! The log gets the code, the place, the registers and the return addresses in
//! Discord and Ruscord: numbers only, never what is in memory. If plugins run,
//! a mark is left too, so that the next start leaves them off (`guard`).
//!
//! The process may be broken anywhere, so the handler takes no lock and no
//! memory: the files are open and the buffers are there from the start. A Rust
//! panic that ends in `abort` never gets here; Windows tells nobody about it.

use std::cell::UnsafeCell;
use std::fmt::Write as _;
use std::fs::File;
use std::io::Write as _;
use std::os::windows::fs::FileExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::thread::Thread;
use std::time::Duration;

use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, RtlLookupFunctionEntry, RtlVirtualUnwind, CONTEXT, EXCEPTION_POINTERS, UNW_FLAG_NHANDLER,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleExW, GetModuleHandleW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows_sys::Win32::System::Threading::{GetCurrentThreadId, GetCurrentThreadStackLimits};

const ACCESS_VIOLATION: u32 = 0xC000_0005;
const IN_PAGE_ERROR: u32 = 0xC000_0006;
const STACK_OVERFLOW: u32 = 0xC000_00FD;
/// What ends a program unless it expected it. The rest is everyday use of
/// exceptions: C++, Rust panics, names of threads.
const FATAL: [u32; 7] = [
    ACCESS_VIOLATION,
    IN_PAGE_ERROR,
    STACK_OVERFLOW,
    0xC000_001D, // illegal instruction
    0xC000_0094, // division by zero
    0xC000_0096, // privileged instruction
    0xC000_0374, // heap corruption
];

const GO_ON: i32 = 0; // EXCEPTION_CONTINUE_SEARCH
/// How many return addresses are looked at, and how many places are logged in
/// one run. Some exceptions are expected and handled, over and over.
const FRAMES: usize = 64;
const PLACES: usize = 8;
/// A process that still runs this long after an exception survived it.
pub const SURVIVED: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
struct Module {
    base: usize,
    size: usize,
}

impl Module {
    unsafe fn at(base: *const u8) -> Module {
        let headers = base.add((base.add(0x3C) as *const u32).read_unaligned() as usize);
        Module { base: base as usize, size: (headers.add(24 + 56) as *const u32).read_unaligned() as usize }
    }

    fn rva(self, address: u64) -> Option<usize> {
        (address as usize).checked_sub(self.base).filter(|&rva| rva < self.size)
    }
}

/// Text in memory that is there already. What does not fit is cut off.
struct Text {
    bytes: [u8; 4096],
    len: usize,
}

impl std::fmt::Write for Text {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let n = s.len().min(self.bytes.len() - self.len);
        self.bytes[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

/// Windows wants a `CONTEXT` at a multiple of 16.
#[repr(C, align(16))]
struct Room {
    context: CONTEXT,
    text: Text,
}

struct Logger {
    log: File,
    /// The file, and what a crash writes into it: the pid.
    mark: OnceLock<(File, String)>,
    discord: Module,
    ruscord: Module,
    main_thread: u32,
    /// Only one thread at a time uses `room`; for an exception inside the
    /// handler it stays taken.
    busy: AtomicBool,
    room: UnsafeCell<Room>,
    /// Where exceptions were logged.
    places: [AtomicUsize; PLACES],
    /// Something was logged that the process may still survive.
    fresh: AtomicBool,
    waiter: OnceLock<Thread>,
}

unsafe impl Sync for Logger {}
unsafe impl Send for Logger {}

static LOGGER: OnceLock<Logger> = OnceLock::new();

/// Once, on Discord's main thread, before its own code runs.
pub fn install(home: &Path, survived: Duration) -> Result<(), String> {
    let folder = home.join("logs");
    let _ = std::fs::create_dir_all(&folder);
    let log = File::options().create(true).append(true).open(folder.join("ruscord.log")).map_err(|e| e.to_string())?;
    let logger = unsafe {
        let mut own = std::ptr::null_mut();
        let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
        if GetModuleHandleExW(flags, &LOGGER as *const _ as *const u16, &mut own) == 0 {
            return Err("Ruscord's own module was not found".into());
        }
        Logger {
            log,
            mark: OnceLock::new(),
            discord: Module::at(GetModuleHandleW(std::ptr::null()) as *const u8),
            ruscord: Module::at(own as *const u8),
            main_thread: GetCurrentThreadId(),
            busy: AtomicBool::new(false),
            room: UnsafeCell::new(std::mem::zeroed()),
            places: [const { AtomicUsize::new(0) }; PLACES],
            fresh: AtomicBool::new(false),
            waiter: OnceLock::new(),
        }
    };
    LOGGER.set(logger).map_err(|_| "it is there already")?;
    // First, because Discord's may end the process.
    if unsafe { AddVectoredExceptionHandler(1, Some(handler)) }.is_null() {
        return Err("Windows refused it".into());
    }
    // Without this thread a survived exception counts as a crash.
    let waiter = std::thread::Builder::new().spawn(move || wait(survived)).map_err(|e| e.to_string())?;
    let _ = LOGGER.get().unwrap().waiter.set(waiter.thread().clone());
    Ok(())
}

/// From now on a crash leaves a mark in this file. Without the logger there is
/// no file.
pub fn mark(file: &Path) -> std::io::Result<()> {
    let Some(logger) = LOGGER.get() else { return Ok(()) };
    let file = File::options().create(true).write(true).truncate(true).open(file)?;
    let _ = logger.mark.set((file, format!("{}\n", std::process::id())));
    Ok(())
}

/// Takes the mark back when the process went on after an exception.
fn wait(survived: Duration) {
    let logger = LOGGER.get().unwrap();
    loop {
        while !logger.fresh.swap(false, Ordering::AcqRel) {
            std::thread::park();
        }
        // Another one starts the time again.
        loop {
            std::thread::sleep(survived);
            if !logger.fresh.swap(false, Ordering::AcqRel) {
                break;
            }
        }
        if let Some((mark, _)) = logger.mark.get() {
            let _ = mark.set_len(0);
        }
        let _ = (&logger.log).write_all(format!("{}\n", crate::log::line(std::process::id(), "crash: Discord went on, so it was none")).as_bytes());
    }
}

unsafe extern "system" fn handler(info: *mut EXCEPTION_POINTERS) -> i32 {
    let record = &*(*info).ExceptionRecord;
    let code = record.ExceptionCode as u32;
    let Some(logger) = LOGGER.get().filter(|_| FATAL.contains(&code)) else { return GO_ON };
    if logger.busy.swap(true, Ordering::Acquire) {
        return GO_ON;
    }
    if logger.is_new(record.ExceptionAddress as usize) {
        // The mark is the most important, then the place.
        if let Some((mark, pid)) = logger.mark.get() {
            let _ = mark.seek_write(pid.as_bytes(), 0);
        }
        let room = &mut *logger.room.get();
        room.context = *(*info).ContextRecord;
        let details = &record.ExceptionInformation[..(record.NumberParameters as usize).min(2)];
        logger.write(&mut room.text, |t| logger.place(t, code, record.ExceptionAddress as u64, details));
        logger.write(&mut room.text, |t| logger.registers(t, &room.context));
        // There is no room left to walk a stack that is full.
        if code != STACK_OVERFLOW {
            logger.write(&mut room.text, |t| logger.stack(t, &mut room.context));
        }
        logger.fresh.store(true, Ordering::Release);
        if let Some(waiter) = logger.waiter.get() {
            waiter.unpark();
        }
    }
    logger.busy.store(false, Ordering::Release);
    GO_ON
}

impl Logger {
    /// Whether this place was not logged yet, and there is room for it.
    fn is_new(&self, address: usize) -> bool {
        for place in &self.places {
            match place.load(Ordering::Relaxed) {
                0 => {
                    // Never 0, or a call to nowhere would not count as a place.
                    place.store(address | 1 << 63, Ordering::Relaxed);
                    return true;
                }
                known if known == address | 1 << 63 => return false,
                _ => {}
            }
        }
        false
    }

    /// One line, in one piece.
    fn write(&self, text: &mut Text, fill: impl FnOnce(&mut Text)) {
        text.len = 0;
        let _ = write!(text, "[ruscord pid={}] crash: ", std::process::id());
        fill(text);
        text.len = text.len.min(text.bytes.len() - 1);
        let _ = text.write_str("\n");
        let _ = (&self.log).write_all(&text.bytes[..text.len]);
    }

    fn place(&self, t: &mut Text, code: u32, address: u64, details: &[usize]) {
        let _ = write!(t, "code {code:08X} at ");
        self.address(t, address);
        if let ([kind, at], ACCESS_VIOLATION | IN_PAGE_ERROR) = (details, code) {
            let kind = match kind {
                0 => "reading",
                1 => "writing",
                _ => "running",
            };
            let _ = write!(t, ", {kind} ");
            self.address(t, *at as u64);
        }
        let thread = unsafe { GetCurrentThreadId() };
        let _ = write!(t, ", thread {thread}{}", if thread == self.main_thread { " (main)" } else { "" });
    }

    fn registers(&self, t: &mut Text, c: &CONTEXT) {
        let all = [
            ("rax", c.Rax), ("rbx", c.Rbx), ("rcx", c.Rcx), ("rdx", c.Rdx), ("rsi", c.Rsi), ("rdi", c.Rdi), ("rbp", c.Rbp), ("rsp", c.Rsp),
            ("r8", c.R8), ("r9", c.R9), ("r10", c.R10), ("r11", c.R11), ("r12", c.R12), ("r13", c.R13), ("r14", c.R14), ("r15", c.R15),
        ];
        for (n, (name, value)) in all.into_iter().enumerate() {
            let _ = write!(t, "{}{name}=", if n > 0 { " " } else { "" });
            if may_be_text(value) {
                let _ = t.write_str("(maybe text)");
            } else {
                self.address(t, value);
            }
        }
    }

    /// The return addresses in Discord and Ruscord, the innermost first.
    unsafe fn stack(&self, t: &mut Text, c: &mut CONTEXT) {
        let _ = t.write_str("called from");
        let (mut low, mut high) = (0, 0);
        GetCurrentThreadStackLimits(&mut low, &mut high);
        for _ in 0..FRAMES {
            // Also stops where the stack itself is broken.
            if (c.Rsp as usize) < low || c.Rsp as usize + 8 > high || c.Rsp % 8 != 0 {
                break;
            }
            let before = c.Rsp;
            let mut base = 0;
            let function = RtlLookupFunctionEntry(c.Rip, &mut base, std::ptr::null_mut());
            if function.is_null() {
                // A function without a frame, or a call to nowhere.
                c.Rip = (c.Rsp as *const u64).read();
                c.Rsp += 8;
            } else {
                let (mut data, mut frame) = (std::ptr::null_mut(), 0);
                RtlVirtualUnwind(UNW_FLAG_NHANDLER, base, c.Rip, function, c, &mut data, &mut frame, std::ptr::null_mut());
            }
            if c.Rip == 0 || c.Rsp <= before {
                break;
            }
            if self.discord.rva(c.Rip).or(self.ruscord.rva(c.Rip)).is_some() {
                let _ = t.write_str(" ");
                self.address(t, c.Rip);
            }
        }
    }

    fn address(&self, t: &mut Text, address: u64) {
        let _ = match (self.discord.rva(address), self.ruscord.rva(address)) {
            (Some(rva), _) => write!(t, "Discord.exe+{rva:X}"),
            (_, Some(rva)) => write!(t, "ruscord.dll+{rva:X}"),
            _ => write!(t, "{address:#x}"),
        };
    }
}

/// Discord keeps short texts in registers. A number whose bytes are all
/// letters, or that has more than an address can have, is not written down.
fn may_be_text(value: u64) -> bool {
    let bytes = value.to_le_bytes();
    let used = 8 - value.leading_zeros() as usize / 8;
    let letters = used >= 3 && bytes[..used].iter().all(|b| (0x20..0x7F).contains(b));
    letters || (value >> 47 != 0 && value != u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use crate::guard::Marker;
    use crate::plugins::after_crash;
    use std::path::PathBuf;
    use windows_sys::Win32::System::Diagnostics::Debug::{RaiseException, SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX};

    const HOME: &str = "RUSCORD_TEST_CRASH_HOME";
    const HOW: &str = "RUSCORD_TEST_CRASH_HOW";

    /// Another handler, like Discord's, that knows what to do.
    unsafe extern "system" fn expects_it(_: *mut EXCEPTION_POINTERS) -> i32 {
        -1
    }

    /// Runs in a process of its own, started by the tests below.
    #[test]
    fn child() {
        let Some(home) = std::env::var_os(HOME).map(PathBuf::from) else { return };
        let how = std::env::var(HOW).unwrap();
        unsafe { SetErrorMode(SEM_NOGPFAULTERRORBOX | SEM_FAILCRITICALERRORS) };
        install(&home, Duration::from_millis(200)).unwrap();
        let marker = Marker::plugins(&home, "1");
        marker.arm().unwrap();
        if how != "no plugins" {
            mark(marker.crash()).unwrap();
        }
        // As after the first minute.
        marker.disarm();
        match how.as_str() {
            "crash" | "no plugins" => unsafe { (std::hint::black_box(0x10usize) as *mut u32).write_volatile(1) },
            "call" => unsafe { std::mem::transmute::<usize, extern "C" fn()>(std::hint::black_box(0x20))() },
            "stack" => {
                #[allow(unconditional_recursion)]
                fn deeper(n: [u64; 64]) -> u64 {
                    deeper(std::hint::black_box(n)) + n[1]
                }
                std::hint::black_box(deeper([0; 64]));
            }
            "panic" => assert!(std::panic::catch_unwind(|| panic!("on purpose")).is_err()),
            "survives" => unsafe {
                AddVectoredExceptionHandler(0, Some(expects_it));
                for _ in 0..50 {
                    RaiseException(ACCESS_VIOLATION, 0, 0, std::ptr::null());
                }
                assert!(marker.crashed());
                std::thread::sleep(Duration::from_secs(2));
            },
            _ => unreachable!(),
        }
    }

    /// The log of a process that did this, whether it ended well, and whether
    /// the next start leaves the plugins off, and the one after it.
    fn run(how: &str) -> (Vec<String>, bool, [bool; 2]) {
        let home = std::env::temp_dir().join(format!("ruscord-crash-{}-{}", how.replace(' ', "-"), std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap());
        let mut done = child.args(["crash::tests::child", "--exact"]).env(HOME, &home).env(HOW, how).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let pid = done.id();
        let status = done.wait().unwrap();
        let log = std::fs::read_to_string(home.join("logs").join("ruscord.log")).unwrap();
        // The launcher believes it only for the Discord that it watched.
        let mark = std::fs::read_to_string(Marker::plugins(&home, "1").crash()).unwrap_or_default();
        assert!(mark.is_empty() || mark == format!("{pid}\n"), "{mark}");
        let next = || after_crash(&Marker::plugins(&home, "1"), &Marker::category(&home, "1"));
        let after = [next(), next()];
        let _ = std::fs::remove_dir_all(&home);
        (log.lines().map(|l| l.split_once("] crash: ").unwrap().1.to_owned()).collect(), status.success(), after)
    }

    #[test]
    fn a_crash_is_logged_and_turns_plugins_off_for_one_start() {
        let (log, well, off) = run("crash");
        assert_eq!((log.len(), well, off), (3, false, [true, false]), "{log:?}");
        assert!(log[0].starts_with("code C0000005 at Discord.exe+") && log[0].contains(", writing 0x10, thread "), "{}", log[0]);
        assert!(log[1].starts_with("rax=") && log[1].contains(" r15="), "{}", log[1]);
        assert!(log[2].matches(" Discord.exe+").count() > 3, "{}", log[2]);
    }

    #[test]
    fn a_call_to_nowhere_still_tells_who_called() {
        let (log, well, off) = run("call");
        assert_eq!((log.len(), well, off), (3, false, [true, false]), "{log:?}");
        assert!(log[0].starts_with("code C0000005 at 0x20, running 0x20"), "{}", log[0]);
        assert!(log[2].starts_with("called from Discord.exe+"), "{}", log[2]);
    }

    #[test]
    fn a_full_stack_is_logged_without_walking_it() {
        let (log, well, off) = run("stack");
        assert_eq!((log.len(), well, off), (2, false, [true, false]), "{log:?}");
        assert!(log[0].starts_with("code C00000FD at "), "{}", log[0]);
    }

    #[test]
    fn without_plugins_a_crash_is_only_logged() {
        let (log, well, off) = run("no plugins");
        assert_eq!((log.len(), well, off), (3, false, [false, false]), "{log:?}");
    }

    #[test]
    fn a_panic_is_no_crash() {
        assert_eq!(run("panic"), (vec![], true, [false, false]));
    }

    #[test]
    fn an_exception_that_discord_expects_is_logged_once_and_leaves_no_mark() {
        let (log, well, off) = run("survives");
        assert_eq!((log.len(), well, off), (4, true, [false, false]), "{log:?}");
        assert_eq!(log[3], "Discord went on, so it was none");
    }

    #[test]
    fn numbers_that_may_be_text_are_left_out() {
        let of = |s: &str| {
            let mut bytes = [0; 8];
            bytes[..s.len()].copy_from_slice(s.as_bytes());
            u64::from_le_bytes(bytes)
        };
        for text in ["hey", "hello", "password"] {
            assert!(may_be_text(of(text)), "{text}");
        }
        // The inline form starts with the length.
        assert!(may_be_text(of("\u{7}private")));
        for number in [0, 5, 0x20, u64::MAX, 0x0000_7FF6_1234_5678, 0x0000_0213_89AB_CD00] {
            assert!(!may_be_text(number), "{number:#x}");
        }
    }

    #[test]
    fn a_text_that_is_too_long_is_cut() {
        let mut text = Text { bytes: [0; 4096], len: 0 };
        (0..1000).for_each(|_| text.write_str("12345").unwrap());
        assert_eq!(text.len, 4096);
    }
}
