//! Reading, writing and finding shortcuts (`.lnk` files).

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use ruscord_launcher::procs::final_path;
use serde::{Deserialize, Serialize};
use windows::core::{Interface, GUID, PCWSTR, PROPVARIANT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
    STGM_READ, STGM_READWRITE, STGM_SHARE_DENY_NONE,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_StartMenu, FOLDERID_UserPinned, IShellLinkW, SHChangeNotify, SHGetKnownFolderPath, ShellLink,
    KF_FLAG_DEFAULT, SHCNE_UPDATEITEM, SHCNF_PATHW, SLGP_RAWPATH,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, PROPERTYKEY};
use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;

/// Paths are kept as the shortcut has them, `%LOCALAPPDATA%` and all, so that
/// they can be put back unchanged. An empty icon path means the target's icon.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Link {
    pub target: PathBuf,
    pub args: String,
    pub dir: PathBuf,
    pub icon: (PathBuf, i32),
}

/// `System.AppUserModel.ID`: which app a shortcut belongs to. The taskbar goes
/// by it when it looks for the shortcut of a window.
const APP_ID: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3), pid: 5 };

/// `System.AppUserModel.PreventPinning`: Windows doesn't offer to pin it, nor
/// should it do so itself.
const NO_PIN: PROPERTYKEY = PROPERTYKEY { pid: 9, ..APP_ID };

/// COM on this thread for as long as it is held. The installer window may have
/// started it already, in either mode; both work.
struct Com(bool);

impl Com {
    fn start() -> Com {
        Com(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

pub(crate) fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

fn from_wide(buf: &[u16]) -> OsString {
    OsString::from_wide(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(buf.len())])
}

fn new_link() -> windows::core::Result<(IShellLinkW, IPersistFile)> {
    let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)? };
    let file = link.cast()?;
    Ok((link, file))
}

fn open(lnk: &Path) -> windows::core::Result<(IShellLinkW, IPersistFile)> {
    let (link, file) = new_link()?;
    let path = wide(lnk.as_os_str());
    unsafe { file.Load(PCWSTR(path.as_ptr()), STGM_READ | STGM_SHARE_DENY_NONE)? };
    Ok((link, file))
}

pub fn read(lnk: &Path) -> Result<Link, String> {
    let _com = Com::start();
    load(lnk).map(|(_, l)| l).map_err(|e| format!("{}: {}", lnk.display(), e.message()))
}

/// Loads an existing file first, so its other properties (hotkey,
/// AppUserModelID) stay. Sets only what differs.
pub fn write(lnk: &Path, link: &Link) -> Result<(), String> {
    let _com = Com::start();
    save(lnk, link).map_err(|e| format!("{}: {}", lnk.display(), e.message()))?;
    changed(lnk);
    Ok(())
}

/// The taskbar and the Start menu remember what a shortcut held.
fn changed(lnk: &Path) {
    unsafe { SHChangeNotify(SHCNE_UPDATEITEM, SHCNF_PATHW, Some(wide(lnk.as_os_str()).as_ptr().cast()), None) };
}

/// False if it is marked so. True if that can't be read.
pub(crate) fn can_be_pinned(lnk: &Path) -> bool {
    let _com = Com::start();
    let marked = || unsafe { bool::try_from(&open(lnk)?.0.cast::<IPropertyStore>()?.GetValue(&NO_PIN)?) };
    !marked().unwrap_or(false)
}

/// Makes the shortcut belong to the app `id`, and says whether it is one to pin.
pub(crate) fn set_app(lnk: &Path, id: &str, pin: bool) -> Result<(), String> {
    let _com = Com::start();
    let set = || unsafe {
        let (link, file) = new_link()?;
        let path = wide(lnk.as_os_str());
        file.Load(PCWSTR(path.as_ptr()), STGM_READWRITE)?;
        let store: IPropertyStore = link.cast()?;
        store.SetValue(&APP_ID, &PROPVARIANT::from(id))?;
        store.SetValue(&NO_PIN, &if pin { PROPVARIANT::default() } else { PROPVARIANT::from(true) })?;
        store.Commit()?;
        file.Save(PCWSTR(path.as_ptr()), true)
    };
    set().map_err(|e: windows::core::Error| format!("{}: {}", lnk.display(), e.message()))?;
    changed(lnk);
    Ok(())
}

