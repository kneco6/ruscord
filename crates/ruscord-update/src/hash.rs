//! SHA-256 through Windows, so that no library is needed for it.

use std::fmt;
use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Security::Cryptography::{
    BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash, BCryptHashData, BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALG_HANDLE,
};

use crate::error::Error;

/// Written as 64 lowercase hex digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Sha256(pub [u8; 32]);

pub struct Hasher(BCRYPT_HASH_HANDLE);

impl Hasher {
    pub fn new() -> Result<Hasher, Error> {
        let mut h = std::ptr::null_mut();
        check(unsafe { BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut h, std::ptr::null_mut(), 0, std::ptr::null(), 0, 0) })?;
        Ok(Hasher(h))
    }

    pub fn add(&mut self, bytes: &[u8]) -> Result<(), Error> {
        bytes.chunks(1 << 20).try_for_each(|c| check(unsafe { BCryptHashData(self.0, c.as_ptr(), c.len() as u32, 0) }))
    }

    pub fn finish(self) -> Result<Sha256, Error> {
        let mut out = [0; 32];
        check(unsafe { BCryptFinishHash(self.0, out.as_mut_ptr(), 32, 0) })?;
        Ok(Sha256(out))
    }
}

impl Drop for Hasher {
    fn drop(&mut self) {
        unsafe { BCryptDestroyHash(self.0) };
    }
}

fn check(status: i32) -> Result<(), Error> {
    match status {
        0 => Ok(()),
        s => Err(Error::Io(format!("SHA-256 failed: {s:#x}"))),
    }
}

/// Size and hash of what `r` gives, reading at most one byte over `max`.
pub fn of_reader(r: impl Read, max: u64) -> Result<(u64, Sha256), Error> {
    let mut r = r.take(max.saturating_add(1));
    let (mut hasher, mut size, mut buf) = (Hasher::new()?, 0, vec![0; 64 << 10]);
    loop {
        match r.read(&mut buf).map_err(Error::io("reading"))? {
            0 => return Ok((size, hasher.finish()?)),
            n => {
                hasher.add(&buf[..n])?;
                size += n as u64;
            }
        }
    }
}

pub fn of_file(path: &Path, max: u64) -> Result<(u64, Sha256), Error> {
    let file = std::fs::File::open(path).map_err(Error::io(path.display()))?;
    of_reader(file, max)
}

impl fmt::Display for Sha256 {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl From<Sha256> for String {
    fn from(h: Sha256) -> String {
        h.to_string()
    }
}

impl TryFrom<String> for Sha256 {
    type Error = &'static str;
    fn try_from(s: String) -> Result<Sha256, &'static str> {
        let digit = |b: u8| match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            _ => None,
        };
        let digits: Option<Vec<u8>> = s.bytes().map(digit).collect();
        let bytes: Option<Vec<u8>> = digits.filter(|d| d.len() == 64).map(|d| d.chunks(2).map(|p| p[0] << 4 | p[1]).collect());
        bytes.and_then(|b| b.try_into().ok()).map(Sha256).ok_or("not a SHA-256")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn known_hashes() {
        assert_eq!(of_reader(&b"abc"[..], 100).unwrap(), (3, Sha256::try_from(ABC.to_owned()).unwrap()));
        assert_eq!(of_reader(&b""[..], 100).unwrap().1.to_string(), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        // The FIPS 180 test with a million times "a", over many reads.
        assert_eq!(of_reader(&vec![b'a'; 1_000_000][..], 1_000_000).unwrap().1.to_string(), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
    }

    #[test]
    fn reading_stops_just_after_the_limit() {
        assert_eq!(of_reader(std::io::repeat(7), 100_000).unwrap().0, 100_001);
    }

    #[test]
    fn only_64_lowercase_digits_are_a_hash() {
        assert_eq!(Sha256::try_from(ABC.to_owned()).unwrap().to_string(), ABC);
        for bad in [String::new(), ABC[1..].into(), format!("{ABC}0"), ABC.to_uppercase(), format!("+{}", &ABC[1..]), format!("\u{e4}{}", &ABC[2..])] {
            assert!(Sha256::try_from(bad.clone()).is_err(), "{bad}");
        }
    }
}
