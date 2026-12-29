//! Sound from a fake server through the real channel code (IronRDP's, behind [`sound::Guarded`]) to a fake device.
//! The server side is IronRDP's own encoder for good messages and hand-made bytes for hostile ones.

use super::sound::{self, Guarded, Sound, Switch};
use ironrdp_core::encode_vec;
use ironrdp_dvc::{DrdynvcClient, DvcProcessor};
use ironrdp_rdpsnd::client::{Rdpsnd, RdpsndDvc};
use ironrdp_rdpsnd::pdu::{
    AudioFormat, ServerAudioFormatPdu, ServerAudioOutputPdu, TrainingPdu, Version, Wave2Pdu,
    WaveFormat, WavePdu,
};
use ironrdp_svc::SvcProcessor;
use myxterm_rdp::proto::{Command, SoundMode, SoundState};
use myxterm_rdp_sound::{Feed, Output, Source, Status, Timing, Unavailable};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A 48 kHz device the test pulls.
#[derive(Clone, Default)]
pub(crate) struct Device {
    feed: Arc<Mutex<Option<Feed>>>,
    opens: Arc<AtomicUsize>,
    missing: bool,
}

pub(crate) struct Open(Device);
impl Drop for Open {
    fn drop(&mut self) {
        *self.0.feed.lock().unwrap() = None;
    }
}

impl Output for Device {
    type Stream = Open;
    fn open(&mut self, source: &Source) -> Result<Open, Unavailable> {
        self.opens.fetch_add(1, SeqCst);
        if self.missing {
            return Err(Unavailable);
        }
        *self.feed.lock().unwrap() = source.feed(48_000);
        Ok(Open(self.clone()))
    }
}

impl Device {
    fn is_open(&self) -> bool {
        self.feed.lock().unwrap().is_some()
    }

    /// The next `ms` of sound, in 10 ms periods as a device asks for them.
    fn pull(&self, ms: usize) -> Vec<i16> {
        let mut all = Vec::new();
        let mut feed = self.feed.lock().unwrap();
        let feed = feed.as_mut().expect("the device is open");
        for _ in 0..ms / 10 {
            let mut period = [1i16; 960];
            feed.render(&mut period);
            all.extend(period);
        }
        all
    }
}

fn until(what: &str, f: impl Fn() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(20), "waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

pub(crate) fn session() -> (Sound, Device) {
    let device = Device::default();
    let timing = Timing {
        silence: Duration::from_secs(600),
        ..Timing::default()
    };
    (
        Sound::start_with(device.clone(), false, timing).expect("a thread"),
        device,
    )
}

/// Either channel, as the test's server sees it: message in, replies out.
trait Channel {
    fn send(&mut self, message: &[u8]) -> Vec<Vec<u8>>;

    fn pdu(&mut self, pdu: ServerAudioOutputPdu<'_>) -> Vec<Vec<u8>> {
        self.send(&encode_vec(&pdu).expect("a valid message"))
    }

    /// Format list and training, up to the point where waves may come. Returns the client's formats.
    fn negotiate(&mut self, formats: Vec<AudioFormat>) -> Vec<(u16, u16, u32, u16)> {
        let replies = self.pdu(ServerAudioOutputPdu::AudioFormat(ServerAudioFormatPdu {
            version: Version::V8,
            formats,
        }));
        assert_eq!(replies.len(), 2, "formats and quality mode");
        let ours = client_formats(&replies[0]);
        let replies = self.pdu(ServerAudioOutputPdu::Training(TrainingPdu {
            timestamp: 9,
            data: vec![0; 100],
        }));
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0][0], 6, "training confirm");
        ours
    }

    fn wave(&mut self, format_no: u16, block_no: u8, pcm: &[u8]) -> Vec<Vec<u8>> {
        self.pdu(ServerAudioOutputPdu::Wave2(Wave2Pdu {
            timestamp: 100,
            format_no,
            block_no,
            audio_timestamp: 100,
            data: pcm.into(),
        }))
    }
}

impl Channel for Guarded<Rdpsnd> {
    fn send(&mut self, message: &[u8]) -> Vec<Vec<u8>> {
        self.process(message)
            .expect("never an error")
            .iter()
            .map(|m| m.encode_unframed_pdu().expect("encode"))
            .collect()
    }
}

