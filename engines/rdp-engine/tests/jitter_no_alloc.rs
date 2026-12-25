//! The device callback allocates nothing with the policy the helper really uses: 44.1 kHz blocks of changing length to
//! a 48 kHz device (constitution section 4). A test binary of its own, because the helper's allocator is the capped one.

#[path = "../src/jitter.rs"]
mod jitter;

use myxterm_rdp_sound::{Feed, Format, Output, Player, Source, Timing, Unavailable, fill};
use std::sync::mpsc;

#[global_allocator]
static GLOBAL: myxterm_alloc_count::Counting = myxterm_alloc_count::Counting;

struct HandOver(mpsc::Sender<Feed>);
impl Output for HandOver {
    type Stream = ();
    fn open(&mut self, source: &Source) -> Result<(), Unavailable> {
        self.0.send(source.feed(48_000).ok_or(Unavailable)?).ok();
        Ok(())
    }
}

#[test]
fn sound_with_the_real_policy_allocates_nothing() {
    let mut serial = myxterm_alloc_count::serial();
    let (tx, rx) = mpsc::channel();
    let player = Player::start(
        HandOver(tx),
        || Box::new(jitter::Jitter::default()),
        Timing {
            silence: std::time::Duration::from_secs(600),
            ..Timing::default()
        },
        false,
        || {},
    )
    .expect("a thread");
    let format = Format {
        rate: 44_100,
        channels: 2,
    };
    let block = [1, 2].repeat(8192 * 2);
    player.wave(format, &block);
    let mut feed = rx.recv().expect("opened");
    while player.latency().is_zero() {
        std::thread::yield_now();
    }
    std::thread::sleep(std::time::Duration::from_millis(50));
    let mut scratch = vec![0i16; Feed::STEP * 2];
    let mut out = vec![0f32; 480 * 2];
    let mut sounding = 0;
    let n = myxterm_alloc_count::count(&mut serial, || {
        let mut due = 0;
        for i in 0..6000usize {
            // Blocks of 186 ms and of 20 ms by turns of ten seconds, and a pause in every twentieth.
            if i * 441 >= due && i % 2000 < 1900 {
                let frames = if i / 1000 % 2 == 0 { 8192 } else { 882 };
                player.wave(format, &block[..frames * 4]);
                due = i * 441 + frames;
            }
            fill(&mut feed, &mut out, 2, &mut scratch, |s| {
                f32::from(s) / 32768.0
            });
            sounding += usize::from(out[0] != 0.0);
        }
    });
    assert!(n.is_zero(), "{n}");
    assert!((5000..6000).contains(&sounding), "{sounding} periods");
}
