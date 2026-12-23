//! Discord's sidebar list, as laid out in memory, and adding rows to it.
//!
//! The scanner reports the category list function only if this build still
//! writes its rows this way.

use std::ffi::c_void;

use crate::mem::read_live;

/// Rust's `Vec` as Discord's build lays it out.
#[repr(C)]
pub struct RVec {
    pub cap: usize,
    pub ptr: *mut Entry,
    pub len: usize,
}

/// Called with the click data, the window and the app.
pub type Click = extern "C-unwind" fn(usize, *mut c_void, *mut c_void);

/// The vtable of a row's click closure. Nothing to drop and size 0, so
/// Discord never frees the data word, which is ours to use.
#[repr(C)]
pub struct ClickVtable {
    drop: usize,
    size: usize,
    align: usize,
    unused: [usize; 2],
    call: Click,
}

impl ClickVtable {
    pub const fn new(call: Click) -> Self {
        // `call` sits where Fn::call does (+0x28); a call through one of the
        // two slots before it would be a changed layout.
        ClickVtable { drop: 0, size: 0, align: 1, unused: [0; 2], call }
    }
}

const CALL_SLOT: usize = 0x28;

const TAG_ROW: u32 = 0;
const TAG_ROW_WITH_HEIGHT: u32 = 1;
const TAG_HEADING: u32 = 2;
const TAG_GROUP: u32 = 5;
const TAG_SEPARATOR: u32 = 7;

const TEXT: usize = 0x08;
const LABEL: usize = 0x20;
const SPOKEN: usize = 0x38;
const DATA: usize = 0x50;
const VTABLE: usize = 0x58;
/// The real row of a group (the selected page with its sub-items).
const BOXED_ROW: usize = 0x50;
const ICON: usize = 0xA0;
pub(super) const NO_ICON: u16 = 0xFFFF;
const SELECTED: usize = 0xA2;
const EXPANDED: usize = 0xA4;
/// Where a page row's click data keeps the id of the settings state.
const HOST_ID: usize = 0x38;

const LOG_OUT: &str = "us-logout";
/// Longest text worth reading; ids and labels are far shorter.
const MAX_TEXT: usize = 256;

/// One sidebar entry.
#[repr(C, align(8))]
pub struct Entry(pub [u8; 0xA8]);

impl Entry {
    fn new(tag: u32) -> Self {
        let mut e = Entry([0; 0xA8]);
        e.0[..4].copy_from_slice(&tag.to_le_bytes());
        e
    }

