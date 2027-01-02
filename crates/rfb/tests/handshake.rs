//! The RFB handshake against scripted servers (VNC-ARCH-R2 §7). Wire layouts from rfbproto.rst (read 2026-12-11):
//! "ProtocolVersion", "Security", "SecurityResult", "VNC Authentication", "VeNCrypt", "ClientInit", "ServerInit".
//!
//! Every scripted stream is driven whole, byte by byte, at every two-way split and at random chunkings, and must give
//! the same steps, the same bytes to the server and the same consumed count (split invariance).

#![allow(clippy::arithmetic_side_effects)]

use myxterm_rfb::appledh;
use myxterm_rfb::handshake::{MAX_CREDENTIAL, MAX_TEXT};
use myxterm_rfb::{
    AllowedSet, Choice, Error, Handshake, Outbound, Outer, PasswordKind, PixelFormat, Policy,
    Secret, Stage, Step, Subtypes, Version, vncauth,
};

const V33: &[u8; 12] = b"RFB 003.003\n";
const V37: &[u8; 12] = b"RFB 003.007\n";
const V38: &[u8; 12] = b"RFB 003.008\n";

fn policy(allowed: AllowedSet) -> Policy {
    Policy {
        allowed,
        max_width: 3840,
        max_height: 2160,
        max_pixels: 3840 * 2160,
        account_first: false,
    }
}

fn all() -> Policy {
    policy(AllowedSet::ALL)
}

fn list(types: &[u8]) -> Vec<u8> {
    let mut v = vec![types.len() as u8];
    v.extend_from_slice(types);
    v
}

fn u32be(v: u32) -> [u8; 4] {
    v.to_be_bytes()
}

fn reason(text: &[u8]) -> Vec<u8> {
    let mut v = u32be(text.len() as u32).to_vec();
    v.extend_from_slice(text);
    v
}

fn server_init(w: u16, h: u16, name: &[u8]) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(&w.to_be_bytes());
    v.extend_from_slice(&h.to_be_bytes());
    // A 16-bit server-native format: information only (we always send SetPixelFormat).
    v.extend_from_slice(&[16, 16, 0, 1, 0, 31, 0, 63, 0, 31, 11, 5, 0, 0, 0, 0]);
    v.extend_from_slice(&u32be(name.len() as u32));
    v.extend_from_slice(name);
    v
}

fn vencrypt_subtypes(subtypes: &[u32]) -> Vec<u8> {
    let mut v = vec![0, 2, 0, subtypes.len() as u8];
    for s in subtypes {
        v.extend_from_slice(&u32be(*s));
    }
    v
}

const CHALLENGE: [u8; 16] = [3, 1, 4, 1, 5, 9, 2, 6, 5, 3, 5, 8, 9, 7, 9, 3];
const OK: [u8; 4] = [0, 0, 0, 0];

/// What a run produced.
#[derive(Debug, PartialEq, Eq)]
struct Transcript {
    steps: Vec<Step>,
    sent: Vec<u8>,
    end: End,
}

#[derive(Debug, PartialEq, Eq)]
enum End {
    /// Done, with how many bytes of the last turn the handshake consumed and the desktop name.
    Done {
        consumed: usize,
        name: Vec<u8>,
    },
    Failed(Error),
    /// The script ran out before the handshake finished.
    Incomplete(Stage),
}

/// Read sizes: `(read index, offset in the whole script) -> bytes to read`.
type Chunking<'a> = &'a dyn Fn(usize, usize) -> usize;

/// The engine's side of a scripted run. A script is the server's turns: a real server sends its next message only
/// after our answer, so turn `i + 1` is offered only once turn `i` is used up (and the client answered). The turn
/// after a StartTls is what arrives through TLS. Within a turn the bytes are fed eagerly, in `chunk`-sized reads.
fn drive(
    policy: Policy,
    turns: &[&[u8]],
    secret: Option<&Secret<'_>>,
    chunk: Chunking<'_>,
) -> Transcript {
    let mut hs = Handshake::new(policy);
    let mut out = Outbound::new();
    let mut t = Transcript {
        steps: Vec::new(),
        sent: Vec::new(),
        end: End::Incomplete(Stage::Version),
    };
    let mut reads = 0usize;
    let mut global = 0usize;
    let flush = |out: &mut Outbound, sent: &mut Vec<u8>| {
        sent.extend_from_slice(out.as_slice());
        out.clear();
    };
    let record = |steps: &mut Vec<Step>, s: Step| {
        if s != Step::NeedMore && steps.last() != Some(&s) {
            steps.push(s);
        }
    };
    for turn in turns {
        if matches!(hs.stage(), Stage::Tls) {
            // The engine finished the TLS handshake between turns; the certificate was accepted.
            if let Err(e) = hs.tls_done() {
                t.end = End::Failed(e);
                return t;
            }
        }
        let mut off = 0usize;
        'reads: while off < turn.len() {
            let size = chunk(reads, global + off).max(1);
            reads += 1;
            let end = off.saturating_add(size).min(turn.len());
            let data = &turn[off..end];
            let mut c = 0usize;
            loop {
                let step = match hs.step(&mut out) {
                    Ok(s) => s,
                    Err(e) => {
                        assert!(out.is_empty(), "a failing step leaves `out` as it found it");
                        t.end = End::Failed(e);
                        return t;
                    }
                };
                flush(&mut out, &mut t.sent);
                record(&mut t.steps, step);
                // What the engine holds unread: the rest of this read and of this turn.
                let held = &turn[off + c..];
                // A wait reached inside a turn (not at its start, which is the TLS case) means the server did not wait
                // for our answer: the engine feeds what it holds, and that is an error.
                let inside = off + c > 0;
                if matches!(step, Step::Chose { .. } | Step::NeedPassword(_))
                    && inside
                    && !held.is_empty()
                {
                    let e = hs.receive(held).expect_err("bytes during a wait");
                    t.end = End::Failed(e);
                    return t;
                }
                let r = match step {
                    Step::NeedMore if c == data.len() => break,
                    Step::NeedMore => match hs.receive(&data[c..]) {
                        Ok(n) => {
                            c += n;
                            Ok(())
                        }
                        Err(e) => Err(e),
                    },
                    Step::Chose { .. } => hs.proceed(&mut out),
                    Step::NeedPassword(_) => match secret {
                        Some(s) => hs.password(s, &mut out),
                        None => {
                            t.end = End::Incomplete(hs.stage());
                            return t;
                        }
                    },
                    Step::StartTls { .. } => hs.start_tls(held.len()),
                    Step::Done(_) => {
                        t.end = End::Done {
                            consumed: off + c,
                            name: hs.desktop_name().to_vec(),
                        };
                        return t;
                    }
                };
                flush(&mut out, &mut t.sent);
                if let Err(e) = r {
                    t.end = End::Failed(e);
                    return t;
                }
                if matches!(step, Step::StartTls { .. }) {
                    break 'reads;
                }
            }
            off = end;
        }
        global += turn.len();
    }
    t.end = End::Incomplete(hs.stage());
    t
}

fn whole(_: usize, _: usize) -> usize {
    usize::MAX / 2
}

fn bytewise(_: usize, _: usize) -> usize {
    1
}

