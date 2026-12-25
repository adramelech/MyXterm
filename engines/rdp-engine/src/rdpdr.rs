//! The device redirection channel (MS-RDPEFS) with no device in it, only for sound: Windows opens its sound channels
//! only to a client that has this one (seen on Windows 10 1809, 2026-12-25; docs/design/RDP_SOUND.md). [`crate::no_sound`] is
//! the same the other way round.
//!
//! It says who it is, answers the capabilities and announces an empty device list. No drive, printer, port or smart
//! card is ever offered, and everything else the server sends here is dropped unread. Each answer has a fixed length;
//! the only bytes taken from the server are the client number it assigns.

use ironrdp_core::impl_as_any;
use ironrdp_pdu::PduResult;
use ironrdp_pdu::gcc::ChannelName;
use ironrdp_svc::{SvcClientProcessor, SvcMessage, SvcProcessor};

/// `RDPDR_CTYP_CORE`, the first half of every header here.
const CORE: [u8; 2] = *b"rD";
const SERVER_ANNOUNCE: [u8; 2] = *b"nI";
const CLIENT_ID_CONFIRM: [u8; 2] = *b"CC";
const CLIENT_NAME: [u8; 2] = *b"NC";
const SERVER_CAPABILITY: [u8; 2] = *b"PS";
const CLIENT_CAPABILITY: [u8; 2] = *b"PC";
const USER_LOGGED_ON: [u8; 2] = *b"LU";
// PAKID_CORE_DEVICELIST_ANNOUNCE, 0x4441 in little-endian order as all of these.
const DEVICE_LIST: [u8; 2] = *b"AD";

/// Protocol version 1.12.
const VERSION: [u8; 4] = [1, 0, 0x0C, 0];

/// See the module.
#[derive(Debug, Default)]
pub struct NoDevices;

fn message(kind: [u8; 2], body: &[u8]) -> Vec<u8> {
    [&CORE[..], &kind, body].concat()
}

/// What a message from the server is answered with.
pub fn answers(message_in: &[u8]) -> Vec<Vec<u8>> {
    let Some((head, body)) = message_in.split_first_chunk::<4>() else {
        return Vec::new();
    };
    let [a, b, kind @ ..] = *head;
    if [a, b] != CORE {
        return Vec::new();
    }
    match kind {
        SERVER_ANNOUNCE => {
            let Some(id) = body.get(4..8) else {
                return Vec::new();
            };
            // Not this computer's name: the server has no use for it here.
            let name: Vec<u8> = "MYXTERM\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect();
            let mut named = vec![1, 0, 0, 0, 0, 0, 0, 0];
            named.extend_from_slice(&(name.len() as u32).to_le_bytes());
            named.extend_from_slice(&name);
            vec![
                message(CLIENT_ID_CONFIRM, &[&VERSION[..], id].concat()),
                message(CLIENT_NAME, &named),
            ]
        }
        SERVER_CAPABILITY => {
            // One set, CAP_GENERAL_TYPE version 2, 44 bytes.
            let mut caps = vec![1, 0, 0, 0, 1, 0, 44, 0, 2, 0, 0, 0];
            let words: [u32; 9] = [
                0, // osType: unknown
                0, // osVersion: ignored
                u32::from_le_bytes(VERSION),
                0xFFFF, // ioCode1: as every client says; there is no device it could be used on
                0,      // ioCode2
                0x7,    // extendedPDU: device removal, client name, user logged on
                0,      // extraFlags1
                0,      // extraFlags2
                0,      // special devices
            ];
            caps.extend(words.into_iter().flat_map(u32::to_le_bytes));
            vec![message(CLIENT_CAPABILITY, &caps)]
        }
        USER_LOGGED_ON => vec![message(DEVICE_LIST, &0u32.to_le_bytes())],
        _ => Vec::new(),
    }
}

impl_as_any!(NoDevices);

impl SvcProcessor for NoDevices {
    fn channel_name(&self) -> ChannelName {
        ChannelName::from_static(b"rdpdr\0\0\0")
    }

    /// Never an error: nothing here may end the desktop.
    fn process(&mut self, payload: &[u8]) -> PduResult<Vec<SvcMessage>> {
        Ok(answers(payload).into_iter().map(SvcMessage::from).collect())
    }
}

impl SvcClientProcessor for NoDevices {}

#[cfg(test)]
mod tests {
    use super::*;

    const ANNOUNCE: [u8; 12] = *b"rDnI\x01\0\x0d\0\x0a\0\0\0";

    #[test]
    fn the_handshake_offers_no_device() {
        let hello = answers(&ANNOUNCE);
        assert_eq!(hello[0], b"rDCC\x01\0\x0c\0\x0a\0\0\0");
        assert_eq!(hello[1].len(), 16 + 16);
        assert_eq!(hello[1][12..16], 16u32.to_le_bytes());
        let caps = answers(b"rDPS\x05\0\0\0");
        assert_eq!(caps.len(), 1);
        // Header, count, and one set as long as it says.
        assert_eq!(caps[0].len(), 4 + 4 + 44);
        assert_eq!(caps[0][10..12], [44, 0]);
        assert_eq!(answers(b"rDLU"), [b"rDAD\0\0\0\0".to_vec()]);
    }

    #[test]
    fn whatever_else_a_server_sends_is_dropped() {
        // Device I/O (a read of a drive), a printer message, the confirm, cut messages.
        for m in [
            &b"rDRI\0\0\0\0\0\0\0\0\x03\0\0\0"[..],
            b"RPCP\0\0\0\0",
            b"rDCC\x01\0\x0d\0\x0a\0\0\0",
            b"",
            b"rDn",
        ] {
            assert!(answers(m).is_empty(), "{m:?}");
        }
        for n in 0..ANNOUNCE.len() {
            assert!(answers(&ANNOUNCE[..n]).is_empty(), "{n}");
        }
        // The other two cut anywhere: no answer without the whole header, and then always the same one.
        for (m, answer) in [
            (&b"rDPS\x05\0\0\0\x01\0\x08\0\x02\0\0\0"[..], 52),
            (b"rDLU\0\0\0\0", 8),
        ] {
            for n in 0..=m.len() {
                let got = answers(&m[..n]);
                if n < 4 {
                    assert!(got.is_empty(), "{n}");
                } else {
                    assert_eq!(got, answers(m), "{n}");
                    assert_eq!((got.len(), got[0].len()), (1, answer));
                }
            }
        }
        // The length of a message never changes the length of an answer.
        let mut long = ANNOUNCE.to_vec();
        long.resize(1 << 20, 0xFF);
        assert_eq!(answers(&long), answers(&ANNOUNCE));
    }
}
