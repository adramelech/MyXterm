//! The Remote Desktop Gateway of an RDP session (PROTO-106).

use crate::putty::Builder;
use crate::{Entry, is_false, valid_proxy_host};
use serde::{Deserialize, Serialize};

/// The usual port of a gateway.
pub const RDP_GATEWAY_PORT: u16 = 443;

/// The gateway an RDP connection goes through. Passwords are named credentials (OS keychain), never this file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct RdpGateway {
    pub host: String,
    /// `None`: 443.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// The person chose to sign in at the gateway with the computer's user name and password: one password for both.
    #[serde(default, skip_serializing_if = "is_false")]
    pub same_user: bool,
    /// The gateway's own user (`DOMAIN\user` or `user@domain`); not used with `same_user`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Id of the named credential for the gateway's password; not used with `same_user`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
}

impl RdpGateway {
    pub fn port(&self) -> u16 {
        self.port.unwrap_or(RDP_GATEWAY_PORT)
    }

    /// `host:port` in one spelling, to compare places and as a part of keys: lower case, an IPv6 address in brackets.
    pub fn address(&self) -> String {
        let host = self.host.trim().to_ascii_lowercase();
        if host.contains(':') {
            format!("[{host}]:{}", self.port())
        } else {
            format!("{host}:{}", self.port())
        }
    }

    /// The name people know it by: the port only when it isn't the usual one.
    pub fn shown(&self) -> String {
        if self.port() == RDP_GATEWAY_PORT {
            self.host.trim().to_string()
        } else {
            self.address()
        }
    }

    /// Letters, digits and `. - _ :` in the host, a port, a printable user name.
    pub fn validate(&self) -> Result<(), &'static str> {
        if !valid_proxy_host(&self.host) {
            return Err("host");
        }
        if self.port == Some(0) {
            return Err("port");
        }
        let bad =
            |u: &str| u.is_empty() || u.chars().count() > 256 || u.chars().any(|c| c.is_control());
        if self.user.as_deref().is_some_and(bad) {
            return Err("user");
        }
        Ok(())
    }
}

/// `host` or `host:port`, an IPv6 address in brackets, as other programs write it.
fn parse(text: &str) -> Option<RdpGateway> {
    let text = text.trim();
    let (host, port) = match text.strip_prefix('[').and_then(|r| r.split_once(']')) {
        Some((h, rest)) => (h, rest.strip_prefix(':').or(rest.is_empty().then_some(""))?),
        None => match text.split_once(':') {
            Some((h, p)) if !p.contains(':') => (h, p),
            _ => (text, ""),
        },
    };
    let port = match port {
        "" => None,
        p => Some(p.parse::<u16>().ok()?).filter(|p| *p != RDP_GATEWAY_PORT),
    };
    let g = RdpGateway {
        host: host.into(),
        port,
        ..RdpGateway::default()
    };
    g.validate().is_ok().then_some(g)
}

/// Another program's gateway into the session it belongs to. "Use my password for both" is never taken over: that a
/// password goes to two places is chosen in MyXterm. A gateway that can't be used is said: without it the session would
/// reach another computer of that name, or none.
pub(crate) fn import(b: &mut Builder, e: &mut Entry, address: &str, user: &str, domain: &str) {
    let Some(mut g) = parse(address) else {
        b.unsupported(
            "the name of the Remote Desktop gateway can't be used; add it in the session",
        );
        return;
    };
    let (user, domain) = (user.trim(), domain.trim());
    let user = if user.is_empty() || user.contains(['\\', '@']) || domain.is_empty() {
        user.to_string()
    } else {
        format!("{domain}\\{user}")
    };
    g.user = Some(user).filter(|u| !u.is_empty());
    if g.validate().is_err() {
        g.user = None;
    }
    e.desktop.gateway = Some(g);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_have_one_spelling() {
        let g = |s: &str| parse(s).map(|g| (g.address(), g.shown()));
        let same = |a: &str| Some((a.to_string(), a.to_string()));
        assert_eq!(
            g(" GW.example.com "),
            Some(("gw.example.com:443".into(), "GW.example.com".into()))
        );
        assert_eq!(g("gw:443"), Some(("gw:443".into(), "gw".into())));
        assert_eq!(g("gw:8443"), same("gw:8443"));
        assert_eq!(g("[2001:db8::7]:8443"), same("[2001:db8::7]:8443"));
        assert_eq!(
            g("2001:db8::7"),
            Some(("[2001:db8::7]:443".into(), "2001:db8::7".into()))
        );
        for bad in [
            "", "-x", "a b", "a/b", "gw:0", "gw:x", "gw:70000", "[::1]x", "u@h", "a\nb",
        ] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
    }
}