impl Channel for Guarded<RdpsndDvc> {
    fn send(&mut self, message: &[u8]) -> Vec<Vec<u8>> {
        DvcProcessor::process(self, 5, message)
            .expect("never an error")
            .iter()
            .map(|m| encode_vec(m.as_ref()).expect("encode"))
            .collect()
    }
}

/// Tag, channels, rate and bits of every format in a CLIENT_AUDIO_VERSION_AND_FORMATS message.
fn client_formats(m: &[u8]) -> Vec<(u16, u16, u32, u16)> {
    let u16_at = |i: usize| u16::from_le_bytes([m[i], m[i + 1]]);
    assert_eq!(m[0], 7, "SNDC_FORMATS");
    assert_eq!(u16_at(16), 0, "no UDP port");
    let flags = u32::from_le_bytes(m[4..8].try_into().unwrap());
    assert_eq!(flags, 1, "alive, neither volume nor pitch");
    let n = usize::from(u16_at(18));
    let mut at = 24;
    let mut all = Vec::new();
    for _ in 0..n {
        let rate = u32::from_le_bytes(m[at + 4..at + 8].try_into().unwrap());
        all.push((u16_at(at), u16_at(at + 2), rate, u16_at(at + 14)));
        assert_eq!(u16_at(at + 16), 0, "PCM has no extra bytes");
        at += 18;
    }
    assert_eq!(at, m.len());
    all
}

fn format(tag: WaveFormat, channels: u16, rate: u32, bits: u16) -> AudioFormat {
    AudioFormat {
        format: tag,
        n_channels: channels,
        n_samples_per_sec: rate,
        n_avg_bytes_per_sec: rate * u32::from(channels) * u32::from(bits) / 8,
        n_block_align: channels * bits / 8,
        bits_per_sample: bits,
        data: None,
    }
}

fn pcm(channels: u16, rate: u32) -> AudioFormat {
    format(WaveFormat::PCM, channels, rate, 16)
}

/// What a Windows server offers, roughly.
fn windows() -> Vec<AudioFormat> {
    vec![
        AudioFormat {
            data: Some(vec![0; 12]),
            ..format(WaveFormat::AAC_MS, 2, 44_100, 16)
        },
        pcm(2, 44_100),
        format(WaveFormat::MULAW, 2, 44_100, 8),
        pcm(1, 22_050),
        pcm(2, 22_050),
        format(WaveFormat::PCM, 2, 44_100, 8),
    ]
}

fn tone(frames: usize, channels: usize, v: i16) -> Vec<u8> {
    std::iter::repeat_n(v.to_le_bytes(), frames * channels)
        .flatten()
        .collect()
}

/// Whether `v` played for at least `ms`.
fn heard(samples: &[i16], v: i16, ms: usize) -> bool {
    samples.iter().filter(|s| **s == v).count() >= ms * 96
}

