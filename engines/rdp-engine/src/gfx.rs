//! The RDP graphics pipeline ([MS-RDPEGFX]) over the dynamic channel manager ([MS-RDPEDYC]).
//!
//! IronRDP does the protocol: `ironrdp_egfx::client::GraphicsPipelineClient` (ZGFX, every GFX PDU, the frame
//! acknowledgement, the bitmap cache, the Uncompressed / Planar / ClearCodec / RemoteFX / RFX Progressive / Alpha
//! codecs) and `ironrdp_session::ActiveStage`, which composites its output into the session image after each PDU.
//! This module adds what MyXterm needs on top:
//!
//! - the capability sets advertised: every version with AVC disabled and the small cache (no H.264 decoder in this
//!   build; RDP_TLS_GFX_R1 Q6);
//! - a check that the server confirmed exactly one of them (B-2): IronRDP goes active on any confirm;
//! - H.264 refused loudly: a stand-in decoder that records any AVC420 frame, and the handler that records AVC444;
//!   either ends the session with a clear message instead of a desktop with holes (B-2). It is also the hook where
//!   an H.264 decoder would go: OpenH264 is a licensing decision for the owner (feature `h264`, not built);
//! - bounded diagnostics: fixed keys and saturating counters, never server text (B-4).
//!
//! Nothing here logs: IronRDP logs through `tracing`, and the helper installs no subscriber (see main.rs).
//!
//! [MS-RDPEGFX]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/
//! [MS-RDPEDYC]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpedyc/

use ironrdp_egfx::client::{GraphicsPipelineClient, GraphicsPipelineHandler};
use ironrdp_egfx::decode::{DecodedFrame, DecoderError, DecoderResult, H264Decoder};
use ironrdp_egfx::pdu::{
    CapabilitiesV8Flags, CapabilitiesV10Flags, CapabilitiesV81Flags, CapabilitiesV103Flags,
    CapabilitiesV104Flags, CapabilitiesV107Flags, CapabilitySet, Codec1Type, GfxPdu,
};
use std::sync::{Arc, Mutex};

#[cfg(feature = "h264")]
compile_error!(
    "AVC420/AVC444 need an H.264 decoder (OpenH264). Adding one is a licensing and distribution decision for the \
     project owner (patents, Cisco's binary licence); it is not made in this build. Plug a decoder in where \
     `AvcRefused` is created and advertise AVC capability sets only then."
);

/// What MyXterm advertises, most capable first (the server picks the one it likes best). Every set has AVC
/// disabled; V10.1 is left out (it has no flags and implies AVC); no THINCLIENT.
pub fn capabilities() -> Vec<CapabilitySet> {
    let v104 = CapabilitiesV104Flags::AVC_DISABLED | CapabilitiesV104Flags::SMALL_CACHE;
    vec![
        CapabilitySet::V10_7 {
            flags: CapabilitiesV107Flags::AVC_DISABLED | CapabilitiesV107Flags::SMALL_CACHE,
        },
        CapabilitySet::V10_6 { flags: v104 },
        CapabilitySet::V10_5 { flags: v104 },
        CapabilitySet::V10_4 { flags: v104 },
        // 10.3 has no SMALL_CACHE flag: it always means the small cache.
        CapabilitySet::V10_3 {
            flags: CapabilitiesV103Flags::AVC_DISABLED,
        },
        CapabilitySet::V10_2 {
            flags: CapabilitiesV10Flags::AVC_DISABLED | CapabilitiesV10Flags::SMALL_CACHE,
        },
        CapabilitySet::V10 {
            flags: CapabilitiesV10Flags::AVC_DISABLED | CapabilitiesV10Flags::SMALL_CACHE,
        },
        CapabilitySet::V8_1 {
            flags: CapabilitiesV81Flags::SMALL_CACHE,
        },
        CapabilitySet::V8 {
            flags: CapabilitiesV8Flags::SMALL_CACHE,
        },
    ]
}