/// Drives `turns` at many chunkings and checks they all agree (split invariance); returns the whole-turn transcript.
fn run(policy: Policy, turns: &[&[u8]], secret: Option<&Secret<'_>>) -> Transcript {
    let reference = drive(policy, turns, secret, &whole);
    assert_eq!(
        drive(policy, turns, secret, &bytewise),
        reference,
        "byte by byte"
    );
    let total: usize = turns.iter().map(|s| s.len()).sum();
    // Every two-way split of the script (above 600 bytes: every split in the first and last 300).
    for split in (1..total).filter(|k| total <= 600 || *k < 300 || *k + 300 > total) {
        let chunk = |_: usize, at: usize| {
            if at < split {
                split - at
            } else {
                usize::MAX / 2
            }
        };
        assert_eq!(
            drive(policy, turns, secret, &chunk),
            reference,
            "split at {split}"
        );
    }
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    for round in 0..64 {
        let sizes: Vec<usize> = (0..64)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x % 19) as usize + 1
            })
            .collect();
        let chunk = |i: usize, _: usize| sizes[i % sizes.len()];
        assert_eq!(
            drive(policy, turns, secret, &chunk),
            reference,
            "random chunking {round}"
        );
    }
    reference
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

// ---------------------------------------------------------------------------------------------------------------
// Versions

#[test]
fn version_table() {
    // (server line, the version used, our reply)
    let ok: &[(&[u8; 12], Version)] = &[
        (b"RFB 003.003\n", Version::V3_3),
        (b"RFB 003.004\n", Version::V3_3),
        (b"RFB 003.005\n", Version::V3_3),
        (b"RFB 003.006\n", Version::V3_3),
        (b"RFB 003.007\n", Version::V3_7),
        (b"RFB 003.008\n", Version::V3_8),
        (b"RFB 003.009\n", Version::V3_8),
        (b"RFB 003.889\n", Version::V3_8),
    ];
    for (line, v) in ok {
        let mut hs = Handshake::new(all());
        let mut out = Outbound::new();
        assert_eq!(hs.receive(*line), Ok(12));
        assert_eq!(hs.step(&mut out), Ok(Step::NeedMore), "{line:?}");
        assert_eq!(
            out.as_slice(),
            v.line(),
            "{line:?}: reply is a published version, never an echo"
        );
        assert_eq!(hs.version(), *v);
    }
    let refused: &[(&[u8], Error)] = &[
        (
            b"RFB 003.002\n",
            Error::UnsupportedVersion { major: 3, minor: 2 },
        ),
        (
            b"RFB 004.001\n",
            Error::UnsupportedVersion { major: 4, minor: 1 },
        ),
        (
            b"RFB 005.000\n",
            Error::UnsupportedVersion { major: 5, minor: 0 },
        ),
        (
            b"RFB 000.000\n",
            Error::UnsupportedVersion { major: 0, minor: 0 },
        ),
        (b"SSH-2.0-Open", Error::NotRfb { ssh: true }),
        (b"rfb 003.008\n", Error::NotRfb { ssh: false }),
        (b"RFB 003.008 ", Error::NotRfb { ssh: false }),
        (b"RFB 003,008\n", Error::NotRfb { ssh: false }),
        (b"RFB 0x3.008\n", Error::NotRfb { ssh: false }),
        (b"RFB  03.008\n", Error::NotRfb { ssh: false }),
        (b"HTTP/1.1 400", Error::NotRfb { ssh: false }),
    ];
    for (line, err) in refused {
        let t = run(all(), &[line], None);
        assert_eq!(t.end, End::Failed(*err), "{line:?}");
        assert!(t.sent.is_empty(), "{line:?}: nothing sent");
    }
    // 11 bytes and EOF: still waiting, nothing sent.
    let t = run(all(), &[b"RFB 003.008"], None);
    assert_eq!(t.end, End::Incomplete(Stage::Version));
    assert!(t.sent.is_empty());
}

#[test]
fn a_version_that_cannot_meet_the_policy_is_refused_before_our_version_line() {
    // 3.7: refused before our version line, zero bytes in total.
    let t = run(policy(AllowedSet::TLS_ONLY), &[V37], None);
    assert!(matches!(
        t.end,
        End::Failed(Error::VersionCannotMeetPolicy { .. })
    ));
    assert!(t.sent.is_empty(), "zero bytes in total");
    // 3.3 (and 3.5, read as 3.3): our version line only, to read whether the server refuses (review F2).
    for line in [
        V33,
        b"RFB 003.005
",
    ] {
        let t = run(policy(AllowedSet::TLS_ONLY), &[line], None);
        assert_eq!(t.end, End::Incomplete(Stage::Security), "{line:?}");
        assert_eq!(t.sent, V33, "{line:?}: the version line and nothing else");
    }
    // 3.8 can carry TLS: the reply goes out.
    let t = run(policy(AllowedSet::TLS_ONLY), &[V38], None);
    assert_eq!(t.sent, V38);
}

/// Review F2: a server that locks a client out answers RFB 3.3 and type 0 whatever it speaks otherwise. Below the
/// policy the reason is read (a refusal, not a downgrade); anything else is the policy failure; only our version line
/// is ever sent.
#[test]
fn a_3_3_refusal_below_the_policy_is_read_and_nothing_else_is_sent() {
    let tls = policy(AllowedSet::TLS_ONLY);
    let refused = cat(&[V33, &u32be(0), &reason(b"Too many security failures")]);
    let t = run(tls, &[&refused], None);
    assert_eq!(
        t.end,
        End::Failed(Error::RefusedBelowPolicy {
            version: Version::V3_3
        })
    );
    assert_eq!(t.sent, V33);
    let mut hs = Handshake::new(tls);
    let mut out = Outbound::new();
    let mut fed = 0;
    let mut last = Ok(Step::NeedMore);
    while fed < refused.len() && matches!(last, Ok(Step::NeedMore)) {
        fed += hs.receive(&refused[fed..]).unwrap();
        last = hs.step(&mut out);
    }
    assert_eq!(
        last,
        Err(Error::RefusedBelowPolicy {
            version: Version::V3_3
        })
    );
    assert_eq!(hs.reason(), b"Too many security failures");
    assert_eq!(hs.cut_off(), None, "ended: no longer waiting");

    // Any other type word: the policy failure; a following challenge is never read and nothing more is sent.
    for t33 in [1u32, 2, 5, u32::MAX] {
        let stream = cat(&[V33, &u32be(t33), &[7u8; 16]]);
        let t = run(tls, &[&stream], None);
        assert_eq!(
            t.end,
            End::Failed(Error::VersionCannotMeetPolicy {
                version: Version::V3_3
            }),
            "type {t33}"
        );
        assert_eq!(t.sent, V33, "type {t33}");
    }
    // An empty reason and one too long to keep: still the refusal, with no reason.
    for len in [0u32, MAX_TEXT as u32 + 1, u32::MAX] {
        let mut stream = cat(&[V33, &u32be(0)]);
        stream.extend_from_slice(&u32be(len));
        let t = run(tls, &[&stream], None);
        assert_eq!(
            t.end,
            End::Failed(Error::RefusedBelowPolicy {
                version: Version::V3_3
            }),
            "reason length {len}"
        );
        assert_eq!(t.sent, V33);
    }
    // Everything allowed: a 3.3 refusal is the plain refusal, as before.
    assert_eq!(
        run(all(), &[&refused], None).end,
        End::Failed(Error::ServerRefused)
    );
}

