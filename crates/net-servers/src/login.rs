//! The password of a server that has a sign-in, and what wrong ones cost.
//!
//! One password for each kind and each run: what goes over the network readable must open nothing else. A password that
//! a client sent is never kept, told or logged, right or wrong: people and devices send their usual ones to the wrong
//! server.

use crate::doors;
use crate::hub::whom;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};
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

/// Wrong ones of all together in [`MINUTE`] before all have to wait: of all from one tunnel, and of all at all where a
/// sign-in gives a shell.
const WRONG_ALL: u32 = 20;

/// Who guessed wrong lately.
#[derive(Default)]
pub struct Tries {
    each: Mutex<HashMap<IpAddr, Bad>>,
    /// All who come through one tunnel, together: its SSH server says who they are, and could make up any number.
    tunnels: Mutex<HashMap<IpAddr, Bad>>,
    /// `None`: only each for itself is counted.
    all: Option<Mutex<Bad>>,
}

impl Bad {
    fn waits(&self) -> bool {
        self.until.is_some_and(|u| u > Instant::now())
    }

    /// Whether it says anything any more.
    fn counts(&self) -> bool {
        match self.until {
            Some(_) => self.waits(),
            None => self.since + MINUTE > Instant::now(),
        }
    }

    fn new() -> Bad {
        Bad {
            since: Instant::now(),
            count: 0,
            until: None,
        }
    }

    fn one_more(&mut self, most: u32, wait: Duration) {
        self.count += 1;
        if self.count >= most {
            self.until = Some(Instant::now() + wait);
        }
    }
}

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
        if let Some(all) = &self.all
            && all.lock().unwrap_or_else(|p| p.into_inner()).waits()
        {
            return false;
        }
        if let Some(door) = doors::all_of(ip) {
            let t = self.tunnels.lock().unwrap_or_else(|p| p.into_inner());
            if t.get(&door).is_some_and(Bad::waits) {
                return false;
            }
        }
        let t = self.each.lock().unwrap_or_else(|p| p.into_inner());
        !t.get(&Self::key(&t, ip)).is_some_and(Bad::waits)
    }

    pub fn wrong(&self, ip: IpAddr) {
        if let Some(all) = &self.all {
            let mut all = all.lock().unwrap_or_else(|p| p.into_inner());
            if !all.counts() {
                *all = Bad::new();
            }
            all.one_more(WRONG_ALL, MINUTE);
        }
        if let Some(door) = doors::all_of(ip) {
            let mut t = self.tunnels.lock().unwrap_or_else(|p| p.into_inner());
            t.retain(|_, b| b.counts());
            t.entry(door)
                .or_insert_with(Bad::new)
                .one_more(WRONG_ALL, WAIT);
        }
        let mut t = self.each.lock().unwrap_or_else(|p| p.into_inner());
        t.retain(|_, b| b.counts());
        let key = Self::key(&t, ip);
        t.entry(key).or_insert_with(Bad::new).one_more(WRONG, WAIT);
    }
}

/// The sign-in of one server: its password now, and who guessed wrong.
pub struct Gate {
    password: Mutex<Arc<Password>>,
    tries: Tries,
    /// The password belongs to the first address that signs in with it.
    first_only: bool,
    first: Mutex<Option<IpAddr>>,
}

/// What came of a sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Said {
    Right,
    Wrong,
    /// Right, but it belongs to another address already: somebody may have read it on the way.
    Taken,
}

impl Gate {
    pub fn new(password: Password) -> Gate {
        Gate {
            password: Mutex::new(Arc::new(password)),
            tries: Tries::default(),
            first_only: false,
            first: Mutex::default(),
        }
    }

    /// For a sign-in that others can read on the way: what they read is of no use to them.
    pub fn first_only(password: Password) -> Gate {
        Gate {
            first_only: true,
            ..Gate::new(password)
        }
    }

