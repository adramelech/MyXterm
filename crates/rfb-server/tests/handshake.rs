//! The sign-in against MyXterm's own client, against hand-written guests, and in the wrong order.
#![allow(clippy::arithmetic_side_effects)]

use myxterm_rfb::{
    AllowedSet, Choice, Handshake as Client, Outbound, Policy, Secret, Step as Said, vncauth,
};
use myxterm_rfb_server::handshake::{Handshake, MAX_NAME, MAX_PASSWORD, Offer, Refused, Step};
use proptest::prelude::*;

const CHALLENGE: [u8; 16] = [3, 1, 4, 1, 5, 9, 2, 6, 5, 3, 5, 8, 9, 7, 9, 3];
const VERSIONS: [(&[u8; 12], u8); 5] = [
    (b"RFB 003.003\n", 3),
    (b"RFB 003.005\n", 3),
    (b"RFB 003.007\n", 7),
    (b"RFB 003.008\n", 8),
    (b"RFB 003.889\n", 8),
];

/// Our client against our server until one of them ends. `Ok` is the size the client learned.
fn meet(
    offer: Offer,
    allowed: AllowedSet,
    secret: &Secret<'_>,
    password: &[u8],
    yes: bool,
) -> Result<(u16, u16), Option<Refused>> {
    let mut to_client = Vec::new();
    let mut server = Handshake::new(offer, CHALLENGE, &mut to_client);
    let mut client = Client::new(Policy {
        allowed,
        max_width: 4000,
        max_height: 4000,
        max_pixels: 16_000_000,
    });
    let mut to_server = Vec::new();
    let mut end = None;
    for _ in 0..200 {
        let mut said = Outbound::new();
        let ok = match client.step(&mut said) {
            Err(_) => return Err(end),
            Ok(Said::Done(init)) => {
                assert_eq!(client.desktop_name(), b"MyXterm");
                return Ok((init.width, init.height));
            }
            Ok(Said::NeedMore) => {
                let n = client.receive(&to_client);
                n.map(|n| drop(to_client.drain(..n)))
            }
            Ok(Said::Chose { .. }) => client.proceed(&mut said),
            Ok(Said::NeedPassword(_)) => client.password(secret, &mut said),
            Ok(Said::StartTls { subtype }) => {
                assert_eq!(subtype, Choice::X509Plain);
                client
                    .start_tls(to_client.len())
                    .and_then(|()| client.tls_done())
            }
        };
        if ok.is_err() {
            return Err(end);
        }
        to_server.extend_from_slice(said.as_slice());
        let step = match server.feed(&to_server, &mut to_client) {
            Ok((n, step)) => {
                to_server.drain(..n);
                step
            }
            Err(e) => {
                end = Some(e);
                continue;
            }
        };
        let ok = match step {
            Step::NeedMore => Ok(()),
            Step::StartTls => server.tls_done(to_server.len()),
            Step::Check => {
                let right = match offer {
                    Offer::Password => server.response_fits(password),
                    Offer::X509Plain => server.given() == Some((b"myxterm", password)),
                };
                server.checked(right, &mut to_client)
            }
            Step::Ask => server.answer(yes, &mut to_client),
            Step::Init => {
                let done = std::mem::replace(
                    &mut server,
                    Handshake::new(offer, CHALLENGE, &mut Vec::new()),
                );
                done.init(800, 600, &mut to_client)
            }
        };
        if let Err(e) = ok {
            end = Some(e);
        }
    }
    panic!("no end");
}

