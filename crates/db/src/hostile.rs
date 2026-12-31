//! A made-up server that keeps the protocol until it is told not to.

use crate::fail::{Fail, Method};
use crate::pg::{Client, End, Limits, Login, SignIn};
use crate::session::{Event, Opener, Session, Setup, session};
use crate::tls::Tls;
use crate::tree::{Branch, Leaf, Relation};
use crate::wire::Stream;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use hmac::{Hmac, Mac};
use myxterm_tlstrust::{CertFailure, CertPin, Trust, sha256_fingerprint};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::sync::Notify;
use zeroize::Zeroizing;

const SECRET: &str = "correct horse";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Auth {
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
enum Rows {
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
}

type Seen = Vec<(u8, Vec<u8>)>;

#[derive(Clone)]
struct Play {
    auth: Auth,
    rows: Rows,
    read_only: &'static str,
    dates: &'static str,
    version: &'static str,
    system: Option<&'static str>,
    powers: &'static [&'static str],
    /// From this transaction on another server answers.
    other_from: usize,
    /// What the client sent, message by message.
    seen: Arc<Mutex<Seen>>,
    /// Somebody asked to stop.
    stopped: Arc<Notify>,
    cancels: Arc<AtomicUsize>,
    certificate: Option<Vec<u8>>,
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
            certificate: None,
        }
    }
}

fn msg(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut v = vec![tag];
    v.extend((body.len() as u32 + 4).to_be_bytes());
    v.extend(body);
    v
}

fn auth(code: i32, more: &[u8]) -> Vec<u8> {
    msg(b'R', &[&code.to_be_bytes(), more].concat())
}

fn setting(name: &str, value: &str) -> Vec<u8> {
    msg(b'S', format!("{name}\0{value}\0").as_bytes())
}

fn described(names: &[(&str, u32)]) -> Vec<u8> {
    let mut b = (names.len() as u16).to_be_bytes().to_vec();
    for (n, kind) in names {
        b.extend(n.as_bytes());
        b.extend([0; 7]);
        b.extend(kind.to_be_bytes());
        b.extend([0; 8]);
    }
    msg(b'T', &b)
}

