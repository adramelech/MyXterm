//! How a Mosh session runs: the `[session.mosh]` table, written only when something in it is set.

use serde::{Deserialize, Serialize};

/// Which client opens the tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MoshClient {
    /// The `mosh` program of this computer (PROTO-002).
    System,
    /// MyXterm's own Mosh-compatible one (PROTO-112).
    BuiltIn,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoshOptions {
    /// `None`: the computer's `mosh` where there is one, else the built-in one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<MoshClient>,
    /// Built-in client: `mosh-server`, or its path on the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// Built-in client: the host's UDP ports, "60001" or "60000-61000".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ports: Option<String>,
}

impl MoshOptions {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The session leads to another host now. The path names a program that runs under the user's account, and the ports
    /// are those of the host before (code review R2). Which client runs is about this computer and stays.
    pub fn elsewhere(&mut self) {
        (self.server, self.ports) = (None, None);
    }

    /// Which client runs. `found`: this computer has a `mosh`; `can`: it can start programs (not on Windows, where there
    /// is none, nor in the App Store edition).
    pub fn runs(&self, found: bool, can: bool) -> MoshClient {
        match self.client {
            _ if !can => MoshClient::BuiltIn,
            Some(c) => c,
            None if found => MoshClient::System,
            None => MoshClient::BuiltIn,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use MoshClient::{BuiltIn, System};

    #[test]
    fn the_computers_own_client_comes_first() {
        let runs = |client, found, can| {
            let o = MoshOptions {
                client,
                ..MoshOptions::default()
            };
            o.runs(found, can)
        };
        assert_eq!(runs(None, true, true), System);
        assert_eq!(runs(None, false, true), BuiltIn);
        assert_eq!(runs(Some(BuiltIn), true, true), BuiltIn);
        // Asked for and missing: the tab says so, nothing else runs instead.
        assert_eq!(runs(Some(System), false, true), System);
        // A session file from another computer.
        assert_eq!(runs(Some(System), true, false), BuiltIn);
    }

    #[test]
    fn written_only_when_set() {
        let mut e = crate::Entry {
            kind: crate::Kind::Mosh,
            ..Default::default()
        };
        assert!(!toml::to_string(&e).unwrap().contains("mosh]"));
        e.mosh.client = Some(BuiltIn);
        e.mosh.ports = Some("60001".into());
        let text = toml::to_string(&e).unwrap();
        assert!(
            text.contains("[mosh]\nclient = \"built-in\"\nports = \"60001\"\n"),
            "{text}"
        );
        assert_eq!(toml::from_str::<crate::Entry>(&text).unwrap().mosh, e.mosh);
    }
}
