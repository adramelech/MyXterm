//! A shell by Telnet (SRV-105). Nothing is encrypted: whoever is on the way reads the password and every key.

use crate::wire::{HELLO, Incoming, Outgoing};
use myxterm_net_servers::login::{Gate, Said};
use myxterm_net_servers::shell::{Input, NoShell, Output, Over, Shells, Size, carry, term};
use myxterm_net_servers::{
    Door, Guest, Hub, Kind, Leash, Limits, Refusal, Service, Serving, SignIn, Stream, Via,
};
use std::io::{self, ErrorKind};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, ReadHalf, WriteHalf};
use tokio::sync::Mutex;
use tokio::task::JoinSet;
use tokio::time::sleep;
use zeroize::Zeroizing;

pub const PORT: u16 = 23;
/// What the page offers when the system keeps port 23 for itself.
pub const OTHER_PORT: u16 = 2323;

const LIMITS: Limits = Limits {
    all: 8,
    each: 2,
    sign_in: Some(SignIn {
        time: Duration::from_secs(30),
        bytes: 4 << 10,
        each: 2,
    }),
    // [`carry`] counts the keys.
    silent: None,
    total: None,
};
const MAX_WRONG: u32 = 3;
const MAX_LINE: usize = 256;
/// After a wrong password.
const PAUSE: Duration = Duration::from_secs(1);

/// A Telnet server whose guests get a shell on this computer.
pub struct Telnet {
    pub port: u16,
    pub gate: Arc<Gate>,
    pub shells: Arc<dyn Shells>,
    /// Without a key for so long, a guest is sent away.
    pub idle: Duration,
}

impl Service for Telnet {
    fn kind(&self) -> Kind {
        Kind::Telnet
    }

    fn wants(&self) -> Vec<(Via, u16)> {
        vec![(Via::Tcp, self.port)]
    }

    fn serve(self: Box<Self>, mut doors: Vec<Door>, hub: Arc<Hub>) -> Serving {
        let me = Arc::new(*self);
        Box::pin(async move {
            let Some(Door::Tcp(door)) = doors.pop() else {
                return ErrorKind::NotConnected.into();
            };
            let mut open = JoinSet::new();
            loop {
                tokio::select! {
                    g = door.accept(&hub, &LIMITS) => match g {
                        Ok(g) => drop(open.spawn(one(Arc::clone(&me), Arc::clone(&hub), g))),
                        Err(e) => return e,
                    },
                    Some(_) = open.join_next() => {}
                }
            }
        })
    }
}

async fn one(me: Arc<Telnet>, hub: Arc<Hub>, guest: Guest) {
    let Guest { ip, stream, leash } = guest;
    let work = talk(me, hub, ip, stream, leash.clone());
    leash.hold(work).await;
}

/// The writing side: output, and between it the answers to the client's questions.
type Out = Arc<Mutex<WriteHalf<Stream>>>;

struct Keys {
    from: ReadHalf<Stream>,
    to: Out,
    wire: Incoming,
    /// Came, but nobody took it yet.
    ahead: Vec<u8>,
    /// Answers that are not sent yet.
    reply: Vec<u8>,
}

impl Input for Keys {
    async fn next(&mut self, keys: &mut Vec<u8>) -> io::Result<Option<Size>> {
        if self.ahead.is_empty() {
            self.more().await?;
        }
        keys.append(&mut self.ahead);
        Ok(self.wire.size.take())
    }
}

impl Keys {
    /// Reads once. Nothing is lost when this is dropped halfway.
    async fn more(&mut self) -> io::Result<()> {
        let mut some = Zeroizing::new([0u8; 1024]);
        let n = self.from.read(&mut *some).await?;
        if n == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        let r = self
            .wire
            .feed(&some[..n], &mut self.ahead, &mut self.reply);
        r.map_err(|_| io::Error::from(ErrorKind::InvalidData))?;
        if !self.reply.is_empty() {
            let mut to = self.to.lock().await;
            to.write_all(&self.reply).await?;
            self.reply.clear();
            to.flush().await?;
        }
        Ok(())
    }

    async fn say(&self, text: &str) -> io::Result<()> {
        let mut to = self.to.lock().await;
        to.write_all(text.as_bytes()).await?;
        to.flush().await
    }