/// The PDU kinds the handler can be told about but MyXterm doesn't act on (counted, never logged with content).
const KINDS: [&str; 8] = [
    "MapSurfaceToWindow",
    "MapSurfaceToScaledWindow",
    "QoeFrameAcknowledge",
    "CacheImportOffer",
    "CapabilitiesAdvertise",
    "FrameAcknowledge",
    "WireToSurface1/AVC444",
    "other",
];

/// Bounded diagnostics shared between the handler (inside IronRDP) and the session loop.
#[derive(Debug, Default)]
pub struct Diag {
    unhandled: [u32; KINDS.len()],
    /// An H.264 frame arrived although every advertised set disabled AVC.
    pub avc_seen: bool,
    /// The last `ResetGraphics` size the pipeline accepted, and how many it saw.
    pub reset: Option<(u32, u32)>,
    pub resets: u32,
    /// A `ResetGraphics` IronRDP refused (beyond its compositor budget).
    pub reset_rejected: Option<(u32, u32)>,
    /// How many pipelines were made for this connection: one per time the server opened the graphics channel
    /// (xrdp closes and reopens it when the desktop is resized).
    pub opens: u32,
}

impl Diag {
    fn count(&mut self, kind: usize) {
        if let Some(c) = self.unhandled.get_mut(kind) {
            *c = c.saturating_add(1);
        }
    }

