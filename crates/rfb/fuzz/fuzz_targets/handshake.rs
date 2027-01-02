//! The RFB handshake on arbitrary server bytes in arbitrary reads, with an engine that answers every wait at once.
//! Byte 0 picks the policy (low 6 bits), whether a password is given and whether an account goes first; byte 1 the read size; the rest is the server.
//! Must never panic; a read never takes more than it was given; an error poisons the machine for good and leaves the
//! outbound buffer as it was; the choice, the desktop size and the name always respect the policy and the caps.

#![no_main]

use libfuzzer_sys::fuzz_target;
use myxterm_rfb::handshake::{MAX_TEXT, OUT_CAP};
use myxterm_rfb::{AllowedSet, Choice, Handshake, Outbound, Outer, Policy, Secret, Step, Version};

const CHOICES: [Choice; 6] = [
    Choice::None,
    Choice::VncAuth,
    Choice::X509None,
    Choice::X509Vnc,
    Choice::X509Plain,
    Choice::MacAccount,
];

fuzz_target!(|data: &[u8]| {
    let [mode, size, server @ ..] = data else {
        return;
    };
    let allowed = CHOICES
        .iter()
        .enumerate()
        .filter(|(i, _)| mode & (1 << i) != 0)
        .fold(AllowedSet::EMPTY, |a, (_, c)| a.with(*c));
    let policy = Policy {
        allowed,
        max_width: 4096,
        max_height: 4096,
        max_pixels: 4096 * 4096,
        account_first: mode & 0x80 != 0,
    };
    let answer = mode & 0x40 != 0;
    let read = usize::from(size % 31) + 1;

    let mut hs = Handshake::new(policy);
    let mut out = Outbound::new();
    let mut failed = None;
    let mut chunks = server.chunks(read);
    let mut data: &[u8] = &[];
    loop {
        if let Some(e) = failed {
            // Poisoned: every call returns the same error and sends nothing.
            let len = out.len();
            assert_eq!(hs.step(&mut out), Err(e));
            assert_eq!(hs.receive(b"x"), Err(e));
            assert_eq!(hs.proceed(&mut out), Err(e));
            assert_eq!(out.len(), len);
            assert!(hs.desktop_name().is_empty());
            assert!(hs.reason().len() <= MAX_TEXT);
            return;
        }
        let len = out.len();
        let step = match hs.step(&mut out) {
            Ok(s) => s,
            Err(e) => {
                assert_eq!(out.len(), len, "a failing step leaves `out` as it was");
                failed = Some(e);
                continue;
            }
        };
        assert!(out.len() <= OUT_CAP);
        out.clear();
        let r = match step {
            Step::NeedMore => {
                if data.is_empty() {
                    match chunks.next() {
                        Some(c) => data = c,
                        None => return,
                    }
                }
                hs.receive(data).map(|n| {
                    assert!(n <= data.len(), "took {n} of {}", data.len());
                    data = &data[n..];
                })
            }
            Step::Chose {
                version,
                offered,
                chosen,
            } => {
                let choice = match chosen {
                    Outer::None => Some(Choice::None),
                    Outer::VncAuth => Some(Choice::VncAuth),
                    Outer::VeNCrypt => None,
                    Outer::MacAccount => {
                        assert_eq!(version, Version::V3_8, "a Mac account only with 3.8");
                        Some(Choice::MacAccount)
                    }
                };
                match choice {
                    Some(c) => assert!(allowed.contains(c), "{c:?} outside {allowed:?}"),
                    None => {
                        assert_eq!(version, Version::V3_8, "VeNCrypt only with 3.8");
                        assert!(CHOICES[2..5].iter().any(|c| allowed.contains(*c)));
                    }
                }
                assert!(offered.contains(chosen.number()));
                hs.proceed(&mut out)
            }
            Step::StartTls { subtype } => {
                assert!(
                    allowed.contains(subtype) && subtype.is_tls(),
                    "{subtype:?} outside {allowed:?}"
                );
                // Bytes the engine holds go to start_tls (an error unless zero); TLS then "succeeds".
                let held = data.len();
                data = &[];
                hs.start_tls(held).and_then(|()| hs.tls_done())
            }
            Step::NeedPassword(_) if !answer => return,
            Step::NeedPassword(kind) => {
                let secret = match kind {
                    myxterm_rfb::PasswordKind::VncPassword => Secret::Password(b"password"),
                    myxterm_rfb::PasswordKind::UserPassword => Secret::UserPassword {
                        user: b"u",
                        password: b"p",
                    },
                    myxterm_rfb::PasswordKind::MacAccount => Secret::MacAccount {
                        user: b"u",
                        password: b"p",
                        entropy: &[0x5a; myxterm_rfb::appledh::ENTROPY],
                    },
                };
                hs.password(&secret, &mut out)
            }
            Step::Done(init) => {
                assert!(init.width > 0 && init.height > 0);
                assert!(init.width <= 4096 && init.height <= 4096);
                assert!(hs.desktop_name().len() <= MAX_TEXT);
                assert_eq!(
                    hs.receive(data),
                    Ok(0),
                    "bytes after ServerInit are the decoder's"
                );
                return;
            }
        };
        if let Err(e) = r {
            failed = Some(e);
        }
    }
});
