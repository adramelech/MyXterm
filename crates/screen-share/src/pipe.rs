//! What the app and the helper say to each other, on the frames of [`myxterm_remote_display::pipe`].
//!
//! The helper reads strangers' data, so nothing it says is believed further than it must: every number has a limit
//! here, and there is no text of a guest in any message.

use std::fmt;
use std::net::IpAddr;
use std::time::Duration;

use myxterm_remote_display::pipe::{DecodeError, Reader, Writer};
use zeroize::Zeroizing;

use crate::plan::{PASSWORD, Plan, Way};

pub const VERSION: u16 = 1;
/// The longest command: a list of windows.
pub const MAX_COMMAND: usize = 16 * 1024;
pub const MAX_OURS: usize = 512;
pub const MAX_KEYS: usize = 16;

pub type Frame = Zeroizing<Vec<u8>>;
type Read<T> = Result<T, DecodeError>;

/// What the helper must not touch or show: MyXterm's processes and windows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ours {
    pub processes: Vec<u32>,
    pub windows: Vec<u64>,
}

/// Keys and buttons that are down.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Held {
    /// The system's number of a key, and whether it is of the block beside the letters.
    pub keys: Vec<(u8, bool)>,
    pub buttons: u8,
}

/// None that looks like another one: the password is read out on the phone.
const SIGNS: &[u8] = b"23456789abcdefghjkmnpqrstuvwxyz";

/// 1 to 8 signs. `Debug` never shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(Zeroizing<String>);

impl Password {
    pub fn new(text: &str) -> Option<Password> {
        let fits =
            (1..=PASSWORD).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_graphic());
        fits.then(|| Password(Zeroizing::new(text.to_owned())))
    }

    /// A new one of [`SIGNS`].
    pub fn made() -> std::io::Result<Password> {
        let mut text = Zeroizing::new(String::with_capacity(PASSWORD));
        while text.len() < PASSWORD {
            let mut b = [0u8; 1];
            getrandom::fill(&mut b).map_err(|e| std::io::Error::other(e.to_string()))?;
            // The rest of the range would make the first signs likelier.
            if usize::from(b[0]) < 256 / SIGNS.len() * SIGNS.len() {
                text.push(char::from(SIGNS[usize::from(b[0]) % SIGNS.len()]));
            }
        }
        Ok(Password(text))
    }

    pub fn bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    /// Only for the page.
    pub fn show(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Hello(u16),
    Start(Plan, Password),
    /// The person's answer to [`Event::Knock`]: only look, or no.
    Answer {
        guest: u64,
        look: bool,
    },
    /// Who has control. `None` takes it back; the helper says [`Event::Closed`] when everything is let go.
    Control(Option<u64>),
    /// The bar is on the screen. Every 2 s while somebody is in.
    Beat,
    Ours(Ours),
    /// Something is on the screen that no guest may see: grey until it is `false`.
    Secret(bool),
    Drop(u64),
    NewPassword(Password),
    /// More time, as long as all of it together stays below [`crate::plan::LONGEST`].
    Longer(Duration),
    /// Lets these go and ends. Instead of [`Command::Start`]: no door, no picture.
    Release(Held),
    End,
}

/// Why there is no picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Away {
    /// The system asks its own question.
    Question,
    Locked,
    OtherSession,
    /// The app said so, or said nothing.
    App,
    Failed,
}

/// Why the run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Asked,
    TimeUp,
    /// The app was silent.
    NoApp,
    PortTaken,
    NoScreen,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Hello(u16),
    Listening(u16),
    /// Somebody knows the password. Nothing of the screen has left yet.
    Knock {
        guest: u64,
        ip: IpAddr,
        /// Which program on this computer the connection comes from, if the system tells.
        program: Option<Program>,
    },
    In(u64),
    Left(u64),
    /// What is down now, each time it changes.
    Held(Held),
    /// Control is over and everything is let go.
    Closed,
    Away(Option<Away>),
    /// The password is worth nothing any more: it let somebody knock, or there were too many wrong ones.
    Used,
    /// Five minutes are left.
    Soon,
    /// The answer to every `Secret(true)`: from here on no guest gets anything of the screen. Only now the app shows it.
    Covered,
    /// The system doesn't tell when it is locked. Said before [`Event::Listening`].
    LockUnknown,
    Ended(End),
}

/// A program's file name, fit to be shown and written down: at most 32 plain letters, digits, dots and lines. Anything
/// else is a `?`, spaces, too: it must not read as a sentence of ours. It proves nothing, any program can have any name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program(String);

