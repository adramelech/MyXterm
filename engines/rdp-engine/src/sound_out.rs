//! The real sound output of the player thread: `cpal` on macOS (Core Audio) and Windows (WASAPI), ALSA loaded at run
//! time on Linux (`myxterm-alsa-out`). Always the system's default output, in the format it prefers; the sound is
//! converted here, never by asking the device for another rate.

//!
//! Our code on the device's thread, and the whole opening, run inside `contain`: a panic there makes the device a lost or
//! a missing one, not the end of the tab. What cpal and `myxterm-alsa-out` do on their own threads around it is not
//! covered: a panic there ends the helper, as anywhere else.

use myxterm_helper::contain;
use myxterm_rdp_sound::{Output, Source, Unavailable};

/// Fills one device buffer with `fill`. After a panic in it the device is silent and reported lost, so that a later
/// sound opens it afresh.
fn guarded<T: Copy>(
    silence: T,
    lost: impl Fn(),
    mut fill: impl FnMut(&mut [T]),
) -> impl FnMut(&mut [T]) {
    let mut works = true;
    move |out| {
        if works && contain(|| fill(out)).is_some() {
            return;
        }
        out.fill(silence);
        if std::mem::take(&mut works) {
            lost();
        }
    }
}

/// The system's default output.
pub struct System;

#[cfg(any(target_os = "macos", windows))]
mod imp {
    use super::*;
    use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};
    use cpal::{ErrorKind, FromSample, SampleFormat, SizedSample};
    use myxterm_rdp_sound::{Feed, fill};

    impl Output for System {
        type Stream = cpal::Stream;

        fn open(&mut self, source: &Source) -> Result<cpal::Stream, Unavailable> {
            contain(|| open(source)).unwrap_or(Err(Unavailable))
        }
    }

    fn open(source: &Source) -> Result<cpal::Stream, Unavailable> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or(Unavailable)?;
        let config = device.default_output_config().map_err(|_| Unavailable)?;
        let format = config.sample_format();
        let config = config.config();
        let stream = match format {
            SampleFormat::F32 => start::<f32>(&device, config, source),
            SampleFormat::I16 => start::<i16>(&device, config, source),
            SampleFormat::I32 => start::<i32>(&device, config, source),
            _ => Err(Unavailable),
        }?;
        stream.play().map_err(|_| Unavailable)?;
        Ok(stream)
    }

    fn start<T: SizedSample + FromSample<i16> + Send + 'static>(
        device: &cpal::Device,
        config: cpal::StreamConfig,
        source: &Source,
    ) -> Result<cpal::Stream, Unavailable> {
        let mut feed = source.feed(config.sample_rate).ok_or(Unavailable)?;
        let channels = usize::from(config.channels);
        let mut scratch = vec![0i16; Feed::STEP * 2];
        let mut render = guarded(
            T::from_sample(0i16),
            source.lost(),
            move |out: &mut [T]| {
                fill(&mut feed, out, channels, &mut scratch, T::from_sample);
            },
        );
        let lost = source.lost();
        device
            .build_output_stream(
                config,
                move |out: &mut [T], _| render(out),
                move |e| {
                    if fatal(e.kind()) {
                        lost();
                    }
                },
                None,
            )
            .map_err(|_| Unavailable)
    }

    /// Whether the stream is dead. The others are remarks: the stream was moved to the new default output, a period was
    /// late, or the thread got no realtime priority.
    fn fatal(kind: ErrorKind) -> bool {
        !matches!(
            kind,
            ErrorKind::DeviceChanged | ErrorKind::Xrun | ErrorKind::RealtimeDenied
        )
    }
}

#[cfg(target_os = "linux")]
impl Output for System {
    type Stream = myxterm_alsa_out::Stream;

    fn open(&mut self, source: &Source) -> Result<Self::Stream, Unavailable> {
        contain(|| {
            let mut feed = source.feed(myxterm_alsa_out::RATE).ok_or(Unavailable)?;
            let render = guarded(0, source.lost(), move |out: &mut [i16]| feed.render(out));
            myxterm_alsa_out::play(render, source.lost()).map_err(|_| Unavailable)
        })
        .unwrap_or(Err(Unavailable))
    }
}

/// No sound output on other systems.
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
impl Output for System {
    type Stream = ();

    fn open(&mut self, _: &Source) -> Result<(), Unavailable> {
        Err(Unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

    #[test]
    fn a_panic_while_filling_loses_the_device_once() {
        let (lost, calls) = (AtomicU32::new(0), AtomicU32::new(0));
        let mut render = guarded(
            0i16,
            || {
                lost.fetch_add(1, SeqCst);
            },
            |out: &mut [i16]| {
                out[0] = 7;
                assert!(calls.fetch_add(1, SeqCst) == 0, "the second time");
            },
        );
        let mut out = [1i16; 4];
        render(&mut out);
        assert_eq!((out, lost.load(SeqCst)), ([7, 1, 1, 1], 0));
        for _ in 0..3 {
            out = [1; 4];
            render(&mut out);
            assert_eq!((out, lost.load(SeqCst)), ([0; 4], 1));
        }
        assert_eq!(calls.load(SeqCst), 2, "not called again");
    }
}
