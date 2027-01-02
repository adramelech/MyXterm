//! The client against [`crate::made_up`], a server that does what it shouldn't.

use crate::fail::{Fail, Method};
use crate::made_up::*;
use crate::pg::{Client, End, Limits, Login, SignIn};
use crate::session::{Event, Opener, Session, Setup, session};
use crate::tls::Tls;
use crate::tree::{Branch, Leaf, Relation};
use crate::wire::Stream;
use myxterm_tlstrust::{CertFailure, CertPin, Trust, sha256_fingerprint};
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use zeroize::Zeroizing;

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
            powers: &["pg_signal_backend", "superuser"],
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
                let of = |name: &str, kind, rows| Leaf::Relation {
                    name: name.into(),
                    kind,
                    rows,
                };
                let want = [
                    of("orders", Relation::Table, Some(120)),
                    of("recent", Relation::View, None),
                ];
                assert!(l.leaves == want && !l.more);
            }
            _ => panic!("no tree"),
        }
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
        s.cancel(7);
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

/// Pressed before the task came to it: it isn't sent, and the connection goes on.
#[test]
fn a_statement_stopped_at_once_is_never_sent() {
    block(async {
        let play = Play::default();
        let (s, mut events) = started(setup(&play)).await;
        s.run(1, "select 1".into(), false);
        s.cancel(1);
        assert!(matches!(
            events.recv().await,
            Some(Event::Failed {
                run: 1,
                why: Fail::Stopped
            })
        ));
        assert_eq!(play.cancels.load(Ordering::SeqCst), 0);
        s.run(2, "select 1".into(), false);
        assert!(matches!(
            events.recv().await,
            Some(Event::Page { run: 2, .. })
        ));
    });
}

/// The first wish was there before the statement and did nothing: it is sent again, and the tab is told once.
#[test]
fn a_wish_to_stop_that_came_too_early_is_repeated() {
    block(async {
        let play = Play {
            rows: Rows::Hang,
            deaf: 1,
            ..Play::default()
        };
        let (s, mut events) = started(setup(&play)).await;
        s.run(1, "select pg_sleep(100)".into(), false);
        tokio::time::sleep(Duration::from_secs(1)).await;
        s.cancel(1);
        assert!(matches!(
            events.recv().await,
            Some(Event::CancelSent { run: 1, sent: true })
        ));
        assert!(matches!(
            events.recv().await,
            Some(Event::Failed { run: 1, why: Fail::Server(e) }) if e.is_cancelled()
        ));
        assert_eq!(play.cancels.load(Ordering::SeqCst), 2);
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
        // One whose number can't be read any more isn't taken for the same.
        let play = Play {
            system: None,
            ..Play::default()
        };
        let (_s, mut events, task) = session(Setup {
            expected: Some("7".to_string()),
            ..setup(&play)
        });
        tokio::spawn(task);
        assert!(matches!(events.recv().await, Some(Event::OtherServer(_))));
        // Never known: nothing to compare.
        started(setup(&play)).await;
    });
}

#[test]
fn a_statement_that_ends_the_transaction_is_never_called_undone() {
    block(async {
        let play = Play {
            rows: Rows::Ends,
            ..Play::default()
        };
        let (s, mut events) = started(setup(&play)).await;
        s.run(1, "select 1".into(), false);
        assert!(matches!(
            events.recv().await,
            Some(Event::Ended {
                why: Some(Fail::Escaped),
                running: None
            })
        ));
        // Locks of the session are given back with each transaction, in the same message.
        let ends = |s: &str| {
            s.matches("ROLLBACK; SELECT pg_catalog.pg_advisory_unlock_all()")
                .count()
        };
        let seen = sent(&play);
        assert!(ends(&seen) > 0 && ends(&seen) == seen.matches("ROLLBACK").count());
    });
}

#[test]
fn a_slow_answer_is_waited_for_and_silence_isnt() {
    block(async {
        let slow = |n| Play {
            rows: Rows::Slow(n),
            ..Play::default()
        };
        // Longer than a statement may be silent, with a row now and then.
        let (s, mut events) = started(setup(&slow(5))).await;
        let begin = tokio::time::Instant::now();
        s.run(1, "select 1".into(), false);
        assert!(
            matches!(events.recv().await, Some(Event::Page { run: 1, page }) if page.rows.len() == 5)
        );
        assert!(begin.elapsed().as_secs() >= 100);
        // But not for ever.
        let (s, mut events) = started(setup(&slow(100))).await;
        let begin = tokio::time::Instant::now();
        s.run(1, "select 1".into(), false);
        assert!(matches!(
            events.recv().await,
            Some(Event::Ended {
                why: Some(Fail::Timeout),
                running: Some(1)
            })
        ));
        let took = begin.elapsed().as_secs();
        assert!((600..602).contains(&took), "{took}");
        let (s, mut events) = started(setup(&Play {
            rows: Rows::Hang,
            ..Play::default()
        }))
        .await;
        let begin = tokio::time::Instant::now();
        s.run(1, "select 1".into(), false);
        assert!(matches!(
            events.recv().await,
            Some(Event::Ended {
                why: Some(Fail::Timeout),
                ..
            })
        ));
        let took = begin.elapsed().as_secs();
        assert!((40..42).contains(&took), "{took}");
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
