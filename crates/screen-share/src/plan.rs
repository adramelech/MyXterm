//! What a person chose before Start.
//!
//! The first version has no network door: a guest comes from this computer (also through a tunnel) or through an SSH
//! server. Every guest is asked about, and starts by looking only. There is no switch for either.

use std::time::Duration;

/// The first port of VNC programs, and how many are tried when others have it.
pub const PORT: u16 = 5901;
pub const PORTS: u16 = 9;
/// Offered first; and the longest, all "more time" together.
pub const USUAL: Duration = Duration::from_secs(30 * 60);
pub const LONGEST: Duration = Duration::from_secs(4 * 3600);
/// A VNC password has 8 characters: a longer one would be cut without a word.
pub const PASSWORD: usize = 8;

/// How the guest gets here. The door is on 127.0.0.1 in both cases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    ThisComputer,
    /// Through a forward of an SSH server; its administrator can read along.
    ThroughServer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub way: Way,
    pub port: u16,
    /// The system's number of the monitor; `None`: the one with the taskbar.
    pub monitor: Option<i64>,
    pub stop_after: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    Port,
    Time,
}

impl Plan {
    pub fn check(&self) -> Result<(), Refused> {
        if self.port < 1024 {
            return Err(Refused::Port);
        }
        if self.stop_after < Duration::from_secs(60) || self.stop_after > LONGEST {
            return Err(Refused::Time);
        }
        Ok(())
    }
}
