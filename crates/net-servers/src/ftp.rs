//! FTP for old switches, firewalls and server boards that know nothing better (SRV-103). Nothing is encrypted. Active and
//! passive; one file at a time for each client. A web page can send lines to a port of this computer, so before the
//! sign-in only the few commands of a sign-in are heard, and any other line is the end (review R1, M8).

use crate::bind::ExtraDoor;
use crate::listing::{date, long_line};
use crate::login::{Gate, Said};
use crate::share::{Incoming, Item, Open, Share, resolve};
use crate::{
    Door, Guest, Hub, Kind, Leash, Limits, Refusal, Service, Serving, SignIn, State, Stream, Via,
    clients, disk,
};
use std::io::{self, ErrorKind};
use std::net::{IpAddr, SocketAddr};
use std::ops::RangeInclusive;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::TcpSocket;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

pub const PORT: u16 = 21;
/// What the page offers when the system keeps port 21 for itself.
pub const OTHER_PORT: u16 = 2121;
/// Passive data ports: few, for a rule in a firewall.
pub const DATA_PORTS: RangeInclusive<u16> = 50100..=50115;

const LIMITS: Limits = Limits {
    all: 16,
    each: 4,
    sign_in: Some(SignIn {
        time: Duration::from_secs(30),
        bytes: 4 << 10,
        each: 2,
    }),
    silent: Some(Duration::from_secs(300)),
    total: None,
};
const MAX_LINE: usize = 1024;
const MAX_WRONG: u32 = 3;
const PIECE: usize = 64 << 10;
/// For the client's end of an active data connection.
const CONNECT: Duration = Duration::from_secs(10);

/// An FTP server that hands out one folder.
pub struct Ftp {
    pub port: u16,
    pub share: Arc<Share>,
    pub gate: Arc<Gate>,
    /// Devices may also come in as "anonymous", with any password: as open as TFTP.
    pub anonymous: bool,
    /// Active mode to this computer: there is no other one in a test.
    #[cfg(test)]
    pub(crate) active_here: bool,
}

impl Service for Ftp {
    fn kind(&self) -> Kind {
        Kind::Ftp
    }

    fn wants(&self) -> Vec<(Via, u16)> {
        vec![(Via::Tcp, self.port)]
    }

    fn serve(self: Box<Self>, mut doors: Vec<Door>, hub: Arc<Hub>) -> Serving {
        let ftp = Arc::new(*self);
        Box::pin(async move {
            let Some(Door::Tcp(door)) = doors.pop() else {
                return ErrorKind::NotConnected.into();
            };
            let mut open = JoinSet::new();
            loop {
                tokio::select! {
                    g = door.accept(&hub, &LIMITS) => match g {
                        Ok(g) => drop(open.spawn(one(Arc::clone(&ftp), Arc::clone(&hub), g))),
                        Err(e) => return e,
                    },
                    Some(_) = open.join_next() => {}
                }
            }
        })
    }
}

async fn one(ftp: Arc<Ftp>, hub: Arc<Hub>, guest: Guest) {
    let Guest { ip, stream, leash } = guest;
    let (read, write) = tokio::io::split(stream);
    let mut s = Session {
        ftp,
        hub,
        ip,
        leash: leash.clone(),
        out: write,
        user: String::new(),
        inside: false,
        wrong: 0,
        at: Vec::new(),
        text: false,
        rest: 0,
        data: Data::None,
    };
    leash
        .hold(async move {
            let _ = s.talk(Lines::new(read)).await;
        })
        .await;
}

/// What the client sends, line by line.
struct Lines<R> {
    from: R,
    buf: Vec<u8>,
}

impl<R: AsyncRead + Unpin> Lines<R> {
    fn new(from: R) -> Lines<R> {
        Lines {
            from,
            buf: Vec::new(),
        }
    }