fn load(lnk: &Path) -> windows::core::Result<((IShellLinkW, IPersistFile), Link)> {
    let (link, file) = open(lnk)?;
    // As long as a path or an argument list can be, so nothing is cut off.
    let mut buf = vec![0u16; 0x8000];
    let l = unsafe {
        link.GetPath(&mut buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)?;
        let target = from_wide(&buf).into();
        link.GetArguments(&mut buf)?;
        let args = from_wide(&buf).to_string_lossy().into_owned();
        link.GetWorkingDirectory(&mut buf)?;
        let dir = from_wide(&buf).into();
        let mut index = 0;
        link.GetIconLocation(&mut buf, &mut index)?;
        Link { target, args, dir, icon: (from_wide(&buf).into(), index) }
    };
    Ok(((link, file), l))
}

fn save(lnk: &Path, new: &Link) -> windows::core::Result<()> {
    let ((link, file), old) = if lnk.exists() {
        let (com, old) = load(lnk)?;
        (com, Some(old))
    } else {
        (new_link()?, None)
    };
    let differs = |same: fn(&Link, &Link) -> bool| old.as_ref().is_none_or(|o| !same(o, new));
    unsafe {
        if differs(|a, b| a.target == b.target) {
            link.SetPath(PCWSTR(wide(new.target.as_os_str()).as_ptr()))?;
        }
        if differs(|a, b| a.args == b.args) {
            link.SetArguments(PCWSTR(wide(new.args.as_ref()).as_ptr()))?;
        }
        if differs(|a, b| a.dir == b.dir) {
            link.SetWorkingDirectory(PCWSTR(wide(new.dir.as_os_str()).as_ptr()))?;
        }
        if differs(|a, b| a.icon == b.icon) {
            link.SetIconLocation(PCWSTR(wide(new.icon.0.as_os_str()).as_ptr()), new.icon.1)?;
        }
        file.Save(PCWSTR(wide(lnk.as_os_str()).as_ptr()), true)
    }
}

/// `%NAME%` parts replaced by their values.
pub(crate) fn expand(path: &Path) -> PathBuf {
    let raw = wide(path.as_os_str());
    if !raw.contains(&(b'%' as u16)) {
        return path.to_path_buf();
    }
    let mut buf = vec![0u16; 0x8000];
    let n = unsafe { ExpandEnvironmentStringsW(raw.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if n == 0 || n as usize > buf.len() {
        return path.to_path_buf();
    }
    from_wide(&buf).into()
}

/// The same file, however the two paths are written.
pub(crate) fn same_path(a: &Path, b: &Path) -> bool {
    let plain = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
    let (a, b) = (expand(a), expand(b));
    plain(&a) == plain(&b)
        // Resolving asks the disk, so only for files that could be the same.
        || (a.file_name().map(|n| n.to_ascii_lowercase()) == b.file_name().map(|n| n.to_ascii_lowercase())
            && plain(&final_path(&a)) == plain(&final_path(&b)))
}

/// How deep `discord_links` looks. It runs every minute, and a desktop can
/// hold whole projects.
pub(crate) const DEPTH: usize = 4;

/// `.lnk` files, also in subfolders, whose target is `<root>\Discord.exe`, or
/// `<root>\Update.exe` with `--processStart Discord.exe`.
pub fn discord_links(folders: &[PathBuf], root: &Path) -> Vec<PathBuf> {
    find(folders, DEPTH, |l| starts_discord(l, root)).into_iter().map(|(path, _)| path).collect()
}

pub(crate) fn starts_discord(link: &Link, root: &Path) -> bool {
    let words: Vec<String> = link.args.split_whitespace().map(|w| w.trim_matches('"').to_lowercase()).collect();
    same_path(&link.target, &root.join("Discord.exe"))
        || (words.windows(2).any(|w| w == ["--processstart", "discord.exe"])
            && same_path(&link.target, &root.join("Update.exe")))
}

/// Every shortcut in `folders` that `keep` accepts, each once. Files that
/// cannot be read are skipped.
pub(crate) fn find(folders: &[PathBuf], depth: usize, keep: impl Fn(&Link) -> bool) -> Vec<(PathBuf, Link)> {
    let _com = Com::start();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut todo: Vec<(PathBuf, usize)> = folders.iter().map(|f| (f.clone(), depth)).collect();
    while let Some((folder, depth)) = todo.pop() {
        for e in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = e.path();
            // Not true for links to folders, which could lead in a circle.
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                if depth > 0 {
                    todo.push((path, depth - 1));
                }
            } else if path.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk"))
                && seen.insert(path.to_string_lossy().to_lowercase())
            {
                out.extend(read(&path).ok().filter(|l| keep(l)).map(|l| (path, l)));
            }
        }
    }
    out
}

