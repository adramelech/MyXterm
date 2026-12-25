//! Sound from the remote computer (MS-RDPEA, docs/design/RDP_SOUND.md, PROTO-107): the static channel `rdpsnd` and the
//! dynamic channel `AUDIO_PLAYBACK_DVC`, IronRDP's protocol code, in front of one [`Player`] (`myxterm-rdp-sound`).
//!
//! The helper plays the sound itself; no sample crosses the pipe to the app. The server's bytes are untrusted:
//! - only 16-bit PCM is advertised, so no decoder of `ironrdp-rdpsnd` ever runs; its lossy channel and UDP path are not
//!   registered;
//! - a message longer than any valid one ([`MAX_PDU`]) is not looked at;
//! - an error in the channel's code switches sound off for this connection ([`Guarded`]) and never ends the desktop;
//! - the reply to a format list has at most four formats, whatever the list's length.
//!
//! Nothing of this is registered in a session without sound, and the microphone is never offered.

use ironrdp_core::impl_as_any;
use ironrdp_dvc::{DvcClientProcessor, DvcMessage, DvcProcessor};
use ironrdp_pdu::PduResult;
use ironrdp_pdu::gcc::ChannelName;
use ironrdp_rdpsnd::client::{Rdpsnd, RdpsndClientHandler, RdpsndDvc, RdpsndDvcState};
use ironrdp_rdpsnd::pdu::{AudioFormat, PitchPdu, VolumePdu, WaveFormat};
use ironrdp_rdpsnd::playout::{Period, PlayoutController, stretch};
use ironrdp_svc::{SvcClientProcessor, SvcMessage, SvcProcessor};
use myxterm_rdp::proto::{Command, SoundMode, SoundState};
use myxterm_rdp_sound::{Format, Lane, Output, Player, Playout, Status, Step, Timing, choose};
use std::borrow::Cow;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// The longest message of either channel: the 4-byte prolog and a body whose size is a 16-bit field.
const MAX_PDU: usize = 4 + u16::MAX as usize;
/// How much sound is kept ahead of the device: more hides more network jitter and lags further behind the picture.
/// Proposed, not measured.
const TARGET: Duration = Duration::from_millis(120);
/// What is kept beyond one block of the server. Windows 10 sends 186 ms at a time: with less than a block in hand the
/// sound runs dry before the next one comes.
const MARGIN: Duration = Duration::from_millis(80);
/// The app hears of a new state at most this often, however fast a server opens and closes its channel.
pub const REPORT_EVERY: Duration = Duration::from_millis(500);
/// After a handover the new server gets this long to open its sound channel before the app is told there is none.
pub const HANDOVER_GRACE: Duration = Duration::from_secs(3);

/// The sound of one session, kept over a server handover.
#[derive(Clone, Debug)]
pub struct Sound {
    pub player: Arc<Player>,
    changed: Arc<Notify>,
}

impl Sound {
    /// `None` (no sound in this session) only when the system gives no thread.
    pub fn start(output: impl Output, muted: bool) -> Option<Sound> {
        Self::start_with(output, muted, Timing::default())
    }

    pub fn start_with(output: impl Output, muted: bool, timing: Timing) -> Option<Sound> {
        let changed = Arc::new(Notify::new());
        let notify = changed.clone();
        let player = Player::start(
            output,
            || Box::new(Jitter::default()),
            timing,
            muted,
            move || notify.notify_one(),
        )
        .ok()?;
        Some(Sound {
            player: Arc::new(player),
            changed,
        })
    }

    pub fn state(&self) -> SoundState {
        match self.player.status() {
            Status::Off => SoundState::Off,
            Status::Ready => SoundState::Ready,
            Status::NoFormat => SoundState::NoFormat,
            Status::NoDevice => SoundState::NoDevice,
        }
    }

    /// The processor for the static channel.
    pub fn static_channel(&self) -> Guarded<Rdpsnd> {
        let channel = Rdpsnd::new(Box::new(self.handler(Lane::Static))).with_clock(clock());
        self.guard(channel, Lane::Static)
    }

    /// The processor for one opening of the dynamic channel.
    pub fn dynamic_channel(&self) -> Guarded<RdpsndDvc> {
        let state = RdpsndDvcState::new(Box::new(self.handler(Lane::Dynamic))).with_clock(clock());
        self.guard(state.channel(), Lane::Dynamic)
    }

    fn handler(&self, lane: Lane) -> Handler {
        Handler {
            player: self.player.clone(),
            lane,
        }
    }

    fn guard<P>(&self, channel: P, lane: Lane) -> Guarded<P> {
        Guarded {
            channel: Some(channel),
            player: self.player.clone(),
            lane,
        }
    }
}

/// Resolves when the sound's state may have changed; never in a session without sound.
pub async fn changed(sound: Option<&Sound>) {
    match sound {
        Some(s) => s.changed.notified().await,
        None => std::future::pending().await,
    }
}

/// For the server's latency accounting.
fn clock() -> ironrdp_rdpsnd::client::Clock {
    let start = Instant::now();
    Box::new(move || start.elapsed())
}

/// Mute, applied on the thread that reads the app's commands: at once, whatever the session is busy with (a backlog of
/// input, a handover, a slow network write).
#[derive(Clone, Default)]
pub struct Switch(Arc<Mutex<(bool, Option<Sound>)>>);