fn row(cells: &[Option<&str>]) -> Vec<u8> {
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

fn done(tag: &str) -> Vec<u8> {
    msg(b'C', format!("{tag}\0").as_bytes())
}

fn error(severity: &str, code: &str, message: &str) -> Vec<u8> {
    msg(
        b'E',
        format!("SFEHLER\0V{severity}\0C{code}\0M{message}\0DKey (email)=(a@b.example)\0P8\0\0")
            .as_bytes(),
    )
}

fn hmac(key: &[u8], text: &[u8]) -> Vec<u8> {
    let mut m = Hmac::<Sha256>::new_from_slice(key).unwrap();
    m.update(text);
    m.finalize().into_bytes().to_vec()
}

struct Fake {
    s: Box<dyn Stream>,
    play: Play,
    begun: usize,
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
        let nonce = format!("{}SERVER", bare.split("r=").nth(1)?);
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

    async fn serve(mut self) -> Option<()> {
        let first = self.first().await?;
        if first.starts_with(&80_877_102u32.to_be_bytes()) {
            assert_eq!(first[4..], [0, 0, 0, 9, 1, 2, 3, 4]);
            self.play.cancels.fetch_add(1, Ordering::SeqCst);
            self.play.stopped.notify_one();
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
                    let kind = if self.ours(&sql).is_some() { 25 } else { 23 };
                    if self.play.rows == Rows::Nothing && kind == 23 {
                        self.say(&[msg(b'n', &[])]).await?;
                    } else {
                        let one = described(&[("id", kind), ("name", 25)]);
                        self.say(&[one]).await?;
                    }
                }
                b'E' => {
                    let nul = body.iter().position(|b| *b == 0)?;
                    let n = u32::from_be_bytes(body[nul + 1..nul + 5].try_into().unwrap()) as usize;
                    match self.ours(&sql) {
                        Some(rows) => {
                            let mut all: Vec<_> =
                                rows.iter().map(|(a, b)| row(&[Some(a), Some(b)])).collect();
                            all.push(done("SELECT"));
                            self.say(&all).await?;
                        }
                        None => self.rows(n, &mut sent).await?,
                    }
                }
                b'S' => self.say(&[msg(b'Z', b"T")]).await?,
                b'X' => return Some(()),
                _ => {}
            }
        }
    }

    fn ours(&self, sql: &str) -> Option<Vec<(&'static str, &'static str)>> {
        if sql.contains("rolsuper") {
            Some(self.play.powers.iter().map(|p| (*p, "")).collect())
        } else if sql.contains("pg_control_system") {
            Some(self.play.system.iter().map(|p| (*p, "")).collect())
        } else if sql.contains("FROM pg_class c") {
            Some(vec![("orders", "r"), ("odd", "?")])
        } else {
            None
        }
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

fn serve(play: &Play) -> DuplexStream {
    let (here, there) = tokio::io::duplex(1 << 16);
    let fake = Fake {
        s: Box::new(there),
        play: play.clone(),
        begun: 0,
    };
    tokio::spawn(fake.serve());
    here
}

fn block<F: Future>(f: F) -> F::Output {
    let rt = (tokio::runtime::Builder::new_current_thread())
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    rt.block_on(f)
}

async fn sign_in(play: &Play, password: Option<&str>) -> Result<Client, Fail> {
    let password = password.map(|p| Zeroizing::new(p.to_string()));
    let login = Login {
        user: "app",
        database: "orders",
        password: password.as_ref(),
    };
    Client::connect(Box::new(serve(play)), None, &login, &Limits::new(true)).await
}

async fn go(play: &Play) -> Client {
    sign_in(play, Some(SECRET)).await.unwrap()
}

/// Everything the client sent as one text.
fn sent(play: &Play) -> String {
    let all = play.seen.lock().unwrap();
    (all.iter())
        .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
        .collect()
}

#[test]
fn a_good_server_is_read() {
    block(async {
        let play = Play {
            rows: Rows::Some(2500),
            powers: &["superuser"],
            ..Play::default()
        };
        let limits = Limits::new(true);
        let mut c = go(&play).await;
        assert_eq!(c.sign_in, SignIn::Proven);
        assert_eq!(
            (c.version.as_str(), &c.powers[..]),
            ("17.2", &["superuser".to_string()][..])
        );
        assert_eq!(c.identity.system, play.system.map(String::from));
        assert_eq!(
            (c.identity.database.as_str(), c.identity.replica),
            ("orders", false)
        );
        let p = c.run("select * from t", &limits).await.unwrap();
        assert_eq!((p.rows.len(), &p.end), (1000, &End::More));
        assert!(
            p.rows[1][1].is_none() && p.rows[2][1].is_some(),
            "NULL and empty"
        );
        assert!(!p.other_format, "our own settings are no change");
        assert_eq!(p.columns.unwrap().len(), 2);
        assert_eq!(c.more(&limits).await.unwrap().rows.len(), 1000);
        let p = c.more(&limits).await.unwrap();
        assert_eq!((p.rows.len(), p.end), (500, End::All("SELECT 2500".into())));
        assert!(!c.is_held());
        assert!(matches!(c.more(&limits).await, Err(Fail::NotNow)));
        assert_eq!(c.run("select 2", &limits).await.unwrap().rows.len(), 1000);
        c.release().await.unwrap();
        // Each transaction that was begun was ended, and the limits stand in each.
        let s = sent(&play);
        assert_eq!(
            s.matches("BEGIN TRANSACTION READ ONLY").count(),
            s.matches("ROLLBACK").count()
        );
        assert_eq!(
            s.matches("BEGIN").count(),
            s.matches("SET LOCAL transaction_timeout = ").count()
        );
        assert!(!s.contains("SET SESSION") && !s.contains(SECRET));
    });
}

#[test]
fn the_password_leaves_only_as_a_proof() {
    block(async {
        for (auth, want) in [
            (Auth::Clear, Method::Clear),
            (Auth::Md5, Method::Md5),
            (Auth::Gss, Method::Other(7)),
            (Auth::Unknown, Method::Other(10)),
        ] {
            let play = Play {
                auth,
                ..Play::default()
            };
            let r = sign_in(&play, Some(SECRET)).await;
            assert!(matches!(&r, Err(Fail::Method(m)) if *m == want), "{auth:?}");
            tokio::task::yield_now().await;
            assert!(play.seen.lock().unwrap().is_empty(), "nothing was sent");
        }
        let play = Play::default();
        assert!(matches!(
            sign_in(&play, None).await,
            Err(Fail::PasswordWanted)
        ));
        assert!(play.seen.lock().unwrap().is_empty());
        match sign_in(&play, Some("wrong")).await {
            Err(Fail::Server(e)) => assert!(e.is_refused_login() && e.is_fatal()),
            _ => panic!("let in"),
        }
        let trust = Play {
            auth: Auth::Trust,
            ..Play::default()
        };
        assert_eq!(
            sign_in(&trust, None).await.unwrap().sign_in,
            SignIn::NotAsked
        );
    });
}

#[test]
fn nothing_is_asked_of_a_server_without_a_proof() {
    block(async {
        for auth in [Auth::Liar, Auth::Hasty] {
            let play = Play {
                auth,
                ..Play::default()
            };
            assert!(matches!(
                sign_in(&play, Some(SECRET)).await,
                Err(Fail::NotProven)
            ));
            tokio::task::yield_now().await;
            assert_eq!(
                play.seen.lock().unwrap().len(),
                2,
                "only the two of the sign-in"
            );
        }
        // The bound sign-in is offered where there is no TLS: somebody between ended it.
        let play = Play {
            auth: Auth::Plus,
            ..Play::default()
        };
        assert!(matches!(
            sign_in(&play, Some(SECRET)).await,
            Err(Fail::Between)
        ));
        assert!(play.seen.lock().unwrap().is_empty());
    });
}

#[test]
fn a_server_that_leaves_the_protocol_is_left() {
    block(async {
        for (rows, big) in [
            (Rows::TooMany, false),
            (Rows::Endless, false),
            (Rows::CopyOut, false),
            (Rows::CopyIn, false),
            (Rows::SignInAgain, false),
            (Rows::Early, false),
            (Rows::Giant, true),
            (Rows::Notices(100_001), true),
        ] {
            let play = Play {
                rows,
                ..Play::default()
            };
            let mut c = go(&play).await;
            let limits = Limits::new(false);
            match c.run("select 1", &limits).await {
                Err(Fail::TooBig) => assert!(big, "{rows:?}"),
                Err(Fail::Protocol(_)) => assert!(!big, "{rows:?}"),
                _ => panic!("{rows:?}"),
            }
            assert!(c.is_dead());
            let before = play.seen.lock().unwrap().len();
            assert!(matches!(
                c.run("select 1", &limits).await,
                Err(Fail::NotNow)
            ));
            tokio::task::yield_now().await;
            assert_eq!(
                play.seen.lock().unwrap().len(),
                before,
                "nothing goes there any more"
            );
        }
    });
}

#[test]
fn an_error_ends_the_statement_only() {
    block(async {
        let play = Play {
            rows: Rows::Error,
            ..Play::default()
        };
        let limits = Limits::new(false);
        let mut c = go(&play).await;
        for _ in 0..2 {
            match c.run("select 1/0", &limits).await {
                Err(Fail::Server(e)) => {
                    assert_eq!(
                        (e.code.as_str(), e.severity.as_str(), e.position),
                        ("22012", "ERROR", Some(8))
                    );
                    // Data of the table doesn't get into a log.
                    let shown = format!("{:?}", Fail::Server(e));
                    assert!(
                        shown.contains("22012")
                            && !shown.contains("a@b")
                            && !shown.contains("division")
                    );
                }
                _ => panic!("no error"),
            }
        }
        let play = Play {
            rows: Rows::Fatal,
            ..Play::default()
        };
        let mut c = go(&play).await;
        assert!(c.run("select 1", &limits).await.is_err() && c.is_dead());
    });
}

#[test]
fn the_state_is_asked_before_each_statement() {
    block(async {
        let bad = [
            Play {
                read_only: "off",
                ..Play::default()
            },
            Play {
                dates: "SQL, DMY",
                ..Play::default()
            },
            Play {
                version: "9.6.24",
                ..Play::default()
            },
        ];
        for play in bad {
            assert!(sign_in(&play, Some(SECRET)).await.is_err());
        }
        // The sign-in takes three transactions; the second statement meets another server.
        let play = Play {
            other_from: 5,
            ..Play::default()
        };
        let mut c = go(&play).await;
        let limits = Limits::new(true);
        assert!(c.run("select 1", &limits).await.is_ok());
        assert!(matches!(
            c.run("select 'second'", &limits).await,
            Err(Fail::Changed)
        ));
        assert!(c.is_dead() && !sent(&play).contains("second"));
    });
}

#[test]
fn what_isnt_run_isnt_sent() {
    block(async {
        let play = Play::default();
        let mut c = go(&play).await;
        let before = play.seen.lock().unwrap().len();
        for s in ["/**/copy t to program 'x'", "commit", "--"] {
            let r = c.run(s, &Limits::new(true)).await;
            assert!(matches!(r, Err(Fail::Refused(_))) && !c.is_dead());
        }
        assert_eq!(play.seen.lock().unwrap().len(), before);
    });
}

#[test]
fn asides_are_kept_within_limits_and_shown() {
    block(async {
        let limits = Limits::new(false);
        let play = Play {
            rows: Rows::Notices(150),
            ..Play::default()
        };
        let p = go(&play).await.run("select f()", &limits).await.unwrap();
        assert_eq!((p.notices.len(), p.more_notices), (100, 50));
        assert_eq!(p.notices[7].severity, "NOTICE");
        assert_eq!(p.notices[7].message, "number 7");
        let play = Play {
            rows: Rows::Dates,
            ..Play::default()
        };
        assert!(
            go(&play)
                .await
                .run("select f()", &limits)
                .await
                .unwrap()
                .other_format
        );
        let play = Play {
            rows: Rows::Nothing,
            ..Play::default()
        };
        let p = go(&play).await.run("set x = 1", &limits).await.unwrap();
        assert!(p.columns.is_none() && p.end == End::All("SET".into()));
    });
}

#[test]
fn a_result_ends_at_its_memory() {
    block(async {
        let play = Play {
            rows: Rows::Large(60),
            ..Play::default()
        };
        let limits = Limits {
            bytes: 1 << 20,
            ..Limits::new(false)
        };
        let mut c = go(&play).await;
        let p = c.run("select 1", &limits).await.unwrap();
        assert!(p.rows.len() < 1000, "{}", p.rows.len());
        assert!(p.rows.last().unwrap()[1].as_ref().unwrap().is_cut());
        let limits = Limits {
            rows: 1500,
            ..Limits::new(false)
        };
        let play = Play {
            rows: Rows::Some(9999),
            ..Play::default()
        };
        let mut c = go(&play).await;
        c.run("select 1", &limits).await.unwrap();
        let p = c.more(&limits).await.unwrap();
        assert_eq!((p.rows.len(), p.end), (500, End::Limit));
        assert!(!c.is_held());
    });
}

fn setup(play: &Play) -> Setup {
    let play = play.clone();
    let open: Opener = Arc::new(move || {
        let s: Box<dyn Stream> = Box::new(serve(&play));
        Box::pin(async move { Ok(s) })
    });
    Setup {
        open,
        tls: None,
        user: "app".into(),
        database: "orders".into(),
        password: Some(Zeroizing::new(SECRET.into())),
        limits: Limits::new(true),
        expected: None,
    }
}

async fn started(setup: Setup) -> (Session, tokio::sync::mpsc::Receiver<Event>) {
    let (s, mut events, task) = session(setup);
    tokio::spawn(task);
    assert!(matches!(events.recv().await, Some(Event::SignedIn(_))));
    (s, events)
}

#[test]
fn an_open_result_is_closed_after_its_time() {
    block(async {
        let play = Play {
            rows: Rows::Some(5000),
            ..Play::default()
        };
        let (s, mut events) = started(setup(&play)).await;
        let begin = tokio::time::Instant::now();
        assert!(s.run(1, "select 1".into(), false));
        assert!(matches!(
            events.recv().await,
            Some(Event::Page { run: 1, .. })
        ));
        // A next page doesn't make the time longer.
        tokio::time::sleep(Duration::from_secs(20)).await;
        s.more(1);
        assert!(matches!(
            events.recv().await,
            Some(Event::Page { run: 1, .. })
        ));
        assert!(matches!(
            events.recv().await,
            Some(Event::Released { run: 1 })
        ));
        let took = begin.elapsed().as_secs();
        assert!((30..32).contains(&took), "{took}");
        let s_ = sent(&play);
        assert_eq!(
            s_.matches("BEGIN").count(),
            s_.matches("ROLLBACK").count(),
            "nothing is open"
        );
        s.more(1);
        assert!(matches!(
            events.recv().await,
            Some(Event::Failed {
                run: 1,
                why: Fail::NotNow
            })
        ));
        // The tree takes the connection from an open result.
        s.run(2, "select 1".into(), false);
        assert!(matches!(
            events.recv().await,
            Some(Event::Page { run: 2, .. })
        ));
        let find = String::new();
        s.tree(Branch::Relations {
            schema: "x';--".into(),
            find,
        });
        assert!(matches!(
            events.recv().await,
            Some(Event::Released { run: 2 })
        ));
        match events.recv().await {
            Some(Event::Tree { leaves: Ok(l), .. }) => {
                assert!(
                    l.leaves.is_empty() && !l.more,
                    "a row without the third value is left out"
                );
            }
            _ => panic!("no tree"),
        }
        let _ = (Relation::Table, |l: Leaf| l);
    });
}

#[test]
fn a_running_statement_is_stopped_over_a_second_stream() {
    block(async {
        let play = Play {
            rows: Rows::Hang,
            ..Play::default()
        };
        let (s, mut events) = started(setup(&play)).await;
        s.run(7, "select pg_sleep(100)".into(), false);
        tokio::time::sleep(Duration::from_secs(1)).await;
        s.cancel();
        let mut why = None;
        while why.is_none() {
            match events.recv().await {
                Some(Event::CancelSent { run: 7, sent }) => assert!(sent),
                Some(Event::Failed { run: 7, why: w }) => why = Some(w),
                _ => panic!("another event"),
            }
        }
        assert!(matches!(why, Some(Fail::Server(e)) if e.is_cancelled()));
        assert_eq!(play.cancels.load(Ordering::SeqCst), 1);
        // The next statement isn't stopped by the old wish.
        s.run(8, "select pg_sleep(100)".into(), false);
        // No answer at all: our clock ends it, and the server may still run it.
        match events.recv().await {
            Some(Event::Ended {
                why: Some(Fail::Timeout),
                running: Some(8),
            }) => {}
            _ => panic!("no end"),
        }
        assert!(events.recv().await.is_none());
        assert!(!s.run(9, "select 1".into(), false));
    });
}

#[test]
fn a_closed_tab_stops_its_statement() {
    block(async {
        let play = Play {
            rows: Rows::Hang,
            ..Play::default()
        };
        let (s, events) = started(setup(&play)).await;
        s.run(1, "select pg_sleep(100)".into(), false);
        tokio::time::sleep(Duration::from_secs(1)).await;
        drop((s, events));
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(play.cancels.load(Ordering::SeqCst), 1);
    });
}

#[test]
fn another_server_under_the_saved_name_is_told_apart() {
    block(async {
        let play = Play::default();
        let expected = Some("7000000000000000002".to_string());
        let (s, mut events, task) = session(Setup {
            expected,
            ..setup(&play)
        });
        tokio::spawn(task);
        assert!(matches!(events.recv().await, Some(Event::OtherServer(_))));
        assert!(events.recv().await.is_none());
        assert!(!s.run(1, "select 1".into(), false));
        assert!(!sent(&play).contains("select 1"));
        // An account that may not read the number: nothing to compare.
        let play = Play {
            system: None,
            ..Play::default()
        };
        let expected = Some("7".to_string());
        started(Setup {
            expected,
            ..setup(&play)
        })
        .await;
    });
}

/// A server with TLS: answers to the wish for it with `answer`, then with `cert`.
fn with_tls(play: &Play, answer: &'static [u8]) -> (DuplexStream, Vec<u8>) {
    let made = rcgen::generate_simple_self_signed(vec!["db.example".into()]).unwrap();
    let cert = made.cert.der().to_vec();
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(made.signing_key.serialize_der().into());
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key)
        .unwrap();
    let play = Play {
        certificate: Some(cert.clone()),
        ..play.clone()
    };
    let (here, mut there) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        let mut b = [0; 8];
        there.read_exact(&mut b).await.ok()?;
        assert_eq!(b[4..], 80_877_103u32.to_be_bytes());
        there.write_all(answer).await.ok()?;
        if answer != b"S" {
            // Whatever still comes from the client is seen.
            let mut rest = Vec::new();
            there.read_to_end(&mut rest).await.ok()?;
            play.seen.lock().unwrap().push((0, rest));
            return None;
        }
        let s = tokio_rustls::TlsAcceptor::from(Arc::new(config))
            .accept(there)
            .await
            .ok()?;
        let fake = Fake {
            s: Box::new(s),
            play,
            begun: 0,
        };
        fake.serve().await
    });
    (here, cert)
}