    /// Without its end. Nothing is lost when this is dropped halfway. An error: too long, or the client went.
    async fn next(&mut self) -> io::Result<Vec<u8>> {
        loop {
            if let Some(n) = self.buf.iter().position(|b| *b == b'\n') {
                let mut line: Vec<u8> = self.buf.drain(..=n).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(plain(&line));
            }
            if self.buf.len() >= MAX_LINE {
                return Err(ErrorKind::InvalidData.into());
            }
            let mut some = [0; 256];
            let n = self.from.read(&mut some).await?;
            if n == 0 {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            self.buf.extend_from_slice(&some[..n]);
        }
    }
}

/// Without the Telnet signs that some clients put before `ABOR`.
fn plain(line: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(line.len());
    let mut from = line.iter().copied();
    while let Some(b) = from.next() {
        match b {
            0xff => match from.next() {
                Some(0xff) => out.push(0xff),
                // WILL, WONT, DO and DONT have one more.
                Some(0xfb..=0xfe) => drop(from.next()),
                _ => {}
            },
            // The rest of "synch".
            0xf2 if out.is_empty() => {}
            b => out.push(b),
        }
    }
    out
}

enum Data {
    None,
    Passive(ExtraDoor),
    Active(SocketAddr),
}

struct Session<W> {
    ftp: Arc<Ftp>,
    hub: Arc<Hub>,
    ip: IpAddr,
    leash: Leash,
    out: W,
    user: String,
    inside: bool,
    wrong: u32,
    /// The folder it is in.
    at: Vec<String>,
    /// `TYPE A`: line ends are changed. Only when a client asks for it: a firmware file must not lose a byte because a
    /// client forgot to say "binary".
    text: bool,
    rest: u64,
    data: Data,
}

/// What a client is told, in English for a device's console.
type Say = (u16, String);

fn say(code: u16, text: impl Into<String>) -> Say {
    (code, text.into())
}

fn refused(why: &Refusal) -> Say {
    match why {
        Refusal::NotFound => say(550, "No such file or folder."),
        Refusal::BadName => say(
            553,
            "This name is not allowed: no ':' or '\\', no dot in front.",
        ),
        Refusal::ReadOnly => say(550, "Uploads are switched off."),
        Refusal::Exists => say(550, "This file exists already."),
        Refusal::TooBig | Refusal::Limit => say(552, "Upload limit reached."),
        Refusal::Full => say(452, "Disk full."),
        Refusal::Denied | Refusal::Outside => say(550, "Permission denied."),
        _ => say(451, "The file could not be read or written."),
    }
}

/// `(command, argument)`. The argument keeps its inner and last spaces: they may belong to a name.
fn parts(line: &str) -> (String, &str) {
    let (c, rest) = line.split_once(' ').unwrap_or((line, ""));
    (c.to_ascii_uppercase(), rest.trim_start())
}

/// `PORT 10,0,0,5,200,13`.
fn port(arg: &str) -> Option<SocketAddr> {
    let n: Vec<u8> = arg
        .split(',')
        .map(|n| n.trim().parse().ok())
        .collect::<Option<_>>()?;
    let [a, b, c, d, high, low] = n[..] else {
        return None;
    };
    Some(([a, b, c, d], u16::from_be_bytes([high, low])).into())
}

/// `EPRT |1|10.0.0.5|51213|`.
fn eprt(arg: &str) -> Option<SocketAddr> {
    let sign = arg.chars().next()?;
    let mut parts = arg.split(sign).skip(1);
    let (kind, ip, port) = (parts.next()?, parts.next()?, parts.next()?);
    let ip: IpAddr = ip.parse().ok()?;
    let fits = matches!((kind, ip), ("1", IpAddr::V4(_)) | ("2", IpAddr::V6(_)));
    let port = port.parse().ok()?;
    fits.then_some(SocketAddr::new(ip, port))
}

/// `YYYYMMDDhhmmss`.
fn stamp(unix: i64) -> String {
    let (y, m, d, h, min, s) = date(unix);
    format!("{y:04}{m:02}{d:02}{h:02}{min:02}{s:02}")
}

fn facts(i: &Item) -> String {
    let when = stamp(i.changed);
    match i.folder {
        true => format!("type=dir;modify={when}; {}", i.name),
        false => format!("type=file;size={};modify={when}; {}", i.size, i.name),
    }
}

fn joined(names: &[String]) -> String {
    format!("/{}", names.join("/"))
}

/// The end of a connection.
struct Gone;

impl From<io::Error> for Gone {
    fn from(_: io::Error) -> Gone {
        Gone
    }
}

/// What a data connection carries.
enum Job {
    /// To the client, all at once.
    List(Vec<u8>),
    Read(Vec<String>),
    Write(Vec<String>),
}

impl<W: AsyncWrite + Unpin> Session<W> {
    async fn say(&mut self, (code, text): Say) -> Result<(), Gone> {
        // More lines follow a "-".
        let space = if text.starts_with('-') { "" } else { " " };
        self.raw(&format!("{code}{space}{text}\r\n")).await
    }

