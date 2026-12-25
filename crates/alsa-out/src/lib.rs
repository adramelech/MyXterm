//! Sound output through ALSA on Linux (PROTO-107).
//!
//! `libasound.so.2` is loaded when the first sound is to be played, never linked: the RDP helper starts, and the
//! desktop works, on a computer without it. PipeWire and PulseAudio come with an ALSA plugin that makes the `default`
//! device theirs, so this one path serves them too.
//!
//! This crate exists so that the `unsafe` this needs lives in one small reviewed file and the RDP helper stays
//! `#![deny(unsafe_code)]` (the same arrangement as `myxterm-title-bar`). Seven functions are used, always the same
//! way: open the `default` device, one fixed format, blocking writes from a thread of its own, close.
//!
//! The library is loaded by its bare name, so the system's loader decides where it comes from. The helper's
//! environment has no `LD_*` and no `ALSA_*` variables (`myxterm_remote_display::supervisor`).

#![deny(unsafe_code)]
// Off Linux only the tests use the write loop.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Frames per second the device is opened with (ALSA converts if the hardware runs at another rate).
pub const RATE: u32 = 48_000;
/// Frames written at a time: 20 ms.
pub const PERIOD: usize = 960;
/// How much sound ALSA buffers, in microseconds.
const LATENCY_US: u32 = 100_000;
/// This many failed writes in a row mean the device is gone.
const MAX_FAILURES: u32 = 8;

/// No library, or no device that opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unavailable;

/// An open device with its writing thread. Dropping it tells the thread to close the device; it isn't waited for.
#[derive(Debug)]
pub struct Stream {
    stop: Arc<AtomicBool>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// Opens the default output. From then on `render` is called on a thread of its own to fill periods of interleaved
/// stereo samples; `lost` is called once if the device goes away. May take long: not for a thread that must not wait.
pub fn play(
    render: impl FnMut(&mut [i16]) + Send + 'static,
    lost: impl FnOnce() + Send + 'static,
) -> Result<Stream, Unavailable> {
    let pcm = imp::open().ok_or(Unavailable)?;
    start(pcm, render, lost)
}

/// An open playback device, format set.
trait Pcm: Send + 'static {
    /// Writes interleaved stereo; blocks while the buffer is full. Frames written, or ALSA's negative error.
    fn write(&mut self, samples: &[i16]) -> i64;
    /// Repairs an underrun or a suspend. `false`: the device can't go on.
    fn recover(&mut self, error: i64) -> bool;
}

fn start(
    mut pcm: impl Pcm,
    mut render: impl FnMut(&mut [i16]) + Send + 'static,
    lost: impl FnOnce() + Send + 'static,
) -> Result<Stream, Unavailable> {
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    std::thread::Builder::new()
        .name("alsa-out".into())
        .spawn(move || {
            let mut period = vec![0i16; PERIOD * 2];
            while !stopped.load(Ordering::Acquire) {
                render(&mut period);
                if !write_all(&mut pcm, &period, &stopped) {
                    // Closed before it is reported: the next attempt may want the same hardware.
                    drop(pcm);
                    return lost();
                }
            }
        })
        .map_err(|_| Unavailable)?;
    Ok(Stream { stop })
}

/// Writes one period. `false`: the device is gone.
fn write_all(pcm: &mut impl Pcm, mut samples: &[i16], stop: &AtomicBool) -> bool {
    let mut failures = 0;
    while !samples.is_empty() && !stop.load(Ordering::Acquire) {
        let n = pcm.write(samples);
        match usize::try_from(n) {
            Ok(frames) if frames > 0 => {
                samples = samples.get(frames * 2..).unwrap_or_default();
                failures = 0;
            }
            _ => {
                failures += 1;
                if failures >= MAX_FAILURES || (n < 0 && !pcm.recover(n)) {
                    return false;
                }
            }
        }
    }
    true
}

#[cfg(not(target_os = "linux"))]
mod imp {
    pub(super) struct Never(std::convert::Infallible);
    impl super::Pcm for Never {
        fn write(&mut self, _: &[i16]) -> i64 {
            match self.0 {}
        }
        fn recover(&mut self, _: i64) -> bool {
            match self.0 {}
        }
    }
    pub(super) fn open() -> Option<Never> {
        None
    }
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
mod imp {
    use std::ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void};
    use std::ptr::NonNull;
    use std::sync::OnceLock;

