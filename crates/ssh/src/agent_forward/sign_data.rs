//! What a server wants signed. The agent protocol doesn't say who asks, but the data says what for, and only two kinds
//! are ever signed: a sign-in to another SSH server and an `SSHSIG` signature (git commits, files). Anything else could
//! be a certificate, or a question of some other system that trusts the same key: it is refused.

use super::wire::{RSA_SHA2_256, RSA_SHA2_512, Reader, put_string};

const USERAUTH_REQUEST: u8 = 50;
/// A sign-in that names the server it is for (OpenSSH 8.9 and later on both ends).
const HOSTBOUND: &[u8] = b"publickey-hostbound-v00@openssh.com";
const SSHSIG: &[u8] = b"SSHSIG";
const CERT: &[u8] = b"-cert-v01@openssh.com";

/// The user name and the namespace are the server's text: bounded here, cleaned where they are shown.
const MAX_TEXT: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose<'a> {
    /// Signing in as `user` on another server, whose key is known only when that sign-in is bound to it.
    SignIn {
        user: &'a [u8],
        host_key: Option<&'a [u8]>,
    },
    /// A signature for `namespace` ("git", "file").
    Signature { namespace: &'a [u8] },
}

/// What `data` is for, if it is one of the two kinds and made for `key`, the key the server named.
pub fn purpose<'a>(key: &[u8], data: &'a [u8]) -> Option<Purpose<'a>> {
    match data.strip_prefix(SSHSIG) {
        Some(rest) => signature(rest),
        None => sign_in(key, data),
    }
}

/// PROTOCOL.sshsig: namespace, reserved, hash algorithm, hash of the message.
fn signature(rest: &[u8]) -> Option<Purpose<'_>> {
    let mut r = Reader::new(rest);
    let (namespace, reserved, hash_name, hash) =
        (r.string()?, r.string()?, r.string()?, r.string()?);
    r.done()?;
    let len = match hash_name {
        b"sha256" => 32,
        b"sha512" => 64,
        _ => return None,
    };
    let good =
        (1..=MAX_TEXT).contains(&namespace.len()) && reserved.is_empty() && hash.len() == len;
    good.then_some(Purpose::Signature { namespace })
}

/// RFC 4252 section 7, and OpenSSH's PROTOCOL section 3.1 for the bound kind.
fn sign_in<'a>(key: &[u8], data: &'a [u8]) -> Option<Purpose<'a>> {
    let mut r = Reader::new(data);
    let session = r.string()?;
    if !(1..=128).contains(&session.len()) || r.u8()? != USERAUTH_REQUEST {
        return None;
    }
    let (user, service, method) = (r.string()?, r.string()?, r.string()?);
    if user.len() > MAX_TEXT || service != b"ssh-connection" || r.u8()? != 1 {
        return None;
    }
    let (_algorithm, inner) = (r.string()?, r.string()?);
    let host_key = match method {
        b"publickey" => None,
        HOSTBOUND => Some(r.string()?).filter(|k| !k.is_empty()),
        _ => return None,
    };
    if method == HOSTBOUND && host_key.is_none() {
        return None;
    }
    r.done()?;
    // `ssh` names the plain key for a sign-in with its certificate when the agent has only the key.
    let same = inner == key || plain_key(inner)? == plain_key(key)?;
    same.then_some(Purpose::SignIn { user, host_key })
}

/// The plain public key of a certificate, or the key itself. `None` for what isn't a key of a known type.
fn plain_key(blob: &[u8]) -> Option<Vec<u8>> {
    let mut r = Reader::new(blob);
    let name = r.string()?;
    let (plain, cert) = match name.strip_suffix(CERT) {
        Some(base) => (base, true),
        None => (name.strip_suffix(b"@openssh.com").unwrap_or(name), false),
    };
    let fields = match plain {
        b"ssh-ed25519" => 1,
        b"ssh-rsa" | b"ecdsa-sha2-nistp256" | b"ecdsa-sha2-nistp384" | b"ecdsa-sha2-nistp521" => 2,
        b"sk-ssh-ed25519" => 2,
        b"sk-ecdsa-sha2-nistp256" => 3,
        _ => return None,
    };
    if cert {
        // The certificate's nonce.
        r.string()?;
    }
    let mut out = Vec::new();
    put_string(&mut out, plain);
    for _ in 0..fields {
        put_string(&mut out, r.string()?);
    }
    if !cert {
        r.done()?;
    }
    Some(out)
}