#[test]
fn our_own_client_comes_in() {
    let old = Secret::Password(b"abcdefgh");
    let new = Secret::UserPassword {
        user: b"myxterm",
        password: b"0123456789abcdef",
    };
    let (all, clear) = (AllowedSet::ALL, AllowedSet::EMPTY.with(Choice::VncAuth));
    let p = Offer::Password;
    let x = Offer::X509Plain;
    assert_eq!(meet(p, clear, &old, b"abcdefgh", true), Ok((800, 600)));
    assert_eq!(
        meet(x, all, &new, b"0123456789abcdef", true),
        Ok((800, 600))
    );
    assert_eq!(
        meet(p, clear, &old, b"abcdefgh", false),
        Err(Some(Refused::No))
    );
    assert_eq!(
        meet(x, all, &new, b"0123456789abcdef", false),
        Err(Some(Refused::No))
    );
    let wrong = Err(Some(Refused::WrongPassword));
    assert_eq!(meet(p, clear, &old, b"abcdefgi", true), wrong);
    assert_eq!(meet(x, all, &new, b"0123456789abcdeF", true), wrong);
}

struct Run {
    out: Vec<u8>,
    end: Result<Step, Refused>,
    left: usize,
}

/// A guest whose words are known beforehand; the person and the password check say what they are told to.
fn run(offer: Offer, words: &[u8], cut: usize, right: bool, yes: bool) -> Run {
    let mut out = Vec::new();
    let mut hs = Handshake::new(offer, CHALLENGE, &mut out);
    let mut end = Ok(Step::NeedMore);
    let mut read = 0;
    'all: for chunk in words.chunks(cut.max(1)) {
        let mut chunk = chunk;
        loop {
            match hs.feed(chunk, &mut out) {
                Ok((n, step)) => {
                    read += n;
                    chunk = &chunk[n..];
                    end = Ok(step);
                    let ok = match step {
                        Step::NeedMore => {
                            assert!(chunk.is_empty());
                            break;
                        }
                        // As if nothing had come before TLS: the words after it are the encrypted ones.
                        Step::StartTls => hs.tls_done(0),
                        Step::Check => hs.checked(right, &mut out),
                        Step::Ask => hs.answer(yes, &mut out),
                        Step::Init => break 'all,
                    };
                    if let Err(e) = ok {
                        end = Err(e);
                        break 'all;
                    }
                }
                Err(e) => {
                    end = Err(e);
                    assert_eq!(hs.feed(b"RFB", &mut out), Err(e), "an end stays");
                    break 'all;
                }
            }
        }
    }
    Run {
        out,
        end,
        left: words.len() - read,
    }
}

fn plain(name: &[u8], password: &[u8]) -> Vec<u8> {
    let mut v = (name.len() as u32).to_be_bytes().to_vec();
    v.extend((password.len() as u32).to_be_bytes());
    v.extend(name);
    v.extend(password);
    v
}

fn x509(line: &[u8], tail: &[u8]) -> Vec<u8> {
    [line, &[19, 0, 2, 0, 0, 1, 6], tail].concat()
}

#[test]
fn every_version_and_every_cut() {
    for (line, v) in VERSIONS {
        let mut words = line.to_vec();
        if v > 3 {
            words.push(2);
        }
        words.extend([9; 16]);
        words.push(1);
        words.extend(b"next");
        let whole = run(Offer::Password, &words, usize::MAX, true, true);
        assert_eq!((whole.end, whole.left), (Ok(Step::Init), 4));
        let types: &[u8] = if v == 3 { &[0, 0, 0, 2] } else { &[1, 2] };
        let expected = [b"RFB 003.008\n", types, &CHALLENGE, &[0; 4]].concat();
        assert_eq!(whole.out, expected);
        for cut in 1..words.len() {
            let r = run(Offer::Password, &words, cut, true, true);
            assert_eq!((r.end, &r.out), (whole.end, &whole.out), "cut {cut}");
        }
    }
    let words = [x509(b"RFB 003.008\n", &plain(b"me", b"secret")), vec![0]].concat();
    for cut in 1..=words.len() {
        let r = run(Offer::X509Plain, &words, cut, true, true);
        assert_eq!((r.end, r.left), (Ok(Step::Init), 0));
        let expected = [
            &b"RFB 003.008\n"[..],
            &[1, 19, 0, 2, 0, 1, 0, 0, 1, 6, 1],
            &[0; 4],
        ];
        assert_eq!(r.out, expected.concat());
    }
}

