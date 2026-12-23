//! `1.2.3`: three numbers, nothing else.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Version(pub u32, pub u32, pub u32);

impl Version {
    /// Older than every release: nothing is installed.
    pub const NONE: Version = Version(0, 0, 0);

    /// A number that is far too high would block every later release, so none
    /// may come near an end: each part has a limit, and the first one grows by
    /// one at a time. Whoever has nothing may start at up to 100.
    pub fn may_follow(self, installed: Version) -> Result<(), String> {
        let highest = if installed == Version::NONE { 100 } else { installed.0 + 1 };
        if self <= installed {
            Err(format!("{self} is not newer than {installed}"))
        } else if self.0 > highest {
            Err(format!("{self} is too far from {installed}: the first number may be {highest} at most"))
        } else {
            Ok(())
        }
    }
}

impl FromStr for Version {
    type Err = String;
    fn from_str(s: &str) -> Result<Version, String> {
        let number = |p: &str| -> Option<u32> {
            let plain = p == "0" || (!p.starts_with('0') && p.bytes().all(|b| b.is_ascii_digit()));
            plain.then(|| p.parse().ok())?.filter(|n| *n < 10_000)
        };
        let parts: Vec<_> = s.split('.').map(number).collect();
        match parts[..] {
            [Some(a), Some(b), Some(c)] => Ok(Version(a, b, c)),
            _ => Err(format!("{s:?} is not a version: three numbers below 10000, like 1.2.3")),
        }
    }
}

impl TryFrom<String> for Version {
    type Error = String;
    fn try_from(s: String) -> Result<Version, String> {
        s.parse()
    }
}

impl From<Version> for String {
    fn from(v: Version) -> String {
        v.to_string()
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_three_plain_numbers_are_a_version() {
        assert_eq!("1.20.3".parse(), Ok(Version(1, 20, 3)));
        assert_eq!("0.0.0".parse(), Ok(Version::NONE));
        // Two spellings of one version would be two folders for it.
        for bad in ["", "1", "1.2", "1.2.3.4", "v1.2.3", "01.2.3", "1.2.03", "+1.2.3", "-1.2.3", " 1.2.3", "1.2.3-beta", "1..3", "4294967296.0.0", r"..\..\x", "1.2.\u{0663}"] {
            assert!(bad.parse::<Version>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn no_version_can_block_the_next_one() {
        let ok = |new: Version, old| new.may_follow(old).is_ok();
        let last = Version(1, 9999, 9999);
        assert!(ok(last, Version(1, 0, 0)));
        assert!(ok(Version(2, 0, 0), last), "there is always a next one");
        assert!(!ok(Version(3, 0, 0), last));
        assert!(!ok(Version(1, 0, 0), Version(1, 0, 0)) && !ok(Version(1, 0, 0), last));
        assert!(ok(Version(1, 0, 0), Version(0, 1, 0)) && !ok(Version(2, 0, 0), Version(0, 1, 0)));
        assert!(ok(Version(100, 9999, 9999), Version::NONE) && !ok(Version(101, 0, 0), Version::NONE));
        assert!(!ok(Version::NONE, Version::NONE));
        for bad in ["10000.0.0", "1.10000.0", "1.0.10000"] {
            assert!(bad.parse::<Version>().is_err(), "{bad}");
        }
    }

    #[test]
    fn versions_compare_by_number() {
        let v = |s: &str| s.parse::<Version>().unwrap();
        assert!(v("2.0.9") < v("2.0.10"));
        assert!(v("1.99.99") < v("2.0.0"));
        assert_eq!(v("2.0.10").to_string(), "2.0.10");
    }
}