    /// alsa/pcm.h.
    const STREAM_PLAYBACK: c_int = 0;
    const NONBLOCK: c_int = 1;
    #[cfg(target_endian = "little")]
    const FORMAT_S16: c_int = 2;
    #[cfg(target_endian = "big")]
    const FORMAT_S16: c_int = 3;
    const ACCESS_RW_INTERLEAVED: c_int = 3;

    type Handle = *mut c_void;

    /// The functions, with the signatures of alsa/pcm.h (`snd_pcm_uframes_t` is `unsigned long`, `snd_pcm_sframes_t`
    /// is `long`). They stay valid for the life of the process: the library is never unloaded.
    struct Api {
        open: unsafe extern "C" fn(*mut Handle, *const c_char, c_int, c_int) -> c_int,
        nonblock: unsafe extern "C" fn(Handle, c_int) -> c_int,
        set_params:
            unsafe extern "C" fn(Handle, c_int, c_int, c_uint, c_uint, c_int, c_uint) -> c_int,
        writei: unsafe extern "C" fn(Handle, *const c_void, c_ulong) -> c_long,
        recover: unsafe extern "C" fn(Handle, c_int, c_int) -> c_int,
        drop: unsafe extern "C" fn(Handle) -> c_int,
        close: unsafe extern "C" fn(Handle) -> c_int,
    }