impl Program {
    pub fn new(name: &str) -> Option<Program> {
        let one = |c: char| match c {
            '.' | '-' | '_' => c,
            c if c.is_ascii_alphanumeric() => c,
            _ => '?',
        };
        let name: String = name.trim().chars().take(32).map(one).collect();
        (!name.is_empty()).then_some(Program(name))
    }

    pub fn name(&self) -> &str {
        &self.0
    }
}

fn list<T>(
    r: &mut Reader<'_>,
    most: usize,
    mut one: impl FnMut(&mut Reader<'_>) -> Read<T>,
) -> Read<Vec<T>> {
    let n = usize::from(r.u16()?);
    if n > most {
        return Err(DecodeError("list too long"));
    }
    (0..n).map(|_| one(r)).collect()
}

fn count(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

impl Held {
    fn put(&self, w: &mut Writer) {
        let keys = &self.keys[..self.keys.len().min(MAX_KEYS)];
        w.u16(count(keys.len()));
        for (code, beside) in keys {
            w.u8(*code).bool(*beside);
        }
        w.u8(self.buttons);
    }

    fn get(r: &mut Reader<'_>) -> Read<Held> {
        let keys = list(r, MAX_KEYS, |r| Ok((r.u8()?, r.bool()?)))?;
        let buttons = r.u8()?;
        match buttons {
            0..=7 => Ok(Held { keys, buttons }),
            _ => Err(DecodeError("bad buttons")),
        }
    }
}

fn password(r: &mut Reader<'_>) -> Read<Password> {
    let text = Zeroizing::new(r.str()?);
    Password::new(&text).ok_or(DecodeError("bad password"))
}

impl Command {
    pub fn encode(&self) -> Frame {
        let w = |tag: u8| Writer::new(tag);
        match self {
            Command::Hello(v) => {
                let mut w = w(1);
                w.u16(*v);
                w.finish()
            }
            Command::Start(p, password) => {
                let mut w = w(2);
                w.bool(p.way == Way::ThroughServer).u16(p.port);
                w.bool(p.monitor.is_some()).i64(p.monitor.unwrap_or(0));
                w.u32(u32::try_from(p.stop_after.as_secs()).unwrap_or(u32::MAX));
                w.str(&password.0);
                w.finish()
            }
            Command::Answer { guest, look } => {
                let mut w = w(3);
                w.u64(*guest).bool(*look);
                w.finish()
            }
            Command::Control(guest) => {
                let mut w = w(4);
                w.bool(guest.is_some()).u64(guest.unwrap_or(0));
                w.finish()
            }
            Command::Beat => w(5).finish(),
            Command::Ours(o) => {
                let mut w = w(6);
                let processes = &o.processes[..o.processes.len().min(MAX_OURS)];
                let windows = &o.windows[..o.windows.len().min(MAX_OURS)];
                w.u16(count(processes.len()));
                for p in processes {
                    w.u32(*p);
                }
                w.u16(count(windows.len()));
                for n in windows {
                    w.u64(*n);
                }
                w.finish()
            }
            Command::Secret(on) => {
                let mut w = w(7);
                w.bool(*on);
                w.finish()
            }
            Command::Drop(guest) => {
                let mut w = w(8);
                w.u64(*guest);
                w.finish()
            }
            Command::NewPassword(p) => {
                let mut w = w(9);
                w.str(&p.0);
                w.finish()
            }
            Command::Release(held) => {
                let mut w = w(10);
                held.put(&mut w);
                w.finish()
            }
            Command::End => w(11).finish(),
            Command::Longer(by) => {
                let mut w = w(12);
                w.u32(u32::try_from(by.as_secs()).unwrap_or(u32::MAX));
                w.finish()
            }
        }
    }

    pub fn decode(tag: u8, payload: &[u8]) -> Read<Command> {
        let r = &mut Reader::new(payload);
        let c = match tag {
            1 => Command::Hello(r.u16()?),
            2 => {
                let way = match r.bool()? {
                    true => Way::ThroughServer,
                    false => Way::ThisComputer,
                };
                let port = r.u16()?;
                let (some, monitor) = (r.bool()?, r.i64()?);
                let plan = Plan {
                    way,
                    port,
                    monitor: some.then_some(monitor),
                    stop_after: Duration::from_secs(u64::from(r.u32()?)),
                };
                plan.check().map_err(|_| DecodeError("bad plan"))?;
                Command::Start(plan, password(r)?)
            }
            3 => Command::Answer {
                guest: r.u64()?,
                look: r.bool()?,
            },
            4 => {
                let (some, guest) = (r.bool()?, r.u64()?);
                Command::Control(some.then_some(guest))
            }
            5 => Command::Beat,
            6 => Command::Ours(Ours {
                processes: list(r, MAX_OURS, |r| r.u32())?,
                windows: list(r, MAX_OURS, |r| r.u64())?,
            }),
            7 => Command::Secret(r.bool()?),
            8 => Command::Drop(r.u64()?),
            9 => Command::NewPassword(password(r)?),
            10 => Command::Release(Held::get(r)?),
            11 => Command::End,
            12 => Command::Longer(Duration::from_secs(u64::from(r.u32()?))),
            _ => return Err(DecodeError("unknown command")),
        };
        r.end()?;
        Ok(c)
    }
}

impl Event {
    pub fn encode(&self) -> Frame {
        let w = |tag: u8| Writer::new(tag);
        match self {
            Event::Hello(v) => {
                let mut w = w(1);
                w.u16(*v);
                w.finish()
            }
            Event::Listening(port) => {
                let mut w = w(2);
                w.u16(*port);
                w.finish()
            }
            Event::Knock { guest, ip, program } => {
                let mut w = w(3);
                w.u64(*guest);
                match ip.to_canonical() {
                    IpAddr::V4(ip) => w.u8(4).bytes(&ip.octets()),
                    IpAddr::V6(ip) => w.u8(6).bytes(&ip.octets()),
                };
                w.str(program.as_ref().map_or("", Program::name));
                w.finish()
            }
            Event::In(guest) | Event::Left(guest) => {
                let mut w = w(if matches!(self, Event::In(_)) { 4 } else { 5 });
                w.u64(*guest);
                w.finish()
            }
            Event::Held(held) => {
                let mut w = w(6);
                held.put(&mut w);
                w.finish()
            }
            Event::Closed => w(7).finish(),
            Event::Away(away) => {
                let mut w = w(8);
                w.u8(match away {
                    None => 0,
                    Some(Away::Question) => 1,
                    Some(Away::Locked) => 2,
                    Some(Away::OtherSession) => 3,
                    Some(Away::App) => 4,
                    Some(Away::Failed) => 5,
                });
                w.finish()
            }
            Event::Used => w(9).finish(),
            Event::Soon => w(11).finish(),
            Event::Covered => w(12).finish(),
            Event::LockUnknown => w(13).finish(),
            Event::Ended(end) => {
                let mut w = w(10);
                w.u8(match end {
                    End::Asked => 0,
                    End::TimeUp => 1,
                    End::NoApp => 2,
                    End::PortTaken => 3,
                    End::NoScreen => 4,
                    End::Failed => 5,
                });
                w.finish()
            }
        }
    }

    pub fn decode(tag: u8, payload: &[u8]) -> Read<Event> {
        let r = &mut Reader::new(payload);
        let e = match tag {
            1 => Event::Hello(r.u16()?),
            2 => Event::Listening(r.u16()?),
            3 => {
                let guest = r.u64()?;
                let bad = |_| DecodeError("bad address");
                let ip = match r.u8()? {
                    4 => IpAddr::from(<[u8; 4]>::try_from(r.take(4)?).map_err(bad)?),
                    6 => IpAddr::from(<[u8; 16]>::try_from(r.take(16)?).map_err(bad)?),
                    _ => return Err(DecodeError("bad address")),
                };
                let program = Program::new(&r.str()?);
                Event::Knock { guest, ip, program }
            }
            4 => Event::In(r.u64()?),
            5 => Event::Left(r.u64()?),
            6 => Event::Held(Held::get(r)?),
            7 => Event::Closed,
            8 => Event::Away(match r.u8()? {
                0 => None,
                1 => Some(Away::Question),
                2 => Some(Away::Locked),
                3 => Some(Away::OtherSession),
                4 => Some(Away::App),
                5 => Some(Away::Failed),
                _ => return Err(DecodeError("bad reason")),
            }),
            9 => Event::Used,
            10 => Event::Ended(match r.u8()? {
                0 => End::Asked,
                1 => End::TimeUp,
                2 => End::NoApp,
                3 => End::PortTaken,
                4 => End::NoScreen,
                5 => End::Failed,
                _ => return Err(DecodeError("bad end")),
            }),
            11 => Event::Soon,
            12 => Event::Covered,
            13 => Event::LockUnknown,
            _ => return Err(DecodeError("unknown event")),
        };
        r.end()?;
        Ok(e)
    }
}