    /// A line of the sign-in, with the few keys to correct it. An error: the client went, or this is no person at a
    /// keyboard.
    async fn line(&mut self, seen: bool) -> io::Result<Zeroizing<String>> {
        // It never grows, so no copy of a password stays behind.
        let mut line = Zeroizing::new(Vec::with_capacity(MAX_LINE));
        loop {
            if self.ahead.is_empty() {
                self.more().await?;
            }
            let mut echo = String::new();
            let mut done = false;
            let mut came = Zeroizing::new(std::mem::take(&mut self.ahead));
            let mut taken = 0;
            for &b in came.iter() {
                taken += 1;
                match b {
                    b'\r' | b'\n' => {
                        echo += "\r\n";
                        done = true;
                        break;
                    }
                    8 | 0x7f => {
                        // A sign of several bytes goes as a whole.
                        while line.pop().is_some_and(|b| b & 0xc0 == 0x80) {}
                        echo += "\x08 \x08";
                    }
                    0x15 => {
                        line.clear();
                        echo += "\r\n";
                    }
                    // Ctrl-C, Ctrl-D, and what begins a TLS greeting.
                    0..0x20 => return Err(ErrorKind::ConnectionAborted.into()),
                    _ if line.len() == MAX_LINE => return Err(ErrorKind::InvalidData.into()),
                    b => {
                        line.push(b);
                        if (0x20..0x7f).contains(&b) {
                            echo.push(char::from(b));
                        }
                    }
                }
            }
            self.ahead = came.split_off(taken);
            if !seen {
                echo = if done { "\r\n".into() } else { String::new() };
            }
            if !echo.is_empty() && !self.wire.no_echo {
                self.say(&echo).await?;
            }
            if done {
                return Ok(Zeroizing::new(String::from_utf8_lossy(&line).into_owned()));
            }
        }
    }
}

/// A web page can make a browser send lines to a port of this computer. Its request gets no second question.
fn from_the_web(name: &str) -> bool {
    name.contains("HTTP/") || name.contains(": ") || name.split(' ').count() > 2
}

struct Screen {
    to: Out,
    wire: Outgoing,
    out: Vec<u8>,
}

impl Output for Screen {
    async fn show(&mut self, text: &[u8]) -> io::Result<()> {
        self.out.clear();
        self.wire.text(text, &mut self.out);
        let mut to = self.to.lock().await;
        to.write_all(&self.out).await?;
        to.flush().await
    }
}

async fn talk(
    me: Arc<Telnet>,
    hub: Arc<Hub>,
    ip: IpAddr,
    stream: Stream,
    leash: Leash,
) -> io::Result<()> {
    let (from, to) = tokio::io::split(stream);
    let to = Arc::new(Mutex::new(to));
    let mut keys = Keys {
        from,
        to: Arc::clone(&to),
        wire: Incoming::default(),
        ahead: Vec::new(),
        reply: HELLO.to_vec(),
    };
    keys.to.lock().await.write_all(&keys.reply).await?;
    keys.reply.clear();
    let mut wrong = 0;
    loop {
        keys.say("login: ").await?;
        let name = keys.line(true).await?;
        if from_the_web(&name) {
            return Ok(());
        }
        keys.say("Password: ").await?;
        let given = keys.line(false).await?;
        let said = me.gate.ask(ip, name.trim(), given.as_bytes());
        if said == Said::Right {
            break;
        }
        if said == Said::Taken {
            hub.refused(Kind::Telnet, ip, "", false, Refusal::PasswordTaken);
        }
        wrong += 1;
        sleep(PAUSE).await;
        keys.say("Login incorrect\r\n").await?;
        if wrong >= MAX_WRONG {
            return Ok(());
        }
    }
    leash.signed_in();
    let kind = term(keys.wire.term.as_deref().unwrap_or("xterm"));
    let size = keys.wire.size.take().unwrap_or_default();
    let shell = match me.shells.start(ip, kind, size) {
        Ok(s) => s,
        Err(no) => {
            let text = match no {
                NoShell::Taken => "No more shells may be open now.\r\n".to_string(),
                NoShell::Failed(e) => {
                    hub.refused(Kind::Telnet, ip, "", false, Refusal::NoShell);
                    format!("The shell can't be started: {e}\r\n")
                }
            };
            return keys.say(&text).await;
        }
    };
    let mut screen = Screen {
        to,
        wire: Outgoing::default(),
        out: Vec::new(),
    };
    if carry(shell, &mut keys, &mut screen, me.idle).await == Over::Idle {
        let minutes = me.idle.as_secs() / 60;
        let text = format!("\r\nNo key for {minutes} minutes: this is the end.\r\n");
        keys.say(&text).await?;
    }
    let mut to = keys.to.lock().await;
    to.shutdown().await
}