async fn over_tls(play: &Play, answer: &'static [u8], pin: bool) -> Result<Client, Fail> {
    let (s, cert) = with_tls(play, answer);
    let other = rcgen::generate_simple_self_signed(vec!["ca.example".into()]).unwrap();
    let tls = Tls {
        host: "db.example".into(),
        // An authority that has nothing to do with it.
        trust: Trust::Roots(vec![other.cert.der().clone()]),
        pin: pin.then(|| CertPin(sha256_fingerprint(&cert))),
    };
    let password = Zeroizing::new(SECRET.to_string());
    let login = Login {
        user: "app",
        database: "orders",
        password: Some(&password),
    };
    Client::connect(Box::new(s), Some(&tls), &login, &Limits::new(true)).await
}

#[test]
fn the_sign_in_is_bound_to_the_certificate() {
    block(async {
        let play = Play {
            auth: Auth::Plus,
            ..Play::default()
        };
        let c = over_tls(&play, b"S", true).await.unwrap();
        assert_eq!(c.sign_in, SignIn::Bound);
        assert!(c.certificate.is_some());
        // Not offered: the client says that it could have, for the server to compare.
        let play = Play::default();
        let c = over_tls(&play, b"S", true).await.unwrap();
        assert_eq!(c.sign_in, SignIn::Proven);
        let first = play.seen.lock().unwrap()[0].1.clone();
        assert!(String::from_utf8_lossy(&first).contains("y,,n=,r="));
    });
}