/// The whole way on one channel: formats, waves of both kinds, latency, mute, close, a new negotiation.
fn plays(mut c: impl Channel, sound: &Sound, device: &Device) {
    assert_eq!(sound.state(), SoundState::Off);
    // PCM only, never AAC, mu-law, 8 bit or the fallback rate.
    assert_eq!(c.negotiate(windows()), [(1, 2, 44_100, 16)]);
    assert_eq!(sound.state(), SoundState::Ready);
    assert_eq!(device.opens.load(SeqCst), 0, "nothing to play yet");

    // 200 ms in blocks of 20 ms, each confirmed.
    for i in 0..10u8 {
        let replies = c.wave(0, i, &tone(882, 2, 1000));
        assert_eq!(replies.len(), 1);
        assert_eq!((replies[0][0], replies[0][6]), (5, i), "wave confirm");
    }
    until("the device", || device.is_open());
    assert!(heard(&device.pull(200), 1000, 150));
    device.pull(500);

    // The older two-message form: the first four bytes travel in the header message.
    let data = tone(8820, 2, 1234);
    assert!(
        c.pdu(ServerAudioOutputPdu::Wave(WavePdu {
            timestamp: 1,
            format_no: 0,
            block_no: 77,
            data_prefix: data[..4].try_into().unwrap(),
            audio_length: data.len() as u16,
        }))
        .is_empty()
    );
    let mut rest = vec![0; 4];
    rest.extend(&data[4..]);
    let replies = c.send(&rest);
    assert_eq!((replies[0][0], replies[0][6]), (5, 77));
    // One block alone starts once the buffer sees that no more comes.
    assert!(heard(&device.pull(600), 1234, 150));
    device.pull(500);

    // The confirm carries what is still to be played: 200 ms wait, so at least 200 is added to the timestamp of 100.
    let replies = c.wave(0, 1, &tone(8820, 2, 5));
    let stamp = u16::from_le_bytes([replies[0][4], replies[0][5]]);
    assert!((290..5000).contains(&stamp), "{stamp}");

    // Muted: silence at once, and what came in meanwhile is never played.
    sound.player.set_muted(true);
    c.wave(0, 2, &tone(8820, 2, 6));
    assert!(device.pull(300).iter().all(|s| *s == 0));
    sound.player.set_muted(false);
    assert!(device.pull(300).iter().all(|s| *s == 0));
    c.wave(0, 3, &tone(8820, 2, 7));
    assert!(heard(&device.pull(600), 7, 150));

    // Close: what has arrived still plays. Then another negotiation, now with better formats, mono included.
    c.wave(0, 4, &tone(8820, 2, 8));
    c.pdu(ServerAudioOutputPdu::Close);
    assert!(heard(&device.pull(600), 8, 100));
    let ours = c.negotiate(vec![
        pcm(1, 48_000),
        pcm(2, 44_100),
        pcm(2, 48_000),
        pcm(2, 22_050),
    ]);
    assert_eq!(
        ours,
        [(1, 2, 48_000, 16), (1, 2, 44_100, 16), (1, 1, 48_000, 16)],
        "our order, the server's formats"
    );
    device.pull(500);
    c.wave(2, 5, &tone(9600, 1, 9));
    assert!(heard(&device.pull(600), 9, 150), "mono on both sides");
    assert_eq!(device.opens.load(SeqCst), 1);

    drop(c);
    assert_eq!(sound.state(), SoundState::Off, "the channel is gone");
}

#[test]
fn sound_plays_over_the_static_channel() {
    let (sound, device) = session();
    plays(sound.static_channel(), &sound, &device);
}

#[test]
fn sound_plays_over_the_dynamic_channel() {
    let (sound, device) = session();
    let mut c = sound.dynamic_channel();
    assert!(c.start(5).expect("start").is_empty());
    plays(c, &sound, &device);
    // Opened again, as servers do.
    let mut c = sound.dynamic_channel();
    c.start(6).expect("start");
    c.negotiate(windows());
    assert_eq!(sound.state(), SoundState::Ready);
    c.close(6);
    assert_eq!(sound.state(), SoundState::Off);
}

#[test]
fn a_server_without_pcm_gets_no_sound_and_the_channel_lives() {
    let (sound, device) = session();
    let mut c = sound.static_channel();
    let none = c.negotiate(vec![
        format(WaveFormat::MULAW, 2, 44_100, 8),
        format(WaveFormat::PCM, 2, 44_100, 24),
        format(WaveFormat::PCM, 6, 48_000, 16),
        pcm(2, 96_000),
        pcm(2, 0),
        // PCM with extra bytes isn't the PCM we ask for.
        AudioFormat {
            data: Some(vec![1]),
            ..pcm(2, 44_100)
        },
    ]);
    assert!(none.is_empty());
    assert_eq!(sound.state(), SoundState::NoFormat);
    // Waves for formats that weren't agreed.
    for i in [0, 1, u16::MAX] {
        c.wave(i, 1, &tone(480, 2, 5));
    }
    assert_eq!(device.opens.load(SeqCst), 0);
    // Only 22.05 kHz: taken.
    assert_eq!(c.negotiate(vec![pcm(2, 22_050)]), [(1, 2, 22_050, 16)]);
    assert_eq!(sound.state(), SoundState::Ready);
}

#[test]
fn no_device_is_a_state_not_an_end() {
    let device = Device {
        missing: true,
        ..Device::default()
    };
    let sound = Sound::start_with(device.clone(), false, Timing::default()).unwrap();
    let mut c = sound.static_channel();
    c.negotiate(windows());
    for i in 0..50 {
        assert_eq!(c.wave(0, i, &tone(882, 2, 5)).len(), 1, "still confirmed");
    }
    until("the state", || sound.state() == SoundState::NoDevice);
    assert_eq!(device.opens.load(SeqCst), 1);
}