/// Whether this would be an RSA signature with SHA-1, which only old servers still take.
pub fn is_sha1(key: &[u8], flags: u32) -> bool {
    let name = Reader::new(key).string();
    let rsa = name.is_some_and(|n| n == b"ssh-rsa" || n.strip_suffix(CERT) == Some(b"ssh-rsa"));
    rsa && flags & (RSA_SHA2_256 | RSA_SHA2_512) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(parts: &[&[u8]]) -> Vec<u8> {
        let mut v = Vec::new();
        for p in parts {
            put_string(&mut v, p);
        }
        v
    }

    fn ed25519(fill: u8) -> Vec<u8> {
        strings(&[b"ssh-ed25519", &[fill; 32]])
    }

    fn login(method: &[u8], key: &[u8], host_key: Option<&[u8]>) -> Vec<u8> {
        let mut v = strings(&[&[9; 32]]);
        v.push(USERAUTH_REQUEST);
        v.extend(strings(&[b"root", b"ssh-connection", method]));
        v.push(1);
        v.extend(strings(&[b"ssh-ed25519", key]));
        v.extend(host_key.map(|k| strings(&[k])).unwrap_or_default());
        v
    }

    fn sshsig(namespace: &[u8], hash: &[u8], digest: &[u8]) -> Vec<u8> {
        [SSHSIG, &strings(&[namespace, b"", hash, digest])].concat()
    }

    #[test]
    fn a_sign_in_says_as_whom_and_where() {
        let (key, host) = (ed25519(1), ed25519(2));
        assert_eq!(
            purpose(&key, &login(b"publickey", &key, None)),
            Some(Purpose::SignIn {
                user: b"root",
                host_key: None
            })
        );
        assert_eq!(
            purpose(&key, &login(HOSTBOUND, &key, Some(&host))),
            Some(Purpose::SignIn {
                user: b"root",
                host_key: Some(&host)
            })
        );
    }

    #[test]
    fn a_git_signature_says_its_namespace() {
        let key = ed25519(1);
        assert_eq!(
            purpose(&key, &sshsig(b"git", b"sha512", &[3; 64])),
            Some(Purpose::Signature { namespace: b"git" })
        );
        for bad in [
            sshsig(b"", b"sha512", &[3; 64]),
            sshsig(b"git", b"sha512", &[3; 32]),
            sshsig(b"git", b"md5", &[3; 16]),
            sshsig(&[b'x'; 257], b"sha256", &[3; 32]),
        ] {
            assert_eq!(purpose(&key, &bad), None);
        }
    }

    /// A certificate to be signed, bytes of something else, a sign-in with another key than the one named, and one that
    /// is cut or has something after it: never signed.
    #[test]
    fn what_is_not_known_is_refused() {
        let (key, other, host) = (ed25519(1), ed25519(5), ed25519(2));
        let cert = strings(&[
            b"ssh-ed25519-cert-v01@openssh.com",
            &[7; 32],
            &[1; 32],
            b"rest",
        ]);
        assert_eq!(purpose(&key, &cert), None);
        for junk in [&b""[..], b"hello", &[0; 64], &[0xff; 64], SSHSIG] {
            assert_eq!(purpose(&key, junk), None);
        }
        assert_eq!(purpose(&key, &login(b"publickey", &other, None)), None);
        assert_eq!(purpose(&key, &login(b"password", &key, None)), None);
        assert_eq!(purpose(&key, &login(b"publickey", &key, Some(&host))), None);
        assert_eq!(purpose(&key, &login(HOSTBOUND, &key, None)), None);
        assert_eq!(purpose(&key, &login(HOSTBOUND, &key, Some(b""))), None);
        for good in [
            login(b"publickey", &key, None),
            login(HOSTBOUND, &key, Some(&host)),
            sshsig(b"file", b"sha256", &[3; 32]),
        ] {
            assert!(purpose(&key, &good).is_some());
            assert_eq!(purpose(&key, &[good.as_slice(), b"\0"].concat()), None);
            for cut in 0..good.len() {
                assert_eq!(purpose(&key, &good[..cut]), None, "cut at {cut}");
            }
        }
    }

    /// `ssh` signs in with a certificate, and the agent has its plain key: the same key.
    #[test]
    fn a_certificate_counts_as_its_key() {
        let key = ed25519(1);
        let cert = |fill: u8| {
            strings(&[
                b"ssh-ed25519-cert-v01@openssh.com",
                &[7; 32],
                &[fill; 32],
                b"serial and the rest",
            ])
        };
        assert!(purpose(&key, &login(b"publickey", &cert(1), None)).is_some());
        assert!(purpose(&cert(1), &login(b"publickey", &cert(1), None)).is_some());
        assert_eq!(purpose(&key, &login(b"publickey", &cert(2), None)), None);
        let sk = |name: &[u8], more: &[&[u8]]| strings(&[&[name], more].concat());
        let app: &[u8] = b"ssh:";
        assert_eq!(
            plain_key(&sk(b"sk-ssh-ed25519@openssh.com", &[&[1; 32], app])),
            plain_key(&sk(
                b"sk-ssh-ed25519-cert-v01@openssh.com",
                &[&[7; 32], &[1; 32], app, b"x"]
            ))
        );
    }

    #[test]
    fn sha1_is_seen() {
        let rsa = strings(&[b"ssh-rsa", b"\x01\0\x01", &[1; 256]]);
        assert!(is_sha1(&rsa, 0));
        assert!(!is_sha1(&rsa, RSA_SHA2_256));
        assert!(!is_sha1(&rsa, RSA_SHA2_512));
        assert!(!is_sha1(&ed25519(1), 0));
        assert!(!is_sha1(b"", 0));
    }
}
