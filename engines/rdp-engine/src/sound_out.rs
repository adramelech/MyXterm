//! The real sound output of the player thread: `cpal` on macOS (Core Audio) and Windows (WASAPI), ALSA loaded at run
//! time on Linux (`myxterm-alsa-out`). Always the system's default output, in the format it prefers; the sound is
//! converted here, never by asking the device for another rate.

use myxterm_rdp_sound::{Output, Source, Unavailable};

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
    }

    fn start<T: SizedSample + FromSample<i16>>(
        device: &cpal::Device,
        config: cpal::StreamConfig,
        source: &Source,
    ) -> Result<cpal::Stream, Unavailable> {
        let mut feed = source.feed(config.sample_rate).ok_or(Unavailable)?;
        let channels = usize::from(config.channels);
        let mut scratch = vec![0i16; Feed::STEP * 2];
        let lost = source.lost();
        device
            .build_output_stream(
                config,
                move |out: &mut [T], _| {
                    fill(&mut feed, out, channels, &mut scratch, T::from_sample);
                },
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
        let mut feed = source.feed(myxterm_alsa_out::RATE).ok_or(Unavailable)?;
        myxterm_alsa_out::play(move |out| feed.render(out), source.lost()).map_err(|_| Unavailable)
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