/// Everything hostile a server can put on the channel: no error reaches the session, no panic, nothing grows.
#[test]
fn hostile_input_stays_in_the_channel() {
    // Garbage in every state, and every message cut short anywhere.
    let good: Vec<Vec<u8>> = [
        ServerAudioOutputPdu::AudioFormat(ServerAudioFormatPdu {
            version: Version::V8,
            formats: windows(),
        }),
        ServerAudioOutputPdu::Training(TrainingPdu {
            timestamp: 0,
            data: vec![1; 20],
        }),
        ServerAudioOutputPdu::Wave(WavePdu {
            timestamp: 0,
            format_no: 0,
            block_no: 0,
            data_prefix: [1; 4],
            audio_length: 64,
        }),
        ServerAudioOutputPdu::Wave2(Wave2Pdu {
            timestamp: 0,
            format_no: 0,
            block_no: 0,
            audio_timestamp: 0,
            data: tone(16, 2, 5).into(),
        }),
        ServerAudioOutputPdu::Close,
    ]
    .iter()
    .map(|p| encode_vec(p).unwrap())
    .collect();
    let (sound, _device) = session();
    for ready in [false, true] {
        for m in &good {
            for cut in 0..=m.len() {
                let mut c = sound.static_channel();
                if ready {
                    c.negotiate(windows());
                }
                c.send(&m[..cut]);
                // Whatever that did, the next message is taken without an error.
                c.send(&good[3]);
            }
        }
        // Any type byte, any body size, short and long bodies.
        let mut c = sound.static_channel();
        if ready {
            c.negotiate(windows());
        }
        for tag in 0..=255u8 {
            for size in [0u16, 1, 8, 11, 12, 255, u16::MAX] {
                for len in [0usize, 3, 12, 300] {
                    let [a, b] = size.to_le_bytes();
                    let mut m = vec![tag, 0, a, b];
                    m.extend(std::iter::repeat_n(0xFF, len));
                    c.send(&m);
                }
            }
        }
    }
}

#[test]
fn a_huge_message_switches_sound_off_and_nothing_else() {
    let (sound, device) = session();
    let mut c = sound.static_channel();
    c.negotiate(windows());
    // The largest valid one plays.
    c.wave(0, 1, &tone(16_000, 2, 5));
    until("the device", || device.is_open());
    assert_eq!(sound.state(), SoundState::Ready);
    // One byte more than any valid message.
    assert!(c.send(&vec![0; 4 + 65_535 + 1]).is_empty());
    assert_eq!(sound.state(), SoundState::Stopped);
    // Off for good on this connection: not even a new format list is answered.
    let list = ServerAudioOutputPdu::AudioFormat(ServerAudioFormatPdu {
        version: Version::V8,
        formats: windows(),
    });
    assert!(c.pdu(list).is_empty());
    assert_eq!(sound.state(), SoundState::Stopped);
    let mut d = sound.dynamic_channel();
    d.start(1).unwrap();
    d.negotiate(windows());
    assert!(d.send(&vec![0; 8 << 20]).is_empty());
    assert_eq!(sound.state(), SoundState::Stopped);
}

#[test]
fn thousands_of_formats_get_a_short_answer() {
    let (sound, _device) = session();
    let mut c = sound.static_channel();
    // As many as fit one message, ours last and many times over.
    let mut formats = vec![format(WaveFormat::MULAW, 2, 8_000, 8); 3000];
    formats.extend(vec![pcm(2, 48_000); 600]);
    assert_eq!(c.negotiate(formats), [(1, 2, 48_000, 16)]);
    // A count that promises more than there is.
    let mut m = encode_vec(&ServerAudioOutputPdu::AudioFormat(ServerAudioFormatPdu {
        version: Version::V8,
        formats: vec![pcm(2, 48_000)],
    }))
    .unwrap();
    m[18..20].copy_from_slice(&u16::MAX.to_le_bytes());
    assert!(c.send(&m).is_empty());
}