#[test]
fn without_a_trusted_certificate_nothing_is_said() {
    block(async {
        let play = Play::default();
        match over_tls(&play, b"S", false).await {
            Err(Fail::Certificate(c)) => assert!(matches!(*c, CertFailure::Untrusted(_))),
            _ => panic!("trusted"),
        }
        assert!(play.seen.lock().unwrap().is_empty());
        for (answer, want) in [
            (&b"N"[..], "NoTls"),
            (b"E\0\0\0\x05\0", "NoTls"),
            (b"SR\0\0\0\x08\0\0\0\0", "Planted"),
            (b"X", "Protocol"),
        ] {
            let play = Play::default();
            let e = over_tls(&play, answer, true).await.err().unwrap();
            assert!(format!("{e:?}").starts_with(want), "{answer:?}: {e:?}");
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert_eq!(
                play.seen.lock().unwrap()[..],
                [(0, vec![])],
                "nothing after it"
            );
        }
    });
}

/// All that a server says in a whole session, whatever it is asked.
fn recorded() -> Vec<u8> {
    let begin = || {
        let cells = [
            "on",
            "30s",
            "UTF8",
            "ISO, MDY",
            "postgres",
            "3",
            "hex",
            "app",
            "app",
            "orders",
            "10.0.0.5",
            "5432",
            "2026-12-31 10:00:00+00",
            "f",
        ];
        [
            done("BEGIN"),
            setting("DateStyle", "ISO, DMY"),
            described(&["x"; 14].map(|n| (n, 25u32))),
            row(&cells.map(Some)),
            msg(b'Z', b"T"),
        ]
        .concat()
    };
    let end = || [done("ROLLBACK"), msg(b'Z', b"I")].concat();
    let query = |rows: &[Vec<u8>]| {
        [
            begin(),
            msg(b'1', &[]),
            msg(b'2', &[]),
            described(&[("id", 23), ("name", 25)]),
            rows.concat(),
            done("SELECT"),
            msg(b'Z', b"T"),
            end(),
        ]
        .concat()
    };
    [
        auth(0, &[]),
        setting("server_version", "17.2"),
        msg(b'K', &[0, 0, 0, 9, 1, 2, 3, 4]),
        msg(b'Z', b"I"),
        begin(),
        end(),
        query(&[row(&[Some("superuser"), None])]),
        query(&[row(&[Some("7000000000000000001"), None])]),
        query(&[
            msg(b'N', b"SNOTICE\0Mhello\0\0"),
            row(&[Some("1"), Some("a")]),
            row(&[None, Some("")]),
        ]),
    ]
    .concat()
}