/// Review F2: a stream end, read error or timeout while a 3.3 server below the policy owes its type word or reason
/// is the policy failure, so a close can't turn the downgrade into "connection closed".
#[test]
fn a_close_while_the_3_3_answer_is_owed_is_the_policy_failure() {
    let tls = policy(AllowedSet::TLS_ONLY);
    for script in [
        V33.to_vec(),
        cat(&[V33, &[0, 0]]),
        cat(&[V33, &u32be(0)]),
        cat(&[V33, &u32be(0), &u32be(10), b"Too"]),
    ] {
        let mut hs = Handshake::new(tls);
        let mut out = Outbound::new();
        let mut fed = 0;
        while fed < script.len() {
            fed += hs.receive(&script[fed..]).unwrap();
            assert_eq!(hs.step(&mut out), Ok(Step::NeedMore));
        }
        assert_eq!(
            hs.cut_off(),
            Some(Error::VersionCannotMeetPolicy {
                version: Version::V3_3
            }),
            "{script:?}"
        );
        assert_eq!(out.as_slice(), V33);
    }
    // Elsewhere nothing changes: a close is a close.
    let mut hs = Handshake::new(all());
    let mut out = Outbound::new();
    hs.receive(V38).unwrap();
    assert_eq!(hs.step(&mut out), Ok(Step::NeedMore));
    assert_eq!(hs.cut_off(), None);
}

// ---------------------------------------------------------------------------------------------------------------
// Security type choice

/// The reference rule (ADR-0014 point 6), written independently of the implementation.
fn expected_outer(version: Version, allowed: AllowedSet, offered: &[u8]) -> Option<Outer> {
    let tls = [Choice::X509None, Choice::X509Vnc, Choice::X509Plain]
        .iter()
        .any(|c| allowed.contains(*c));
    if version == Version::V3_8 && tls && offered.contains(&19) {
        Some(Outer::VeNCrypt)
    } else if allowed.contains(Choice::VncAuth) && offered.contains(&2) {
        Some(Outer::VncAuth)
    } else if allowed.contains(Choice::None) && offered.contains(&1) {
        Some(Outer::None)
    } else {
        None
    }
}

fn subsets() -> impl Iterator<Item = AllowedSet> {
    let choices = [
        Choice::None,
        Choice::VncAuth,
        Choice::X509None,
        Choice::X509Vnc,
        Choice::X509Plain,
    ];
    (0u8..32).map(move |bits| {
        choices
            .iter()
            .enumerate()
            .filter(|(i, _)| bits & (1 << i) != 0)
            .fold(AllowedSet::EMPTY, |a, (_, c)| a.with(*c))
    })
}

#[test]
fn policy_matrix_and_server_order_never_matter() {
    let offers: &[&[u8]] = &[
        &[1],
        &[2],
        &[19],
        &[1, 2],
        &[2, 1],
        &[1, 2, 19],
        &[19, 2, 1],
        &[19, 1],
        &[30, 2],
        &[30],
        &[16, 113, 2],
        &[2, 2, 2, 1, 1],
        &[0, 255, 7, 2],
        &[5, 6, 13, 129],
    ];
    for allowed in subsets() {
        for (line, version) in [(V37, Version::V3_7), (V38, Version::V3_8)] {
            for offer in offers {
                let mut permuted = offer.to_vec();
                // Every rotation of the server's order gives the same choice.
                for _ in 0..offer.len() {
                    permuted.rotate_left(1);
                    let stream = cat(&[line, &list(&permuted)]);
                    let mut hs = Handshake::new(policy(allowed));
                    let mut out = Outbound::new();
                    let mut result = Ok(Step::NeedMore);
                    let mut fed = 0;
                    while fed < stream.len() {
                        match hs.receive(&stream[fed..]) {
                            Ok(n) => fed += n,
                            Err(e) => {
                                result = Err(e);
                                break;
                            }
                        }
                        result = hs.step(&mut out);
                        if !matches!(result, Ok(Step::NeedMore)) {
                            break;
                        }
                    }
                    let carry_nothing = match version {
                        Version::V3_8 => allowed.is_empty(),
                        _ => !allowed.contains(Choice::None) && !allowed.contains(Choice::VncAuth),
                    };
                    if carry_nothing {
                        assert!(matches!(result, Err(Error::VersionCannotMeetPolicy { .. })));
                        assert!(out.is_empty());
                        continue;
                    }
                    match expected_outer(version, allowed, offer) {
                        Some(chosen) => {
                            let Ok(Step::Chose {
                                chosen: got,
                                offered,
                                ..
                            }) = result
                            else {
                                panic!("{allowed:?} {offer:?}: {result:?}");
                            };
                            assert_eq!(got, chosen, "{allowed:?} {version:?} {permuted:?}");
                            for t in offer.iter() {
                                assert!(offered.contains(*t));
                            }
                        }
                        None => assert!(
                            matches!(result, Err(Error::NoAllowedType { .. })),
                            "{allowed:?} {version:?} {permuted:?}: {result:?}"
                        ),
                    }
                    // Nothing after the version line until Go, chosen or refused.
                    assert_eq!(out.as_slice(), line, "{allowed:?} {permuted:?}");
                }
            }
        }
    }
}

#[test]
fn a_refusal_sends_nothing_after_the_version_line() {
    let t = run(
        policy(AllowedSet::EMPTY.with(Choice::VncAuth)),
        &[&cat(&[V38, &list(&[1, 30])])],
        None,
    );
    assert!(matches!(
        t.end,
        End::Failed(Error::NoAllowedType {
            version: Version::V3_8,
            ..
        })
    ));
    assert_eq!(t.sent, V38);
}

#[test]
fn a_long_list_and_a_count_zero_refusal_with_reason() {
    let every: Vec<u8> = (1..=255).collect();
    let t = run(all(), &[&cat(&[V38, &list(&every)])], None);
    assert!(matches!(
        t.steps.last(),
        Some(Step::Chose {
            chosen: Outer::VeNCrypt,
            ..
        })
    ));

    // count 0 + reason (a lockout, for example): its own error kind, reason kept.
    let stream = cat(&[V38, &[0], &reason(b"Too many security failures")]);
    let mut hs = Handshake::new(all());
    let mut out = Outbound::new();
    let mut fed = 0;
    let mut last = Ok(Step::NeedMore);
    while fed < stream.len() && matches!(last, Ok(Step::NeedMore)) {
        fed += hs.receive(&stream[fed..]).unwrap();
        last = hs.step(&mut out);
    }
    assert_eq!(last, Err(Error::ServerRefused));
    assert_eq!(hs.reason(), b"Too many security failures");
    assert_eq!(
        run(all(), &[&stream], None).end,
        End::Failed(Error::ServerRefused)
    );

    // A reason of exactly MAX_TEXT is read; one byte more ends the connection without reading it.
    let long = vec![b'x'; MAX_TEXT];
    let t = run(all(), &[&cat(&[V38, &[0], &reason(&long)])], None);
    assert_eq!(t.end, End::Failed(Error::ServerRefused));
    let mut too_long = cat(&[V38, &[0]]);
    too_long.extend_from_slice(&u32be(MAX_TEXT as u32 + 1));
    let t = run(all(), &[&too_long], None);
    assert_eq!(t.end, End::Failed(Error::ServerRefused));
    let mut huge = cat(&[V38, &[0]]);
    huge.extend_from_slice(&u32be(u32::MAX));
    assert_eq!(
        run(all(), &[&huge], None).end,
        End::Failed(Error::ServerRefused)
    );
}

// ---------------------------------------------------------------------------------------------------------------
// Full paths per version