    /// "MapSurfaceToWindow ×2, other ×1" (fixed names only), or empty.
    pub fn summary(&self) -> String {
        KINDS
            .iter()
            .zip(self.unhandled.iter())
            .filter(|(_, n)| **n > 0)
            .map(|(k, n)| format!("{k} \u{d7}{n}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

pub type Shared = Arc<Mutex<Diag>>;

/// Locks `d` even if a panic poisoned it (the counters stay meaningful).
pub fn lock(d: &Shared) -> std::sync::MutexGuard<'_, Diag> {
    d.lock().unwrap_or_else(|p| p.into_inner())
}

struct Handler {
    diag: Shared,
}

fn kind_of(pdu: &GfxPdu) -> usize {
    match pdu {
        GfxPdu::MapSurfaceToWindow(_) => 0,
        GfxPdu::MapSurfaceToScaledWindow(_) => 1,
        GfxPdu::QoeFrameAcknowledge(_) => 2,
        GfxPdu::CacheImportOffer(_) => 3,
        GfxPdu::CapabilitiesAdvertise(_) => 4,
        GfxPdu::FrameAcknowledge(_) => 5,
        GfxPdu::WireToSurface1(w)
            if matches!(w.codec_id, Codec1Type::Avc444 | Codec1Type::Avc444v2) =>
        {
            6
        }
        _ => 7,
    }
}

impl GraphicsPipelineHandler for Handler {
    fn capabilities(&self) -> Vec<CapabilitySet> {
        capabilities()
    }

    fn on_reset_graphics(&mut self, width: u32, height: u32) {
        let mut d = lock(&self.diag);
        d.reset = Some((width, height));
        d.resets = d.resets.saturating_add(1);
    }

    fn on_reset_graphics_rejected(&mut self, width: u32, height: u32) {
        lock(&self.diag).reset_rejected = Some((width, height));
    }

    fn on_unhandled_pdu(&mut self, pdu: &GfxPdu) {
        let k = kind_of(pdu);
        let mut d = lock(&self.diag);
        if k == 6 {
            d.avc_seen = true;
        }
        d.count(k);
    }
}

/// Stands where an H.264 decoder would: never decodes, records that the server sent AVC420 anyway. Present (rather
/// than no decoder) only so that such a frame is seen at all; IronRDP skips AVC420 silently without a decoder. It
/// changes nothing in the advertisement: every set this build advertises has AVC disabled already.
struct AvcRefused {
    diag: Shared,
}

impl H264Decoder for AvcRefused {
    fn decode(&mut self, _data: &[u8]) -> DecoderResult<DecodedFrame> {
        lock(&self.diag).avc_seen = true;
        Err(DecoderError::msg("H.264 is not supported in this build"))
    }

    fn reset(&mut self) {}
}

/// A pipeline and its diagnostics (tests; the session registers [`pipeline`] as a factory).
#[cfg(test)]
pub fn client() -> (GraphicsPipelineClient, Shared) {
    let diag: Shared = Arc::default();
    (pipeline(&diag), diag)
}

/// A fresh pipeline reporting into `diag`: one for each time the server opens the graphics channel. A server that
/// closes the channel and opens it again (xrdp on a desktop resize) gets a new pipeline with the same rules, not
/// "no listener" and a desktop that stays black (RC1 S11.04).
pub fn pipeline(diag: &Shared) -> GraphicsPipelineClient {
    {
        let mut d = lock(diag);
        d.opens = d.opens.saturating_add(1);
    }
    // No persistent bitmap cache: server-chosen data written to disk is a separate review (B-4).
    GraphicsPipelineClient::new(
        Box::new(Handler { diag: diag.clone() }),
        Some(Box::new(AvcRefused { diag: diag.clone() })),
    )
}

/// Why the server's confirmed capability set is refused: it isn't one MyXterm advertised (B-2). `None` = fine.
pub fn confirm_problem(gfx: &GraphicsPipelineClient) -> Option<String> {
    if !gfx.is_active() {
        return None;
    }
    match gfx.negotiated_capabilities() {
        None => Some(
            "the server confirmed a graphics pipeline version MyXterm doesn't know (it didn't offer it)".into(),
        ),
        Some(c) if !capabilities().contains(c) => Some(format!(
            "the server confirmed graphics pipeline capabilities MyXterm didn't offer ({c:?})"
        )),
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_dvc::DvcProcessor as _;

    #[test]
    fn every_advertised_set_disables_avc_and_none_is_thin_client() {
        let caps = capabilities();
        assert_eq!(caps.len(), 9);
        for c in &caps {
            let ok = match c {
                CapabilitySet::V8 { flags } => !flags.contains(CapabilitiesV8Flags::THIN_CLIENT),
                CapabilitySet::V8_1 { flags } => !flags.intersects(
                    CapabilitiesV81Flags::AVC420_ENABLED | CapabilitiesV81Flags::THIN_CLIENT,
                ),
                CapabilitySet::V10 { flags } | CapabilitySet::V10_2 { flags } => {
                    flags.contains(CapabilitiesV10Flags::AVC_DISABLED)
                }
                CapabilitySet::V10_3 { flags } => *flags == CapabilitiesV103Flags::AVC_DISABLED,
                CapabilitySet::V10_4 { flags }
                | CapabilitySet::V10_5 { flags }
                | CapabilitySet::V10_6 { flags } => {
                    flags.contains(CapabilitiesV104Flags::AVC_DISABLED)
                        && !flags.contains(CapabilitiesV104Flags::AVC_THIN_CLIENT)
                }
                CapabilitySet::V10_7 { flags } => {
                    flags.contains(CapabilitiesV107Flags::AVC_DISABLED)
                        && !flags.contains(CapabilitiesV107Flags::AVC_THIN_CLIENT)
                }
                CapabilitySet::V10_1
                | CapabilitySet::V10_6Err { .. }
                | CapabilitySet::V12_1 { .. }
                | CapabilitySet::V12_2 { .. } => false,
            };
            assert!(ok, "{c:?}");
        }
    }

    #[test]
    fn the_summary_has_fixed_names_and_saturates() {
        let mut d = Diag::default();
        assert_eq!(d.summary(), "");
        d.count(0);
        d.count(0);
        d.count(7);
        d.unhandled[1] = u32::MAX;
        d.count(1);
        d.count(99); // out of range: ignored
        assert_eq!(
            d.summary(),
            format!(
                "MapSurfaceToWindow \u{d7}2, MapSurfaceToScaledWindow \u{d7}{}, other \u{d7}1",
                u32::MAX
            )
        );
    }

    #[test]
    fn a_new_pipeline_is_inactive_and_has_no_confirm_problem() {
        let (gfx, diag) = client();
        assert_eq!(gfx.channel_name(), ironrdp_egfx::CHANNEL_NAME);
        assert!(confirm_problem(&gfx).is_none());
        assert!(!lock(&diag).avc_seen);
    }
}
