//! What an rlogin or rsh session has besides host, port and user (PROTO-101).

use serde::{Deserialize, Serialize};

pub const LOGIN_PORT: u16 = 513;
pub const SHELL_PORT: u16 = 514;

/// When the window size is sent to the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SendSize {
    /// When the server asks; through an SSH session, where its question gets lost, at the start.
    #[default]
    Auto,
    AtStart,
    Never,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct RloginOptions {
    /// The name this side gives for itself; `None`: the user's name on the server. Never the account of this computer
    /// without being asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_user: Option<String>,
    /// One command over rsh; `None`: a terminal over rlogin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "crate::is_default")]
    pub size: SendSize,
}

impl RloginOptions {
    pub fn is_default(&self) -> bool {
        *self == RloginOptions::default()
    }

    /// The command, if there is one.
    pub fn command(&self) -> Option<&str> {
        self.command
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
    }

    pub fn default_port(&self) -> u16 {
        if self.command().is_some() {
            SHELL_PORT
        } else {
            LOGIN_PORT
        }
    }
}
