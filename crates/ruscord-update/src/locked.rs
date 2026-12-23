//! Keys that are locked with a passphrase, for the release tool.
//!
//! openssl makes and unlocks them. An unlocked key only goes through a pipe,
//! never to a disk, and no message contains any of it or the passphrase.
//!
//! openssl gets passphrases from its standard input, and keys never from there
//! too: it then loses part of what comes now and then.

use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use windows_sys::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
use windows_sys::Win32::System::Console::{GetConsoleMode, ReadConsoleW, SetConsoleMode, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT};

use crate::sign::outside_repositories;

/// openssl takes a line of up to 1024 with its end.
const LONGEST: usize = 1000;

/// For a new one: short ones can be guessed from the file.
const SHORTEST: usize = 20;

/// Overwritten when it is no longer needed.
pub struct Secret(Vec<u8>);

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

pub fn wipe<T: Copy + Default>(all: &mut [T]) {
    for x in all {
        // An ordinary write that nobody reads would be left out.
        unsafe { std::ptr::write_volatile(x, T::default()) };
    }
}

pub fn is_locked(pem: &str) -> bool {
    pem.contains("-----BEGIN ENCRYPTED PRIVATE KEY-----")
}

/// The passphrase out of one line. What shells add is not part of it, so that
/// it is the same one however it comes.
fn passphrase(line: &[u8]) -> Result<Secret, String> {
    // Windows PowerShell can put two of these before it.
    let mut line = line;
    while let Some(rest) = line.strip_prefix("\u{feff}".as_bytes()) {
        line = rest;
    }
    let line = line.split(|b| *b == b'\n').next().unwrap_or_default();
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    match line {
        [] => Err("no passphrase was given".into()),
        // Consoles and pipes disagree about how others are written.
        _ if !line.iter().all(|b| (b' '..=b'~').contains(b)) => Err("the passphrase may only have plain letters (a to z), digits and signs".into()),
        _ if line.len() > LONGEST => Err("the passphrase is too long".into()),
        _ => Ok(Secret(line.to_vec())),
    }
}

/// From another program, through a pipe.
pub fn from_stdin() -> Result<Secret, String> {
    // Room for all of it, so that no copy is left behind while it grows.
    let mut all = Secret(Vec::with_capacity(2 * LONGEST));
    std::io::stdin().lock().take(2 * LONGEST as u64 - 32).read_to_end(&mut all.0).map_err(|e| format!("no passphrase: {e}"))?;
    if all.0.contains(&b'?') {
        // PowerShell writes it for each letter that it cannot pass on.
        return Err("a ? came in the passphrase, which can stand for a lost letter; type a passphrase with a ? by hand".into());
    }
    passphrase(&all.0)
}

/// From the person, without showing it.
pub fn ask() -> Result<Secret, String> {
    ask_for("Passphrase of the key (nothing is shown while you type): ")
}

/// For a new key.
pub fn ask_twice() -> Result<Secret, String> {
    let first = ask_for("New passphrase (nothing is shown while you type): ")?;
    match ask_for("The same again: ")?.0 == first.0 {
        true => Ok(first),
        false => Err("the two were different; nothing was made".into()),
    }
}

fn ask_for(text: &str) -> Result<Secret, String> {
    let no_console = |e: std::io::Error| format!("cannot ask for the passphrase here ({e}); use a PowerShell window");
    // Not standard input and output, which may lead somewhere else.
    let open = |name| OpenOptions::new().read(true).write(true).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE).open(name).map_err(no_console);
    let (keyboard, mut screen) = (open("CONIN$")?, open("CONOUT$")?);
    let (h, mut mode) = (keyboard.as_raw_handle(), 0);
    let ok = |done: i32| if done == 0 { Err(no_console(std::io::Error::last_os_error())) } else { Ok(()) };
    ok(unsafe { GetConsoleMode(h, &mut mode) })?;
    ok(unsafe { SetConsoleMode(h, (mode | ENABLE_LINE_INPUT | ENABLE_PROCESSED_INPUT) & !ENABLE_ECHO_INPUT) })?;
    let _ = write!(screen, "{text}");
    let (mut typed, mut n) = ([0u16; LONGEST + 24], 0);
    let read = ok(unsafe { ReadConsoleW(h, typed.as_mut_ptr().cast(), typed.len() as u32, &mut n, std::ptr::null()) });
    unsafe { SetConsoleMode(h, mode) };
    let _ = writeln!(screen);
    // Each other letter becomes one that is refused.
    let line = Secret(typed[..n as usize].iter().map(|c| u8::try_from(*c).unwrap_or(0)).collect());
    wipe(&mut typed);
    read?;
    passphrase(&line.0)
}

/// Not one from PATH, which could be any program.
fn openssl() -> Result<PathBuf, String> {
    let roots = [("ProgramFiles", r"Git"), ("LOCALAPPDATA", r"Programs\Git")];
    let all = roots.iter().filter_map(|(var, dir)| Some(PathBuf::from(std::env::var_os(var)?).join(dir)));
    let all = all.flat_map(|git| ["mingw64", "clangarm64", "usr"].map(|d| git.join(d).join(r"bin\openssl.exe")));
    all.into_iter().find(|p| p.is_file()).ok_or_else(|| "a locked key needs openssl, which comes with Git for Windows; install that first".into())
}

