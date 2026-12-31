//! The sign-in, from the server's side, sans-IO (rfbproto.rst "Handshaking Messages", VeNCrypt 0.2).
//!
//! Two kinds, never both at once ([`Offer`]):
//!
//! - **Password**: the old challenge, 8 characters, everything clear. For loopback, where SSH does the secrecy.
//! - **X509Plain**: VeNCrypt with TLS and a certificate, then a name and a password inside it.
//!
//! "No sign-in" is never offered, on loopback either: other people's programs are there too.
//!
//! **The order is the protection.** The caller checks the password ([`Step::Check`]), then the person at the screen is
//! asked ([`Step::Ask`]), and only [`Handshake::answer`] with yes lets a guest go on. Before that nothing about the
//! screen is written, not even its size. The calls out of order are errors.
//!
//! A guest that isn't a VNC program (a web page posting to this port) is cut without a word: [`Refused::NotRfb`].

use myxterm_picture::size_ok;
use myxterm_rfb::{PixelFormat, vncauth};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

/// The longest name and the longest password read, in bytes.
pub const MAX_NAME: u32 = 64;
pub const MAX_PASSWORD: u32 = 64;

const VERSION: &[u8; 12] = b"RFB 003.008\n";
const VNC_AUTH: u8 = 2;
const VENCRYPT: u8 = 19;
const X509_PLAIN: u32 = 262;
/// What an old program gets when only encrypted guests are let in.
const NEEDS_TLS: &str =
    "This server lets in only VNC programs that can encrypt (VeNCrypt, X509Plain).";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    Password,
    X509Plain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Version {
    V3_3,
    V3_7,
    V3_8,
}

/// What the caller does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// More bytes of the guest.
    NeedMore,
    /// What was written so far goes out in the clear; then TLS, then [`Handshake::tls_done`].
    StartTls,
    /// Compare what the guest gave ([`Handshake::response_fits`] or [`Handshake::given`]), then
    /// [`Handshake::checked`].
    Check,
    /// The password is right: ask the person, then [`Handshake::answer`].
    Ask,
    /// The guest is in: [`Handshake::init`].
    Init,
}

/// Why a connection ends here. What was written before goes out first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Its first line is not RFB's. Nothing more is written.
    NotRfb,
    /// It can't do what is offered.
    Kind,
    /// A name or a password that is too long.
    TooLong,
    /// Bytes that came before TLS and were not read by then.
    BeforeTls,
    WrongPassword,
    /// The person said no.
    No,
    /// A call in the wrong order: our own mistake.
    Order,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Version,
    Type,
    Response,
    VeNCryptVersion,
    Subtype,
    Tls,
    Lengths,
    Plain,
    Checking,
    Asking,
    ClientInit,
    Init,
    Over(Refused),
}

pub struct Handshake {
    offer: Offer,
    version: Version,
    state: State,
    challenge: [u8; 16],
    /// Names and passwords pass through it; wiped at the end.
    buf: Zeroizing<[u8; (MAX_NAME + MAX_PASSWORD) as usize]>,
    have: usize,
    need: usize,
    name: usize,
}

impl Handshake {
    /// Writes our version line. `challenge` comes from the system's random numbers, new for every connection.
    pub fn new(offer: Offer, challenge: [u8; 16], out: &mut Vec<u8>) -> Handshake {
        out.extend_from_slice(VERSION);
        Handshake {
            offer,
            version: Version::V3_8,
            state: State::Version,
            challenge,
            buf: Zeroizing::new([0; (MAX_NAME + MAX_PASSWORD) as usize]),
            have: 0,
            need: VERSION.len(),
            name: 0,
        }
    }

    fn expect(&mut self, state: State, need: usize) {
        self.state = state;
        self.need = need;
        self.have = 0;
    }

    fn over<T>(&mut self, why: Refused) -> Result<T, Refused> {
        self.state = State::Over(why);
        self.buf.zeroize();
        self.challenge.zeroize();
        Err(why)
    }

    fn got(&self) -> &[u8] {
        self.buf.get(..self.need).unwrap_or(&[])
    }

    fn number(&self, at: usize) -> u32 {
        u32::from_be_bytes(std::array::from_fn(|i| {
            self.got().get(at.saturating_add(i)).copied().unwrap_or(0)
        }))
    }

    /// Takes bytes up to the next step: how many, and which. The rest belongs to what comes after it.
    pub fn feed(&mut self, bytes: &[u8], out: &mut Vec<u8>) -> Result<(usize, Step), Refused> {
        let mut taken = 0usize;
        loop {
            let step = match self.state {
                State::Over(why) => return Err(why),
                State::Tls => Step::StartTls,
                State::Checking => Step::Check,
                State::Asking => Step::Ask,
                State::Init => Step::Init,
                _ => Step::NeedMore,
            };
            if step != Step::NeedMore {
                return Ok((taken, step));
            }
            let rest = bytes.get(taken..).unwrap_or(&[]);
            let room = self.buf.get_mut(self.have..self.need).unwrap_or(&mut []);
            let n = room.len().min(rest.len());
            for (to, from) in room.iter_mut().zip(rest) {
                *to = *from;
            }
            self.have = self.have.saturating_add(n);
            taken = taken.saturating_add(n);
            // A web page is told apart by its first byte, not after 12 that may never come.
            if self.state == State::Version {
                let seen = self.buf.get(..self.have.min(8)).unwrap_or(&[]);
                if !b"RFB 003.".starts_with(seen) {
                    return self.over(Refused::NotRfb);
                }
            }
            if self.have < self.need {
                return Ok((taken, Step::NeedMore));
            }
            self.message(out)?;
        }
    }