#[test]
fn a_flood_of_waves_and_negotiations_is_bounded() {
    let (sound, device) = session();
    let mut c = sound.dynamic_channel();
    c.start(1).unwrap();
    c.negotiate(windows());
    let block = tone(16_000, 2, 5);
    for i in 0..2000 {
        assert_eq!(c.wave(0, i as u8, &block).len(), 1);
    }
    until("the device", || device.is_open());
    c.wave(0, 0, &block);
    // 16 minutes of sound came in; at most the ring is kept, and the policy skips to the present at once.
    assert!(sound.player.latency() <= Duration::from_millis(1500));
    device.pull(200);
    assert!(sound.player.latency() <= Duration::from_millis(400));
    for _ in 0..2000 {
        c.negotiate(vec![pcm(2, 48_000), pcm(2, 44_100)]);
        c.wave(0, 0, &tone(10, 2, 1));
        c.wave(1, 0, &tone(10, 2, 1));
        c.wave(9, 0, &tone(10, 2, 1));
        // Blocks that are no whole number of frames.
        c.wave(0, 0, &[1, 2, 3]);
        c.wave(0, 0, &[]);
    }
    device.pull(50);
    assert_eq!(device.opens.load(SeqCst), 1);
}

pub(crate) fn names(connector: &ironrdp_connector::ClientConnector) -> Vec<String> {
    let mut all: Vec<String> = connector
        .static_channels
        .values()
        .map(|c| c.channel_name().as_str().unwrap_or("?").to_string())
        .collect();
    all.sort();
    all
}

fn connector(sound: Option<&Sound>) -> ironrdp_connector::ClientConnector {
    connector_with(sound, None)
}

/// The connector of a session, with every channel it registers.
pub(crate) fn connector_with(
    sound: Option<&Sound>,
    folders: Option<crate::folders::Shared>,
) -> ironrdp_connector::ClientConnector {
    let mode = if sound.is_some() {
        SoundMode::On
    } else {
        SoundMode::Off
    };
    let config = super::connector_config(&request(mode)).unwrap();
    assert_eq!(
        config.audio_playback_mode(),
        if sound.is_some() {
            ironrdp_connector::AudioPlaybackMode::Client
        } else {
            ironrdp_connector::AudioPlaybackMode::Disabled
        }
    );
    assert!(!config.enable_audio_capture, "never the microphone");
    let clip = Default::default();
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 1));
    super::with_devices(
        super::with_clipboard(
            ironrdp_connector::ClientConnector::new(config, addr)
                .with_static_channel(super::dynamic_channels(false, sound).0),
            myxterm_rdp::proto::ClipboardMode::Text,
            &clip,
        ),
        &super::Devices {
            sound: sound.cloned(),
            folders,
        },
    )
}

fn request(sound: SoundMode) -> myxterm_rdp::proto::ConnectRequest {
    myxterm_rdp::proto::ConnectRequest {
        address_host: "127.0.0.1".into(),
        address_port: 1,
        server_name: "h".into(),
        width: 1024,
        height: 768,
        scale: 100,
        policy: super::NlaPolicy::Prefer,
        pin: None,
        username: "u".into(),
        domain: String::new(),
        legacy_graphics: false,
        clipboard: myxterm_rdp::proto::ClipboardMode::Text,
        folders: Vec::new(),
        sound,
        gateway: None,
    }
}

/// The server asks to open a dynamic channel; what the client answers (0 = opened). The first answer of a connection
/// comes after the client's capabilities.
fn creation_status(drdynvc: &mut DrdynvcClient, id: u32, name: &str) -> u32 {
    creation(|m| drdynvc.process(m).unwrap(), id, name)
}

pub(crate) fn creation(
    drdynvc: impl FnOnce(&[u8]) -> Vec<ironrdp_svc::SvcMessage>,
    id: u32,
    name: &str,
) -> u32 {
    use ironrdp_dvc::pdu::{CreateRequestPdu, DrdynvcServerPdu};
    let ask = DrdynvcServerPdu::Create(CreateRequestPdu::new(id, name.into()));
    let answer = drdynvc(&encode_vec(&ask).unwrap());
    let bytes = answer.last().unwrap().encode_unframed_pdu().unwrap();
    u32::from_le_bytes(bytes[bytes.len() - 4..].try_into().unwrap())
}

pub(crate) const DVC: &str = "AUDIO_PLAYBACK_DVC";