    /// Loaded once. A computer without the library is asked once, too.
    fn api() -> Option<&'static Api> {
        static API: OnceLock<Option<Api>> = OnceLock::new();
        API.get_or_init(load).as_ref()
    }

    fn load() -> Option<Api> {
        // SAFETY: loading runs the initializers of the system's own ALSA library, found by the system's loader under
        // its fixed soname.
        let lib = unsafe { libloading::Library::new("libasound.so.2") }.ok()?;
        // Never unloaded: its plugins (PipeWire, PulseAudio) may keep threads running. The function pointers below
        // therefore stay valid.
        let lib = Box::leak(Box::new(lib));
        macro_rules! symbol {
            ($name:literal) => {
                // SAFETY: the type is the one of the struct field it goes to, which is the declaration in alsa/pcm.h
                // for this function; `libasound.so.2` has kept that ABI since 1.0.
                *unsafe { lib.get($name) }.ok()?
            };
        }
        Some(Api {
            open: symbol!(b"snd_pcm_open\0"),
            nonblock: symbol!(b"snd_pcm_nonblock\0"),
            set_params: symbol!(b"snd_pcm_set_params\0"),
            writei: symbol!(b"snd_pcm_writei\0"),
            recover: symbol!(b"snd_pcm_recover\0"),
            drop: symbol!(b"snd_pcm_drop\0"),
            close: symbol!(b"snd_pcm_close\0"),
        })
    }

    pub(super) struct Device {
        api: &'static Api,
        /// From `snd_pcm_open`, closed once in `Drop`.
        handle: NonNull<c_void>,
    }

    // SAFETY: an ALSA PCM handle may be used from any thread as long as two threads don't use it at once; `Device` is
    // the only owner and every use needs `&mut self`.
    unsafe impl Send for Device {}

    impl Drop for Device {
        fn drop(&mut self) {
            // SAFETY: `handle` is open and not used after this. `snd_pcm_drop` stops at once, without draining.
            unsafe {
                (self.api.drop)(self.handle.as_ptr());
                (self.api.close)(self.handle.as_ptr());
            }
        }
    }

    pub(super) fn open() -> Option<Device> {
        let api = api()?;
        let mut handle: Handle = std::ptr::null_mut();
        // SAFETY: `handle` is a valid place for one pointer, the name is a NUL-terminated string. NONBLOCK: a device
        // that another program holds is refused instead of waited for.
        let r = unsafe { (api.open)(&mut handle, c"default".as_ptr(), STREAM_PLAYBACK, NONBLOCK) };
        if r < 0 {
            return None;
        }
        let device = Device {
            api,
            handle: NonNull::new(handle)?,
        };
        // SAFETY: the handle is open. Writes block from here on; the format is what `write` passes: interleaved
        // native 16-bit, two channels.
        let ok = unsafe {
            (api.nonblock)(handle, 0) >= 0
                && (api.set_params)(
                    handle,
                    FORMAT_S16,
                    ACCESS_RW_INTERLEAVED,
                    2,
                    super::RATE,
                    1,
                    super::LATENCY_US,
                ) >= 0
        };
        ok.then_some(device)
    }

    impl super::Pcm for Device {
        fn write(&mut self, samples: &[i16]) -> i64 {
            let frames = (samples.len() / 2) as c_ulong;
            // SAFETY: the handle is open, and `samples` holds `frames` frames of two 16-bit samples, the format set
            // in `open`.
            #[allow(clippy::useless_conversion)] // `c_long` is 32-bit on 32-bit systems
            unsafe { (self.api.writei)(self.handle.as_ptr(), samples.as_ptr().cast(), frames) }
                .into()
        }

        fn recover(&mut self, error: i64) -> bool {
            let Ok(error) = c_int::try_from(error) else {
                return false;
            };
            // SAFETY: the handle is open; the last argument asks for no message on stderr.
            unsafe { (self.api.recover)(self.handle.as_ptr(), error, 1) >= 0 }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::mpsc;
    use std::time::Duration;

    /// A device that follows a script of results; then it takes everything.
    struct Fake {
        script: Vec<i64>,
        got: Arc<Mutex<Vec<i16>>>,
        recovers: bool,
        closed: mpsc::Sender<&'static str>,
    }
    impl Pcm for Fake {
        fn write(&mut self, samples: &[i16]) -> i64 {
            let n = if self.script.is_empty() {
                std::thread::sleep(Duration::from_millis(1));
                (samples.len() / 2) as i64
            } else {
                self.script.remove(0)
            };
            if let Ok(n) = usize::try_from(n) {
                self.got
                    .lock()
                    .unwrap()
                    .extend(&samples[..(n * 2).min(samples.len())]);
            }
            n
        }
        fn recover(&mut self, _: i64) -> bool {
            self.recovers
        }
    }
    impl Drop for Fake {
        fn drop(&mut self) {
            self.closed.send("closed").ok();
        }
    }

    fn fake(
        script: Vec<i64>,
        recovers: bool,
    ) -> (Fake, Arc<Mutex<Vec<i16>>>, mpsc::Receiver<&'static str>) {
        let got = Arc::new(Mutex::new(Vec::new()));
        let (closed, rx) = mpsc::channel();
        let f = Fake {
            script,
            got: got.clone(),
            recovers,
            closed,
        };
        (f, got, rx)
    }

    /// Counts up, so a lost or repeated sample shows.
    fn counter() -> impl FnMut(&mut [i16]) + Send {
        let mut n = 0i16;
        move |out| {
            for s in out {
                *s = n;
                n = n.wrapping_add(1);
            }
        }
    }

    const WAIT: Duration = Duration::from_secs(20);

    #[test]
    fn short_writes_and_underruns_lose_nothing() {
        const EPIPE: i64 = -32;
        let (f, got, closed) = fake(vec![100, EPIPE, 0, 860, EPIPE, 500], true);
        let s = start(f, counter(), || panic!("not lost")).unwrap();
        while got.lock().unwrap().len() < PERIOD * 6 {
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(s);
        assert_eq!(closed.recv_timeout(WAIT), Ok("closed"));
        let got = got.lock().unwrap();
        assert!(
            got.iter()
                .enumerate()
                .all(|(i, s)| *s == (i as u16).cast_signed())
        );
    }

    #[test]
    fn a_device_that_is_gone_is_closed_and_reported_once() {
        for (script, recovers) in [
            (vec![960, -19], false),
            // Recovering "works" but nothing is ever written: no endless loop.
            (vec![-32; 100], true),
            (vec![0; 100], true),
        ] {
            let (f, _, events) = fake(script, recovers);
            let tx = f.closed.clone();
            let s = start(f, counter(), move || {
                tx.send("lost").ok();
            })
            .unwrap();
            assert_eq!(events.recv_timeout(WAIT), Ok("closed"));
            assert_eq!(events.recv_timeout(WAIT), Ok("lost"));
            assert!(events.recv_timeout(WAIT).is_err(), "the thread ended");
            drop(s);
        }
    }

    /// On the test computers: with or without libasound this returns, and nothing is linked.
    #[test]
    fn opening_never_panics() {
        let r = play(|out| out.fill(0), || {});
        if !cfg!(target_os = "linux") {
            assert!(r.is_err());
        }
    }
}