    fn put(&mut self, at: usize, v: usize) {
        self.0[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }

    /// A string that points at `s`: Discord neither copies nor frees it.
    fn put_text(&mut self, at: usize, s: &'static str) {
        self.0[at] = STATIC_TEXT;
        self.put(at + 8, s.as_ptr() as usize);
        self.put(at + 16, s.len());
    }

    pub fn separator() -> Self {
        Entry::new(TAG_SEPARATOR)
    }

    pub fn heading(text: &'static str) -> Self {
        let mut e = Entry::new(TAG_HEADING);
        e.put_text(TEXT, text);
        e
    }

    /// A row without badge or sub-items. `icon` is a number in Discord's
    /// table of icons, which it uses without a check.
    pub fn row(id: &'static str, label: &'static str, icon: Option<u16>, data: usize, click: &'static ClickVtable, selected: bool) -> Self {
        let mut e = Entry::new(TAG_ROW);
        e.put_text(TEXT, id);
        e.put_text(LABEL, label);
        e.0[SPOKEN] = 0xFF;
        e.put(DATA, data);
        e.put(VTABLE, click as *const ClickVtable as usize);
        e.0[ICON..ICON + 2].copy_from_slice(&icon.unwrap_or(NO_ICON).to_le_bytes());
        e.0[SELECTED] = selected as u8;
        e.0[EXPANDED] = 2;
        e
    }

    #[cfg(test)]
    fn group(row: *mut Entry) -> Self {
        let mut e = Entry::new(TAG_GROUP);
        e.put(BOXED_ROW, row as usize);
        e
    }

    pub fn tag(&self) -> u32 {
        u32::from_le_bytes(self.0[..4].try_into().unwrap())
    }

    fn is_row(&self) -> bool {
        matches!(self.tag(), TAG_ROW | TAG_ROW_WITH_HEIGHT)
    }

    fn usize_at(&self, at: usize) -> usize {
        usize::from_le_bytes(self.0[at..at + 8].try_into().unwrap())
    }

    /// The string at `at`, if it is one of the forms Discord uses.
    ///
    /// # Safety
    ///
    /// The entry must be a live one, so that its text stays where it is.
    unsafe fn text(&self, at: usize) -> Option<String> {
        let bytes = match self.0[at] {
            tag @ 0..=0x17 => self.0[at + 1..at + 1 + tag as usize].to_vec(),
            tag @ (STATIC_TEXT | SHARED_TEXT) => {
                let (ptr, len) = (self.usize_at(at + 8), self.usize_at(at + 16));
                // A shared string starts with its two reference counts.
                let skip = if tag == SHARED_TEXT { 16 } else { 0 };
                (len <= MAX_TEXT).then(|| read_live(ptr.checked_add(skip)?, len)).flatten()?
            }
            _ => return None,
        };
        String::from_utf8(bytes).ok()
    }
}

pub(crate) const STATIC_TEXT: u8 = 0x18;
const SHARED_TEXT: u8 = 0x19;

/// Puts `new` in front of the separator above the Log Out row. Does nothing
/// and returns false when the list does not end the way it should.
///
/// # Safety
///
/// `list` must be Discord's live list, and `grow` its function that makes
/// room for at least one more entry.
pub unsafe fn add_before_log_out(list: &mut RVec, new: Vec<Entry>, grow: unsafe extern "C-unwind" fn(*mut RVec)) -> bool {
    let Some(at) = place(entries_of(list)) else { return false };
    // Growing at least adds one, normally doubles.
    for _ in 0..new.len() {
        if list.cap - list.len >= new.len() {
            break;
        }
        grow(list);
    }
    if list.cap - list.len < new.len() {
        return false;
    }
    let spot = list.ptr.add(at);
    std::ptr::copy(spot, spot.add(new.len()), list.len - at);
    let count = new.len();
    for (i, e) in new.into_iter().enumerate() {
        spot.add(i).write(e);
    }
    list.len += count;
    true
}

/// Index of the last separator, if the list ends with Log Out.
unsafe fn place(list: &[Entry]) -> Option<usize> {
    let last = list.last()?;
    if !last.is_row() || last.text(TEXT).as_deref() != Some(LOG_OUT) {
        return None;
    }
    list.iter().rposition(|e| e.tag() == TAG_SEPARATOR)
}

/// # Safety
///
/// `list` must be Discord's live list.
pub unsafe fn entries_of(list: &mut RVec) -> &mut [Entry] {
    if list.ptr.is_null() || list.len == 0 {
        return &mut [];
    }
    std::slice::from_raw_parts_mut(list.ptr, list.len)
}

/// The id of the settings state, from the first Discord page row. Those are
/// known by their click function, `page_click`.
///
/// # Safety
///
/// `list` must be Discord's live list.
pub unsafe fn host_id(list: &[Entry], page_click: usize) -> Option<[u32; 2]> {
    let word = |addr: usize| read_live(addr, 8).map(|b| usize::from_le_bytes(b.try_into().unwrap()));
    list.iter().find_map(|e| {
        let (data, vtable) = match e.tag() {
            TAG_ROW | TAG_ROW_WITH_HEIGHT => (e.usize_at(DATA), e.usize_at(VTABLE)),
            TAG_GROUP => {
                let row = e.usize_at(BOXED_ROW);
                (word(row.checked_add(DATA)?)?, word(row.checked_add(VTABLE)?)?)
            }
            _ => return None,
        };
        if word(vtable.checked_add(CALL_SLOT)?)? != page_click {
            return None;
        }
        let id = read_live(data.checked_add(HOST_ID)?, 8)?;
        let half = |at: usize| u32::from_le_bytes(id[at..at + 4].try_into().unwrap());
        Some([half(0), half(4)])
    })
}

/// Takes the highlight off every row but those clicked through `ours`, for
/// this render only: Discord builds the list anew each time.
///
/// # Safety
///
/// `list` must be Discord's live list.
pub unsafe fn deselect(list: &mut [Entry], ours: &'static ClickVtable) {
    for e in list {
        if e.is_row() {
            if e.usize_at(VTABLE) != ours as *const ClickVtable as usize {
                e.0[SELECTED] = 0;
            }
        } else if e.tag() == TAG_GROUP {
            let row = e.usize_at(BOXED_ROW) as *mut Entry;
            if !row.is_null() {
                (*row).0[SELECTED] = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C-unwind" fn call(_: usize, _: *mut c_void, _: *mut c_void) {}
    extern "C-unwind" fn other(_: usize, _: *mut c_void, _: *mut c_void) {}
    static OURS: ClickVtable = ClickVtable::new(call);
    static DISCORDS: ClickVtable = ClickVtable::new(other);

    /// Doubles the capacity, like Rust's `RawVec::grow_one`.
    unsafe extern "C-unwind" fn grow(v: *mut RVec) {
        let old = std::mem::replace(&mut *v, RVec { cap: 0, ptr: std::ptr::null_mut(), len: 0 });
        let mut list = Vec::from_raw_parts(old.ptr, old.len, old.cap);
        list.reserve_exact(old.cap.max(1));
        *v = rvec(list);
    }

    unsafe extern "C-unwind" fn grow_fails(_: *mut RVec) {}

    fn rvec(list: Vec<Entry>) -> RVec {
        let mut list = std::mem::ManuallyDrop::new(list);
        RVec { cap: list.capacity(), ptr: list.as_mut_ptr(), len: list.len() }
    }

    fn entries(v: RVec) -> Vec<Entry> {
        unsafe { Vec::from_raw_parts(v.ptr, v.len, v.cap) }
    }

    fn row(id: &'static str) -> Entry {
        Entry::row(id, id, None, 1, &DISCORDS, false)
    }

    fn new_rows() -> Vec<Entry> {
        vec![Entry::separator(), Entry::heading("RUSCORD"), Entry::row("rc-about", "About", None, 3, &OURS, false)]
    }

    fn ids(list: &[Entry]) -> Vec<String> {
        list.iter()
            .map(|e| match e.tag() {
                7 => "---".into(),
                2 => format!("# {}", unsafe { e.text(8) }.unwrap()),
                _ => unsafe { e.text(8) }.unwrap(),
            })
            .collect()
    }

    fn discord_list() -> Vec<Entry> {
        vec![Entry::heading("User"), row("us-account"), Entry::separator(), Entry::heading("Other"), row("us-logout")]
    }

    #[test]
    fn rows_go_before_the_log_out_block() {
        for spare in [0, 8] {
            let mut list = discord_list();
            list.shrink_to_fit();
            list.reserve_exact(spare);
            let mut v = rvec(list);
            assert!(unsafe { add_before_log_out(&mut v, new_rows(), grow) });
            assert_eq!(
                ids(&entries(v)),
                ["# User", "us-account", "---", "# RUSCORD", "rc-about", "---", "# Other", "us-logout"]
            );
        }
    }

    #[test]
    fn unknown_list_is_left_alone() {
        let no_separator = vec![row("us-account"), row("us-logout")];
        let not_log_out = vec![Entry::separator(), row("us-account")];
        for list in [vec![], no_separator, not_log_out] {
            let before = ids(&list);
            let mut v = rvec(list);
            assert!(!unsafe { add_before_log_out(&mut v, new_rows(), grow) });
            assert_eq!(ids(&entries(v)), before);
        }
    }

    #[test]
    fn list_that_cannot_grow_is_left_alone() {
        let mut list = discord_list();
        list.shrink_to_fit();
        let mut v = rvec(list);
        assert!(!unsafe { add_before_log_out(&mut v, new_rows(), grow_fails) });
        assert_eq!(entries(v).len(), 5);
    }

    #[test]
    fn row_bytes_match_discords_layout() {
        let e = Entry::row("rc-about", "About", None, 3, &OURS, true);
        assert_eq!(e.tag(), 0);
        assert_eq!(e.0[0x08], 0x18, "static string tag");
        assert_eq!(e.usize_at(0x18), 8, "id length");
        assert_eq!(e.0[0x20], 0x18);
        assert_eq!(e.0[0x38], 0xFF, "no spoken label");
        assert_eq!((e.usize_at(0x50), e.usize_at(0x58)), (3, &OURS as *const _ as usize));
        assert_eq!((e.usize_at(0x60), e.usize_at(0x70), e.usize_at(0x90)), (0, 0, 0));
        assert_eq!(e.0[0xA0..0xA5], [0xFF, 0xFF, 1, 0, 2], "no icon, selected, danger, expanded");
        let e = Entry::row("rc-about", "About", Some(0x1B5), 3, &OURS, false);
        assert_eq!(e.0[0xA0..0xA5], [0xB5, 0x01, 0, 0, 2], "with an icon");
        assert_eq!(std::mem::size_of::<Entry>(), 0xA8);
        assert_eq!(std::mem::align_of::<Entry>(), 8);
    }

    #[test]
    fn text_reads_inline_static_and_shared_strings() {
        let mut e = Entry::heading("static");
        assert_eq!(unsafe { e.text(8) }.as_deref(), Some("static"));
        e.0[8] = 5;
        e.0[9..14].copy_from_slice(b"short");
        assert_eq!(unsafe { e.text(8) }.as_deref(), Some("short"));
        // Arc<str>: two counters, then the text.
        let arc = *b"\x01\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0shared";
        e.0[8] = 0x19;
        e.0[0x10..0x18].copy_from_slice(&(arc.as_ptr() as usize).to_le_bytes());
        e.0[0x18..0x20].copy_from_slice(&6usize.to_le_bytes());
        assert_eq!(unsafe { e.text(8) }.as_deref(), Some("shared"));
        e.0[8] = 0x42;
        assert_eq!(unsafe { e.text(8) }, None);
    }

    /// Click data as Discord's page rows carry it: the state's id at +0x38.
    fn captures(id: [u32; 2]) -> Vec<u32> {
        let mut c = vec![0u32; 0x20];
        c[0x38 / 4..0x38 / 4 + 2].copy_from_slice(&id);
        c
    }

    #[test]
    fn host_id_comes_from_a_discord_page_row_only() {
        let c = captures([7, 9]);
        let data = c.as_ptr() as usize;
        let page = Entry::row("us-account", "x", None, data, &DISCORDS, false);
        let ours = Entry::row("rc-about", "About", None, 3, &OURS, false);
        let click = other as Click as usize;
        assert_eq!(unsafe { host_id(&[Entry::separator(), ours], click) }, None);
        assert_eq!(unsafe { host_id(&[Entry::heading("x"), page], click) }, Some([7, 9]));
        // The selected page's real row is boxed.
        let mut boxed = Entry::row("us-account", "x", None, data, &DISCORDS, true);
        let group = Entry::group(&mut boxed);
        assert_eq!(unsafe { host_id(&[group], click) }, Some([7, 9]));
    }

    #[test]
    fn deselect_reaches_plain_and_boxed_rows() {
        let mut boxed = Entry::row("a", "a", None, 1, &DISCORDS, true);
        let mut list = [Entry::group(&mut boxed), Entry::row("b", "b", None, 1, &DISCORDS, true), Entry::separator()];
        unsafe { deselect(&mut list, &OURS) };
        assert_eq!((boxed.0[0xA2], list[1].0[0xA2]), (0, 0));
        assert_eq!(list[2].0, Entry::separator().0);
        let mut ours = [Entry::row("rc", "rc", None, 1, &OURS, true)];
        unsafe { deselect(&mut ours, &OURS) };
        assert_eq!(ours[0].0[0xA2], 1, "our own row keeps its highlight");
    }
}
