//! The secrets of API tokens (VIRT-001): kept with the same care as passwords, but no login.
//!
//! [`ApiTokens`] stands between a [`crate::CredentialStore`] with an index file of its own and the secret store. It gives
//! the records their own keychain accounts (`token-…`) and their own mark, `MXT` instead of `MXK`. So a store of
//! passwords can read none of them, whatever its index says (BUG-281), and this one reads no password.

use crate::{Error, Result, Secret, SecretStore};
use zeroize::Zeroizing;

const LOGIN: &[u8] = b"MXK";
const TOKEN: &[u8] = b"MXT";

/// A [`SecretStore`] for a [`crate::CredentialStore`] that holds API tokens only.
#[derive(Debug)]
pub struct ApiTokens<S>(pub S);

fn account(id: &str) -> String {
    format!("token-{id}")
}

/// The record with the mark `to` instead of `from`; every other record is refused.
fn marked(id: &str, record: &Secret, from: &[u8], to: &[u8]) -> Result<Secret> {
    let Some(rest) = record.expose().strip_prefix(from) else {
        return Err(Error::Backend(format!(
            "keychain record for `{id}` is not an API token"
        )));
    };
    let mut out = Zeroizing::new(Vec::with_capacity(record.expose().len()));
    out.extend_from_slice(to);
    out.extend_from_slice(rest);
    Ok(Secret::from_slice(&out))
}

impl<S: SecretStore> SecretStore for ApiTokens<S> {
    fn get(&self, id: &str) -> Result<Option<Secret>> {
        match self.0.get(&account(id))? {
            Some(r) => marked(id, &r, TOKEN, LOGIN).map(Some),
            None => Ok(None),
        }
    }

    fn set(&self, id: &str, secret: &Secret) -> Result<()> {
        self.0.set(&account(id), &marked(id, secret, LOGIN, TOKEN)?)
    }

    fn delete(&self, id: &str) -> Result<bool> {
        self.0.delete(&account(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AgentUse, Credential, CredentialStore, Destination, Kind, MemoryStore};

    /// BUG-281: a row written by hand into the index of the passwords makes no login of a token, under neither name.
    #[test]
    fn a_token_is_no_password_whatever_an_index_says() {
        let dir = tempfile::tempdir().expect("dir");
        let secrets = MemoryStore::default();
        let to = Destination {
            host: "pve.example.test",
            encrypted: true,
            prod: false,
            exact_scope: true,
            confirmed: true,
            user: None,
            in_band: false,
        };
        let new = |label: &str| Credential {
            username: Some("ops@pve!myxterm".into()),
            hosts: vec![to.host.into()],
            ..Credential::new(label, Kind::Password)
        };
        let (mine, theirs) = (dir.path().join("tokens.toml"), dir.path().join("c.toml"));
        let mut tokens = CredentialStore::load(&mine, ApiTokens(&secrets)).expect("load");
        let id = tokens.add(new("token"), &Secret::from_slice(b"t0ken"));
        let id = id.expect("added");
        let got = tokens.release_to(&id, &to).expect("the token's own way");
        assert_eq!(got.secret.expose(), b"t0ken");

        let mut logins = CredentialStore::load(&theirs, &secrets).expect("load");
        let login = logins.add(new("login"), &Secret::from_slice(b"pass"));
        let login = login.expect("added");
        let text = std::fs::read_to_string(&theirs).expect("the index");
        for row in [id.clone(), account(&id)] {
            std::fs::write(&theirs, text.replace(&login, &row)).expect("by hand");
            let logins = CredentialStore::load(&theirs, &secrets).expect("load");
            assert!(logins.get(&row).is_some(), "the row is there");
            assert!(logins.release_to(&row, &to).is_err());
            assert!(logins.details(&row).is_err(), "nor its user name");
            let agent =
                logins.release_for_agent(&row, to.host, "ops@pve!myxterm", AgentUse::SshHop);
            assert!(agent.is_err());
        }
        // Nor a password a token, even under a token's account.
        secrets
            .set(&account(&id), &secrets.get(&login).unwrap().unwrap())
            .unwrap();
        assert!(tokens.release_to(&id, &to).is_err());
        assert!(tokens.delete(&id).expect("removed"));
        assert!(secrets.get(&account(&id)).unwrap().is_none());
    }
}
