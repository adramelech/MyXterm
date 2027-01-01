//! A draft as bytes: `MYXDRAFT`, the version (1 byte), the nonce (24), then the ciphertext with its tag.
//! Encrypted: the length of the head (4 bytes, little-endian), the head as JSON, the length of the text (4), the text, and
//! zeros up to a multiple of 4 KiB. Authenticated with it: the magic, the version and the file's name, so that no draft can
//! stand in for another one.

use crate::{About, Draft, Error, MAX_TEXT};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use myxterm_vault::{Secret, SecretStore};
use sha2::{Digest, Sha256};
use std::path::Path;
use zeroize::Zeroizing;

const MAGIC: &[u8; 8] = b"MYXDRAFT";
const VERSION: u8 = 1;
const NONCE: usize = 24;
const HEAD: usize = MAGIC.len() + 1 + NONCE;
const PAD: usize = 4096;
/// The longest head: a path and a host name.
const MAX_ABOUT: usize = 64 << 10;
/// The longest file.
pub(crate) const MAX_FILE: usize = HEAD + 8 + MAX_ABOUT + MAX_TEXT + PAD + 16;
/// The key's name in the keychain is this and a hash of the folder.
const ID: &str = "editor-drafts";

/// One key for each folder: two profiles of one account never forget each other's. By the path as it is given: what it leads to
/// can't be asked before the folder is made.
fn id_of(dir: &Path) -> String {
    let hash = Sha256::digest(dir.as_os_str().as_encoded_bytes());
    let hex: String = hash[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!("{ID}-{hex}")
}

/// Wiped when dropped.
pub struct Key(Box<Zeroizing<[u8; 32]>>);

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key")
    }
}

impl Key {
    /// The key of the drafts in `dir`, if there is one.
    pub fn get(keychain: &dyn SecretStore, dir: &Path) -> Result<Option<Key>, Error> {
        let Some(s) = keychain.get(&id_of(dir)).map_err(Error::Keychain)? else {
            return Ok(None);
        };
        if s.len() != 32 {
            return Err(Error::BadKey);
        }
        let mut key = Box::new(Zeroizing::new([0; 32]));
        key.copy_from_slice(s.expose());
        Ok(Some(Key(key)))
    }

    /// The key of the drafts in `dir`; a new one if there is none. It is read back: what the keychain didn't keep would make every
    /// draft unreadable.
    pub fn get_or_make(keychain: &dyn SecretStore, dir: &Path) -> Result<Key, Error> {
        if let Some(k) = Key::get(keychain, dir)? {
            return Ok(k);
        }
        let mut new = Zeroizing::new([0; 32]);
        getrandom::fill(&mut new[..]).map_err(|_| Error::Random)?;
        (keychain.set(&id_of(dir), &Secret::from_slice(&new[..]))).map_err(Error::Keychain)?;
        // Another MyXterm may have made one at the same time: what the keychain has now counts.
        Key::get(keychain, dir)?.ok_or(Error::BadKey)
    }

    /// Nobody can read the drafts any more, wherever a copy of them is.
    pub fn forget(keychain: &dyn SecretStore, dir: &Path) -> Result<(), Error> {
        keychain
            .delete(&id_of(dir))
            .map(drop)
            .map_err(Error::Keychain)
    }

    fn cipher(&self) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new((&**self.0).into())
    }
}

fn bound(name: &str) -> Vec<u8> {
    [&MAGIC[..], &[VERSION], name.as_bytes()].concat()
}

pub(crate) fn seal(key: &Key, name: &str, about: &About, text: &str) -> Result<Vec<u8>, Error> {
    let about = Zeroizing::new(serde_json::to_vec(about).map_err(|_| Error::Full)?);
    if about.len() > MAX_ABOUT || text.len() > MAX_TEXT {
        return Err(Error::Full);
    }
    let len = (8 + about.len() + text.len()).next_multiple_of(PAD);
    // Of its full size from the start: growing would leave copies behind.
    let mut plain = Zeroizing::new(Vec::with_capacity(len));
    for part in [&about[..], text.as_bytes()] {
        plain.extend_from_slice(&(part.len() as u32).to_le_bytes());
        plain.extend_from_slice(part);
    }
    plain.resize(len, 0);
    let mut nonce = [0; NONCE];
    getrandom::fill(&mut nonce).map_err(|_| Error::Random)?;
    let body = key
        .cipher()
        .encrypt(
            &XNonce::from(nonce),
            Payload {
                msg: &plain,
                aad: &bound(name),
            },
        )
        .map_err(|_| Error::Full)?;
    Ok([&MAGIC[..], &[VERSION], &nonce, &body].concat())
}