#[test]
fn none_on_each_version() {
    let init = server_init(1024, 768, b"lab-vm");
    // 3.8: SecurityResult follows None.
    let t = run(all(), &[&cat(&[V38, &list(&[1])]), &OK, &init], None);
    assert_eq!(t.sent, cat(&[V38, &[1], &[1]]));
    assert_eq!(
        t.end,
        End::Done {
            consumed: init.len(),
            name: b"lab-vm".to_vec()
        }
    );
    // 3.7: no SecurityResult for None.
    let t = run(all(), &[&cat(&[V37, &list(&[1])]), &init], None);
    assert_eq!(t.sent, cat(&[V37, &[1], &[1]]));
    assert!(matches!(t.end, End::Done { .. }));
    // 3.3: the server dictates; no choice byte, no SecurityResult.
    let t = run(all(), &[&cat(&[V33, &u32be(1)]), &init], None);
    assert_eq!(t.sent, cat(&[V33, &[1]]));
    assert!(matches!(
        t.steps[0],
        Step::Chose {
            version: Version::V3_3,
            chosen: Outer::None,
            ..
        }
    ));
    assert!(matches!(t.end, End::Done { .. }));
}

#[test]
fn vnc_authentication_on_each_version() {
    let pw = Secret::Password(b"password");
    let answer = vncauth::response(b"password", &CHALLENGE);
    let init = server_init(800, 600, b"");
    for line in [V38, V37] {
        let t = run(
            all(),
            &[&cat(&[line, &list(&[2])]), &CHALLENGE, &cat(&[&OK, &init])],
            Some(&pw),
        );
        assert_eq!(t.sent, cat(&[line, &[2], &answer, &[1]]), "{line:?}");
        assert_eq!(
            t.steps,
            vec![
                Step::Chose {
                    version: if line == V38 {
                        Version::V3_8
                    } else {
                        Version::V3_7
                    },
                    offered: t_offered(&[2]),
                    chosen: Outer::VncAuth
                },
                Step::NeedPassword(PasswordKind::VncPassword),
                t.steps[2],
            ]
        );
        assert!(matches!(t.end, End::Done { .. }));
    }
    // 3.3: the challenge comes with the type word, before our Go; nothing is sent until the password.
    let t = run(
        all(),
        &[&cat(&[V33, &u32be(2), &CHALLENGE]), &cat(&[&OK, &init])],
        Some(&pw),
    );
    assert_eq!(t.sent, cat(&[V33, &answer, &[1]]));
    assert!(matches!(t.end, End::Done { .. }));
}

fn t_offered(types: &[u8]) -> myxterm_rfb::Offered {
    let stream = cat(&[V38, &list(types)]);
    let mut hs = Handshake::new(all());
    let mut out = Outbound::new();
    let mut fed = 0;
    loop {
        fed += hs.receive(&stream[fed..]).unwrap();
        if let Step::Chose { offered, .. } = hs.step(&mut out).unwrap() {
            return offered;
        }
    }
}

#[test]
fn security_result_failures_per_version() {
    let pw = Secret::Password(b"wrong");
    for status in [1u32, 2, 3] {
        let too_many = status == 2;
        // 3.8: a reason follows.
        let t = run(
            all(),
            &[
                &cat(&[V38, &list(&[2])]),
                &CHALLENGE,
                &cat(&[&u32be(status), &reason(b"Authentication failed")]),
            ],
            Some(&pw),
        );
        assert_eq!(
            t.end,
            End::Failed(Error::AuthFailed { too_many }),
            "{status}"
        );
        // 3.7 and 3.3: no reason, the server closes.
        let t = run(
            all(),
            &[&cat(&[V37, &list(&[2])]), &CHALLENGE, &u32be(status)],
            Some(&pw),
        );
        assert_eq!(t.end, End::Failed(Error::AuthFailed { too_many }));
        let t = run(
            all(),
            &[&cat(&[V33, &u32be(2), &CHALLENGE]), &u32be(status)],
            Some(&pw),
        );
        assert_eq!(t.end, End::Failed(Error::AuthFailed { too_many }));
    }
    // 3.3 type 0 = failure with a reason; other values are invalid.
    let t = run(all(), &[&cat(&[V33, &u32be(0), &reason(b"no")])], None);
    assert_eq!(t.end, End::Failed(Error::ServerRefused));
    for t in [3u32, 19, 30, 0x0100_0002] {
        let r = run(all(), &[&cat(&[V33, &u32be(t)])], None);
        assert_eq!(r.end, End::Failed(Error::InvalidType33), "{t}");
        assert_eq!(r.sent, V33);
    }
    // 3.3 dictating a type the policy refuses: nothing after the version line.
    let r = run(
        policy(AllowedSet::EMPTY.with(Choice::VncAuth)),
        &[&cat(&[V33, &u32be(1)])],
        None,
    );
    assert!(matches!(
        r.end,
        End::Failed(Error::NoAllowedType {
            version: Version::V3_3,
            ..
        })
    ));
    assert_eq!(r.sent, V33);
}

// ---------------------------------------------------------------------------------------------------------------
// The three waits, misuse and poison

#[test]
fn bytes_while_waiting_are_errors() {
    // Waiting for Go.
    let mut hs = Handshake::new(all());
    let mut out = Outbound::new();
    let s = cat(&[V38, &list(&[1])]);
    let mut fed = 0;
    while fed < s.len() {
        fed += hs.receive(&s[fed..]).unwrap();
        let _ = hs.step(&mut out).unwrap();
    }
    assert!(matches!(hs.step(&mut out), Ok(Step::Chose { .. })));
    assert_eq!(hs.receive(&[]), Ok(0));
    assert_eq!(
        hs.receive(&[0]),
        Err(Error::UnexpectedData {
            stage: Stage::Security
        })
    );
    // Poisoned: every call returns the same error and sends nothing.
    out.clear();
    assert_eq!(
        hs.step(&mut out),
        Err(Error::UnexpectedData {
            stage: Stage::Security
        })
    );
    assert_eq!(
        hs.proceed(&mut out),
        Err(Error::UnexpectedData {
            stage: Stage::Security
        })
    );
    assert_eq!(
        hs.password(&Secret::Password(b"x"), &mut out),
        Err(Error::UnexpectedData {
            stage: Stage::Security
        })
    );
    assert_eq!(
        hs.tls_done(),
        Err(Error::UnexpectedData {
            stage: Stage::Security
        })
    );
    assert!(out.is_empty());

    // Waiting for the password: a SecurityResult before the response is an error.
    let t = run(all(), &[&cat(&[V38, &list(&[2])]), &CHALLENGE, &OK], None);
    assert_eq!(t.end, End::Incomplete(Stage::Auth));
    // A server that does not wait for the response: its SecurityResult arrives during the wait.
    let t = run(
        all(),
        &[&cat(&[V38, &list(&[2])]), &cat(&[&CHALLENGE, &OK])],
        Some(&Secret::Password(b"pw")),
    );
    assert_eq!(
        t.end,
        End::Failed(Error::UnexpectedData { stage: Stage::Auth })
    );
    // Nor for our choice.
    let t = run(all(), &[&cat(&[V38, &list(&[2]), &CHALLENGE])], None);
    assert_eq!(
        t.end,
        End::Failed(Error::UnexpectedData {
            stage: Stage::Security
        })
    );
    assert_eq!(t.sent, V38, "the choice was never sent");
    let mut hs = Handshake::new(all());
    let s = cat(&[V38, &list(&[2])]);
    let mut fed = 0;
    while fed < s.len() {
        fed += hs.receive(&s[fed..]).unwrap();
        let _ = hs.step(&mut out);
    }
    hs.proceed(&mut out).unwrap();
    assert_eq!(hs.receive(&CHALLENGE), Ok(16));
    assert_eq!(
        hs.step(&mut out),
        Ok(Step::NeedPassword(PasswordKind::VncPassword))
    );
    assert_eq!(
        hs.receive(&OK),
        Err(Error::UnexpectedData { stage: Stage::Auth })
    );
}

