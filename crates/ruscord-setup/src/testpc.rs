//! A made-up PC for tests: its own folders and its own registry key.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use ruscord_launcher::discord::DiscordRoot;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
};

use crate::reg::{self, Text};
use crate::shortcut::{self, wide, Link};
use crate::takeover::{Places, LINKS_KEY, RUN_KEY};
use crate::testdir::{tempdir, TestDir};

pub struct Pc {
    pub dir: TestDir,
    pub places: Places,
    pub root: DiscordRoot,
    pub ruscord: PathBuf,
    pub home: PathBuf,
}

static N: AtomicU32 = AtomicU32::new(0);

pub fn text(s: impl Into<String>) -> Text {
    Text { text: s.into(), expand: false }
}

impl Pc {
    /// With Discord installed the way its installer leaves it. The folder
    /// name has a space and letters outside ASCII, like a user name can.
    pub fn new() -> Pc {
        let dir = tempdir();
        let user = dir.path().join("Jürgen Łuk");
        let root = user.join("Local").join("Discord");
        std::fs::create_dir_all(root.join("phoenix-2.0.1")).unwrap();
        for exe in ["Discord.exe", "Update.exe", "app.ico", "phoenix-2.0.1/Discord.exe"] {
            std::fs::write(root.join(exe), exe).unwrap();
        }
        let folders = ["Start Menu", "Desktop", "User Pinned"].map(|f| user.join(f)).to_vec();
        for sub in ["Start Menu/Programs/Discord Inc", "Desktop", "User Pinned/TaskBar"] {
            std::fs::create_dir_all(user.join(sub)).unwrap();
        }
        let n = N.fetch_add(1, Ordering::Relaxed);
        let hkcu = format!("Software\\RuscordTest-{}-{n}", std::process::id());
        let pc = Pc {
            places: Places { folders, hkcu },
            root: DiscordRoot::at(&root).unwrap(),
            ruscord: user.join("Programs").join("Ruscord").join("ruscord.exe"),
            home: user.join("Local").join("Ruscord"),
            dir,
        };
        let (discord, update) = (root.join("Discord.exe"), root.join("Update.exe"));
        let icon = (root.join("app.ico"), 0);
        let app = root.join("app-1.0.1");
        let put = |at: PathBuf, target: &Path, args: &str, icon: (PathBuf, i32)| {
            shortcut::write(&at, &Link { target: target.into(), args: args.into(), dir: app.clone(), icon }).unwrap();
        };
        put(pc.start_link(), &discord, "--processStart Discord.exe", icon.clone());
        put(pc.desktop_link(), &update, "--processStart Discord.exe", icon);
        put(pc.pinned_link(), &discord, "", (PathBuf::new(), 0));
        put(pc.places.folders[1].join("Browser.lnk"), &user.join("browser.exe"), "https://discord.com", (PathBuf::new(), 0));
        pc.set(RUN_KEY, "Discord", &pc.run_value());
        pc.set(RUN_KEY, "Other", "\"C:\\other.exe\"");
        pc.set(LINKS_KEY, "", &pc.links_value());
        pc
    }

    pub fn start_link(&self) -> PathBuf {
        self.places.folders[0].join("Programs").join("Discord Inc").join("Discord.lnk")
    }

    pub fn desktop_link(&self) -> PathBuf {
        self.places.folders[1].join("Discord.lnk")
    }

    pub fn pinned_link(&self) -> PathBuf {
        self.places.folders[2].join("TaskBar").join("Discord.lnk")
    }

    pub fn run_value(&self) -> String {
        format!("\"{}\" --processStart Discord.exe", self.root.dir.join("Update.exe").display())
    }

    pub fn links_value(&self) -> String {
        format!("\"{}\" --url -- \"%1\"", self.root.launcher().display())
    }

    pub fn get(&self, key: &str, name: &str) -> Option<String> {
        reg::get(&self.places.key(key), name).unwrap().map(|t| t.text)
    }

    pub fn set(&self, key: &str, name: &str, value: &str) {
        reg::set(&self.places.key(key), name, &text(value)).unwrap();
    }

    /// Everything a person could find changed: files, shortcuts, registry.
    pub fn state(&self) -> BTreeMap<String, String> {
        let mut all = BTreeMap::new();
        files(self.dir.path(), &mut all);
        values(&self.places.hkcu, &mut all);
        all
    }
}

impl Drop for Pc {
    fn drop(&mut self) {
        let _ = reg::delete_key(&self.places.hkcu);
    }
}

fn files(dir: &Path, all: &mut BTreeMap<String, String>) {
    all.insert(dir.display().to_string(), "folder".into());
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            files(&p, all);
        } else {
            let what = shortcut::read(&p).map_or_else(|_| format!("{:?}", std::fs::read(&p)), |l| format!("{l:?}"));
            all.insert(p.display().to_string(), what);
        }
    }
}

fn values(key: &str, all: &mut BTreeMap<String, String>) {
    unsafe {
        let mut h: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, wide(key.as_ref()).as_ptr(), 0, KEY_READ, &mut h) != ERROR_SUCCESS {
            return;
        }
        all.insert(key.into(), "key".into());
        for i in 0.. {
            let (mut name, mut len, mut data, mut size, mut kind) = ([0u16; 256], 256, [0u8; 4096], 4096, 0);
            let null: *mut u32 = std::ptr::null_mut();
            if RegEnumValueW(h, i, name.as_mut_ptr(), &mut len, null.cast(), &mut kind, data.as_mut_ptr(), &mut size) != ERROR_SUCCESS {
                break;
            }
            let name = String::from_utf16_lossy(&name[..len as usize]);
            all.insert(format!("{key}\\\\{name}"), format!("{kind} {:?}", &data[..size as usize]));
        }
        for i in 0.. {
            let (mut name, mut len) = ([0u16; 256], 256);
            let null: *mut u32 = std::ptr::null_mut();
            if RegEnumKeyExW(h, i, name.as_mut_ptr(), &mut len, null.cast(), null.cast(), null.cast(), null.cast()) != ERROR_SUCCESS {
                break;
            }
            values(&format!("{key}\\{}", String::from_utf16_lossy(&name[..len as usize])), all);
        }
        RegCloseKey(h);
    }
}
