//! The stdin thread's loop with a toy command set: frames, limits, the Disconnect flag, a full or closed queue.

use std::io::Cursor;
use std::time::{Duration, Instant};

use myxterm_helper::{
    End, Offer, Timing, disconnecting, offer_within, read_frame, serve, superseded,
};
use myxterm_remote_display::pipe::DecodeError;
use zeroize::Zeroizing;

#[derive(Debug, PartialEq)]
enum Toy {
    Key(u8),
    Secret(Vec<u8>),
    Disconnect,
}

fn decode(tag: u8, p: &[u8]) -> Result<Toy, DecodeError> {
    match (tag, p) {
        (1, [k]) => Ok(Toy::Key(*k)),
        (2, s) => Ok(Toy::Secret(s.to_vec())),
        (3, []) => Ok(Toy::Disconnect),
        _ => Err(DecodeError("unknown")),
    }
}

fn frame(tag: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = u32::try_from(payload.len() + 1)
        .unwrap()
        .to_le_bytes()
        .to_vec();
    f.push(tag);
    f.extend_from_slice(payload);
    f
}

const FAST: Timing = Timing {
    stall: Duration::from_millis(50),
    retry: Duration::from_millis(5),
    goodbye: Duration::ZERO,
    backstop: Duration::ZERO,
};

fn run(input: &[u8], max: usize) -> (Vec<Toy>, End) {
    let mut got = Vec::new();
    let end = serve(
        &mut Cursor::new(input.to_vec()),
        max,
        decode,
        |c| *c == Toy::Disconnect,
        &mut |c| {
            got.push(c);
            Offer::Sent
        },
        FAST,
    );
    (got, end)
}

#[test]
fn commands_are_read_until_the_end_of_stdin() {
    let mut s = frame(1, b"a");
    s.extend(frame(2, b"pw"));
    s.extend(frame(1, b"b"));
    let (got, end) = run(&s, 64);
    assert_eq!(
        got,
        vec![Toy::Key(b'a'), Toy::Secret(b"pw".to_vec()), Toy::Key(b'b')]
    );
    assert_eq!(end, End::Eof);
    assert_eq!(run(&[], 64), (vec![], End::Eof));
}

#[test]
fn bad_frames_end_the_session() {
    // Unknown command, zero length, a length past the per-protocol maximum, a truncated frame.
    assert_eq!(run(&frame(9, b""), 64).1, End::BadFrame);
    assert_eq!(run(&[0, 0, 0, 0, 1], 64).1, End::BadFrame);
    assert_eq!(run(&frame(2, &[7; 65]), 64).1, End::BadFrame);
    assert_eq!(run(&frame(2, &[7; 64]), 64).1, End::Eof);
    let mut cut = frame(2, b"secret");
    cut.truncate(cut.len() - 1);
    assert_eq!(run(&cut, 64).1, End::BadFrame);
    // What came before a bad frame was delivered.
    let mut s = frame(1, b"a");
    s.extend(frame(9, b""));
    assert_eq!(run(&s, 64), (vec![Toy::Key(b'a')], End::BadFrame));
}

#[test]
fn the_scratch_buffer_keeps_nothing() {
    let mut scratch = Zeroizing::new(Vec::new());
    let f = frame(2, b"hunter2");
    let got = read_frame(&mut Cursor::new(f), &mut scratch, 64, decode).unwrap();
    assert_eq!(got, Some(Toy::Secret(b"hunter2".to_vec())));
    assert!(scratch.is_empty());
    // Also after a decode error.
    let f = frame(1, b"too long for a key");
    assert!(read_frame(&mut Cursor::new(f), &mut scratch, 64, decode).is_err());
    assert!(scratch.is_empty());
}

#[test]
fn a_closed_queue_ends_reading() {
    let end = serve(
        &mut Cursor::new(frame(1, b"a")),
        64,
        decode,
        |c| *c == Toy::Disconnect,
        &mut |_| Offer::Closed,
        FAST,
    );
    assert_eq!(end, End::Gone);
}

#[test]
fn a_full_queue_is_retried_then_given_up() {
    // Room after three tries: delivered.
    let mut tries = 0;
    let mut offer = |c: Toy| {
        tries += 1;
        if tries < 3 {
            Offer::Full(c)
        } else {
            Offer::Sent
        }
    };
    assert_eq!(
        offer_within(&mut offer, Toy::Key(1), FAST.stall, FAST.retry),
        Ok(())
    );
    // Never room: given up after the stall time, not before, not much later.
    let t = Instant::now();
    let mut full = |c: Toy| Offer::Full(c);
    assert_eq!(
        offer_within(&mut full, Toy::Key(1), FAST.stall, FAST.retry),
        Err(End::Stalled)
    );
    let took = t.elapsed();
    assert!(took >= FAST.stall && took < FAST.stall * 20, "{took:?}");
    // The loop reports it.
    let end = serve(
        &mut Cursor::new(frame(1, b"a")),
        64,
        decode,
        |c| *c == Toy::Disconnect,
        &mut |c| Offer::Full(c),
        FAST,
    );
    assert_eq!(end, End::Stalled);
}

#[test]
fn the_disconnect_flag_is_set_before_the_disconnect_is_offered() {
    let mut s = frame(1, b"a");
    s.extend(frame(3, b""));
    let mut seen = Vec::new();
    let end = serve(
        &mut Cursor::new(s),
        64,
        decode,
        |c| *c == Toy::Disconnect,
        &mut |c: Toy| {
            seen.push((disconnecting(), c));
            Offer::Sent
        },
        FAST,
    );
    assert_eq!(end, End::Eof);
    assert_eq!(seen, vec![(false, Toy::Key(b'a')), (true, Toy::Disconnect)]);
    // What waits in front of a Disconnect is dropped; the Disconnect itself is not.
    assert!(superseded(false, true));
    assert!(!superseded(true, true));
    assert!(!superseded(false, false));
}