#[test]
fn calls_in_the_wrong_state_are_misuse_and_poison() {
    let mut out = Outbound::new();
    for f in [
        |hs: &mut Handshake, out: &mut Outbound| hs.proceed(out),
        |hs: &mut Handshake, _: &mut Outbound| hs.tls_done(),
        |hs: &mut Handshake, _: &mut Outbound| hs.start_tls(0),
        |hs: &mut Handshake, out: &mut Outbound| hs.password(&Secret::Password(b"x"), out),
    ] {
        let mut hs = Handshake::new(all());
        assert_eq!(f(&mut hs, &mut out), Err(Error::Misuse));
        assert_eq!(hs.receive(V38), Err(Error::Misuse));
        assert!(out.is_empty());
    }
    // The wrong kind of secret.
    let mut hs = Handshake::new(all());
    let s = cat(&[V38, &list(&[2])]);
    let mut fed = 0;
    while fed < s.len() {
        fed += hs.receive(&s[fed..]).unwrap();
        let _ = hs.step(&mut out);
    }
    out.clear();
    hs.proceed(&mut out).unwrap();
    out.clear();
    hs.receive(&CHALLENGE).unwrap();
    hs.step(&mut out).unwrap();
    assert_eq!(
        hs.password(
            &Secret::UserPassword {
                user: b"u",
                password: b"p"
            },
            &mut out
        ),
        Err(Error::Misuse)
    );
    assert!(out.is_empty());
    // A second password after a good one: misuse.
    let mut hs = Handshake::new(all());
    let mut fed = 0;
    while fed < s.len() {
        fed += hs.receive(&s[fed..]).unwrap();
        let _ = hs.step(&mut out);
    }
    hs.proceed(&mut out).unwrap();
    hs.receive(&CHALLENGE).unwrap();
    hs.step(&mut out).unwrap();
    hs.password(&Secret::Password(b"p"), &mut out).unwrap();
    assert_eq!(
        hs.password(&Secret::Password(b"p"), &mut out),
        Err(Error::Misuse)
    );
}

#[test]
fn an_unemptied_outbound_buffer_is_an_error_not_an_overflow() {
    // The largest single write is X509Plain with two MAX_CREDENTIAL fields (8 + 2048 bytes = OUT_CAP). If the engine
    // left the version line in `out`, that write does not fit: OutputFull, nothing appended, the handshake poisoned.
    let mut hs = Handshake::new(all());
    let mut out = Outbound::new();
    let s = cat(&[V38, &list(&[19]), &vencrypt_subtypes(&[262]), &[1]]);
    let mut fed = 0;
    while fed < s.len() {
        fed += hs.receive(&s[fed..]).unwrap();
        if let Ok(Step::Chose { .. }) = hs.step(&mut out) {
            hs.proceed(&mut out).unwrap();
        }
    }
    hs.start_tls(0).unwrap();
    hs.tls_done().unwrap();
    let before = out.as_slice().to_vec();
    assert!(before.starts_with(V38), "the engine 'forgot' to flush");
    let max = vec![b'a'; MAX_CREDENTIAL];
    let r = hs.password(
        &Secret::UserPassword {
            user: &max,
            password: &max,
        },
        &mut out,
    );
    assert_eq!(r, Err(Error::OutputFull));
    assert_eq!(out.as_slice(), &before[..], "all or nothing");
    assert_eq!(hs.step(&mut out), Err(Error::OutputFull), "poisoned");
    // Flushed properly, the same write fits exactly.
    let mut hs = Handshake::new(all());
    let mut out = Outbound::new();
    let mut fed = 0;
    while fed < s.len() {
        fed += hs.receive(&s[fed..]).unwrap();
        out.clear();
        if let Ok(Step::Chose { .. }) = hs.step(&mut out) {
            out.clear();
            hs.proceed(&mut out).unwrap();
        }
    }
    out.clear();
    hs.start_tls(0).unwrap();
    hs.tls_done().unwrap();
    hs.password(
        &Secret::UserPassword {
            user: &max,
            password: &max,
        },
        &mut out,
    )
    .unwrap();
    assert_eq!(out.len(), myxterm_rfb::handshake::OUT_CAP);
}

// ---------------------------------------------------------------------------------------------------------------
// VeNCrypt

fn x509(c: Choice) -> Policy {
    policy(AllowedSet::EMPTY.with(c))
}

#[test]
fn vencrypt_x509_paths() {
    let init = server_init(1920, 1080, b"desk");
    let all_x509 = [256, 257, 258, 259, 260, 261, 262];
    // X509None: TLS, then SecurityResult, ClientInit.
    let t = run(
        x509(Choice::X509None),
        &[
            &cat(&[V38, &list(&[19, 1])]),
            &cat(&[&vencrypt_subtypes(&all_x509), &[1]]),
            &cat(&[&OK, &init]),
        ],
        None,
    );
    assert_eq!(t.sent, cat(&[V38, &[19], &[0, 2], &u32be(260), &[1]]));
    assert!(t.steps.contains(&Step::StartTls {
        subtype: Choice::X509None
    }));
    assert!(matches!(t.end, End::Done { .. }));
    // X509Vnc: TLS, then the DES challenge inside it.
    let pw = Secret::Password(b"password");
    let t = run(
        x509(Choice::X509Vnc),
        &[
            &cat(&[V38, &list(&[19])]),
            &cat(&[&vencrypt_subtypes(&all_x509), &[1]]),
            &CHALLENGE,
            &cat(&[&OK, &init]),
        ],
        Some(&pw),
    );
    assert_eq!(
        t.sent,
        cat(&[
            V38,
            &[19],
            &[0, 2],
            &u32be(261),
            &vncauth::response(b"password", &CHALLENGE),
            &[1]
        ])
    );
    assert!(matches!(t.end, End::Done { .. }));
    // X509Plain: user and password, lengths first (big-endian), inside TLS.
    let up = Secret::UserPassword {
        user: b"alice",
        password: b"s3cret",
    };
    let t = run(
        all(),
        &[
            &cat(&[V38, &list(&[2, 19, 1])]),
            &cat(&[&vencrypt_subtypes(&all_x509), &[1]]),
            &cat(&[&OK, &init]),
        ],
        Some(&up),
    );
    assert_eq!(
        t.sent,
        cat(&[
            V38,
            &[19],
            &[0, 2],
            &u32be(262),
            &u32be(5),
            &u32be(6),
            b"alice",
            b"s3cret",
            &[1]
        ])
    );
    assert!(matches!(t.end, End::Done { .. }));
}

#[test]
fn vencrypt_subtype_preference_follows_policy_not_server_order() {
    for (offered, allowed, want) in [
        (vec![260, 261, 262], AllowedSet::TLS_ONLY, 262),
        (vec![262, 261, 260], AllowedSet::TLS_ONLY, 262),
        (vec![260, 261], AllowedSet::TLS_ONLY, 261),
        (
            vec![261, 260, 262],
            AllowedSet::EMPTY
                .with(Choice::X509Vnc)
                .with(Choice::X509None),
            261,
        ),
        (
            vec![262, 260],
            AllowedSet::EMPTY.with(Choice::X509None),
            260,
        ),
    ] {
        let t = run(
            policy(allowed),
            &[
                &cat(&[V38, &list(&[19])]),
                &cat(&[&vencrypt_subtypes(&offered), &[1]]),
            ],
            None,
        );
        assert!(t.sent.ends_with(&u32be(want)), "{offered:?} {allowed:?}");
        assert_eq!(t.end, End::Incomplete(Stage::Tls));
    }
}