/// Off: no channel, the client says it wants no sound (INFO_NOAUDIOPLAYBACK), and the dynamic channel is refused like
/// any unknown one. That is exactly what MyXterm sent before it had sound.
#[test]
fn a_session_without_sound_registers_nothing() {
    assert_eq!(names(&connector(None)), ["cliprdr", "drdynvc"]);
    let mut drdynvc = super::dynamic_channels(false, None).0;
    let unknown = creation_status(&mut drdynvc, 1, "NO_SUCH_CHANNEL");
    assert_ne!(unknown, 0);
    assert_eq!(creation_status(&mut drdynvc, 2, DVC), unknown);
}

#[test]
fn a_session_with_sound_registers_playback_only() {
    let (sound, _device) = session();
    assert_eq!(
        names(&connector(Some(&sound))),
        // The empty device channel is what Windows wants to see before it opens the others.
        ["cliprdr", "drdynvc", "rdpdr", "rdpsnd"]
    );
    let mut drdynvc = super::dynamic_channels(false, Some(&sound)).0;
    assert_eq!(creation_status(&mut drdynvc, 1, DVC), 0);
    // A second one while the first is open gets nothing, and the first goes on; closed, it may be opened again.
    assert_ne!(creation_status(&mut drdynvc, 7, DVC), 0);
    assert!(
        sound
            .player
            .attach(myxterm_rdp_sound::Lane::Dynamic)
            .is_none()
    );
    let close = ironrdp_dvc::pdu::DrdynvcServerPdu::Close(ironrdp_dvc::pdu::ClosePdu::new(1));
    drdynvc.process(&encode_vec(&close).unwrap()).unwrap();
    assert_eq!(creation_status(&mut drdynvc, 7, DVC), 0);
    // Neither the lossy channel nor the microphone's.
    for name in ["AUDIO_PLAYBACK_LOSSY_DVC", "AUDIO_INPUT"] {
        assert_ne!(creation_status(&mut drdynvc, 2, name), 0, "{name}");
    }
}

/// A handover gives the new connection fresh channels on the same player: mute and device stay, the rest is dropped.
#[test]
fn a_handover_keeps_the_mute_state_and_the_player() {
    let (sound, device) = session();
    let mut old = sound.static_channel();
    old.negotiate(windows());
    old.wave(0, 1, &tone(8820, 2, 5));
    until("the device", || device.is_open());
    sound.player.set_muted(true);
    sound.player.new_connection();
    let mut new = sound.static_channel();
    new.negotiate(vec![pcm(2, 48_000)]);
    // The old connection's channel goes later than its successor comes.
    drop(old);
    assert_eq!(sound.state(), SoundState::Ready);
    new.wave(0, 1, &tone(9600, 2, 6));
    assert!(device.pull(300).iter().all(|s| *s == 0), "still muted");
    sound.player.set_muted(false);
    new.wave(0, 1, &tone(9600, 2, 6));
    // One block alone starts once the buffer sees that no more comes.
    assert!(heard(&device.pull(600), 6, 150));
    assert_eq!(device.opens.load(SeqCst), 1);
}

/// Windows 10 sends 186 ms at a time (32,768 bytes, seen on 1809), a little early or late.
#[test]
fn long_blocks_play_without_a_gap() {
    let (sound, device) = session();
    let mut c = sound.dynamic_channel();
    c.negotiate(windows());
    let block = tone(8192, 2, 700);
    c.wave(0, 0, &block);
    until("the device", || device.is_open());
    let mut all = Vec::new();
    // Ten seconds of the device's time in 10 ms periods; block n arrives at n * 185.76 ms + jitter.
    let mut sent = 1u32;
    for ms in (0..10_000u32).step_by(10) {
        let jitter = [0, 25, 5, 30][sent as usize % 4];
        if ms >= sent * 18_576 / 100 + jitter {
            c.wave(0, sent as u8, &block);
            sent += 1;
        }
        all.extend(device.pull(10));
    }
    let first = all.iter().position(|s| *s != 0).expect("sound");
    assert!(first / 96 <= 400, "starts within 400 ms: {} ms", first / 96);
    let silent = all[first..].iter().filter(|s| **s == 0).count();
    assert_eq!(silent / 96, 0, "ms of silence in the middle");
}