#[test]
fn before_the_yes_nothing_about_the_screen() {
    for (offer, words) in [
        (
            Offer::Password,
            [&b"RFB 003.008\n\x02"[..], &[9; 16], &[1; 30]].concat(),
        ),
        (
            Offer::X509Plain,
            x509(b"RFB 003.008\n", &plain(b"me", b"secret")),
        ),
    ] {
        for (right, yes, why, text) in [
            (
                true,
                false,
                Refused::No,
                "The person at the computer didn't let you in.",
            ),
            (
                false,
                true,
                Refused::WrongPassword,
                "Wrong name or password.",
            ),
        ] {
            let r = run(offer, &words, 5, right, yes);
            assert_eq!(r.end, Err(why));
            let tail = [&[0, 0, 0, 1, 0, 0, 0, text.len() as u8], text.as_bytes()].concat();
            assert!(r.out.ends_with(&tail));
        }
    }
    // 3.7 and 3.3 get the number only.
    let r = run(
        Offer::Password,
        &[&b"RFB 003.007\n\x02"[..], &[9; 16]].concat(),
        9,
        false,
        true,
    );
    assert!(r.out.ends_with(&[&CHALLENGE[..], &[0, 0, 0, 1]].concat()));
}

#[test]
fn others_are_sent_away() {
    let mine = b"RFB 003.008\n";
    let end = |offer, words: &[u8]| {
        let r = run(offer, words, 1, true, true);
        (r.end, r.out[12..].to_vec())
    };
    // A web page, another protocol, an unknown version: not a word, and not after 12 bytes but at the first wrong one.
    for words in [
        &b"GET / HTTP/1.1\r\n"[..],
        b"POST",
        b"SSH-2.0-x\r\n",
        b"R\r",
        b"RFB 004.001\n",
        b"RFB 003.004\n",
        b"RFB 003.00a\n",
        b"RFB 003.008\r",
        &[0; 12],
    ] {
        assert_eq!(end(Offer::Password, words), (Err(Refused::NotRfb), vec![]));
    }
    let r = run(Offer::Password, b"G", 1, true, true);
    assert_eq!(r.end, Err(Refused::NotRfb));
    // Kinds that weren't offered: none at all, the other one, Tight's, Apple's.
    for t in [0, 1, 19, 16, 30, 255] {
        let r = end(Offer::Password, &[&mine[..], &[t]].concat());
        assert_eq!(r, (Err(Refused::Kind), vec![1, 2]));
    }
    for t in [1, 2, 18] {
        let r = end(Offer::X509Plain, &[&mine[..], &[t]].concat());
        assert_eq!(r, (Err(Refused::Kind), vec![1, 19]));
    }
    let r = end(Offer::X509Plain, &[&mine[..], &[19, 0, 1]].concat());
    assert_eq!(r, (Err(Refused::Kind), vec![1, 19, 0, 2, 0xff]));
    // VeNCrypt without a certificate, or with one and no password.
    for sub in [256u32, 257, 258, 259, 260, 261, 263, 0] {
        let words = [&mine[..], &[19, 0, 2], &sub.to_be_bytes()].concat();
        let r = end(Offer::X509Plain, &words);
        assert_eq!(r.0, Err(Refused::Kind));
        assert_eq!(r.1, [1, 19, 0, 2, 0, 1, 0, 0, 1, 6, 0]);
    }
    let r = end(Offer::X509Plain, b"RFB 003.003\n");
    assert_eq!(r.0, Err(Refused::Kind));
    assert_eq!(r.1[..4], [0; 4]);
}

