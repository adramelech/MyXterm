//! Constitution section 4: once warm, a session allocates nothing: not for a packet with output, a key, an answer, a
//! beat, nor for a screen put back.

use myxterm_alloc_count::{count, serial};
use myxterm_mosh::fake::Server;
use myxterm_mosh::{Client, Datagram, Millis, SessionKey, Taken};

#[global_allocator]
static GLOBAL: myxterm_alloc_count::Counting = myxterm_alloc_count::Counting;

#[test]
fn a_warm_session_allocates_nothing() {
    let mut serial = serial();
    let key = || SessionKey::from_text(b"AAECAwQFBgcICQoLDA0ODw").unwrap();
    let mut now = 0;
    let mut client = Client::new(key(), 80, 24, Millis(now));
    let mut server = Server::new(&key());
    let mut d = Datagram::default();
    let (mut counted, mut steps) = (0, 0);
    for round in 0..6_000u64 {
        // Every fourth answer gets lost, so older screens are needed as well.
        let lost = round % 4 == 1;
        let quiet = round % 1_000 > 900;
        if round > 50 && !quiet && round % 5 == 0 {
            // Every line has the same length: what a warm session gets is not longer than before.
            let line = format!(
                "\x1b[{};1H\x1b[0;3{}m{round:06} 漢字 e\u{301}\x1b[K\r\n",
                round % 24 + 1,
                round % 8
            );
            server.output(line.as_bytes());
        }
        let mut packets = Vec::new();
        while server.send(Millis(now), &mut d) {
            packets.push(d.bytes().to_vec());
        }
        let warm = round > 3_000;
        let mut work = || {
            for p in &mut packets {
                client.receive(Millis(now), p);
            }
            if round > 50 && !quiet && round % 7 == 0 {
                assert_eq!(client.keys(Millis(now), b"k"), Taken::All);
            }
            if client.needs_drawing() {
                steps += client.screen().changed(client.shown()).count();
                client.drawn();
            }
            assert_eq!(client.events().count(), 0);
        };
        if warm {
            let n = count(&mut serial, &mut work);
            assert!(n.is_zero(), "round {round}: {n}");
            counted += 1;
        } else {
            work();
        }
        loop {
            let mut sent = false;
            let n = count(&mut serial, || sent = client.send(Millis(now), &mut d));
            assert!(!warm || n.is_zero(), "sending, round {round}: {n}");
            if !sent {
                break;
            }
            if !lost {
                server.receive(Millis(now), &mut d.bytes().to_vec());
            }
        }
        now += if quiet { 100 } else { 10 };
    }
    let c = client.counters();
    assert!(
        counted > 2_000 && steps > 500 && c.restored > 50 && c.resent > 5,
        "{counted} {steps} {c:?}"
    );
}