#[test]
fn vencrypt_without_x509_is_refused_with_nothing_more_sent() {
    // Only Plain and anonymous TLS: refused, and the card knows type 2 was in the outer list.
    let t = run(
        all(),
        &[
            &cat(&[V38, &list(&[19, 2])]),
            &vencrypt_subtypes(&[256, 257, 258, 259]),
        ],
        None,
    );
    let End::Failed(Error::VeNCryptNoX509 { subtypes, outer }) = t.end else {
        panic!("{:?}", t.end);
    };
    assert!(outer.contains(2) && outer.contains(19));
    assert_eq!(
        subtypes.iter().collect::<Vec<_>>(),
        vec![256, 257, 258, 259]
    );
    assert_eq!(t.sent, cat(&[V38, &[19], &[0, 2]]), "no subtype sent");
    // Unknown subtype numbers are counted, never chosen.
    let t = run(
        all(),
        &[
            &cat(&[V38, &list(&[19])]),
            &vencrypt_subtypes(&[5, 30, 300, u32::MAX]),
        ],
        None,
    );
    let End::Failed(Error::VeNCryptNoX509 { subtypes, .. }) = t.end else {
        panic!()
    };
    assert_eq!(subtypes.other, 4);
    assert_eq!(subtypes.iter().count(), 0);
    assert_ne!(subtypes, Subtypes::default());
}

#[test]
fn vencrypt_versions_and_acknowledgements() {
    let tail = cat(&[&[0], &[1, 0, 0, 1, 4], &[1]]); // ack 0, one subtype (260), subtype ack 1
    // 0.2: accepted. Higher (0.3, 1.0): answered with 0.2.
    for v in [[0u8, 2], [0, 3], [1, 0]] {
        let t = run(
            x509(Choice::X509None),
            &[&cat(&[V38, &list(&[19])]), &cat(&[&v, &tail])],
            None,
        );
        assert_eq!(t.sent, cat(&[V38, &[19], &[0, 2], &u32be(260)]), "{v:?}");
        assert_eq!(t.end, End::Incomplete(Stage::Tls));
    }
    // 0.1 and 0.0: refused, nothing answered.
    for v in [[0u8, 1], [0, 0]] {
        let t = run(
            x509(Choice::X509None),
            &[&cat(&[V38, &list(&[19])]), &v],
            None,
        );
        assert_eq!(
            t.end,
            End::Failed(Error::VeNCryptVersion {
                major: 0,
                minor: v[1]
            })
        );
        assert_eq!(t.sent, cat(&[V38, &[19]]));
    }
    // Version ack: 0 = accepted, anything else refused (rfbproto).
    let t = run(
        x509(Choice::X509None),
        &[&cat(&[V38, &list(&[19])]), &[0, 2, 1]],
        None,
    );
    assert_eq!(t.end, End::Failed(Error::VeNCryptRefused));
    // Subtype ack: 1 = accepted, anything else refused (the opposite sense).
    // Issue #445: TurboVNC without a certificate then sends a failed SecurityResult with its reason.
    let why = b"Could not load certificate";
    for ack in [0u8, 2, 255] {
        let head = [0, 2, 0, 1, 0, 0, 1, 4, ack];
        let longest = vec![b'x'; MAX_TEXT];
        for (result, reason) in [
            (cat(&[&u32be(1), &u32be(why.len() as u32), why]), &why[..]),
            (cat(&[&u32be(2), &u32be(why.len() as u32), why]), &why[..]),
            (cat(&[&u32be(u32::MAX), &u32be(0)]), b""),
            (
                cat(&[&u32be(1), &u32be(MAX_TEXT as u32), &longest]),
                &longest[..],
            ),
            (cat(&[&u32be(1), &u32be(MAX_TEXT as u32 + 1)]), b""),
            (cat(&[&u32be(1), &u32be(0)]), b""),
            (cat(&[&u32be(1), &u32be(u32::MAX)]), b""),
            (cat(&[&u32be(0)]), b""),
        ] {
            let t = run(
                x509(Choice::X509None),
                &[&cat(&[V38, &list(&[19])]), &head, &result],
                None,
            );
            assert_eq!(t.end, End::Failed(Error::VeNCryptSubtypeRefused), "{ack}");
            assert_eq!(
                t.sent,
                cat(&[V38, &[19], &[0, 2], &u32be(260)]),
                "nothing after the refusal"
            );
            // The stream may end anywhere on the way there, and it is still the refusal.
            let mut hs = Handshake::new(x509(Choice::X509None));
            let mut out = Outbound::new();
            feed(&mut hs, &mut out, &[&cat(&[V38, &list(&[19])]), &head]);
            let mut end = None;
            for b in &result {
                assert_eq!(hs.stage(), Stage::VeNCrypt);
                assert_eq!(hs.cut_off(), Some(Error::VeNCryptSubtypeRefused));
                hs.receive(std::slice::from_ref(b)).unwrap();
                end = hs.step(&mut out).err();
            }
            assert_eq!(end, Some(Error::VeNCryptSubtypeRefused), "{ack}");
            assert_eq!(hs.reason(), reason, "{ack}");
        }
    }
    // Empty subtype list.
    let t = run(
        x509(Choice::X509None),
        &[&cat(&[V38, &list(&[19])]), &[0, 2, 0, 0]],
        None,
    );
    assert_eq!(t.end, End::Failed(Error::VeNCryptNoSubtypes));
}

#[test]
fn vencrypt_only_with_rfb_3_8() {
    // A 3.7 server offering VeNCrypt and VNC auth: VNC auth, never VeNCrypt.
    let t = run(all(), &[&cat(&[V37, &list(&[19, 2])])], None);
    assert!(matches!(
        t.steps[0],
        Step::Chose {
            chosen: Outer::VncAuth,
            ..
        }
    ));
}

#[test]
fn starttls_requires_an_empty_read_buffer() {
    // The server sends plaintext right after the subtype ack (a STARTTLS injection): refused, never parsed.
    let t = run(
        x509(Choice::X509None),
        &[
            &cat(&[V38, &list(&[19])]),
            &cat(&[&vencrypt_subtypes(&[260]), &[1], &OK]),
        ],
        None,
    );
    assert_eq!(t.end, End::Failed(Error::BytesBeforeTls));
    // And through the API directly.
    let mut hs = Handshake::new(x509(Choice::X509None));
    let mut out = Outbound::new();
    let s = cat(&[V38, &list(&[19])]);
    let mut fed = 0;
    while fed < s.len() {
        fed += hs.receive(&s[fed..]).unwrap();
        let _ = hs.step(&mut out);
    }
    hs.proceed(&mut out).unwrap();
    let s = cat(&[&vencrypt_subtypes(&[260]), &[1]]);
    let mut fed = 0;
    let mut step = Step::NeedMore;
    while fed < s.len() {
        fed += hs.receive(&s[fed..]).unwrap();
        step = hs.step(&mut out).unwrap();
    }
    assert_eq!(
        step,
        Step::StartTls {
            subtype: Choice::X509None
        }
    );
    assert_eq!(
        hs.receive(&[0x16]),
        Err(Error::UnexpectedData { stage: Stage::Tls })
    );
    assert_eq!(
        hs.start_tls(1),
        Err(Error::UnexpectedData { stage: Stage::Tls }),
        "already poisoned"
    );
}

