//! Streams through one connection of a tab and no later one: what a database tab gets of the pane it was opened from
//! (DB-001). No port is opened on this computer. The tab's connection lives and ends with its pane; this keeps nothing
//! alive.

use crate::files::{EngineLink, State};
use crate::replaced::Withheld;
use myxterm_ssh::{ChannelStream, Connection, Error};
use std::io;
use std::sync::Weak;
use tokio::runtime::Handle;

/// One host of the way, as the connection really has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Station {
    pub user: String,
    pub host: String,
    pub port: u16,
    /// SHA-256 of the host key that was checked.
    pub key: String,
}

#[derive(Clone)]
pub struct Through {
    conn: Weak<Connection>,
    rt: Handle,
    way: Vec<Station>,
}

/// Why nothing goes through a tab's connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotThrough {
    /// The terminal isn't signed in, or has ended.
    NotUp,
    /// The host's key was replaced just before this connection: not before the next one.
    KeyReplaced,
}

impl EngineLink {
    /// The way through this tab's connection as it is now. A reconnect puts another one here; this one doesn't follow.
    pub fn through(&self) -> Result<Through, NotThrough> {
        let now = self.state.borrow();
        let State::Up {
            conn, rt, withheld, ..
        } = &*now
        else {
            return Err(NotThrough::NotUp);
        };
        if !matches!(withheld, Withheld::No) {
            return Err(NotThrough::KeyReplaced);
        }
        let up = conn.upgrade().filter(|c| !c.is_closed());
        let up = up.ok_or(NotThrough::NotUp)?;
        let way = (up.hops().iter())
            .map(|h| Station {
                user: h.label.user.clone(),
                host: h.label.host.clone(),
                port: h.label.port,
                key: h.host_key.fingerprint(),
            })
            .collect();
        Ok(Through {
            conn: conn.clone(),
            rt: rt.clone(),
            way,
        })
    }
}

impl Through {
    /// From this computer on, the tab's host last. Never empty.
    pub fn way(&self) -> &[Station] {
        &self.way
    }

    pub fn is_open(&self) -> bool {
        self.conn.upgrade().is_some_and(|c| !c.is_closed())
    }

    /// Where the streams live: what uses them runs here.
    pub fn runtime(&self) -> &Handle {
        &self.rt
    }

    /// A stream to `host:port` as the tab's host reaches it. The kind of a failure says who refused:
    /// `PermissionDenied` the SSH server, by its own rules; `ConnectionRefused` it didn't reach the address;
    /// `NotConnected` the tab's connection is gone.
    pub async fn open(&self, host: &str, port: u16) -> io::Result<ChannelStream> {
        let conn = self.conn.upgrade();
        let conn = conn.ok_or(io::ErrorKind::NotConnected)?;
        let opened = conn.open_direct(host, port).await;
        drop(conn);
        opened.map_err(|e| {
            io::Error::from(match e {
                Error::Closed => io::ErrorKind::NotConnected,
                // The names of the four reasons of RFC 4254; everything else is no answer in time.
                Error::ChannelOpen(why) => match why.as_str() {
                    "AdministrativelyProhibited" | "UnknownChannelType" => {
                        io::ErrorKind::PermissionDenied
                    }
                    "ConnectFailed" => io::ErrorKind::ConnectionRefused,
                    "ResourceShortage" => io::ErrorKind::QuotaExceeded,
                    _ => io::ErrorKind::TimedOut,
                },
                _ => io::ErrorKind::Other,
            })
        })
    }
}