impl Switch {
    fn lock(&self) -> std::sync::MutexGuard<'_, (bool, Option<Sound>)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Looks at a command before it is queued. `true`: it was for the sound and is done.
    pub fn takes(&self, c: &Command) -> bool {
        let muted = match c {
            Command::Connect(r) => r.sound == SoundMode::Muted,
            Command::Mute(m) => *m,
            _ => return false,
        };
        let mut s = self.lock();
        s.0 = muted;
        if let Some(sound) = &s.1 {
            sound.player.set_muted(muted);
        }
        matches!(c, Command::Mute(_))
    }

    /// The session's sound with the mute state the app asked for so far.
    pub fn start(&self, output: impl Output) -> Option<Sound> {
        let mut s = self.lock();
        s.1 = Sound::start(output, s.0);
        s.1.clone()
    }
}

/// IronRDP's jitter and drift policy, as the player's.
#[derive(Default)]
struct Jitter(Option<PlayoutController>);

impl Playout for Jitter {
    fn restart(&mut self, rate: u32, block: usize) {
        let block = Duration::from_micros(block as u64 * 1_000_000 / u64::from(rate.max(1)));
        self.0 = Some(PlayoutController::new(rate, TARGET.max(block + MARGIN)));
    }

    fn next(&mut self, buffered: usize, requested: usize) -> Step {
        match self.0.as_mut().map(|c| c.next_period(buffered, requested)) {
            Some(Period::Play { skip, consume }) => Step::Play { skip, consume },
            Some(Period::Underrun { consume }) => Step::Underrun { consume },
            Some(Period::Silence) | None => Step::Silence,
        }
    }

    fn stretch(&self, input: &[i16], output: &mut [i16]) {
        stretch(input, 2, output);
    }
}

fn pcm(f: Format) -> AudioFormat {
    let channels = u16::from(f.channels);
    AudioFormat {
        format: WaveFormat::PCM,
        n_channels: channels,
        n_samples_per_sec: f.rate,
        n_avg_bytes_per_sec: f.rate * u32::from(channels) * 2,
        n_block_align: channels * 2,
        bits_per_sample: 16,
        data: None,
    }
}

/// What IronRDP's channel code calls.
#[derive(Debug)]
struct Handler {
    player: Arc<Player>,
    lane: Lane,
}

impl RdpsndClientHandler for Handler {
    /// Unused: [`Self::choose_formats`] answers.
    fn get_formats(&self) -> &[AudioFormat] {
        &[]
    }

    fn choose_formats(&self, server: &[AudioFormat]) -> Vec<AudioFormat> {
        let formats = choose(|f| {
            let want = pcm(f);
            server.iter().any(|s| want.matches_for_negotiation(s))
        });
        self.player.negotiated(self.lane, !formats.is_empty());
        formats.into_iter().map(pcm).collect()
    }

    fn wave(&mut self, format: &AudioFormat, _ts: u32, data: Cow<'_, [u8]>) {
        // `format` is one of ours (IronRDP looks the server's index up in the list we sent).
        let channels = if format.n_channels == 1 { 1 } else { 2 };
        self.player.wave(
            Format {
                rate: format.n_samples_per_sec,
                channels,
            },
            &data,
        );
    }

    fn playback_latency(&self) -> Duration {
        self.player.latency()
    }

    // Neither is announced as supported.
    fn set_volume(&mut self, _: VolumePdu) {}
    fn set_pitch(&mut self, _: PitchPdu) {}

    /// The server pauses, or negotiates again. What has arrived plays to its end; the device closes after the silence.
    fn close(&mut self) {}
}

/// Keeps a sound channel's faults inside the channel: an error, or a message longer than any valid one, switches it
/// off for this connection without a reply, and the desktop goes on.
#[derive(Debug)]
pub struct Guarded<P> {
    /// `None`: switched off.
    channel: Option<P>,
    player: Arc<Player>,
    lane: Lane,
}

impl<P> Guarded<P> {
    fn run<M>(
        &mut self,
        size: usize,
        f: impl FnOnce(&mut P) -> PduResult<Vec<M>>,
    ) -> PduResult<Vec<M>> {
        let Some(channel) = &mut self.channel else {
            return Ok(Vec::new());
        };
        if size <= MAX_PDU
            && let Ok(replies) = f(channel)
        {
            return Ok(replies);
        }
        self.channel = None;
        self.player.detached(self.lane);
        Ok(Vec::new())
    }
}

impl<P> Drop for Guarded<P> {
    fn drop(&mut self) {
        self.player.detached(self.lane);
    }
}

impl_as_any!(Guarded<Rdpsnd>);
impl_as_any!(Guarded<RdpsndDvc>);

impl SvcProcessor for Guarded<Rdpsnd> {
    fn channel_name(&self) -> ChannelName {
        Rdpsnd::NAME
    }

    fn process(&mut self, payload: &[u8]) -> PduResult<Vec<SvcMessage>> {
        self.run(payload.len(), |c| c.process(payload))
    }
}

impl SvcClientProcessor for Guarded<Rdpsnd> {}

impl DvcProcessor for Guarded<RdpsndDvc> {
    fn channel_name(&self) -> &str {
        ironrdp_rdpsnd::client::DVC_CHANNEL_NAME
    }

    fn start(&mut self, channel_id: u32) -> PduResult<Vec<DvcMessage>> {
        self.run(0, |c| c.start(channel_id))
    }

    fn process(&mut self, channel_id: u32, payload: &[u8]) -> PduResult<Vec<DvcMessage>> {
        self.run(payload.len(), |c| c.process(channel_id, payload))
    }

    fn close(&mut self, channel_id: u32) {
        if let Some(c) = &mut self.channel {
            c.close(channel_id);
        }
        self.player.detached(self.lane);
    }
}

impl DvcClientProcessor for Guarded<RdpsndDvc> {}