/// The person's own Start menu, desktop, and what they pinned to the taskbar
/// and to Start, wherever they moved them.
pub fn link_folders() -> Vec<PathBuf> {
    [FOLDERID_StartMenu, FOLDERID_Desktop, FOLDERID_UserPinned].iter().filter_map(known_folder).collect()
}

fn known_folder(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let path = OsString::from_wide(p.as_wide()).into();
        CoTaskMemFree(Some(p.0.cast()));
        Some(path)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::testdir::tempdir;
    use windows::core::PWSTR;
    use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;

    pub fn link(target: &Path, args: &str) -> Link {
        let dir = target.parent().unwrap().to_path_buf();
        Link { target: target.into(), args: args.into(), icon: (dir.join("app.ico"), 0), dir }
    }

    /// Gives a shortcut the properties `Link` does not know about.
    fn dress(lnk: &Path) {
        let _com = Com::start();
        unsafe {
            let (link, file) = new_link().unwrap();
            file.Load(PCWSTR(wide(lnk.as_os_str()).as_ptr()), STGM_READWRITE).unwrap();
            link.SetHotkey(0x0344).unwrap();
            link.SetDescription(PCWSTR(wide("Chät".as_ref()).as_ptr())).unwrap();
            link.SetShowCmd(windows::Win32::UI::WindowsAndMessaging::SHOW_WINDOW_CMD(7)).unwrap();
            let store: IPropertyStore = link.cast().unwrap();
            store.SetValue(&APP_ID, &PROPVARIANT::from("com.squirrel.Discord.Discord")).unwrap();
            store.Commit().unwrap();
            file.Save(PCWSTR(wide(lnk.as_os_str()).as_ptr()), true).unwrap();
        }
    }

    pub fn app(lnk: &Path) -> String {
        dressed(lnk).3
    }

    fn dressed(lnk: &Path) -> (u16, String, i32, String) {
        let _com = Com::start();
        unsafe {
            let (link, _) = open(lnk).unwrap();
            let mut text = [0u16; 256];
            link.GetDescription(&mut text).unwrap();
            let store: IPropertyStore = link.cast().unwrap();
            let id: PWSTR = PropVariantToStringAlloc(&store.GetValue(&APP_ID).unwrap()).unwrap();
            let app = id.to_string().unwrap();
            CoTaskMemFree(Some(id.0.cast()));
            (link.GetHotkey().unwrap(), from_wide(&text).into_string().unwrap(), link.GetShowCmd().unwrap().0, app)
        }
    }

    #[test]
    fn shortcut_round_trips_non_ascii() {
        let d = tempdir();
        let folder = d.path().join("Jürgen Łuk 日本");
        std::fs::create_dir_all(&folder).unwrap();
        let exe = folder.join("Discord.exe");
        std::fs::write(&exe, b"x").unwrap();
        let lnk = folder.join("Dïscord.lnk");
        let long = format!("--url \"ä b\" {}", "x".repeat(2000));
        for (args, icon) in [("--processStart Discord.exe", (folder.join("app.ico"), 3)), ("", (PathBuf::new(), 0)), (&long, (exe.clone(), 0))] {
            let want = Link { target: exe.clone(), args: args.into(), dir: folder.clone(), icon };
            write(&lnk, &want).unwrap();
            assert_eq!(read(&lnk).unwrap(), want);
        }
    }

    #[test]
    fn a_target_that_is_gone_can_be_written() {
        let d = tempdir();
        let lnk = d.path().join("x.lnk");
        let want = link(&d.path().join("gone").join("Discord.exe"), "");
        write(&lnk, &want).unwrap();
        assert_eq!(read(&lnk).unwrap(), want);
    }

    #[test]
    fn paths_with_variables_come_back_as_they_were() {
        let d = tempdir();
        let lnk = d.path().join("x.lnk");
        let was = Link {
            target: r"%LOCALAPPDATA%\RuscordTest\Discord.exe".into(),
            args: String::new(),
            dir: r"%LOCALAPPDATA%\RuscordTest".into(),
            icon: (r"%LOCALAPPDATA%\RuscordTest\app.ico".into(), 0),
        };
        write(&lnk, &was).unwrap();
        assert_eq!(read(&lnk).unwrap(), was);
        let ours = link(&d.path().join("ruscord.exe"), "start --");
        write(&lnk, &ours).unwrap();
        assert_eq!(read(&lnk).unwrap(), ours, "no trace of the old path");
        write(&lnk, &was).unwrap();
        assert_eq!(read(&lnk).unwrap(), was);
    }

    #[test]
    fn write_keeps_app_user_model_id() {
        let d = tempdir();
        let lnk = d.path().join("x.lnk");
        write(&lnk, &link(&d.path().join("a.exe"), "")).unwrap();
        dress(&lnk);
        let before = dressed(&lnk);
        assert_eq!(before, (0x0344, "Chät".into(), 7, "com.squirrel.Discord.Discord".into()));
        write(&lnk, &link(&d.path().join("b.exe"), "start --")).unwrap();
        assert_eq!(dressed(&lnk), before);
    }

    #[test]
    fn a_broken_file_is_refused_and_not_replaced() {
        let d = tempdir();
        let lnk = d.path().join("x.lnk");
        std::fs::write(&lnk, b"not a shortcut").unwrap();
        assert!(read(&lnk).is_err());
        assert!(write(&lnk, &link(&d.path().join("a.exe"), "")).is_err());
        assert_eq!(std::fs::read(&lnk).unwrap(), b"not a shortcut");
        assert!(read(&d.path().join("missing.lnk")).is_err());
    }

    #[test]
    fn discord_links_finds_only_this_root() {
        let d = tempdir();
        let (root, other) = (d.path().join("Discord"), d.path().join("DiscordPTB"));
        let links = d.path().join("links");
        std::fs::create_dir_all(links.join("sub").join("deeper")).unwrap();
        let put = |name: &str, target: PathBuf, args: &str| {
            let at = links.join(name);
            write(&at, &link(&target, args)).unwrap();
            at
        };
        let upper = PathBuf::from(root.to_string_lossy().to_uppercase()).join("DISCORD.EXE");
        let mut want = vec![
            put("a.lnk", root.join("Discord.exe"), ""),
            put("sub/b.LNK", root.join("Discord.exe"), "--processStart Discord.exe"),
            put("sub/deeper/c.lnk", root.join("Update.exe"), "--processStart Discord.exe"),
            put("d.lnk", upper, ""),
        ];
        put("other.lnk", other.join("Discord.exe"), "");
        put("update.lnk", root.join("Update.exe"), "--uninstall");
        put("browser.lnk", r"C:\Program Files\Browser\browser.exe".into(), "https://discord.com");
        put("client.lnk", root.join("app-1.0.1").join("Discord.exe"), "");
        std::fs::write(links.join("broken.lnk"), b"x").unwrap();
        std::fs::write(links.join("notes.txt"), b"x").unwrap();
        let mut got = discord_links(&[links.clone(), d.path().join("no such folder")], &root);
        got.sort();
        want.sort();
        assert_eq!(got, want);
        // The same folder twice, once from above: every link once.
        assert_eq!(discord_links(&[links.clone(), links.join("sub")], &root).len(), want.len());
    }

    #[test]
    fn link_folders_are_the_persons_own() {
        // Only looks which folders these are.
        let folders = link_folders();
        assert_eq!(folders.len(), 3, "{folders:?}");
        assert!(folders.iter().all(|f| f.is_absolute()), "{folders:?}");
        assert!(folders[0].ends_with("Start Menu") && folders[2].ends_with("User Pinned"), "{folders:?}");
    }
}
