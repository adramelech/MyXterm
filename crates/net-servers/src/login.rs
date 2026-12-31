//! The password of a server that has a sign-in, and what wrong ones cost.
//!
//! One password for each kind and each run: what goes over the network readable must open nothing else. A password that
//! a client sent is never kept, told or logged, right or wrong: people and devices send their usual ones to the wrong
//! server.

use crate::hub::whom;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Mutex;
use std::time::Duration;
use subtle::ConstantTimeEq;
use tokio::time::Instant;
use zeroize::Zeroizing;

/// The user name where a protocol wants one. It is no secret.
pub const USER: &str = "myxterm";
/// Nobody mixes these up, and every command line and URL takes them.
const SIGNS: &[u8; 31] = b"abcdefghjkmnpqrstuvwxyz23456789";
/// About 79 bits.
const MADE: usize = 16;
/// The longest password that can be right.
const MOST: usize = 256;

/// No `Debug` on purpose.
pub struct Password(Zeroizing<String>);

impl Password {
    /// A new one, made by the system's random numbers.
    pub fn made() -> std::io::Result<Password> {
        let mut out = Zeroizing::new(String::with_capacity(MADE));
        let mut some = Zeroizing::new([0u8; 64]);
        while out.len() < MADE {
            getrandom::fill(&mut *some).map_err(|e| std::io::Error::other(e.to_string()))?;
            // 248 is the last multiple of 31 in a byte: none of the signs comes more often.
            let fair = some.iter().filter(|b| **b < 248);
            for b in fair.take(MADE - out.len()) {
                out.push(char::from(SIGNS[usize::from(b % 31)]));
            }
        }
        Ok(Password(out))
    }

    /// One that a person typed. `None`: empty, or longer than anybody could mean.
    pub fn typed(text: Zeroizing<String>) -> Option<Password> {
        (!text.trim().is_empty() && text.len() <= MOST).then_some(Password(text))
    }

    /// Takes the same time for every answer.
    pub fn fits(&self, given: &[u8]) -> bool {
        let mut a = Zeroizing::new([0u8; MOST]);
        let mut b = Zeroizing::new([0u8; MOST]);
        a[..self.0.len()].copy_from_slice(self.0.as_bytes());
        let n = given.len().min(MOST);
        b[..n].copy_from_slice(&given[..n]);
        let long = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        (a.ct_eq(&*b) & long(self.0.len()).ct_eq(&long(given.len()))).into()
    }

    /// For the page alone.
    pub fn show(&self) -> &str {
        &self.0
    }
}

/// Wrong passwords of one address in [`MINUTE`] before it has to wait.
const WRONG: u32 = 5;
const MINUTE: Duration = Duration::from_secs(60);
const WAIT: Duration = Duration::from_secs(600);
/// Addresses remembered; more of them count together.
const KNOWN: usize = 1024;

#[derive(Clone, Copy)]
struct Bad {
    since: Instant,
    count: u32,
    until: Option<Instant>,
}

/// Who guessed wrong lately.
#[derive(Default)]
pub struct Tries(Mutex<HashMap<IpAddr, Bad>>);

impl Tries {
    fn key(table: &HashMap<IpAddr, Bad>, ip: IpAddr) -> IpAddr {
        let ip = whom(ip);
        match table.contains_key(&ip) || table.len() < KNOWN {
            true => ip,
            false => Ipv4Addr::UNSPECIFIED.into(),
        }
    }

    /// Whether `ip` may try to sign in now.
    pub fn may(&self, ip: IpAddr) -> bool {
        let t = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let bad = t.get(&Self::key(&t, ip));
        !bad.is_some_and(|b| b.until.is_some_and(|u| u > Instant::now()))
    }

    pub fn wrong(&self, ip: IpAddr) {
        let mut t = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let now = Instant::now();
        t.retain(|_, b| match b.until {
            Some(u) => u > now,
            None => b.since + MINUTE > now,
        });
        let key = Self::key(&t, ip);
        let b = t.entry(key).or_insert(Bad {
            since: now,
            count: 0,
            until: None,
        });
        b.count += 1;
        if b.count >= WRONG {
            b.until = Some(now + WAIT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_password_each_time_and_only_that_one_fits() {
        let made: Vec<_> = (0..200).map(|_| Password::made().expect("made")).collect();
        let mut texts: Vec<_> = made.iter().map(|p| p.show().to_string()).collect();
        assert!(texts.iter().all(|t| t.len() == 16));
        assert!(
            texts
                .iter()
                .flat_map(|t| t.bytes())
                .all(|b| SIGNS.contains(&b))
        );
        // Every sign comes up in 3,200 of them.
        assert!(
            SIGNS
                .iter()
                .all(|s| texts.iter().any(|t| t.as_bytes().contains(s)))
        );
        texts.sort();
        texts.dedup();
        assert_eq!(texts.len(), 200);
        let p = &made[0];
        let right = p.show().as_bytes();
        assert!(p.fits(right));
        let zero = [right, &[0]].concat();
        for wrong in [
            &b""[..],
            &right[1..],
            &right[..15],
            &zero,
            &[b'a'; 1000],
            made[1].show().as_bytes(),
        ] {
            assert!(!p.fits(wrong), "{} bytes", wrong.len());
        }
    }

    #[test]
    fn a_typed_password_is_never_empty() {
        let typed = |t: &str| Password::typed(t.to_string().into());
        assert!(typed("").is_none() && typed("  \t").is_none());
        assert!(typed(&"x".repeat(257)).is_none());
        let long = "x".repeat(256);
        let p = typed(&long).expect("longest");
        assert!(p.fits(long.as_bytes()));
        assert!(!p.fits("x".repeat(257).as_bytes()), "cut to the same bytes");
        assert!(
            typed("p\u{e4}ss")
                .expect("any letters")
                .fits("p\u{e4}ss".as_bytes())
        );
    }

    #[tokio::test(start_paused = true)]
    async fn guessing_costs_time_and_no_memory() {
        let t = Tries::default();
        let ip = |s: &str| s.parse::<IpAddr>().expect("address");
        let (bad, good) = (ip("fd00::1"), ip("fd00:0:0:1::1"));
        for _ in 0..4 {
            t.wrong(bad);
        }
        assert!(t.may(bad), "a person mistypes");
        tokio::time::advance(MINUTE).await;
        for i in 0..5 {
            assert!(t.may(bad));
            // One computer with many addresses.
            t.wrong(ip(&format!("fd00::{i}")));
        }
        assert!(!t.may(bad) && t.may(good));
        tokio::time::advance(WAIT - Duration::from_secs(1)).await;
        assert!(!t.may(bad));
        tokio::time::advance(Duration::from_secs(2)).await;
        assert!(t.may(bad));
        for i in 0..5000u32 {
            t.wrong(IpAddr::V4((0x0A00_0000 + i).into()));
        }
        assert!(t.0.lock().expect("table").len() <= KNOWN + 1);
        assert!(!t.may(ip("10.9.9.9")), "unknown ones wait together now");
        assert!(t.may(ip("10.0.0.1")), "a known one doesn't");
    }
}