    async fn raw(&mut self, text: &str) -> Result<(), Gone> {
        self.out.write_all(text.as_bytes()).await?;
        Ok(self.out.flush().await?)
    }

    async fn talk<R: AsyncRead + Unpin>(&mut self, mut lines: Lines<R>) -> Result<(), Gone> {
        self.say(say(220, "File server ready.")).await?;
        let mut waiting = None;
        loop {
            let line = match waiting.take() {
                Some(l) => l,
                None => self.next(&mut lines).await?,
            };
            let text = String::from_utf8(line);
            if !self.inside {
                // Bytes that are no text are no sign-in either.
                let line = text.map_err(|_| Gone)?;
                self.sign_in(&line).await?;
                continue;
            }
            let Ok(line) = text else {
                self.say(say(501, "Names must be UTF-8.")).await?;
                continue;
            };
            match self.command(&line).await? {
                Ok(answer) => self.say(answer).await?,
                Err(job) => {
                    let (answer, next) = self.transfer(job, &mut lines).await?;
                    waiting = next;
                    self.say(answer).await?;
                }
            }
        }
    }

    /// The next line. Meanwhile a passive port closes when its time is over.
    async fn next<R: AsyncRead + Unpin>(&mut self, lines: &mut Lines<R>) -> io::Result<Vec<u8>> {
        if let Data::Passive(door) = &self.data {
            tokio::select! {
                l = lines.next() => return l,
                () = tokio::time::sleep_until(door.until()) => self.data = Data::None,
            }
        }
        lines.next().await
    }

    /// Before the sign-in: these commands and no others.
    async fn sign_in(&mut self, line: &str) -> Result<(), Gone> {
        let (command, arg) = parts(line);
        let answer = match command.as_str() {
            "USER" => {
                self.user = arg.trim_end().chars().take(64).collect();
                say(331, "Password please.")
            }
            "PASS" => return self.password(arg).await,
            "QUIT" => {
                self.say(say(221, "Bye.")).await?;
                return Err(Gone);
            }
            _ => match Self::known(&command) {
                Some(a) => a,
                None => {
                    // A web page's request gets no answer that it could read.
                    if !line.contains("HTTP/") && command.len() < 8 {
                        self.say(say(530, "Sign in first.")).await?;
                    }
                    return Err(Gone);
                }
            },
        };
        self.say(answer).await
    }

    async fn password(&mut self, given: &str) -> Result<(), Gone> {
        let nobody = self.ftp.anonymous
            && ["anonymous", "ftp"].contains(&self.user.to_ascii_lowercase().as_str());
        let said = match nobody {
            true => Said::Right,
            false => self.ftp.gate.ask(self.ip, &self.user, given.as_bytes()),
        };
        match said {
            Said::Right => {
                self.inside = true;
                self.leash.signed_in();
                self.say(say(230, "Signed in.")).await
            }
            no => {
                if no == Said::Taken {
                    let why = Refusal::PasswordTaken;
                    self.hub.refused(Kind::Ftp, self.ip, "", false, why);
                }
                self.wrong += 1;
                sleep(Duration::from_secs(1)).await;
                if self.wrong >= MAX_WRONG {
                    self.say(say(421, "Too many wrong passwords.")).await?;
                    return Err(Gone);
                }
                self.say(say(530, "Wrong user name or password.")).await
            }
        }
    }

