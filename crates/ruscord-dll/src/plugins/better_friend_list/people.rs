//! Reads from Discord's state who is a friend, and since when.

use std::collections::{HashMap, HashSet};

use crate::mem::{read_live, readable_at};

/// A relationship in Discord's hash map.
#[repr(C)]
struct Entry([u8; 0x80]);

/// What a person is to you.
pub const FRIEND: u8 = 1;
const KIND: usize = 0x7B;
/// Two texts that may be missing: capacity (-1 if missing), pointer, length.
/// One is the date. Which one, its look tells.
const TEXTS: [usize; 2] = [0x28, 0x40];

/// More than Discord allows.
const MAX_PEOPLE: usize = 1 << 16;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct People {
    pub friends: HashSet<u64>,
    /// Empty if it is not clear which of the texts is the date.
    pub since: HashMap<u64, Date>,
}

/// `2024-05-06T07:08:09` and up to six digits of a second.
pub type Date = [u8; 26];

/// Dates of one time zone and form, which are in order like texts are.
fn date(text: &[u8]) -> Option<Date> {
    let form = b"0000-00-00T00:00:00";
    let start = text.get(..form.len())?;
    let fits = start.iter().zip(form).all(|(c, f)| if *f == b'0' { c.is_ascii_digit() } else { c == f });
    let rest = &text[form.len()..];
    let (fraction, zone) = match rest.strip_prefix(b".") {
        Some(rest) => rest.split_at(rest.iter().take_while(|c| c.is_ascii_digit()).count()),
        None => (&rest[..0], rest),
    };
    if !fits || !matches!(zone, b"" | b"Z" | b"+00:00") {
        return None;
    }
    let mut date = [b'0'; 26];
    date[..start.len()].copy_from_slice(start);
    let digits = fraction.len().min(6);
    date[20..20 + digits].copy_from_slice(&fraction[..digits]);
    Some(date)
}

/// The date for people, such as "6 May 2024".
pub fn shown(date: &Date) -> Option<String> {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let number = |at: std::ops::Range<usize>| std::str::from_utf8(&date[at]).ok()?.parse::<usize>().ok();
    Some(format!("{} {} {}", number(8..10)?, MONTHS.get(number(5..7)?.checked_sub(1)?)?, number(0..4)?))
}

/// `None` if the map does not look as known.
///
/// # Safety
///
/// `map` must be in Discord's state while that is locked.
pub unsafe fn people(map: usize) -> Option<People> {
    if map % 8 != 0 || !readable_at(map, 32) {
        return None;
    }
    // The control bytes, the mask, what is free, how many there are.
    let [control, mask, _, count] = *(map as *const [usize; 4]);
    let places = mask.checked_add(1).filter(|p| p.is_power_of_two() && *p <= MAX_PEOPLE && count <= *p)?;
    let first = control.checked_sub(places * size_of::<Entry>())?;
    if !readable_at(first, places * size_of::<Entry>() + places) {
        return None;
    }
    let used = std::slice::from_raw_parts(control as *const u8, places);
    // The entries lie below the control bytes, the first one next to them.
    let entries = used.iter().enumerate().filter(|(_, c)| **c < 0x80).map(|(i, _)| control - (i + 1) * size_of::<Entry>());
    let entries: Vec<usize> = entries.collect();
    if entries.len() != count {
        return None;
    }
    let mut found = [HashMap::new(), HashMap::new()];
    let friends: Vec<usize> = entries.into_iter().filter(|e| *((e + KIND) as *const u8) == FRIEND).collect();
    for entry in &friends {
        for (found, offset) in found.iter_mut().zip(TEXTS) {
            if let Some(date) = text(entry + offset).as_deref().and_then(date) {
                found.insert(*(*entry as *const u64), date);
            }
        }
    }
    // If both were dates, there would be no telling which is the right one.
    let mut found = found.into_iter().filter(|f| !f.is_empty());
    let since = found.next().filter(|_| found.next().is_none()).unwrap_or_default();
    Some(People { friends: friends.iter().map(|e| *(*e as *const u64)).collect(), since })
}