/// Changed bytes, left-out and doubled pieces, a cut end: the client says what is wrong, takes little memory and never
/// panics. `MYX_DB_FUZZ=<rounds>` for a long run.
#[test]
fn no_answer_brings_the_client_down() {
    let good = recorded();
    let rounds = std::env::var("MYX_DB_FUZZ")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(4000u64);
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move |n: usize| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x % n as u64) as usize
    };
    let (mut fine, mut wrong) = (0, 0);
    block(async {
        for round in 0..rounds {
            let mut b = good.clone();
            for _ in 0..if round == 0 { 0 } else { 1 + next(4) } {
                let i = next(b.len());
                match next(6) {
                    0 => b[i] = next(256) as u8,
                    1 => b[i] ^= 1 << next(8),
                    2 => b[i] = [0, 1, 0x7f, 0x80, 0xff][next(5)],
                    3 => drop(b.drain(i..(i + 1 + next(40)).min(b.len()))),
                    4 => {
                        let piece = b[i..(i + 1 + next(60)).min(b.len())].to_vec();
                        let at = next(b.len());
                        b.splice(at..at, piece);
                    }
                    _ => b.truncate(i.max(1)),
                }
                if b.is_empty() {
                    b.push(0);
                }
            }
            let (here, mut there) = tokio::io::duplex(1 << 20);
            there.write_all(&b).await.unwrap();
            let (mut read, mut write) = tokio::io::split(there);
            write.shutdown().await.unwrap();
            // Takes what the client sends.
            tokio::spawn(async move { tokio::io::copy(&mut read, &mut tokio::io::sink()).await });
            let login = Login {
                user: "app",
                database: "orders",
                password: None,
            };
            let limits = Limits::new(false);
            let all = async {
                let mut c = Client::connect(Box::new(here), None, &login, &limits).await?;
                c.run("select 1", &limits).await
            };
            match tokio::time::timeout(Duration::from_secs(60), all).await {
                Ok(Ok(p)) => {
                    assert!(p.rows.len() <= 1000);
                    fine += 1;
                }
                Ok(Err(_)) => wrong += 1,
                Err(_) => panic!("round {round} waits for ever"),
            }
            assert!(round > 0 || fine == 1, "the recorded session is good");
        }
    });
    assert!(
        fine > 0 && wrong > rounds as usize / 4,
        "{fine} fine, {wrong} wrong"
    );
}