    /// For a sign-in that gives a shell: many who guess together have to wait, too.
    #[must_use]
    pub fn careful(mut self) -> Gate {
        self.tries.all = Some(Mutex::new(Bad::new()));
        self
    }

    /// The password now. For the page alone.
    pub fn password(&self) -> Arc<Password> {
        Arc::clone(&self.password.lock().unwrap_or_else(|p| p.into_inner()))
    }

    /// From now on only this one is right. Who signed in with the old one stays until
    /// [`Run::disconnect`](crate::Run::disconnect).
    pub fn renew(&self, password: Password) {
        *self.password.lock().unwrap_or_else(|p| p.into_inner()) = Arc::new(password);
        *self.first.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    /// Whether `ip` may try at all.
    pub fn may(&self, ip: IpAddr) -> bool {
        self.tries.may(ip)
    }

    /// Whether this is the right name and password. A wrong one counts against `ip`; one that has to wait is always
    /// wrong.
    pub fn opens(&self, ip: IpAddr, user: &str, given: &[u8]) -> bool {
        self.ask(ip, user, given) == Said::Right
    }

    pub fn ask(&self, ip: IpAddr, user: &str, given: &[u8]) -> Said {
        if !self.tries.may(ip) {
            return Said::Wrong;
        }
        if !(self.password().fits(given) & (user == USER)) {
            self.tries.wrong(ip);
            return Said::Wrong;
        }
        if !self.first_only {
            return Said::Right;
        }
        let mut first = self.first.lock().unwrap_or_else(|p| p.into_inner());
        match *first.get_or_insert(whom(ip)) == whom(ip) {
            true => Said::Right,
            false => Said::Taken,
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

    /// Review R1, S5: a password that was read on the way opens nothing from another computer.
    #[test]
    fn the_first_one_to_sign_in_owns_the_password() {
        let made = || Password::made().expect("made");
        let g = Gate::first_only(made());
        let (a, b) = ("10.0.0.1", "10.0.0.2");
        let (a, b): (IpAddr, IpAddr) = (a.parse().expect("ip"), b.parse().expect("ip"));
        let ask = |ip| g.ask(ip, USER, g.password().show().as_bytes());
        assert_eq!(g.ask(b, USER, b"wrong"), Said::Wrong);
        assert_eq!(
            g.ask(b, "root", g.password().show().as_bytes()),
            Said::Wrong
        );
        assert_eq!(ask(a), Said::Right);
        assert_eq!((ask(b), ask(a)), (Said::Taken, Said::Right));
        g.renew(made());
        assert_eq!((ask(b), ask(a)), (Said::Right, Said::Taken));
        let g = Gate::new(made());
        let ask = |ip| g.ask(ip, USER, g.password().show().as_bytes());
        assert_eq!((ask(a), ask(b)), (Said::Right, Said::Right));
    }

    #[tokio::test(start_paused = true)]
    async fn many_who_guess_together_wait_for_a_minute() {
        let ip = |n: u8| IpAddr::from([10, 0, 0, n]);
        let made = || Password::made().expect("made");
        for (gate, waits) in [
            (Gate::new(made()), false),
            (Gate::new(made()).careful(), true),
        ] {
            let p = gate.password();
            for n in 1..=19 {
                assert_eq!(gate.ask(ip(n), USER, b"wrong"), Said::Wrong);
            }
            assert!(gate.may(ip(50)));
            assert_eq!(gate.ask(ip(20), USER, b"wrong"), Said::Wrong);
            assert_eq!(gate.may(ip(50)), !waits);
            assert_eq!(gate.opens(ip(50), USER, p.show().as_bytes()), !waits);
            tokio::time::advance(MINUTE).await;
            assert!(gate.opens(ip(50), USER, p.show().as_bytes()));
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
        assert!(t.each.lock().expect("table").len() <= KNOWN + 1);
        assert!(!t.may(ip("10.9.9.9")), "unknown ones wait together now");
        assert!(t.may(ip("10.0.0.1")), "a known one doesn't");
    }
}
