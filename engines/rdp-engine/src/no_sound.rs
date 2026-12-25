//! The sound channel in a session without sound, only for its shared folders: Windows says nothing on the device channel
//! to a client that has no `rdpsnd` (seen on Windows 10 1809, 2026-12-25, BUG-247). The other way round is in
//! [`crate::rdpdr`].
//!
//! It plays nothing and opens nothing. Client Info still says "no sound" and `AUDIO_PLAYBACK_DVC` is still refused, so that
//! Windows never used this channel in the test. A server that does offer its formats is told that this client takes none;
//! everything else is dropped. The answer is fixed and takes no byte from the server.

use ironrdp_core::impl_as_any;
use ironrdp_pdu::PduResult;
use ironrdp_pdu::gcc::ChannelName;
use ironrdp_svc::{SvcClientProcessor, SvcMessage, SvcProcessor};

/// `SNDC_FORMATS`: the server's list, and the client's.
const FORMATS: u8 = 7;

/// Client Audio Formats (MS-RDPEA 2.2.2.2) with nothing in it: no flag (above all not "can take sound"), no volume, no
/// pitch, no UDP port, no format. Version 5, because from 6 on a second message would have to follow.
const NONE: [u8; 24] = {
    let mut m = [0; 24];
    m[0] = FORMATS;
    // The length behind the four bytes of the header.
    m[2] = 20;
    m[21] = 5;
    m
};

/// See the module.
#[derive(Debug, Default)]
pub struct NoSound;

/// What a message from the server is answered with.
pub fn answer(message: &[u8]) -> Option<Vec<u8>> {
    matches!(message, [FORMATS, _, _, _, ..]).then(|| NONE.to_vec())
}

impl_as_any!(NoSound);

impl SvcProcessor for NoSound {
    fn channel_name(&self) -> ChannelName {
        ironrdp_rdpsnd::client::Rdpsnd::NAME
    }

    /// Never an error: nothing here may end the desktop.
    fn process(&mut self, payload: &[u8]) -> PduResult<Vec<SvcMessage>> {
        Ok(answer(payload).into_iter().map(SvcMessage::from).collect())
    }
}

impl SvcClientProcessor for NoSound {}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_core::decode;
    use ironrdp_rdpsnd::pdu::{AudioFormatFlags, ClientAudioOutputPdu, Version};

    #[test]
    fn a_server_that_offers_formats_hears_that_none_is_taken() {
        let a = answer(&[7, 0, 0xFF, 0xFF, 1, 2, 3]).unwrap();
        let Ok(ClientAudioOutputPdu::AudioFormat(f)) = decode(&a) else {
            panic!("client formats")
        };
        assert!(f.formats.is_empty());
        assert_eq!(f.flags, AudioFormatFlags::empty(), "takes no sound");
        assert_eq!((f.version, f.dgram_port), (Version::V5, 0));
        // The same whatever the server's list says or how long it is.
        assert_eq!(answer(&[&[7][..], &[0xFF; 1 << 20]].concat()), Some(a));
    }

    #[test]
    fn everything_else_is_dropped() {
        for m in [&[][..], &[7], &[7, 0, 0]] {
            assert_eq!(answer(m), None, "{m:?}");
        }
        for kind in (0..=u8::MAX).filter(|k| *k != 7) {
            assert_eq!(answer(&[&[kind][..], &[0; 40]].concat()), None, "{kind}");
        }
    }
}