    /// `need` bytes are there.
    fn message(&mut self, out: &mut Vec<u8>) -> Result<(), Refused> {
        match self.state {
            State::Version => {
                self.version = match self.got().get(8..) {
                    // rfbproto: 3.5 is 3.3 under a wrong name. 3.889 is macOS.
                    Some(b"003\n" | b"005\n") => Version::V3_3,
                    Some(b"007\n") => Version::V3_7,
                    Some(b"008\n" | b"889\n") => Version::V3_8,
                    _ => return self.over(Refused::NotRfb),
                };
                match (self.version, self.offer) {
                    (Version::V3_3, Offer::Password) => {
                        out.extend_from_slice(&u32::from(VNC_AUTH).to_be_bytes());
                        self.challenge(out);
                    }
                    (Version::V3_3, Offer::X509Plain) => {
                        out.extend_from_slice(&[0; 4]);
                        text(NEEDS_TLS, out);
                        return self.over(Refused::Kind);
                    }
                    (_, Offer::Password) => {
                        out.extend_from_slice(&[1, VNC_AUTH]);
                        self.expect(State::Type, 1);
                    }
                    (_, Offer::X509Plain) => {
                        out.extend_from_slice(&[1, VENCRYPT]);
                        self.expect(State::Type, 1);
                    }
                }
            }
            State::Type => match (self.got(), self.offer) {
                ([VNC_AUTH], Offer::Password) => self.challenge(out),
                ([VENCRYPT], Offer::X509Plain) => {
                    out.extend_from_slice(&[0, 2]);
                    self.expect(State::VeNCryptVersion, 2);
                }
                _ => return self.over(Refused::Kind),
            },
            State::VeNCryptVersion => {
                if self.got() != [0, 2] {
                    out.push(0xff);
                    return self.over(Refused::Kind);
                }
                // The version is good; one kind.
                out.extend_from_slice(&[0, 1]);
                out.extend_from_slice(&X509_PLAIN.to_be_bytes());
                self.expect(State::Subtype, 4);
            }
            State::Subtype => {
                if self.number(0) != X509_PLAIN {
                    out.push(0);
                    return self.over(Refused::Kind);
                }
                out.push(1);
                self.expect(State::Tls, 0);
            }
            State::Lengths => {
                let (name, password) = (self.number(0), self.number(4));
                if name > MAX_NAME || password > MAX_PASSWORD {
                    return self.over(Refused::TooLong);
                }
                self.name = usize::try_from(name).unwrap_or(0);
                let all = usize::try_from(name.saturating_add(password)).unwrap_or(0);
                self.expect(State::Plain, all);
            }
            State::Response | State::Plain => self.state = State::Checking,
            State::ClientInit => self.state = State::Init,
            _ => return self.over(Refused::Order),
        }
        Ok(())
    }

    fn challenge(&mut self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.challenge);
        self.expect(State::Response, 16);
    }

    /// TLS stands. `unread`: bytes that came before it and were not taken by [`Handshake::feed`]. There must be none, or
    /// somebody on the way could slip words into the encrypted part.
    pub fn tls_done(&mut self, unread: usize) -> Result<(), Refused> {
        if self.state != State::Tls {
            return self.over(Refused::Order);
        }
        if unread > 0 {
            return self.over(Refused::BeforeTls);
        }
        self.expect(State::Lengths, 8);
        Ok(())
    }

    /// Whether the guest answered the challenge with this password (its first 8 bytes count). The same time for every
    /// answer.
    pub fn response_fits(&self, password: &[u8]) -> bool {
        self.state == State::Checking
            && self.offer == Offer::Password
            && bool::from(vncauth::response(password, &self.challenge).ct_eq(self.got()))
    }

    /// The name and the password that came through TLS, not yet checked.
    pub fn given(&self) -> Option<(&[u8], &[u8])> {
        (self.state == State::Checking && self.offer == Offer::X509Plain)
            .then(|| self.got().split_at_checked(self.name))
            .flatten()
    }

    /// The caller's verdict on the password. After a wrong one the connection ends.
    pub fn checked(&mut self, right: bool, out: &mut Vec<u8>) -> Result<(), Refused> {
        if self.state != State::Checking {
            return self.over(Refused::Order);
        }
        self.buf.zeroize();
        self.challenge.zeroize();
        if !right {
            self.failed("Wrong name or password.", out);
            return self.over(Refused::WrongPassword);
        }
        self.expect(State::Asking, 0);
        Ok(())
    }

    /// The person's answer. Only a yes lets the guest go on.
    pub fn answer(&mut self, yes: bool, out: &mut Vec<u8>) -> Result<(), Refused> {
        if self.state != State::Asking {
            return self.over(Refused::Order);
        }
        if !yes {
            self.failed("The person at the computer didn't let you in.", out);
            return self.over(Refused::No);
        }
        out.extend_from_slice(&[0; 4]);
        // One byte: "shared". A guest can't throw the others out, so it changes nothing.
        self.expect(State::ClientInit, 1);
        Ok(())
    }

    fn failed(&self, why: &str, out: &mut Vec<u8>) {
        out.extend_from_slice(&[0, 0, 0, 1]);
        if self.version == Version::V3_8 {
            text(why, out);
        }
    }

    /// The screen's size and the desktop's name, which says nothing about this computer or its user.
    pub fn init(self, width: u16, height: u16, out: &mut Vec<u8>) -> Result<(), Refused> {
        if self.state != State::Init || !size_ok(width, height) {
            return Err(Refused::Order);
        }
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&PixelFormat::BGRX32.encode());
        text("MyXterm", out);
        Ok(())
    }
}

impl Drop for Handshake {
    fn drop(&mut self) {
        self.challenge.zeroize();
    }
}

fn text(s: &str, out: &mut Vec<u8>) {
    out.extend_from_slice(&u32::try_from(s.len()).unwrap_or(0).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
}