/// What openssl writes to its standard output, or nothing if it fails. It runs in
/// `folder` and gets only names of files, as it cannot open every path.
fn run(folder: &Path, args: &[&OsStr], lines: &[&Secret]) -> Result<Option<Secret>, String> {
    let program = openssl()?;
    let failed = |e: std::io::Error| format!("{}: {e}", program.display());
    let mut c = Command::new(&program);
    // Settings that belong to another openssl.
    for (name, _) in std::env::vars_os().filter(|(n, _)| n.to_string_lossy().to_uppercase().starts_with("OPENSSL")) {
        c.env_remove(name);
    }
    let mut c = c.args(args).current_dir(folder).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(failed)?;
    if let Some(mut to) = c.stdin.take() {
        // If it ended already, its exit code says so.
        let _ = lines.iter().try_for_each(|l| to.write_all(&l.0).and_then(|()| to.write_all(b"\n")));
    }
    // Room for all of it here too.
    let mut out = Secret(Vec::with_capacity(16 << 10));
    if let Some(from) = c.stdout.take() {
        from.take(8 << 10).read_to_end(&mut out.0).map_err(failed)?;
    }
    Ok(c.wait().map_err(failed)?.success().then_some(out))
}

fn split(file: &Path) -> Result<(PathBuf, &OsStr), String> {
    let whole = std::path::absolute(file).map_err(|e| format!("{}: {e}", file.display()))?;
    match (whole.parent(), file.file_name()) {
        (Some(folder), Some(name)) => Ok((folder.into(), name)),
        _ => Err(format!("{} is not a file", file.display())),
    }
}

/// The key out of a locked file, as an unlocked PEM.
pub fn unlock(file: &Path, pass: &Secret) -> Result<Secret, String> {
    let args = ["pkey", "-passin", "stdin", "-in"].map(OsStr::new);
    let (folder, name) = split(file)?;
    run(&folder, &[&args[..], &[name]].concat(), &[pass])?.ok_or_else(|| "the passphrase is wrong, or the file is damaged".into())
}

/// Makes a locked key. There must be nothing at `file` yet.
pub fn make(file: &Path, passphrase: impl FnOnce() -> Result<Secret, String>) -> Result<(), String> {
    let at = |e: std::io::Error| format!("{}: {e}", file.display());
    let (folder, name) = split(file)?;
    outside_repositories(&folder.canonicalize().map_err(|e| format!("{}: {e}", folder.display()))?)?;
    if file.symlink_metadata().is_ok() {
        return Err(format!("{} is there already; a key can't be made again, so it stays as it is", file.display()));
    }
    let pass = passphrase()?;
    if pass.0.len() < SHORTEST {
        return Err(format!("the passphrase is too short; take at least {SHORTEST} letters, such as five random words"));
    }
    // openssl cannot make one that is hard to guess the passphrase of in one
    // step. So the first one is locked with 256 random bits that only this
    // program ever knows.
    let mut bits = [0u8; 32];
    if unsafe { BCryptGenRandom(std::ptr::null_mut(), bits.as_mut_ptr(), 32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) } != 0 {
        return Err("Windows gave no random numbers".into());
    }
    let once = Secret(bits.iter().flat_map(|b| [b"0123456789abcdef"[*b as usize >> 4], b"0123456789abcdef"[*b as usize & 15]]).collect());
    wipe(&mut bits);
    let with = |ending| { let mut n = name.to_owned(); n.push(ending); n };
    let (first_name, new_name) = (with(".first"), with(".new"));
    let (first, new) = (folder.join(&first_name), folder.join(&new_name));
    let first_args = "genpkey -algorithm ed25519 -aes-256-cbc -pass stdin -out".split(' ').map(OsStr::new).chain([first_name.as_os_str()]);
    let new_args = "pkcs8 -topk8 -v2 aes-256-cbc -scrypt -scrypt_N 16384 -scrypt_r 8 -scrypt_p 8 -passin stdin -passout stdin -in".split(' ').map(OsStr::new);
    let new_args = new_args.chain([first_name.as_os_str(), OsStr::new("-out"), new_name.as_os_str()]);
    let made = run(&folder, &first_args.collect::<Vec<_>>(), &[&once]).and_then(|ok| match ok {
        Some(_) => run(&folder, &new_args.collect::<Vec<_>>(), &[&once, &pass]),
        None => Ok(None),
    });
    let _ = std::fs::remove_file(&first);
    let done = made.and_then(|ok| ok.ok_or_else(|| "openssl could not make the key".into())).and_then(|_| unlock(&new, &pass)).and_then(|_| {
        // Not a rename, which would replace one that came meanwhile.
        std::fs::hard_link(&new, file).or_else(|_| OpenOptions::new().write(true).create_new(true).open(file)?.write_all(&std::fs::read(&new)?)).map_err(at)
    });
    let _ = std::fs::remove_file(&new);
    done
}

impl From<Vec<u8>> for Secret {
    fn from(bytes: Vec<u8>) -> Secret {
        Secret(bytes)
    }
}

impl Secret {
    pub(crate) fn text(&self) -> &str {
        std::str::from_utf8(&self.0).unwrap_or_default()
    }
}