#[test]
fn x509plain_credentials_are_capped_never_cut() {
    let hello = cat(&[V38, &list(&[19])]);
    let base = cat(&[&vencrypt_subtypes(&[262]), &[1]]);
    let long = vec![b'a'; MAX_CREDENTIAL + 1];
    let ok = vec![b'a'; MAX_CREDENTIAL];
    let t = run(
        all(),
        &[&hello, &base, &OK],
        Some(&Secret::UserPassword {
            user: &ok,
            password: &ok,
        }),
    );
    assert_eq!(t.end, End::Incomplete(Stage::Init));
    for (u, p) in [(&long, &ok), (&ok, &long)] {
        let t = run(
            all(),
            &[&hello, &base, &OK],
            Some(&Secret::UserPassword {
                user: u,
                password: p,
            }),
        );
        assert_eq!(t.end, End::Failed(Error::CredentialTooLong));
        assert_eq!(
            t.sent,
            cat(&[V38, &[19], &[0, 2], &u32be(262)]),
            "nothing of the credentials sent"
        );
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Type 30: a Mac's account

/// Numbers of the right shape. `known_answers` in the module checks the arithmetic with a published prime.
fn mac_numbers(len: usize) -> (Vec<u8>, Vec<u8>) {
    let mut p = vec![0xff; len];
    p[len - 1] = 0xfb;
    let mut y = vec![0x11; len];
    y[0] = 0;
    (p, y)
}

fn mac_offer(g: u16, p: &[u8], y: &[u8]) -> Vec<u8> {
    cat(&[
        &g.to_be_bytes(),
        &u16::try_from(p.len()).unwrap().to_be_bytes(),
        p,
        y,
    ])
}

const ENTROPY: [u8; appledh::ENTROPY] = [0x5a; appledh::ENTROPY];
const ANNA: Secret<'static> = Secret::MacAccount {
    user: b"anna",
    password: b"pw",
    entropy: &ENTROPY,
};

fn accounts_first() -> Policy {
    Policy {
        account_first: true,
        ..all()
    }
}

#[test]
fn a_mac_account_signs_in() {
    for len in [appledh::MIN_LEN, 256, appledh::MAX_LEN] {
        let (p, y) = mac_numbers(len);
        let t = run(
            all(),
            &[
                &cat(&[V38, &list(&[30, 33, 36, 35])]),
                &mac_offer(2, &p, &y),
                &cat(&[&OK, &server_init(800, 600, b"Anna's Mac")]),
            ],
            Some(&ANNA),
        );
        let mut answer = [0; appledh::MAX_ANSWER];
        let n = appledh::answer(2, &p, &y, b"anna", b"pw", &ENTROPY, &mut answer).unwrap();
        assert_eq!(n, appledh::SEALED + len);
        assert_eq!(t.sent, cat(&[V38, &[30], &answer[..n], &[1]]), "{len}");
        assert!(
            t.steps
                .contains(&Step::NeedPassword(PasswordKind::MacAccount))
        );
        assert!(matches!(t.end, End::Done { .. }), "{:?}", t.end);
    }
}

/// What a real Mac sent and accepted, played back: our answer is the same byte for byte (`data/mac_15.txt` says where it is
/// from). The refusal is the same Mac's, to a wrong password.
#[test]
fn a_real_mac_let_this_answer_in() {
    let text = include_str!("data/mac_15.txt");
    let field = |name: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))
            .unwrap()
    };
    let bytes = |name: &str| -> Vec<u8> {
        let hex = field(name);
        (0..hex.len() / 2)
            .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
            .collect()
    };
    let mut entropy = [0; appledh::ENTROPY];
    let private = bytes("private");
    entropy[..private.len()].copy_from_slice(&private);
    entropy[appledh::MAX_LEN..].copy_from_slice(&bytes("fill"));
    let secret = Secret::MacAccount {
        user: field("user").as_bytes(),
        password: field("word").as_bytes(),
        entropy: &entropy,
    };
    let first = cat(&[b"RFB 003.889\n", &list(&bytes("types"))]);
    let offer = mac_offer(2, &bytes("p"), &bytes("y"));
    let name = [b'x'; 61];

    let t = run(
        accounts_first(),
        &[&first, &offer, &cat(&[&bytes("init"), &name])],
        Some(&secret),
    );
    assert_eq!(t.sent, cat(&[V38, &[30], &bytes("answer"), &[1]]));
    assert!(matches!(t.end, End::Done { .. }), "{:?}", t.end);

    let refusal = cat(&[
        &u32be(1),
        &reason(b"Authentication or authorization failure"),
    ]);
    let t = run(accounts_first(), &[&first, &offer, &refusal], Some(&secret));
    assert_eq!(t.end, End::Failed(Error::AuthFailed { too_many: false }));
}

/// TLS before everything; the account before the VNC password only where the session names a user; and where nothing else
/// is offered. Never with a version before 3.8 and never outside the allowed set.
#[test]
fn when_a_mac_account_is_chosen() {
    let chosen = |policy: Policy, version: &[u8], types: &[u8]| {
        let t = run(policy, &[&cat(&[version, &list(types)])], None);
        t.steps.iter().find_map(|s| match s {
            Step::Chose { chosen, .. } => Some(*chosen),
            _ => None,
        })
    };
    let (first, not) = (accounts_first(), all());
    assert_eq!(chosen(first, V38, &[30, 2]), Some(Outer::MacAccount));
    assert_eq!(chosen(not, V38, &[30, 2]), Some(Outer::VncAuth));
    assert_eq!(chosen(not, V38, &[30, 35]), Some(Outer::MacAccount));
    assert_eq!(chosen(first, V38, &[30, 2, 19]), Some(Outer::VeNCrypt));
    assert_eq!(chosen(first, V37, &[30, 2]), Some(Outer::VncAuth));
    assert_eq!(chosen(first, V37, &[30]), None);
    let without = Policy {
        allowed: AllowedSet::EMPTY.with(Choice::VncAuth),
        ..first
    };
    assert_eq!(chosen(without, V38, &[30, 2]), Some(Outer::VncAuth));
    assert_eq!(chosen(without, V38, &[30]), None);
}

/// Numbers that can't be used end it before anybody is asked, and nothing but the chosen type was sent.
#[test]
fn bad_numbers_of_a_mac_are_never_answered() {
    let hello = cat(&[V38, &list(&[30])]);
    let (p, y) = mac_numbers(128);
    let zero = vec![0; 128];
    for (offer, length) in [
        (vec![0, 2, 0, 0], 0),
        (vec![0, 2, 0, 64], 64),
        (vec![0, 2, 0, 129], 129),
        (vec![0, 2, 0xff, 0xff], u16::MAX),
        (mac_offer(1, &p, &y), 128),
        (mac_offer(2, &p, &zero), 128),
        (mac_offer(2, &p, &p), 128),
        (mac_offer(2, &zero, &y), 128),
    ] {
        let t = run(all(), &[&hello, &offer], Some(&ANNA));
        assert_eq!(t.end, End::Failed(Error::BadKeyExchange { length }));
        assert_eq!(t.sent, cat(&[V38, &[30]]));
        assert!(!t.steps.iter().any(|s| matches!(s, Step::NeedPassword(_))));
    }
}

#[test]
fn a_mac_answer_must_fit() {
    let hello = cat(&[V38, &list(&[30])]);
    let (p, y) = mac_numbers(128);
    let offer = mac_offer(2, &p, &y);
    let end = |s: &Secret<'_>| {
        let t = run(all(), &[&hello, &offer], Some(s));
        assert_eq!(t.sent, cat(&[V38, &[30]]), "nothing was sent");
        t.end
    };
    let long = [b'x'; appledh::MAX_FIELD + 1];
    let with = |user, password, entropy| Secret::MacAccount {
        user,
        password,
        entropy,
    };
    let refused = End::Failed(Error::CredentialTooLong);
    assert_eq!(end(&with(&long, b"pw", &ENTROPY)), refused);
    assert_eq!(end(&with(b"anna", &long, &ENTROPY)), refused);
    let refused = End::Failed(Error::CredentialZeroByte);
    assert_eq!(end(&with(b"an\0na", b"pw", &ENTROPY)), refused);
    assert_eq!(end(&with(b"anna", b"pa\0ss", &ENTROPY)), refused);
    let dead = [0; appledh::ENTROPY];
    assert_eq!(
        end(&with(b"anna", b"pw", &dead)),
        End::Failed(Error::BadKeyExchange { length: 128 })
    );
    // The answer to another question.
    assert_eq!(end(&Secret::Password(b"pw")), End::Failed(Error::Misuse));
}

