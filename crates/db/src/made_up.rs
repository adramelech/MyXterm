//! A made-up server that keeps the protocol until it is told not to: for the tests here and of the tab. Never in a shipped
//! build.

use crate::wire::Stream;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::sync::Notify;

pub const SECRET: &str = "correct horse";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Auth {
    Trust,
    Scram,
    /// Offers the bound sign-in, too.
    Plus,
    /// Its proof is wrong.
    Liar,
    /// Says "you are in" instead of a proof.
    Hasty,
    Clear,
    Md5,
    Gss,
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Rows {
    Some(usize),
    Endless,
    TooMany,
    CopyOut,
    CopyIn,
    /// One row that says it has 1 GB.
    Giant,
    Notices(usize),
    Error,
    Fatal,
    Hang,
    /// Changes how dates look in the middle.
    Dates,
    SignInAgain,
    Early,
    Nothing,
    /// Large cells, each this many KB.
    Large(usize),
    /// So many rows, one every twenty seconds.
    Slow(usize),
    /// The transaction is over after the statement, and nobody asked for that.
    Ends,
}

pub type Seen = Vec<(u8, Vec<u8>)>;

#[derive(Clone)]
pub struct Play {
    pub auth: Auth,
    pub rows: Rows,
    pub read_only: &'static str,
    pub dates: &'static str,
    pub version: &'static str,
    pub system: Option<&'static str>,
    pub powers: &'static [&'static str],
    /// From this transaction on another server answers.
    pub other_from: usize,
    /// What the client sent, message by message.
    pub seen: Arc<Mutex<Seen>>,
    /// Somebody asked to stop.
    pub stopped: Arc<Notify>,
    pub cancels: Arc<AtomicUsize>,
    /// So many wishes to stop do nothing.
    pub deaf: usize,
    pub certificate: Option<Vec<u8>>,
}

impl Default for Play {
    fn default() -> Play {
        Play {
            auth: Auth::Scram,
            rows: Rows::Some(3),
            read_only: "on",
            dates: "ISO, MDY",
            version: "17.2",
            system: Some("7000000000000000001"),
            powers: &[],
            other_from: usize::MAX,
            seen: Arc::default(),
            stopped: Arc::default(),
            cancels: Arc::default(),
            deaf: 0,
            certificate: None,
        }
    }
}

pub fn msg(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut v = vec![tag];
    v.extend((body.len() as u32 + 4).to_be_bytes());
    v.extend(body);
    v
}

pub fn auth(code: i32, more: &[u8]) -> Vec<u8> {
    msg(b'R', &[&code.to_be_bytes(), more].concat())
}

pub fn setting(name: &str, value: &str) -> Vec<u8> {
    msg(b'S', format!("{name}\0{value}\0").as_bytes())
}

pub fn described(names: &[(&str, u32)]) -> Vec<u8> {
    let mut b = (names.len() as u16).to_be_bytes().to_vec();
    for (n, kind) in names {
        b.extend(n.as_bytes());
        b.extend([0; 7]);
        b.extend(kind.to_be_bytes());
        b.extend([0; 8]);
    }
    msg(b'T', &b)
}

pub fn row(cells: &[Option<&str>]) -> Vec<u8> {
    let mut b = (cells.len() as u16).to_be_bytes().to_vec();
    for c in cells {
        match c {
            None => b.extend((-1i32).to_be_bytes()),
            Some(c) => {
                b.extend((c.len() as i32).to_be_bytes());
                b.extend(c.as_bytes());
            }
        }
    }
    msg(b'D', &b)
}

pub fn done(tag: &str) -> Vec<u8> {
    msg(b'C', format!("{tag}\0").as_bytes())
}

pub fn error(severity: &str, code: &str, message: &str) -> Vec<u8> {
    msg(
        b'E',
        format!("SFEHLER\0V{severity}\0C{code}\0M{message}\0DKey (email)=(a@b.example)\0P8\0\0")
            .as_bytes(),
    )
}