/// Twenty seconds of blocks of `ms` each, `late` ms later than they should at most, to a device that opens `open` ms after
/// the first. Returns when the sound starts, how much silence is in the middle, and how much waits on average in
/// the last five seconds (ms).
fn stream(ms: u32, late: [u32; 4], open: u32) -> (usize, usize, u32) {
    let (sound, device) = session();
    let mut c = sound.dynamic_channel();
    c.negotiate(windows());
    let frames = 44_100 * ms / 1000;
    let block = tone(frames as usize, 2, 700);
    let mut sent = 0u32;
    let mut all = Vec::new();
    let mut waiting = Vec::new();
    for now in (0..20_000u32).step_by(10) {
        while now >= sent * ms + late[sent as usize % 4] {
            c.wave(0, sent as u8, &block);
            sent += 1;
        }
        if sent > 0 && now >= open {
            until("the device", || device.is_open());
            all.extend(device.pull(10));
            waiting.push(sound.player.latency().as_millis() as u32);
        }
    }
    let first = all.iter().position(|s| *s != 0).expect("sound");
    let silent = all[first..].iter().filter(|s| **s == 0).count();
    let tail = &waiting[waiting.len() - 500..];
    (
        first / 96,
        silent / 96,
        tail.iter().sum::<u32>() / tail.len() as u32,
    )
}

/// Every block length a server may choose, early, late and with a device that opens slowly: no gap, and no more sound in
/// hand than half a block and the margin (120 ms at least), give or take the policy's own tolerance.
#[test]
fn no_block_length_leaves_a_gap_or_much_delay() {
    let (mut least, mut most) = (u32::MAX, 0);
    for ms in [10, 20, 60, 100, 150, 186, 250, 300, 370] {
        for late in [[0; 4], [0, 25, 5, 30], [60, 0, 0, 60]] {
            for open in [0, 60, 150, 300, 700] {
                let (first, silent, waits) = stream(ms, late, open);
                let what = format!("{ms} ms blocks, late {late:?}, device after {open} ms");
                assert_eq!(silent, 0, "ms of silence: {what}");
                assert!(first <= 200, "starts after {first} ms: {what}");
                let target = (ms.next_multiple_of(20) / 2 + 80).max(120);
                if ms == 186 {
                    (least, most) = (least.min(waits), most.max(waits));
                }
                assert!(waits <= target * 5 / 4 + 15, "{waits} ms wait: {what}");
            }
        }
    }
    println!("186 ms blocks: {least} to {most} ms wait on average");
}

/// A server that changes its block length in the middle of the sound.
#[test]
fn a_new_block_length_doesnt_interrupt() {
    let (sound, device) = session();
    let mut c = sound.static_channel();
    c.negotiate(windows());
    let mut all = Vec::new();
    let (mut at, mut n) = (0u32, 0u8);
    for now in (0..20_000u32).step_by(10) {
        while now >= at {
            // 20 ms, then 180, then 60 and for the last seconds 20 again.
            let ms = [20, 180, 60, 20][now as usize / 5000];
            c.wave(0, n, &tone(441 * ms as usize / 10, 2, 700));
            (at, n) = (at + ms, n.wrapping_add(1));
        }
        until("the device", || device.is_open());
        all.extend(device.pull(10));
    }
    let first = all.iter().position(|s| *s != 0).expect("sound");
    let silent = all[first..].iter().filter(|s| **s == 0).count();
    // One gap is honest: nobody can know of the first long block before it is late.
    assert!(silent / 96 <= 100, "{} ms of silence", silent / 96);
    let after = &all[96 * 5400..];
    assert!(after.iter().all(|s| *s != 0), "no gap once it is known");
}

/// The new length is taken over at a moment that has enough sound, never by a pause.
#[test]
fn a_new_block_length_waits_for_enough_sound() {
    use myxterm_rdp_sound::{Playout as _, Step};
    let mut j = crate::jitter::Jitter::default();
    j.restart(48_000, 960);
    let plays = |s| matches!(s, Step::Play { .. });
    assert!(plays(j.next(6000, 480)), "120 ms are there");
    j.resize(19_200);
    for buffered in [4000, 3000, 2000] {
        assert!(plays(j.next(buffered, 480)), "{buffered}");
    }
    assert!(plays(j.next(19_200, 480)));
    // The new policy: 280 ms, so 2000 frames are what makes the sound slower, by one part in 200.
    let slower = (0..100).any(|_| {
        j.next(9000, 480)
            == Step::Play {
                skip: 0,
                consume: 478,
            }
    });
    assert!(slower);
}