    /// What is the same before and after the sign-in.
    fn known(command: &str) -> Option<Say> {
        Some(match command {
            "NOOP" => say(200, "Fine."),
            "SYST" => say(215, "UNIX Type: L8"),
            "HELP" => say(214, "Files only: LIST, RETR and, if switched on, STOR."),
            "AUTH" => say(502, "No encryption here. Use SFTP if the device can."),
            "OPTS" => say(200, "Names are UTF-8."),
            "FEAT" => say(
                211,
                "-Features:\r\n EPRT\r\n EPSV\r\n MDTM\r\n \
                 MLST type*;size*;modify*;\r\n REST STREAM\r\n SIZE\r\n UTF8\r\n211 End.",
            ),
            _ => return None,
        })
    }

    /// An answer, or something for a data connection.
    async fn command(&mut self, line: &str) -> Result<Result<Say, Job>, Gone> {
        let (command, arg) = parts(line);
        // It counts for the next transfer. Some clients open the data connection between the two: to forget it there
        // would hand out the whole file where the client asked for its end.
        let rest = match command.as_str() {
            "PASV" | "EPSV" | "PORT" | "EPRT" | "TYPE" | "NOOP" => self.rest,
            _ => std::mem::take(&mut self.rest),
        };
        let answer = match command.as_str() {
            "QUIT" => {
                self.say(say(221, "Bye.")).await?;
                return Err(Gone);
            }
            "USER" | "PASS" => say(503, "Signed in already."),
            "TYPE" => match arg.to_ascii_uppercase().as_str() {
                "A" | "A N" => {
                    self.text = true;
                    say(200, "Text: line ends are changed.")
                }
                "I" | "L 8" => {
                    self.text = false;
                    say(200, "Binary.")
                }
                _ => say(504, "Only TYPE A and TYPE I."),
            },
            "MODE" if arg.eq_ignore_ascii_case("S") => say(200, "Stream."),
            "STRU" if arg.eq_ignore_ascii_case("F") => say(200, "Files."),
            "MODE" | "STRU" => say(504, "Not here."),
            "ALLO" => say(202, "Not needed."),
            "PWD" | "XPWD" => self.where_am_i("this folder"),
            "CWD" | "XCWD" => self.go(arg).await,
            "CDUP" | "XCUP" => self.go("..").await,
            "PASV" => match self.passive() {
                Ok((IpAddr::V4(ip), port)) => {
                    let ([a, b, c, d], [high, low]) = (ip.octets(), port.to_be_bytes());
                    let at = format!("{a},{b},{c},{d},{high},{low}");
                    say(227, format!("Entering Passive Mode ({at})."))
                }
                Ok(_) => {
                    self.data = Data::None;
                    say(522, "Use EPSV.")
                }
                Err(_) => say(425, "No free data port."),
            },
            "EPSV" if arg.eq_ignore_ascii_case("ALL") => say(200, "Only EPSV from now on."),
            "EPSV" => match self.passive() {
                Ok((_, p)) => say(229, format!("Entering Extended Passive Mode (|||{p}|).")),
                Err(_) => say(425, "No free data port."),
            },
            "PORT" => self.active(port(arg)),
            "EPRT" => self.active(eprt(arg)),
            "REST" => match arg.trim().parse() {
                Ok(n) => {
                    self.rest = n;
                    say(350, "Send RETR now.")
                }
                Err(_) => say(501, "A number please."),
            },
            "LIST" | "NLST" | "MLSD" => return Ok(self.list(&command, arg).await),
            "MLST" => match self.look(arg).await {
                Ok((names, mut i)) => {
                    i.name = joined(&names);
                    say(250, format!("-Listing:\r\n {}\r\n250 End.", facts(&i)))
                }
                Err(e) => refused(&e),
            },
            "SIZE" => match self.look(arg).await {
                Ok((_, i)) if i.folder => say(550, "That is a folder."),
                Ok(_) if self.text => say(550, "Not in text mode. Send TYPE I first."),
                Ok((_, i)) => say(213, i.size.to_string()),
                Err(e) => refused(&e),
            },
            "MDTM" => match self.look(arg).await {
                Ok((_, i)) => say(213, stamp(i.changed)),
                Err(e) => refused(&e),
            },
            "STAT" if arg.is_empty() => say(211, "Signed in, no transfer."),
            "RETR" if rest > 0 && self.text => say(554, "Only in binary mode."),
            "RETR" => match resolve(&self.at, arg) {
                Ok(names) => {
                    self.rest = rest;
                    return Ok(Err(Job::Read(names)));
                }
                Err(e) => {
                    self.tell(arg, false, &e);
                    refused(&e)
                }
            },
            // Half of a file from yesterday and half of today's is no file.
            "STOR" if rest > 0 => say(554, "Uploads can't be resumed."),
            "STOR" => match resolve(&self.at, arg) {
                Ok(names) => return Ok(Err(Job::Write(names))),
                Err(e) => {
                    self.tell(arg, true, &e);
                    refused(&e)
                }
            },
            "MKD" | "XMKD" => {
                let share = Arc::clone(&self.ftp.share);
                let names = resolve(&self.at, arg);
                let made = async {
                    let names = names?;
                    let path = joined(&names);
                    disk(move || share.make_folder(&names)).await??;
                    Ok(path)
                };
                match made.await {
                    Ok(path) => say(257, format!("\"{}\" made.", path.replace('"', "\"\""))),
                    Err(e) => refused(&e),
                }
            }
            "ABOR" => say(226, "Nothing to end."),
            "DELE" | "RMD" | "XRMD" | "RNFR" | "RNTO" | "APPE" | "STOU" | "SITE" | "STAT" => {
                say(502, "Not allowed here.")
            }
            c => Self::known(c).unwrap_or_else(|| say(500, "Unknown command.")),
        };
        Ok(Ok(answer))
    }

