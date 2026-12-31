//! The keys: the one this server proves itself with, and the one a client may sign in with.

use russh::keys::ssh_key::HashAlg;
use russh::keys::ssh_key::private::{Ed25519Keypair, KeypairData, RsaKeypair};
use russh::keys::{Algorithm, PrivateKey, PublicKey};
use std::net::{IpAddr, SocketAddr};
use zeroize::Zeroizing;

/// The server's own key. It is never a client's identity and never comes from `~/.ssh`. No `Debug` on purpose.
#[derive(Clone)]
pub struct HostKey(pub(crate) PrivateKey);

impl HostKey {
    /// A new Ed25519 key.
    pub fn made() -> std::io::Result<HostKey> {
        let mut seed = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut *seed).map_err(|e| std::io::Error::other(e.to_string()))?;
        Self::from(Ed25519Keypair::from_seed(&seed).into())
    }

    /// A new RSA key for old devices: takes seconds.
    pub fn made_rsa() -> std::io::Result<HostKey> {
        let mut rng = getrandom::rand_core::UnwrapErr(getrandom::SysRng);
        let pair = RsaKeypair::random(&mut rng, 3072).map_err(std::io::Error::other)?;
        Self::from(pair.into())
    }

    fn from(pair: KeypairData) -> std::io::Result<HostKey> {
        let key = PrivateKey::new(pair, "MyXterm file server").map_err(std::io::Error::other)?;
        Ok(HostKey(key))
    }

    /// For the keychain only. An RSA key as a text would be too long for the one of Windows.
    pub fn bytes(&self) -> std::io::Result<Zeroizing<Vec<u8>>> {
        self.0.to_bytes().map_err(std::io::Error::other)
    }

    /// What [`HostKey::bytes`] gave. Anything else but an Ed25519 key, or with `rsa` an RSA key: `None`.
    pub fn from_bytes(bytes: &[u8], rsa: bool) -> Option<HostKey> {
        let key = PrivateKey::from_bytes(bytes).ok()?;
        let fits = match key.algorithm() {
            Algorithm::Ed25519 => !rsa,
            Algorithm::Rsa { .. } => rsa,
            _ => false,
        };
        (fits && !key.is_encrypted()).then_some(HostKey(key))
    }

    /// `SHA256:…`, as clients show it.
    pub fn fingerprint(&self) -> String {
        self.0.fingerprint(HashAlg::Sha256).to_string()
    }

    /// The line for a client's `known_hosts`.
    pub fn known_hosts(&self, at: SocketAddr) -> std::io::Result<String> {
        let mut key = self.0.public_key().clone();
        key.set_comment("");
        let key = key.to_openssh().map_err(std::io::Error::other)?;
        let host = match (at.ip(), at.port()) {
            (IpAddr::V4(ip), 22) => ip.to_string(),
            (IpAddr::V6(ip), 22) => ip.to_string(),
            (ip, port) => format!("[{ip}]:{port}"),
        };
        Ok(format!("{host} {}", key.trim_end()))
    }
}

/// The public key that a person lets in.
#[derive(Clone)]
pub struct ClientKey(pub(crate) PublicKey);

impl ClientKey {
    /// One line as in a `.pub` file. `None`: that isn't a public key.
    pub fn parse(line: &str) -> Option<ClientKey> {
        PublicKey::from_openssh(line.trim()).ok().map(ClientKey)
    }

    pub fn fingerprint(&self) -> String {
        self.0.fingerprint(HashAlg::Sha256).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Code review R1, C-S4: old devices know it again, too. The keychain of Windows takes 2,560 bytes.
    #[test]
    fn an_rsa_key_comes_back_and_is_short_enough() {
        let key = HostKey::made_rsa().expect("key");
        let bytes = key.bytes().expect("bytes");
        assert!(bytes.len() <= 2500, "{}", bytes.len());
        let back = HostKey::from_bytes(&bytes, true).expect("back");
        assert_eq!(key.fingerprint(), back.fingerprint());
        assert!(HostKey::from_bytes(&bytes, false).is_none());
    }

    #[test]
    fn a_host_key_comes_back_as_it_was() {
        let key = HostKey::made().expect("key");
        assert_ne!(
            key.fingerprint(),
            HostKey::made().expect("key").fingerprint()
        );
        let bytes = key.bytes().expect("bytes");
        let back = HostKey::from_bytes(&bytes, false).expect("back");
        assert_eq!(key.fingerprint(), back.fingerprint());
        assert!(HostKey::from_bytes(&bytes, true).is_none());
        assert!(HostKey::from_bytes(b"", false).is_none());
        let line = |at: &str| key.known_hosts(at.parse().expect("address")).expect("line");
        let one = line("10.0.0.5:2222");
        assert!(one.starts_with("[10.0.0.5]:2222 ssh-ed25519 AAAA"), "{one}");
        assert_eq!(one.split(' ').count(), 3, "{one}");
        assert!(line("10.0.0.5:22").starts_with("10.0.0.5 ssh-ed25519 "));
        assert!(line("[fd00::5]:2222").starts_with("[fd00::5]:2222 "));
        let public = one.split_once(' ').expect("host").1;
        let client = ClientKey::parse(&format!("{public} me@example\n")).expect("key");
        assert_eq!(client.fingerprint(), key.fingerprint());
        let private = (key.0.to_openssh(russh::keys::ssh_key::LineEnding::LF)).expect("text");
        assert!(ClientKey::parse(&private).is_none(), "a private key");
        assert!(ClientKey::parse("ssh-ed25519 AAAA").is_none());
    }
}