/// A panic in the channel's code: sound says it stopped, the session gets an empty answer and goes on.
#[test]
fn a_panic_in_the_channel_switches_sound_off_and_nothing_else() {
    let (sound, _device) = session();
    let mut c = sound.static_channel();
    c.negotiate(windows());
    let out = c.run(1, |_| -> ironrdp_pdu::PduResult<Vec<u8>> {
        panic!("as if IronRDP had one")
    });
    assert!(out.expect("never an error").is_empty());
    assert_eq!(sound.state(), SoundState::Stopped);
    assert!(c.wave(0, 1, &tone(480, 2, 5)).is_empty());
    drop(c);
    assert_eq!(sound.state(), SoundState::Stopped, "until a new connection");
    sound.player.new_connection();
    assert_eq!(sound.state(), SoundState::Off);
}

/// Mute takes effect on the thread that reads the pipe and is never queued.
#[test]
fn mute_goes_around_the_queue() {
    let switch = Switch::default();
    let connect = |mode| Command::Connect(Box::new(request(mode)));
    assert!(!switch.takes(&connect(SoundMode::Muted)), "queued as usual");
    let sound = switch.start(Device::default()).unwrap();
    assert!(sound.player.muted(), "muted before the first sound");
    assert_eq!(sound.player.status(), Status::Off);

    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let mut offer = super::with_switch(switch, super::offer_to(tx));
    assert!(matches!(
        offer(Command::ReleaseAll),
        myxterm_helper::Offer::Sent
    ));
    // The queue is full now.
    assert!(matches!(
        offer(Command::Mute(false)),
        myxterm_helper::Offer::Sent
    ));
    assert!(!sound.player.muted());
    assert!(matches!(
        offer(Command::Mute(true)),
        myxterm_helper::Offer::Sent
    ));
    assert!(sound.player.muted());
    assert!(matches!(rx.try_recv(), Ok(Command::ReleaseAll)));
    assert!(rx.try_recv().is_err());
    // Without sound a Mute is swallowed.
    assert!(Switch::default().takes(&Command::Mute(true)));
}

#[test]
fn state_changes_wake_the_session_loop() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    rt.block_on(async {
        let (sound, _device) = session();
        let mut c = sound.static_channel();
        c.negotiate(windows());
        tokio::time::timeout(Duration::from_secs(20), sound::changed(Some(&sound)))
            .await
            .expect("woken");
        let quiet = Duration::from_millis(50);
        assert!(
            tokio::time::timeout(quiet, sound::changed(Some(&sound)))
                .await
                .is_err(),
            "once per change"
        );
        assert!(
            tokio::time::timeout(quiet, sound::changed(None))
                .await
                .is_err()
        );
    });
}

/// By hand only: one second of a quiet 440 Hz tone on this computer's real output. Shows that the device's callback
/// takes the frames; whether it is heard, only a person can say.
#[test]
#[ignore = "plays a tone on the real sound output"]
fn a_tone_on_the_real_device() {
    let sound = Sound::start_with(super::sound_out::System, false, Timing::default()).unwrap();
    let mut c = sound.static_channel();
    c.negotiate(vec![pcm(2, 48_000)]);
    let wave: Vec<u8> = (0..48_000)
        .flat_map(|i| {
            let v = ((i as f64 * 440.0 * std::f64::consts::TAU / 48_000.0).sin() * 600.0) as i16;
            [v.to_le_bytes(), v.to_le_bytes()].concat()
        })
        .collect();
    let start = Instant::now();
    let mut waited = Duration::ZERO;
    for (i, block) in wave.chunks(960 * 4).enumerate() {
        c.wave(0, i as u8, block);
        waited = waited.max(sound.player.latency());
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(sound.state(), SoundState::Ready, "the device opened");
    assert!(waited > Duration::ZERO, "sound waited for an open device");
    until("the callback to take every frame", || {
        sound.player.latency().is_zero()
    });
    println!(
        "taken after {:?}; at most {waited:?} waited",
        start.elapsed()
    );
}