unsafe fn text(at: usize) -> Option<Vec<u8>> {
    let [cap, ptr, len] = *(at as *const [usize; 3]);
    let sane = cap <= isize::MAX as usize && len <= cap && (19..=40).contains(&len);
    if sane { read_live(ptr, len) } else { None }
}

#[cfg(test)]
pub mod testing {
    use super::*;

    pub struct Person {
        pub id: u64,
        pub kind: u8,
        pub texts: [Option<&'static str>; 2],
    }

    pub fn friend(id: u64, since: &'static str) -> Person {
        Person { id, kind: FRIEND, texts: [Some(since), None] }
    }

    /// The four words of a map, whose table is leaked.
    pub fn map(people: &[Person], count: usize) -> [usize; 4] {
        let places = (people.len() * 2).next_power_of_two();
        let table = Box::leak(vec![0u64; places * 16 + places / 8 + 1].into_boxed_slice());
        let first = table.as_mut_ptr() as usize;
        let control = first + places * 0x80;
        unsafe { (control as *mut u8).write_bytes(0xFF, places) };
        for (n, p) in people.iter().enumerate() {
            let place = n * 2;
            let entry = control - (place + 1) * 0x80;
            unsafe {
                ((control + place) as *mut u8).write(0x11);
                (entry as *mut u64).write(p.id);
                ((entry + KIND) as *mut u8).write(p.kind);
                for (offset, text) in TEXTS.into_iter().zip(p.texts) {
                    let words = text.map_or([usize::MAX, 0, 0], |t| [t.len(), t.as_ptr() as usize, t.len()]);
                    ((entry + offset) as *mut [usize; 3]).write(words);
                }
            }
        }
        [control, places - 1, 0, count]
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    fn read(all: &[Person], count: usize) -> Option<People> {
        let map = map(all, count);
        unsafe { people(map.as_ptr() as usize) }
    }

    fn since(all: &[Person]) -> Vec<u64> {
        let mut ids: Vec<u64> = read(all, all.len()).unwrap().since.into_keys().collect();
        ids.sort();
        ids
    }

    #[test]
    fn friends_and_their_dates_are_read() {
        let new = "2022-01-01T00:00:00Z";
        let all = [friend(1, new), Person { id: 2, kind: 3, texts: [Some(new), None] }, friend(3, "yesterday, or the day before")];
        let read = read(&all, 3).unwrap();
        assert_eq!(read.friends, HashSet::from([1, 3]));
        assert_eq!(read.since.keys().collect::<Vec<_>>(), [&1]);
        assert_eq!(since(&[Person { id: 4, kind: FRIEND, texts: [None, Some(new)] }]), [4], "the other text");
        assert_eq!(since(&[Person { id: 4, kind: FRIEND, texts: [Some(new), Some(new)] }]), [0u64; 0], "two dates");
    }

    #[test]
    fn what_looks_different_is_not_read() {
        assert_eq!(read(&[friend(4, "2024-01-01T00:00:00Z")], 2), None, "another count");
        for bad in [0usize, 8, 0x1001] {
            assert_eq!(unsafe { people(bad) }, None);
        }
        let words = [0x10usize; 4];
        assert_eq!(unsafe { people(words.as_ptr() as usize) }, None);
    }

    #[test]
    fn only_dates_are_dates() {
        assert!(date(b"2024-01-01T00:00:00") > date(b"2023-12-31T23:59:59.999999Z"));
        for bad in ["", "2024-01-01", "2024-01-01 00:00:00", "2024-01-01T00:00:00+02:00", "abcd-01-01T00:00:00", "2024-01-01T00:00:00Zzz"] {
            assert_eq!(date(bad.as_bytes()), None, "{bad}");
        }
    }

    #[test]
    fn a_date_is_shown_for_people() {
        let shown = |text: &str| shown(&date(text.as_bytes()).unwrap());
        assert_eq!(shown("2024-05-06T07:08:09.5Z").unwrap(), "6 May 2024");
        assert_eq!(shown("2019-12-31T07:08:09").unwrap(), "31 Dec 2019");
        assert_eq!(shown("2019-13-31T07:08:09"), None);
        assert_eq!(shown("2019-00-31T07:08:09"), None);
    }
}