// ---------------------------------------------------------------------------------------------------------------
// ServerInit and the hand-off

#[test]
fn server_init_limits() {
    let hello = cat(&[V38, &list(&[1])]);
    let t = run(all(), &[&hello, &OK, &server_init(3840, 2160, b"")], None);
    assert!(matches!(t.end, End::Done { .. }));
    for (w, h) in [(3841u16, 100u16), (100, 2161), (u16::MAX, u16::MAX)] {
        let t = run(all(), &[&hello, &OK, &server_init(w, h, b"")], None);
        assert_eq!(
            t.end,
            End::Failed(Error::DesktopTooLarge {
                width: w,
                height: h
            })
        );
    }
    for (w, h) in [(0u16, 100u16), (100, 0)] {
        let t = run(all(), &[&hello, &OK, &server_init(w, h, b"")], None);
        assert_eq!(t.end, End::Failed(Error::DesktopEmpty));
    }
    // A pixel budget with wide sides: two 2560x1440 monitors fit, a taller desktop of the same width does not.
    let wide = Policy {
        max_width: 8192,
        max_height: 8192,
        ..all()
    };
    let t = run(wide, &[&hello, &OK, &server_init(5120, 1440, b"")], None);
    assert!(matches!(t.end, End::Done { .. }));
    let t = run(wide, &[&hello, &OK, &server_init(5120, 2160, b"")], None);
    assert_eq!(
        t.end,
        End::Failed(Error::DesktopTooLarge {
            width: 5120,
            height: 2160
        })
    );
    let name = vec![b'n'; MAX_TEXT];
    let t = run(all(), &[&hello, &OK, &server_init(640, 480, &name)], None);
    assert_eq!(
        t.end,
        End::Done {
            consumed: 24 + MAX_TEXT,
            name: name.clone()
        }
    );
    let mut over = server_init(640, 480, b"");
    over.truncate(20);
    over.extend_from_slice(&u32be(MAX_TEXT as u32 + 1));
    let t = run(all(), &[&hello, &OK, &over], None);
    assert_eq!(t.end, End::Failed(Error::NameTooLong));
    // A name that is not UTF-8 comes back as bytes.
    let t = run(
        all(),
        &[&hello, &OK, &server_init(640, 480, &[0xff, 0xfe, b'x'])],
        None,
    );
    assert_eq!(
        t.end,
        End::Done {
            consumed: 27,
            name: vec![0xff, 0xfe, b'x']
        }
    );
    // The native format is reported, our own is fixed.
    let mut hs = Handshake::new(all());
    let mut out = Outbound::new();
    let init = feed(
        &mut hs,
        &mut out,
        &[&hello, &OK, &server_init(640, 480, b"")],
    );
    let Step::Done(init) = init else {
        panic!("{init:?}")
    };
    assert_eq!(init.pixel_format.bits_per_pixel, 16);
    assert!(init.pixel_format.true_colour);
    assert_eq!(
        PixelFormat::decode(&PixelFormat::BGRX32.encode()),
        PixelFormat::BGRX32
    );
    assert_eq!(
        PixelFormat::BGRX32.encode(),
        [32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]
    );
}

#[test]
fn bytes_after_server_init_are_left_for_the_decoder() {
    let init = server_init(640, 480, b"vm");
    // A FramebufferUpdate header right behind ServerInit, in the same read.
    let after = [0u8, 0, 0, 1];
    let last = cat(&[&init, &after]);
    let t = run(all(), &[&cat(&[V38, &list(&[1])]), &OK, &last], None);
    let End::Done { consumed, .. } = t.end else {
        panic!("{:?}", t.end)
    };
    assert_eq!(consumed, init.len());
}

#[test]
fn debug_output_holds_no_secret() {
    let s = Secret::UserPassword {
        user: b"alice",
        password: b"hunter2",
    };
    let d = format!("{s:?}");
    assert!(!d.contains("hunter2") && !d.contains("alice"), "{d}");
    let d = format!("{:?}", Secret::Password(b"hunter2"));
    assert!(!d.contains("hunter2"));
    let mut hs = Handshake::new(all());
    let mut out = Outbound::new();
    let s = cat(&[V38, &list(&[19]), &vencrypt_subtypes(&[262]), &[1]]);
    let mut fed = 0;
    while fed < s.len() {
        fed += hs.receive(&s[fed..]).unwrap();
        if let Ok(Step::Chose { .. }) = hs.step(&mut out) {
            hs.proceed(&mut out).unwrap();
        }
    }
    hs.start_tls(0).unwrap();
    hs.tls_done().unwrap();
    out.clear();
    hs.password(
        &Secret::UserPassword {
            user: b"alice",
            password: b"hunter2",
        },
        &mut out,
    )
    .unwrap();
    for d in [format!("{hs:?}"), format!("{out:?}")] {
        assert!(
            !d.contains("hunter2") && !d.contains("alice") && !d.contains("104"),
            "{d}"
        );
    }
    // Clear wipes: the buffer is empty afterwards.
    out.clear();
    assert!(out.is_empty() && out.as_slice().is_empty());
}

#[test]
fn stages_follow_the_handshake() {
    let mut hs = Handshake::new(x509(Choice::X509Plain));
    let mut out = Outbound::new();
    assert_eq!(hs.stage(), Stage::Version);
    feed(&mut hs, &mut out, &[V38]);
    assert_eq!(hs.stage(), Stage::Security);
    feed(&mut hs, &mut out, &[&list(&[19])]);
    assert_eq!(hs.stage(), Stage::VeNCrypt);
    assert_eq!(
        feed(&mut hs, &mut out, &[&vencrypt_subtypes(&[262]), &[1]]),
        Step::StartTls {
            subtype: Choice::X509Plain
        }
    );
    assert_eq!(hs.stage(), Stage::Tls);
    hs.start_tls(0).unwrap();
    hs.tls_done().unwrap();
    assert_eq!(hs.stage(), Stage::Auth);
    hs.password(
        &Secret::UserPassword {
            user: b"u",
            password: b"p",
        },
        &mut out,
    )
    .unwrap();
    assert_eq!(hs.stage(), Stage::Result);
    feed(&mut hs, &mut out, &[&OK]);
    assert_eq!(hs.stage(), Stage::Init);
    assert!(matches!(
        feed(&mut hs, &mut out, &[&server_init(8, 8, b"x")]),
        Step::Done(_)
    ));
    assert_eq!(hs.stage(), Stage::Done);
}

/// Feeds turns through the public API, saying Go at every Chose; returns the last step.
fn feed(hs: &mut Handshake, out: &mut Outbound, turns: &[&[u8]]) -> Step {
    let mut last = Step::NeedMore;
    for turn in turns {
        let mut fed = 0;
        loop {
            last = hs.step(out).unwrap();
            match last {
                Step::Chose { .. } => hs.proceed(out).unwrap(),
                Step::NeedMore if fed < turn.len() => fed += hs.receive(&turn[fed..]).unwrap(),
                _ => break,
            }
        }
    }
    last
}
