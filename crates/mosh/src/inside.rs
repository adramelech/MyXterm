//! The parsers by themselves, for the fuzz targets: they take what a hostile server can choose.

use crate::datagram::Head;
use crate::inflate::Inflater;
use crate::limits::{MAX_INFLATED, MAX_PARTS};
use crate::pieces::{Added, Pieces};
use crate::wire::{Instruction, Part, Parts};

/// Pieces from one buffer: a head of 14 bytes, a length, the piece.
pub fn pieces(mut data: &[u8]) {
    let mut p = Pieces::default();
    let mut inflater = Inflater::default();
    while let Some((head, rest)) = Head::read(data) {
        let Some((&n, rest)) = rest.split_first() else {
            return;
        };
        let (body, rest) = rest.split_at(rest.len().min(usize::from(n)));
        if p.add(&head, body) == Added::Complete {
            let _ = inflater.run(p.whole());
        }
        data = rest;
    }
}

/// One instruction's bytes, as they come out of the pieces.
pub fn inflate(data: &[u8]) {
    let mut i = Inflater::default();
    let whole = i.run([data].into_iter()).map(<[u8]>::to_vec);
    assert!(whole.as_ref().is_ok_and(|w| w.len() <= MAX_INFLATED) || whole.is_err());
    assert_eq!(
        whole.as_deref().ok(),
        i.run(data.chunks(3)).ok(),
        "where it is cut must not matter"
    );
}

/// An unpacked message and its diff.
pub fn message(data: &[u8]) {
    if let Ok(i) = Instruction::read(data) {
        let mut again = Vec::new();
        i.write(&mut again);
        assert_eq!(Instruction::read(&again), Ok(i));
        if let Ok(p) = Parts::check(i.diff) {
            let bytes: usize = p
                .iter()
                .map(|p| if let Part::Bytes(b) = p { b.len() } else { 0 })
                .sum();
            assert!(p.iter().count() <= MAX_PARTS && bytes <= i.diff.len());
        }
    }
}

/// A whole session under a script: packets of a hostile server that has the key, times, keys, sizes. What must hold
/// whatever it says: no panic, bounded memory, only screens we have are confirmed, our numbers only go up.
pub fn session(mut script: &[u8]) {
    use crate::fake::Server;
    use crate::limits::{MAX_FRAME_BYTES, MAX_FRAMES};
    use crate::{Client, Datagram, Millis, SessionKey};

    let key =
        || SessionKey::from_text(b"AAECAwQFBgcICQoLDA0ODw").unwrap_or_else(|_| unreachable!());
    let mut now = 0u64;
    let mut client = Client::new(key(), 80, 24, Millis(now));
    let mut server = Server::new(&key());
    let (mut out, mut last) = (Datagram::default(), None);
    while let Some((&what, rest)) = script.split_first() {
        let (&n, rest) = rest.split_first().unwrap_or((&0, &[]));
        let (data, rest) = rest.split_at(rest.len().min(usize::from(n)));
        script = rest;
        let number = |i: usize| u64::from(data.get(i).copied().unwrap_or(0));
        match what % 8 {
            0 => now += u64::from(n) * 20,
            1 => drop(client.keys(Millis(now), data)),
            2 => client.size(number(0) as u16 * 3, number(1) as u16),
            3 => server.raw(data),
            4 => {
                let diff = Server::screen_diff(data.get(4..).unwrap_or_default());
                server.instruction(number(0), number(1), number(2), number(3), &diff);
            }
            5 => server.instruction(
                number(0),
                number(1),
                number(2),
                number(3),
                data.get(4..).unwrap_or_default(),
            ),
            6 => {
                let mut p = server.sealed(data);
                client.receive(Millis(now), &mut p);
            }
            _ if n == 77 => client.close(Millis(now)),
            _ => client.drawn(),
        }
        while server.send(Millis(0), &mut out) {
            client.receive(Millis(now), &mut out.bytes().to_vec());
        }
        for _ in 0..200 {
            if !client.send(Millis(now), &mut out) {
                break;
            }
            let number = out
                .bytes()
                .first_chunk::<8>()
                .map(|b| u64::from_be_bytes(*b));
            assert!(
                number > last && number.is_some_and(|n| n >> 63 == 0),
                "{number:?} after {last:?}"
            );
            last = number;
        }
        assert!(
            !client.send(Millis(now), &mut out),
            "always something to send"
        );
        assert!(client.deadline(Millis(now)).is_none_or(|t| t.0 > now));
        let (frames, bytes) = client.kept();
        assert!(frames <= MAX_FRAMES && bytes <= MAX_FRAME_BYTES);
        assert!(client.events().count() <= 17);
        let cells = client.screen().cols() * client.screen().rows().len();
        assert!(client.screen().overrun() <= 4 * cells + 20_000);
        let (x, y) = client.screen().cursor();
        assert!(y < client.screen().rows().len() && x < client.screen().cols());
        let _ = client.health(Millis(now));
    }
}
