//! Neither the device callback nor the network side allocates per wave (constitution section 4).

use myxterm_rdp_sound::{
    Feed, Format, Output, Player, Playout, Source, Step, Timing, Unavailable, fill,
};
use std::sync::mpsc;

#[global_allocator]
static GLOBAL: myxterm_alloc_count::Counting = myxterm_alloc_count::Counting;

struct Plain;
impl Playout for Plain {
    fn restart(&mut self, rate: u32, _block: usize) -> usize {
        rate as usize
    }
    fn resize(&mut self, _block: usize) {}
    fn next(&mut self, buffered: usize, requested: usize) -> Step {
        if buffered < requested {
            Step::Underrun { consume: buffered }
        } else {
            Step::Play {
                skip: 0,
                consume: requested,
            }
        }
    }
    fn stretch(&self, input: &[i16], output: &mut [i16]) {
        let n = input.len().min(output.len());
        output[..n].copy_from_slice(&input[..n]);
        output[n..].fill(0);
    }
}

struct HandOver(mpsc::Sender<Feed>);
impl Output for HandOver {
    type Stream = ();
    fn open(&mut self, source: &Source) -> Result<(), Unavailable> {
        self.0.send(source.feed(48_000).ok_or(Unavailable)?).ok();
        Ok(())
    }
}

#[test]
fn a_playing_session_allocates_nothing() {
    let mut serial = myxterm_alloc_count::serial();
    let (tx, rx) = mpsc::channel();
    let player = Player::start(
        HandOver(tx),
        || Box::new(Plain),
        Timing {
            silence: std::time::Duration::from_secs(600),
            ..Timing::default()
        },
        false,
        || {},
    )
    .expect("a thread");
    let format = |rate| Format { rate, channels: 2 };
    let block = [1u8; 1920];
    player.wave(format(48_000), &block);
    let mut feed = rx.recv().expect("opened");
    // Until the player thread has settled.
    while player.latency().is_zero() {
        std::thread::yield_now();
    }
    std::thread::sleep(std::time::Duration::from_millis(50));
    let mut scratch = vec![0i16; Feed::STEP * 2];
    let mut out = vec![0f32; 480 * 2];
    let n = myxterm_alloc_count::count(&mut serial, || {
        for i in 0..1000 {
            player.wave(format(if i % 100 == 0 { 44_100 } else { 48_000 }), &block);
            fill(&mut feed, &mut out, 2, &mut scratch, |s| {
                f32::from(s) / 32768.0
            });
            player.set_muted(i % 50 == 0);
        }
    });
    assert!(n.is_zero(), "{n}");
}
