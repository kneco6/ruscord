//! The keys that releases must be signed with.

use ed25519_compact::{PublicKey, Signature};

use crate::error::{refused, Error};

/// Public halves of the release key in use and of the spare one, as
/// `ruscord-release public` shows them. Installed copies only take updates that
/// are signed with one of these two.
///
/// A fork needs its own. With zeros here it never updates, and they never reach
/// the signature check: they are a weak key, for which anyone can make
/// signatures.
#[rustfmt::skip]
pub const RELEASE_KEYS: [[u8; 32]; 2] = [
    [0x22, 0x63, 0xe6, 0xdd, 0x39, 0x14, 0xc6, 0x4f, 0x7f, 0x16, 0x7c, 0x72, 0x5e, 0xa7, 0xef, 0x44, 0x6e, 0x23, 0x04, 0x22, 0x18, 0x9b, 0x5b, 0x20, 0x12, 0x86, 0xc3, 0x2b, 0x71, 0xcf, 0xd1, 0xc2],
    [0x31, 0x35, 0xe8, 0xbc, 0x92, 0x38, 0x19, 0xbe, 0x8b, 0xe0, 0xd0, 0x7e, 0xd2, 0x8c, 0xca, 0xb8, 0xa9, 0xe2, 0x26, 0xad, 0x0c, 0x7b, 0xa8, 0x67, 0xfb, 0x1d, 0x8a, 0x2c, 0x0f, 0xc2, 0xf7, 0x03],
];

/// Two usable keys. There is no other way to check a signature.
#[derive(Debug, Clone)]
pub struct Keys([PublicKey; 2]);

impl Keys {
    pub fn built_in() -> Result<Keys, Error> {
        Keys::new(RELEASE_KEYS)
    }

    /// Refuses placeholders, weak keys, and twice the same key.
    pub fn new(raw: [[u8; 32]; 2]) -> Result<Keys, Error> {
        let keys = raw.map(PublicKey::new);
        let usable = raw.iter().all(|k| *k != [0; 32]) && keys.iter().all(|k| k.validate().is_ok()) && raw[0] != raw[1];
        if usable {
            Ok(Keys(keys))
        } else {
            Err(Error::NotSetUp)
        }
    }

    pub fn contain(&self, key: &PublicKey) -> bool {
        self.0.contains(key)
    }

    /// `signature` is by one of the keys, for exactly this text.
    pub fn check(&self, text: &[u8], signature: &[u8]) -> Result<(), Error> {
        let ok = Signature::from_slice(signature).is_ok_and(|s| self.0.iter().any(|k| k.verify(text, &s).is_ok()));
        if ok {
            Ok(())
        } else {
            refused("the signature is not by a Ruscord release key")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{key, keys};

    #[test]
    fn both_built_in_keys_are_usable() {
        let keys = Keys::built_in().unwrap();
        for k in RELEASE_KEYS {
            assert!(keys.contain(&PublicKey::new(k)));
        }
    }

    #[test]
    fn one_bad_key_is_enough_to_refuse() {
        let good = |n| *key(n).pk;
        let identity = { let mut k = [0; 32]; k[0] = 1; k };
        assert!(Keys::new([good(1), good(2)]).is_ok());
        for bad in [[0; 32], identity, [0xff; 32], good(1)] {
            assert_eq!(Keys::new([good(1), bad]).unwrap_err(), Error::NotSetUp, "{bad:?}");
            assert_eq!(Keys::new([bad, good(1)]).unwrap_err(), Error::NotSetUp, "{bad:?}");
        }
    }

    #[test]
    fn both_keys_sign_and_no_other() {
        let sign = |n| key(n).sk.sign(b"text", None);
        assert_eq!(keys().check(b"text", &*sign(1)), Ok(()));
        assert_eq!(keys().check(b"text", &*sign(2)), Ok(()));
        assert!(matches!(keys().check(b"text", &*sign(3)), Err(Error::Refused(_))));
    }

    #[test]
    fn changed_text_or_signature_is_refused() {
        let sig = key(1).sk.sign(b"text", None).to_vec();
        assert!(keys().check(b"texT", &sig).is_err());
        for i in 0..64 {
            let mut s = sig.clone();
            s[i] ^= 1;
            assert!(keys().check(b"text", &s).is_err(), "byte {i}");
        }
        for s in [&sig[..63], &[&sig[..], b"\n"].concat(), &[], &[0; 64]] {
            assert!(keys().check(b"text", s).is_err(), "{} bytes", s.len());
        }
    }
}