pub(crate) fn open(key: &Key, name: &str, bytes: &[u8]) -> Result<Draft, Error> {
    let bad = || Error::Unreadable;
    let (head, body) = bytes.split_at_checked(HEAD).ok_or_else(bad)?;
    if !head.starts_with(MAGIC) || head[MAGIC.len()] != VERSION || bytes.len() > MAX_FILE {
        return Err(bad());
    }
    let nonce: [u8; NONCE] = head[MAGIC.len() + 1..].try_into().map_err(|_| bad())?;
    let plain = key
        .cipher()
        .decrypt(
            &XNonce::from(nonce),
            Payload {
                msg: body,
                aad: &bound(name),
            },
        )
        .map_err(|_| bad())?;
    let plain = Zeroizing::new(plain);
    let part = |from: &[u8]| -> Option<(usize, usize)> {
        let (n, rest) = from.split_at_checked(4)?;
        let n = u32::from_le_bytes(n.try_into().ok()?) as usize;
        (n <= rest.len()).then_some((4, 4 + n))
    };
    let (a, b) = part(&plain).ok_or_else(bad)?;
    let about = serde_json::from_slice(&plain[a..b]).map_err(|_| bad())?;
    let rest = &plain[b..];
    let (a, b) = part(rest).ok_or_else(bad)?;
    let text = std::str::from_utf8(&rest[a..b]).map_err(|_| bad())?;
    Ok(Draft {
        about,
        text: Zeroizing::new(text.to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Whose;
    use myxterm_vault::MemoryStore;

    fn here() -> &'static Path {
        Path::new("drafts")
    }

    fn about() -> About {
        About {
            whose: Whose::Server {
                label: "root@web1:22".into(),
                keys: Some(vec!["SHA256:abc".into()]),
                way: "web1".into(),
                words: "root@web1:22".into(),
            },
            path: "/etc/nginx/nginx.conf".into(),
            environment: None,
            encoding: "UTF-8".into(),
            base: "00".into(),
            older: false,
            at: 1_700_000_000,
        }
    }

    #[test]
    fn it_comes_back_whole_and_shows_nothing() {
        let key = Key::get_or_make(&MemoryStore::new(), here()).expect("key");
        for text in [
            "",
            "a",
            "listen 443;\r\nserver_name \u{17e}\n",
            &"x".repeat(1 << 20),
        ] {
            let s = seal(&key, "n", &about(), text).expect("sealed");
            let back = open(&key, "n", &s).expect("opens");
            assert!(back.about == about() && *back.text == text);
            assert_eq!((s.len() - HEAD - 16) % PAD, 0);
            let has = |w: &str| s.windows(w.len()).any(|p| p == w.as_bytes());
            assert!(!has("nginx") && !has("web1") && !has("listen"));
            assert!(!format!("{back:?}").contains("nginx"));
        }
        // Never the same twice: the nonce is new.
        let twice = [0, 1].map(|_| seal(&key, "n", &about(), "a").expect("sealed"));
        assert_ne!(twice[0][..HEAD], twice[1][..HEAD]);
        assert_ne!(twice[0][HEAD..], twice[1][HEAD..]);
    }

    #[test]
    fn anything_else_is_refused() {
        let key = Key::get_or_make(&MemoryStore::new(), here()).expect("key");
        let s = seal(&key, "n", &about(), "text").expect("sealed");
        assert!(open(&key, "other", &s).is_err(), "the name of another one");
        let other = Key::get_or_make(&MemoryStore::new(), here()).expect("key");
        assert!(open(&other, "n", &s).is_err(), "another key");
        for i in (0..s.len()).step_by(7).chain([s.len() - 1]) {
            let mut bad = s.clone();
            bad[i] ^= 1;
            assert!(open(&key, "n", &bad).is_err(), "byte {i}");
            assert!(open(&key, "n", &s[..i]).is_err(), "only {i} bytes");
        }
        let long = "x".repeat(MAX_TEXT + 1);
        assert!(matches!(seal(&key, "n", &about(), &long), Err(Error::Full)));
    }

    #[test]
    fn the_key_is_made_once_and_forgotten() {
        let k = MemoryStore::new();
        assert!(Key::get(&k, here()).expect("asked").is_none());
        let a = Key::get_or_make(&k, here()).expect("made");
        let s = seal(&a, "n", &about(), "text").expect("sealed");
        let b = Key::get_or_make(&k, here()).expect("the same");
        assert!(open(&b, "n", &s).is_ok());
        Key::forget(&k, here()).expect("gone");
        Key::forget(&k, here()).expect("gone already");
        assert!(Key::get(&k, here()).expect("asked").is_none());
        k.set(&id_of(here()), &Secret::from_slice(b"short"))
            .expect("set");
        assert!(matches!(Key::get_or_make(&k, here()), Err(Error::BadKey)));
        assert_eq!(
            k.get(&id_of(here())).expect("get").map(|s| s.len()),
            Some(5),
            "not replaced"
        );
        let none = myxterm_vault::Unsupported;
        assert!(matches!(
            Key::get_or_make(&none, here()),
            Err(Error::Keychain(_))
        ));
    }

    #[test]
    fn two_folders_have_two_keys() {
        let k = MemoryStore::new();
        let (a, b) = (Path::new("/a/drafts"), Path::new("/b/drafts"));
        let s = seal(&Key::get_or_make(&k, a).expect("a"), "n", &about(), "x").expect("sealed");
        assert!(open(&Key::get_or_make(&k, b).expect("b"), "n", &s).is_err());
        Key::forget(&k, b).expect("gone");
        let a = Key::get(&k, a).expect("asked").expect("still there");
        assert!(open(&a, "n", &s).is_ok());
    }
}