pub fn hmac(key: &[u8], text: &[u8]) -> Vec<u8> {
    let mut m = Hmac::<Sha256>::new_from_slice(key).unwrap();
    m.update(text);
    m.finalize().into_bytes().to_vec()
}

pub(crate) struct Fake {
    pub(crate) s: Box<dyn Stream>,
    pub(crate) play: Play,
    pub(crate) begun: usize,
}

impl Fake {
    async fn read(&mut self, n: usize) -> Option<Vec<u8>> {
        let mut b = vec![0; n];
        self.s.read_exact(&mut b).await.ok()?;
        Some(b)
    }
    async fn first(&mut self) -> Option<Vec<u8>> {
        let n = u32::from_be_bytes(self.read(4).await?.try_into().unwrap());
        self.read(n as usize - 4).await
    }
    async fn message(&mut self) -> Option<(u8, Vec<u8>)> {
        let tag = self.read(1).await?[0];
        let m = (tag, self.first().await?);
        self.play.seen.lock().unwrap().push(m.clone());
        Some(m)
    }
    async fn say(&mut self, parts: &[Vec<u8>]) -> Option<()> {
        self.s.write_all(&parts.concat()).await.ok()
    }

    async fn scram(&mut self) -> Option<()> {
        let offers: &[u8] = match self.play.auth {
            Auth::Plus => b"SCRAM-SHA-256-PLUS\0SCRAM-SHA-256\0\0",
            _ => b"SCRAM-SHA-256\0\0",
        };
        self.say(&[auth(10, offers)]).await?;
        let (_, first) = self.message().await?;
        let nul = first.iter().position(|b| *b == 0)?;
        let bound = &first[..nul] == b"SCRAM-SHA-256-PLUS";
        let first = String::from_utf8(first[nul + 5..].to_vec()).ok()?;
        let header = first.split("n=").next()?.to_string();
        let bare = &first[header.len()..];
        // Up to its end: "r=" can be in the random part, too.
        let nonce = format!("{}SERVER", bare.split_once("r=")?.1);
        let salt = b"0123456789abcdef";
        let hello = format!("r={nonce},s={},i=4096", B64.encode(salt));
        self.say(&[auth(11, hello.as_bytes())]).await?;
        let (_, last) = self.message().await?;
        let last = String::from_utf8(last).ok()?;
        let (without, proof) = last.split_once(",p=")?;
        // What it is bound to must be what this server is.
        let mut binding = header.into_bytes();
        if bound {
            binding.extend(Sha256::digest(self.play.certificate.as_ref()?));
        }
        if !without.starts_with(&format!("c={},", B64.encode(binding))) {
            self.say(&[error("FATAL", "28000", "binding")]).await?;
            return None;
        }
        let mut u = hmac(SECRET.as_bytes(), &[&salt[..], &[0, 0, 0, 1]].concat());
        let mut salted = u.clone();
        for _ in 1..4096 {
            u = hmac(SECRET.as_bytes(), &u);
            salted.iter_mut().zip(&u).for_each(|(a, b)| *a ^= b);
        }
        let all = format!("{bare},{hello},{without}");
        let key = hmac(&salted, b"Client Key");
        let want = hmac(&Sha256::digest(&key), all.as_bytes());
        let want: Vec<u8> = key.iter().zip(want).map(|(a, b)| a ^ b).collect();
        if B64.decode(proof).ok()? != want {
            self.say(&[error("FATAL", "28P01", "password")]).await?;
            return None;
        }
        let mut mine = hmac(&hmac(&salted, b"Server Key"), all.as_bytes());
        match self.play.auth {
            Auth::Liar => mine[0] ^= 1,
            Auth::Hasty => {
                self.say(&[auth(0, &[])]).await?;
                return Some(());
            }
            _ => {}
        }
        let v = format!("v={}", B64.encode(mine));
        self.say(&[auth(12, v.as_bytes()), auth(0, &[])]).await
    }