    fn tell(&self, name: &str, upload: bool, why: &Refusal) {
        self.hub
            .refused(Kind::Ftp, self.ip, name, upload, why.clone());
    }

    fn where_am_i(&self, what: &str) -> Say {
        let path = joined(&self.at).replace('"', "\"\"");
        say(257, format!("\"{path}\" is {what}."))
    }

    async fn look(&self, arg: &str) -> Result<(Vec<String>, Item), Refusal> {
        let names = resolve(&self.at, arg)?;
        let share = Arc::clone(&self.ftp.share);
        disk(move || {
            let o = share.look(&names)?;
            let name = names.last().map_or("/", String::as_str);
            let item = share.item(&o, name);
            Ok((names, item))
        })
        .await?
    }

    async fn go(&mut self, to: &str) -> Say {
        match self.look(to).await {
            Ok((names, i)) if i.folder => {
                self.at = names;
                let path = joined(&self.at);
                say(250, format!("Now in {path}."))
            }
            Ok(_) => say(550, "That is a file."),
            Err(e) => refused(&e),
        }
    }

    fn passive(&mut self) -> io::Result<(IpAddr, u16)> {
        // First the old one goes: a client that asks again and again holds one port.
        self.data = Data::None;
        let door = ExtraDoor::open(&self.hub, Kind::Ftp, self.ip, DATA_PORTS)?;
        let port = door.port();
        self.data = Data::Passive(door);
        Ok((self.hub.ip, port))
    }

    /// Only back to the client itself and to no port of a service: else this server would knock at other doors for it.
    /// And never to this computer: a far host behind a tunnel looks like a program here, and every port that listens for
    /// programs of this computer alone would be open to it (code review R1, C-M1).
    fn active(&mut self, to: Option<SocketAddr>) -> Say {
        self.data = Data::None;
        match to {
            None => say(501, "That is no address."),
            Some(_) if self.is_here() => say(504, "Not to this computer itself. Use PASV."),
            Some(to) if clients::plain(to.ip()) != clients::plain(self.ip) => {
                say(504, "Only to your own address.")
            }
            Some(to) if to.port() < 1024 => say(504, "Only to a port above 1023."),
            Some(to) => {
                self.data = Data::Active(to);
                say(200, "Fine.")
            }
        }
    }

