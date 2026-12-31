//! What one guest, or one address, gets no more of.

use std::collections::HashSet;
use std::net::IpAddr;
use std::time::{Duration, Instant};

/// Whole pictures: at most 2 in any second. One more waits, it isn't refused: the guest did ask for it and draws
/// nothing until it comes.
#[derive(Default)]
pub struct Whole([Option<Instant>; 2]);

impl Whole {
    /// `Err`: not before this time.
    pub fn take(&mut self, now: Instant) -> Result<(), Instant> {
        let [before_last, last] = self.0;
        if let Some(t) = before_last.map(|t| t + Duration::from_secs(1))
            && t > now
        {
            return Err(t);
        }
        self.0 = [last, Some(now)];
        Ok(())
    }
}

/// Addresses the person said No to. They get no further question until there is a new password. All guests of a door on
/// this computer have the same address, so there a No counts for everybody.
#[derive(Default)]
pub struct Noes(HashSet<IpAddr>);

/// More different addresses than this were refused: nobody is asked about any more.
const MOST: usize = 256;

impl Noes {
    pub fn may_ask(&self, ip: IpAddr) -> bool {
        self.0.len() < MOST && !self.0.contains(&ip.to_canonical())
    }

    pub fn no(&mut self, ip: IpAddr) {
        if self.0.len() < MOST {
            self.0.insert(ip.to_canonical());
        }
    }

    pub fn new_password(&mut self) {
        self.0.clear();
    }
}
