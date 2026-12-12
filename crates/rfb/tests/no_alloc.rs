//! The handshake allocates nothing once its state and the outbound buffer exist (VNC-ARCH-R2 §7): every read, step,
//! answer and failure path runs on the fixed buffers made by `Handshake::new` and `Outbound::new`.

#![allow(clippy::arithmetic_side_effects)]

use myxterm_rfb::{AllowedSet, Choice, Handshake, Outbound, Policy, Secret, Step};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        // SAFETY: forwarded to the system allocator with the caller's layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System.alloc` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        // SAFETY: forwarded to the system allocator.
        unsafe { System.realloc(ptr, layout, new) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn allocs() -> usize {
    ALLOCS.with(Cell::get)
}

const POLICY: Policy = Policy {
    allowed: AllowedSet::ALL,
    max_width: 3840,
    max_height: 2160,
    max_pixels: 3840 * 2160,
};

/// Runs server turns (built before counting starts) and returns the allocations made while handling them.
fn count(
    policy: Policy,
    turns: &[&[u8]],
    secret: &Secret<'_>,
) -> (usize, Result<Step, myxterm_rfb::Error>) {
    let mut hs = Handshake::new(policy);
    let mut out = Outbound::new();
    let before = allocs();
    let mut last = Ok(Step::NeedMore);
    'turns: for turn in turns {
        let mut fed = 0;
        loop {
            last = hs.step(&mut out);
            out.clear();
            let r = match last {
                Ok(Step::NeedMore) if fed < turn.len() => {
                    hs.receive(&turn[fed..]).map(|n| fed += n)
                }
                Ok(Step::NeedMore) => continue 'turns,
                Ok(Step::Chose { .. }) => hs.proceed(&mut out),
                Ok(Step::NeedPassword(_)) => hs.password(secret, &mut out),
                Ok(Step::StartTls { .. }) => {
                    hs.start_tls(turn.len() - fed).and_then(|()| hs.tls_done())
                }
                Ok(Step::Done(_)) | Err(_) => break 'turns,
            };
            if let Err(e) = r {
                last = Err(e);
                break 'turns;
            }
        }
    }
    let n = allocs() - before;
    (n, last)
}

fn turns() -> Vec<(Policy, Vec<Vec<u8>>, bool)> {
    let init: Vec<u8> = [
        &[7u8, 128, 4, 56][..],
        &[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0],
        &[0, 0, 0, 4],
        b"desk",
    ]
    .concat();
    let challenge = [7u8; 16];
    let ok = [0u8; 4];
    let x509 = |c: Choice| Policy {
        allowed: AllowedSet::EMPTY.with(c),
        ..POLICY
    };
    let vencrypt = |sub: u8| vec![0, 2, 0, 1, 0, 0, 1, sub, 1];
    vec![
        // None, VNC auth, 3.3, VeNCrypt X509None/X509Vnc/X509Plain, then failures.
        (
            POLICY,
            vec![
                [&b"RFB 003.008\n"[..], &[1, 1]].concat(),
                ok.to_vec(),
                init.clone(),
            ],
            true,
        ),
        (
            POLICY,
            vec![
                [&b"RFB 003.007\n"[..], &[1, 2]].concat(),
                challenge.to_vec(),
                [&ok[..], &init].concat(),
            ],
            false,
        ),
        (
            POLICY,
            vec![
                [&b"RFB 003.003\n"[..], &[0, 0, 0, 2], &challenge].concat(),
                [&ok[..], &init].concat(),
            ],
            false,
        ),
        (
            x509(Choice::X509None),
            vec![
                [&b"RFB 003.008\n"[..], &[1, 19]].concat(),
                vencrypt(4),
                [&ok[..], &init].concat(),
            ],
            true,
        ),
        (
            x509(Choice::X509Vnc),
            vec![
                [&b"RFB 003.008\n"[..], &[1, 19]].concat(),
                vencrypt(5),
                challenge.to_vec(),
                [&ok[..], &init].concat(),
            ],
            false,
        ),
        (
            x509(Choice::X509Plain),
            vec![
                [&b"RFB 003.008\n"[..], &[1, 19]].concat(),
                vencrypt(6),
                [&ok[..], &init].concat(),
            ],
            true,
        ),
        (
            POLICY,
            vec![[&b"RFB 003.008\n"[..], &[0, 0, 0, 0, 4], b"nope"].concat()],
            true,
        ),
        (
            POLICY,
            vec![
                [&b"RFB 003.008\n"[..], &[1, 2]].concat(),
                challenge.to_vec(),
                [&[0u8, 0, 0, 1, 0, 0, 0, 2][..], b"no"].concat(),
            ],
            false,
        ),
        (POLICY, vec![b"SSH-2.0-OpenSSH_9.9\r\n".to_vec()], true),
        (
            POLICY,
            vec![
                [&b"RFB 003.008\n"[..], &[1, 1]].concat(),
                ok.to_vec(),
                [&[255u8, 255, 255, 255][..], &init[4..]].concat(),
            ],
            true,
        ),
    ]
}

#[test]
fn no_allocation_while_handshaking() {
    let cases = turns();
    let password = Secret::Password(b"password");
    let credentials = Secret::UserPassword {
        user: b"user",
        password: b"password",
    };
    for (i, (policy, script, user)) in cases.iter().enumerate() {
        let script: Vec<&[u8]> = script.iter().map(Vec::as_slice).collect();
        let secret = if *user { &credentials } else { &password };
        let (n, last) = count(*policy, &script, secret);
        assert_eq!(n, 0, "case {i} allocated {n} times (ended {last:?})");
        // The first six reach ServerInit; the rest are failure paths.
        assert_eq!(
            matches!(last, Ok(Step::Done(_))),
            i < 6,
            "case {i}: {last:?}"
        );
    }
}

#[test]
fn the_counter_works() {
    let before = allocs();
    let v = std::hint::black_box(vec![1u8; 64]);
    assert!(allocs() > before);
    drop(v);
}