    pub(crate) async fn serve(mut self) -> Option<()> {
        let first = self.first().await?;
        if first.starts_with(&80_877_102u32.to_be_bytes()) {
            assert_eq!(first[4..], [0, 0, 0, 9, 1, 2, 3, 4]);
            if self.play.cancels.fetch_add(1, Ordering::SeqCst) >= self.play.deaf {
                self.play.stopped.notify_one();
            }
            return Some(());
        }
        match self.play.auth {
            Auth::Trust => self.say(&[auth(0, &[])]).await?,
            Auth::Clear => self.say(&[auth(3, &[])]).await?,
            Auth::Md5 => self.say(&[auth(5, &[1, 2, 3, 4])]).await?,
            Auth::Gss => self.say(&[auth(7, &[])]).await?,
            Auth::Unknown => self.say(&[auth(10, b"OAUTHBEARER\0\0")]).await?,
            Auth::Scram | Auth::Plus | Auth::Liar | Auth::Hasty => self.scram().await?,
        }
        self.say(&[
            setting("server_version", self.play.version),
            setting("DateStyle", "German, DMY"),
            msg(b'K', &[0, 0, 0, 9, 1, 2, 3, 4]),
            msg(b'Z', b"I"),
        ])
        .await?;
        let mut sql = String::new();
        let mut sent = 0;
        loop {
            let (tag, body) = self.message().await?;
            match tag {
                b'Q' if body.starts_with(b"BEGIN") => {
                    self.begun += 1;
                    let port = match self.begun >= self.play.other_from {
                        true => "5433",
                        false => "5432",
                    };
                    let names = ["x"; 14].map(|n| (n, 25u32));
                    let cells = [
                        self.play.read_only,
                        "30s",
                        "UTF8",
                        self.play.dates,
                        "postgres",
                        "3",
                        "hex",
                        "app",
                        "app",
                        "orders",
                        "10.0.0.5",
                        port,
                        "2026-12-31 10:00:00+00",
                        "f",
                    ];
                    self.say(&[
                        done("BEGIN"),
                        setting("DateStyle", "ISO, DMY"),
                        done("SET"),
                        described(&names),
                        row(&cells.map(Some)),
                        done("SELECT 1"),
                        msg(b'Z', b"T"),
                    ])
                    .await?;
                }
                b'Q' => {
                    self.say(&[
                        setting("DateStyle", "German, DMY"),
                        done("ROLLBACK"),
                        msg(b'Z', b"I"),
                    ])
                    .await?;
                }
                b'P' => {
                    sql = String::from_utf8_lossy(&body).into_owned();
                    sent = 0;
                    self.say(&[msg(b'1', &[])]).await?;
                }
                b'B' => self.say(&[msg(b'2', &[])]).await?,
                b'D' => {
                    let described = match self.ours(&sql) {
                        Some(r) => described(&vec![("x", 25); r.first().map_or(1, Vec::len)]),
                        None if self.play.rows == Rows::Nothing => msg(b'n', &[]),
                        None => described(&[("id", 23), ("name", 25)]),
                    };
                    self.say(&[described]).await?;
                }
                b'E' => {
                    let nul = body.iter().position(|b| *b == 0)?;
                    let n = u32::from_be_bytes(body[nul + 1..nul + 5].try_into().unwrap()) as usize;
                    match self.ours(&sql) {
                        Some(rows) => {
                            let cells = |r: &Vec<&'static str>| {
                                row(&r.iter().map(|c| Some(*c)).collect::<Vec<_>>())
                            };
                            let mut all: Vec<_> = rows.iter().map(cells).collect();
                            all.push(done("SELECT"));
                            self.say(&all).await?;
                        }
                        None => self.rows(n, &mut sent).await?,
                    }
                }
                b'S' => {
                    let over = self.play.rows == Rows::Ends && self.ours(&sql).is_none();
                    let state = if over { b"I" } else { b"T" };
                    self.say(&[msg(b'Z', state)]).await?
                }
                b'X' => return Some(()),
                _ => {}
            }
        }
    }

    /// The answer to one of the client's own questions.
    fn ours(&self, sql: &str) -> Option<Vec<Vec<&'static str>>> {
        let one = |v: &[&'static str]| v.iter().map(|p| vec![*p]).collect();
        Some(if sql.contains("rolsuper") {
            one(self.play.powers)
        } else if sql.contains("pg_control_system") {
            self.play.system.iter().map(|p| vec![*p]).collect()
        } else if sql.contains("FROM pg_class c") {
            vec![vec!["orders", "r", "120"], vec!["recent", "v", "-1"]]
        } else if sql.contains("FROM pg_attribute") {
            vec![
                vec!["id", "integer", "t", "t"],
                vec!["name", "character varying(40)", "f", "f"],
            ]
        } else if sql.contains("FROM pg_index i") {
            vec![vec!["orders_pkey", "CREATE UNIQUE INDEX \u{2026}"]]
        } else if sql.contains("FROM pg_namespace") {
            vec![vec!["public", "f"], vec!["pg_catalog", "t"]]
        } else {
            return None;
        })
    }

    async fn rows(&mut self, n: usize, sent: &mut usize) -> Option<()> {
        let one = |i: usize| row(&[Some(&i.to_string()), (i != 1).then_some("")]);
        match self.play.rows {
            Rows::Some(all) => {
                let now = n.min(all - *sent);
                let mut v: Vec<_> = (*sent..*sent + now).map(one).collect();
                *sent += now;
                v.push(match *sent < all || now == n {
                    true => msg(b's', &[]),
                    false => done(&format!("SELECT {all}")),
                });
                self.say(&v).await
            }
            Rows::Endless => loop {
                self.say(&[one(0)]).await?;
            },
            Rows::TooMany => {
                let v: Vec<_> = (0..=n).map(one).collect();
                self.say(&v).await
            }
            Rows::CopyOut => self.say(&[msg(b'H', &[0, 0, 0])]).await,
            Rows::CopyIn => self.say(&[msg(b'G', &[0, 0, 0])]).await,
            Rows::Giant => {
                let mut v = vec![b'D'];
                v.extend((1u32 << 30).to_be_bytes());
                self.say(&[v]).await
            }
            Rows::Notices(k) => {
                for i in 0..k {
                    let m = format!("SHINWEIS\0VNOTICE\0C00000\0Mnumber {i}\0\0");
                    self.say(&[msg(b'N', m.as_bytes())]).await?;
                }
                self.say(&[done("SELECT 0")]).await
            }
            Rows::Error => {
                self.say(&[one(0), error("ERROR", "22012", "division by zero")])
                    .await
            }
            Rows::Fatal => {
                self.say(&[error("FATAL", "57P01", "shutdown")]).await?;
                None
            }
            Rows::Hang => {
                self.play.stopped.notified().await;
                self.say(&[error("ERROR", "57014", "canceled")]).await
            }
            Rows::Dates => {
                let v = [one(0), setting("DateStyle", "SQL, MDY"), done("SELECT 1")];
                self.say(&v).await
            }
            Rows::SignInAgain => self.say(&[auth(3, &[])]).await,
            Rows::Early => self.say(&[one(0), msg(b's', &[])]).await,
            Rows::Nothing => self.say(&[done("SET")]).await,
            Rows::Ends => self.say(&[done("PREPARE TRANSACTION")]).await,
            Rows::Slow(all) => {
                for _ in 0..n.min(all) {
                    tokio::time::sleep(std::time::Duration::from_secs(20)).await;
                    self.say(&[one(0)]).await?;
                }
                self.say(&[match all < n {
                    true => done("SELECT"),
                    false => msg(b's', &[]),
                }])
                .await
            }
            Rows::Large(kb) => {
                let big = "x".repeat(kb * 1024);
                for _ in 0..n {
                    self.say(&[row(&[Some("1"), Some(&big)])]).await?;
                }
                self.say(&[msg(b's', &[])]).await
            }
        }
    }
}

pub fn serve(play: &Play) -> DuplexStream {
    let (here, there) = tokio::io::duplex(1 << 16);
    let fake = Fake {
        s: Box::new(there),
        play: play.clone(),
        begun: 0,
    };
    tokio::spawn(fake.serve());
    here
}