#[test]
fn long_names_are_refused_by_their_length() {
    let mine = b"RFB 003.008\n";
    for (name, password) in [
        (MAX_NAME + 1, 0),
        (0, MAX_PASSWORD + 1),
        (u32::MAX, u32::MAX),
        (0x8000_0000, 1),
    ] {
        let mut tail = name.to_be_bytes().to_vec();
        tail.extend(password.to_be_bytes());
        let r = run(Offer::X509Plain, &x509(mine, &tail), 3, true, true);
        assert_eq!(r.end, Err(Refused::TooLong));
    }
    for (name, password) in [(64, 64), (0, 0), (0, 3), (3, 0)] {
        let mut out = Vec::new();
        let mut hs = Handshake::new(Offer::X509Plain, CHALLENGE, &mut out);
        let (n, step) = hs.feed(&x509(mine, &[]), &mut out).unwrap();
        assert_eq!((n, step), (19, Step::StartTls));
        assert_eq!(hs.given(), None);
        hs.tls_done(0).unwrap();
        let (name, password) = (vec![b'n'; name], vec![b'p'; password]);
        let (_, step) = hs.feed(&plain(&name, &password), &mut out).unwrap();
        assert_eq!(step, Step::Check);
        assert_eq!(hs.given(), Some((&name[..], &password[..])));
        assert!(!hs.response_fits(&password), "the other kind");
        hs.checked(true, &mut out).unwrap();
        assert_eq!(hs.given(), None, "wiped");
    }
}

#[test]
fn the_order_can_not_be_changed() {
    let mut out = Vec::new();
    let mut hs = Handshake::new(Offer::Password, CHALLENGE, &mut out);
    assert_eq!(hs.answer(true, &mut out), Err(Refused::Order));
    let words = [
        &b"RFB 003.008\n\x02"[..],
        &vncauth::response(b"pass", &CHALLENGE),
    ]
    .concat();
    let start = || {
        let mut out = Vec::new();
        let mut hs = Handshake::new(Offer::Password, CHALLENGE, &mut out);
        assert_eq!(hs.feed(&words, &mut out).unwrap().1, Step::Check);
        (hs, out)
    };
    let (mut hs, mut out) = start();
    assert!(hs.response_fits(b"pass") && !hs.response_fits(b"Pass") && !hs.response_fits(b""));
    assert_eq!(hs.answer(true, &mut out), Err(Refused::Order));
    let (hs, mut out) = start();
    let before = out.len();
    assert_eq!(hs.init(10, 10, &mut out), Err(Refused::Order));
    assert_eq!(out.len(), before);
    let (mut hs, mut out) = start();
    hs.checked(true, &mut out).unwrap();
    assert!(!hs.response_fits(b"pass"), "used up");
    assert_eq!(hs.checked(true, &mut out), Err(Refused::Order));
    // Bytes that came before TLS.
    let mut hs = Handshake::new(Offer::X509Plain, CHALLENGE, &mut out);
    let words = x509(b"RFB 003.008\n", b"early");
    let (n, step) = hs.feed(&words, &mut out).unwrap();
    assert_eq!((step, words.len() - n), (Step::StartTls, 5));
    assert_eq!(hs.tls_done(5), Err(Refused::BeforeTls));
    assert_eq!(hs.tls_done(0), Err(Refused::Order));
}

proptest! {
    #[test]
    fn whatever_comes(
        x in any::<bool>(), line in 0usize..6, bytes in prop::collection::vec(any::<u8>(), 0..200),
        cut in 1usize..30, right in any::<bool>(), yes in any::<bool>(),
    ) {
        let offer = if x { Offer::X509Plain } else { Offer::Password };
        let mut words = VERSIONS.get(line).map_or(vec![], |v| v.0.to_vec());
        words.extend(bytes);
        let whole = run(offer, &words, usize::MAX, right, yes);
        let parts = run(offer, &words, cut, right, yes);
        prop_assert_eq!((whole.end, &whole.out), (parts.end, &parts.out));
        if whole.end.is_ok() {
            prop_assert_eq!(whole.left, parts.left);
        }
        prop_assert!(whole.out.len() < 200);
        if !(right && yes) {
            prop_assert_ne!(whole.end, Ok(Step::Init));
        }
    }
}