    fn is_here(&self) -> bool {
        #[cfg(test)]
        if self.ftp.active_here {
            return false;
        }
        let ip = clients::plain(self.ip);
        ip.is_loopback() || ip == clients::plain(self.hub.ip)
    }

    async fn list(&self, command: &str, arg: &str) -> Result<Say, Job> {
        // "LIST -la name", as clients of the old days write it.
        let mut path = arg;
        while command != "MLSD" && path.starts_with('-') {
            path = path.split_once(' ').map_or("", |(_, p)| p.trim_start());
        }
        let share = Arc::clone(&self.ftp.share);
        let names = match resolve(&self.at, path) {
            Ok(n) => n,
            Err(e) => return Ok(refused(&e)),
        };
        let all = disk(move || {
            let o = share.look(&names)?;
            match o.meta.directory {
                true => Ok(share.list(&o)?.0),
                false => {
                    let name = names.last().map_or("", String::as_str);
                    Ok(vec![share.item(&o, name)])
                }
            }
        });
        let all: Vec<Item> = match all.await.and_then(|r| r) {
            Ok(a) => a,
            Err(e) => return Ok(refused(&e)),
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
        let mut out = String::new();
        for i in &all {
            out += &match command {
                "NLST" => i.name.clone(),
                "MLSD" => facts(i),
                _ => long_line(i, now),
            };
            out += "\r\n";
        }
        Err(Job::List(out.into_bytes()))
    }

    /// Does the job while it listens for "ABOR". Gives the last answer, and a line that came too early.
    async fn transfer<R: AsyncRead + Unpin>(
        &mut self,
        job: Job,
        lines: &mut Lines<R>,
    ) -> Result<(Say, Option<Vec<u8>>), Gone> {
        let how = std::mem::replace(&mut self.data, Data::None);
        let from = std::mem::take(&mut self.rest);
        let share = Arc::clone(&self.ftp.share);
        // First the file, then the connection: a refusal needs none.
        let (what, head) = match job {
            Job::List(b) => (What::List(b), "Here is the list.".to_string()),
            Job::Read(names) => {
                let name = joined(&names);
                let r = disk(move || {
                    let f = share.look(&names)?;
                    match f.meta.directory {
                        true => Err(Refusal::Denied),
                        false => Ok(f),
                    }
                });
                match r.await.and_then(|r| r) {
                    Ok(f) => {
                        let head = format!("Here it is ({} bytes).", f.meta.size);
                        (What::Read(name, Arc::new(f), from), head)
                    }
                    Err(e) => {
                        self.tell(&name, false, &e);
                        return Ok((refused(&e), None));
                    }
                }
            }
            Job::Write(names) => {
                let name = joined(&names);
                match disk(move || Incoming::new(&share, names, None))
                    .await
                    .and_then(|r| r)
                {
                    Ok(f) => (What::Write(name, f), "Send it.".to_string()),
                    Err(e) => {
                        self.tell(&name, true, &e);
                        return Ok((refused(&e), None));
                    }
                }
            }
        };
        let me = self.hub.ip;
        let connect = async {
            match how {
                Data::None => Err(ErrorKind::NotConnected.into()),
                Data::Passive(door) => door.accept().await,
                Data::Active(to) => {
                    let s = match to {
                        SocketAddr::V4(_) => TcpSocket::new_v4()?,
                        SocketAddr::V6(_) => TcpSocket::new_v6()?,
                    };
                    s.bind(SocketAddr::new(me, 0))?;
                    let c = timeout(CONNECT, s.connect(to)).await;
                    c.unwrap_or_else(|_| Err(ErrorKind::TimedOut.into()))
                }
            }
        };
        let Ok(sock) = connect.await else {
            let help = "No data connection. Try passive mode (PASV) or look at the firewall.";
            return Ok((say(425, help), None));
        };
        self.say(say(150, head)).await?;
        let work = carry(
            what,
            self.leash.also(sock),
            Arc::clone(&self.ftp.share),
            Arc::clone(&self.hub),
            self.ip,
            self.text,
        );
        let mut work = std::pin::pin!(work);
        let mut early = None;
        let end = loop {
            tokio::select! {
                r = &mut work => break Some(r),
                l = lines.next(), if early.is_none() => {
                    let l = l?;
                    if l.eq_ignore_ascii_case(b"ABOR") {
                        break None;
                    }
                    early = Some(l);
                }
            }
        };
        Ok((
            match end {
                Some(Ok(())) => say(226, "Done."),
                Some(Err(Refusal::NoAnswer)) => say(426, "The data connection broke."),
                Some(Err(e)) => refused(&e),
                None => {
                    self.say(say(426, "Ended.")).await?;
                    say(226, "Ended as asked.")
                }
            },
            early,
        ))
    }
}

enum What {
    List(Vec<u8>),
    Read(String, Arc<Open>, u64),
    Write(String, Incoming),
}

async fn carry(
    what: What,
    mut to: Stream,
    share: Arc<Share>,
    hub: Arc<Hub>,
    ip: IpAddr,
    text: bool,
) -> Result<(), Refusal> {
    let (name, upload) = match &what {
        What::List(b) => {
            let r = async {
                to.write_all(b).await?;
                to.shutdown().await
            };
            return r.await.map_err(|_| Refusal::NoAnswer);
        }
        What::Read(name, ..) => (name.clone(), false),
        What::Write(name, _) => (name.clone(), true),
    };
    let mut follow = hub.follow(Kind::Ftp, ip, &name, upload);
    if let What::Read(_, f, _) = &what {
        follow.of(f.meta.size);
    }
    follow.begin();
    let r = async {
        match what {
            What::Read(_, f, mut at) => {
                let mut last = 0;
                loop {
                    let (share, f) = (Arc::clone(&share), Arc::clone(&f));
                    let some = disk(move || {
                        let mut buf = vec![0; PIECE];
                        share.read(&f, at, &mut buf).map(|n| {
                            buf.truncate(n);
                            buf
                        })
                    });
                    let some = some.await??;
                    if some.is_empty() {
                        break;
                    }
                    at += some.len() as u64;
                    let some = if text {
                        to_text(&some, &mut last)
                    } else {
                        some
                    };
                    to.write_all(&some).await.map_err(|_| Refusal::NoAnswer)?;
                    follow.at(at);
                }
                to.shutdown().await.map_err(|_| Refusal::NoAnswer)
            }
            What::Write(_, mut file) => {
                let (mut at, mut cr) = (0, false);
                let mut buf = vec![0; PIECE];
                loop {
                    let n = to.read(&mut buf).await.map_err(|_| Refusal::NoAnswer)?;
                    let mut some = match text {
                        true => from_text(&buf[..n], &mut cr),
                        false => buf[..n].to_vec(),
                    };
                    if n == 0 && std::mem::take(&mut cr) {
                        some.push(b'\r');
                    }
                    let len = some.len() as u64;
                    file = disk(move || file.write(at, &some).map(|()| file)).await??;
                    at += len;
                    follow.at(at);
                    if n == 0 {
                        break;
                    }
                }
                disk(move || file.place()).await?
            }
            What::List(_) => Ok(()),
        }
    }
    .await;
    follow.end(match &r {
        Ok(()) => State::Done,
        Err(e) => State::Failed(e.clone()),
    });
    r
}

/// Every line ends with CR LF. `last`: the byte before.
fn to_text(from: &[u8], last: &mut u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(from.len() + from.len() / 32);
    for &b in from {
        if b == b'\n' && *last != b'\r' {
            out.push(b'\r');
        }
        out.push(b);
        *last = b;
    }
    out
}

/// CR LF is one line end. `cr`: a CR waits for what follows it.
fn from_text(from: &[u8], cr: &mut bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(from.len() + 1);
    for &b in from {
        if std::mem::take(cr) && b != b'\n' {
            out.push(b'\r');
        }
        match b {
            b'\r' => *cr = true,
            b => out.push(b),
        }
    }
    out
}

#[cfg(test)]
mod tests;
