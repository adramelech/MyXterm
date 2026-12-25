//! The graphics pipeline against byte vectors assembled by hand from the [MS-RDPEGFX] 2.2.2 field layouts (the
//! spec's section 4 has no examples for these PDUs, only for the codecs and bulk compression), wrapped in the
//! uncompressed RDP_SEGMENTED_DATA form a server sends, fed through IronRDP's pipeline with MyXterm's handler, and
//! composited the way the session does it.

use super::gfx::{self, lock};
use ironrdp_dvc::DvcProcessor as _;
use ironrdp_egfx::client::GraphicsPipelineClient;
use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_graphics::zgfx::wrap_uncompressed;
use ironrdp_session::image::DecodedImage;

const CAPSCONFIRM: u16 = 0x0013;
const RESETGRAPHICS: u16 = 0x000E;
const CREATESURFACE: u16 = 0x0009;
const DELETESURFACE: u16 = 0x000A;
const MAPSURFACETOOUTPUT: u16 = 0x000F;
const STARTFRAME: u16 = 0x000B;
const ENDFRAME: u16 = 0x000C;
const SOLIDFILL: u16 = 0x0004;
const SURFACETOSURFACE: u16 = 0x0005;
const SURFACETOCACHE: u16 = 0x0006;
const CACHETOSURFACE: u16 = 0x0007;
const EVICTCACHEENTRY: u16 = 0x0008;
const WIRETOSURFACE1: u16 = 0x0001;
const FRAMEACKNOWLEDGE: u16 = 0x000D;
const MAPSURFACETOWINDOW: u16 = 0x0015;

const V10_7: u32 = 0x000A_0701;
const V10: u32 = 0x000A_0002;
const V8: u32 = 0x0008_0004;
const AVC_DISABLED: u32 = 0x20;
const SMALL_CACHE: u32 = 0x02;

/// RDPGFX_HEADER (cmdId, flags = 0, pduLength including the 8-byte header) + body.
fn pdu(cmd: u16, body: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(8 + body.len());
    v.extend_from_slice(&cmd.to_le_bytes());
    v.extend_from_slice(&0u16.to_le_bytes());
    v.extend_from_slice(&((8 + body.len()) as u32).to_le_bytes());
    v.extend_from_slice(body);
    v
}

#[derive(Default)]
struct B(Vec<u8>);
impl B {
    fn u8(mut self, v: u8) -> Self {
        self.0.push(v);
        self
    }
    fn u16(mut self, v: u16) -> Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn u32(mut self, v: u32) -> Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn bytes(mut self, v: &[u8]) -> Self {
        self.0.extend_from_slice(v);
        self
    }
    /// RDPGFX_RECT16, exclusive right/bottom.
    fn rect(self, l: u16, t: u16, r: u16, b: u16) -> Self {
        self.u16(l).u16(t).u16(r).u16(b)
    }
}

fn caps_confirm(version: u32, flags: u32) -> Vec<u8> {
    pdu(CAPSCONFIRM, &B::default().u32(version).u32(4).u32(flags).0)
}

/// RDPGFX_RESET_GRAPHICS_PDU: pduLength is always 340 (2.2.2.14), the monitor array padded.
fn reset(w: u32, h: u32) -> Vec<u8> {
    let mut body = B::default()
        .u32(w)
        .u32(h)
        .u32(1)
        // TS_MONITOR_DEF: left, top, right, bottom (inclusive), flags = primary.
        .u32(0)
        .u32(0)
        .u32(w.saturating_sub(1))
        .u32(h.saturating_sub(1))
        .u32(1)
        .0;
    body.resize(340 - 8, 0);
    pdu(RESETGRAPHICS, &body)
}

fn create_surface(id: u16, w: u16, h: u16) -> Vec<u8> {
    // pixelFormat 0x20 = XRGB_8888.
    pdu(
        CREATESURFACE,
        &B::default().u16(id).u16(w).u16(h).u8(0x20).0,
    )
}

fn map_to_output(id: u16, x: u32, y: u32) -> Vec<u8> {
    pdu(
        MAPSURFACETOOUTPUT,
        &B::default().u16(id).u16(0).u32(x).u32(y).0,
    )
}

fn start(frame: u32) -> Vec<u8> {
    pdu(STARTFRAME, &B::default().u32(0).u32(frame).0)
}

fn end(frame: u32) -> Vec<u8> {
    pdu(ENDFRAME, &B::default().u32(frame).0)
}

/// RDPGFX_COLOR32 is B, G, R, XA.
fn solid_fill(id: u16, bgr: [u8; 3], r: [u16; 4]) -> Vec<u8> {
    pdu(
        SOLIDFILL,
        &B::default()
            .u16(id)
            .bytes(&[bgr[0], bgr[1], bgr[2], 0])
            .u16(1)
            .rect(r[0], r[1], r[2], r[3])
            .0,
    )
}

/// Everything in one server message (the way servers batch a frame), ZGFX-wrapped uncompressed.
fn message(pdus: &[Vec<u8>]) -> Vec<u8> {
    wrap_uncompressed(&pdus.concat())
}

fn feed(gfx: &mut GraphicsPipelineClient, pdus: &[Vec<u8>]) -> Result<Vec<Vec<u8>>, String> {
    gfx.process(1, &message(pdus))
        .map(|msgs| {
            msgs.iter()
                .map(|m| ironrdp_core::encode_vec(m.as_ref()).expect("encode"))
                .collect()
        })
        .map_err(|e| e.to_string())
}

fn pixel(image: &DecodedImage, x: usize, y: usize) -> [u8; 4] {
    let i = y * image.stride() + x * 4;
    image.data()[i..i + 4].try_into().unwrap()
}

/// A started pipeline (capabilities advertised) with our handler.
fn started() -> (GraphicsPipelineClient, gfx::Shared) {
    let (mut g, d) = gfx::client();
    let adv = g.start(1).expect("start");
    assert_eq!(adv.len(), 1, "one CapabilitiesAdvertise");
    (g, d)
}

/// RC1 S11.04: xrdp closes the graphics channel and opens it again on every desktop resize. Each open must get a
/// pipeline (and Display Control must reopen too), any number of times, with one shared set of diagnostics.
#[test]
fn the_graphics_and_resize_channels_can_be_reopened() {
    use ironrdp_dvc::pdu::{ClosePdu, CreateRequestPdu, DrdynvcServerPdu};
    use ironrdp_svc::SvcProcessor as _;
    let (mut drdynvc, diag) = super::dynamic_channels(false, None);
    let diag = diag.expect("graphics pipeline on");
    let mut send = |pdu: DrdynvcServerPdu| {
        let bytes = ironrdp_core::encode_vec(&pdu).expect("encode");
        drdynvc.process(&bytes).expect("drdynvc accepts it");
        (
            drdynvc
                .get_dvc::<GraphicsPipelineClient>()
                .map(|d| d.channel_id()),
            drdynvc
                .get_dvc::<ironrdp_displaycontrol::client::DisplayControlClient>()
                .map(|d| d.channel_id()),
        )
    };
    let create = |id, name: &str| DrdynvcServerPdu::Create(CreateRequestPdu::new(id, name.into()));
    let (gfx_name, disp_name) = (
        ironrdp_egfx::CHANNEL_NAME,
        ironrdp_displaycontrol::CHANNEL_NAME,
    );
    send(create(1, disp_name));
    for round in 0..4u32 {
        let id = 10 + round;
        let (g, d) = send(create(id, gfx_name));
        assert_eq!(g, Some(id), "open {round} of the graphics channel");
        assert_eq!(d, Some(1));
        assert_eq!(lock(&diag).opens, round + 1);
        let (g, _) = send(DrdynvcServerPdu::Close(ClosePdu::new(id)));
        assert_eq!(g, None, "closed");
    }
    send(DrdynvcServerPdu::Close(ClosePdu::new(1)));
    let (_, d) = send(create(2, disp_name));
    assert_eq!(d, Some(2), "Display Control reopens too");
}

/// BUG-227: Windows Media Player on the remote made the server send video data on a channel this client had declined, and
/// that ended the whole session.
#[test]
fn data_for_a_channel_that_isnt_open_is_dropped() {
    use ironrdp_dvc::pdu::{CreateRequestPdu, DataPdu, DrdynvcDataPdu, DrdynvcServerPdu};
    use ironrdp_svc::SvcProcessor as _;
    let (mut drdynvc, _) = super::dynamic_channels(false, None);
    let mut send = |pdu: DrdynvcServerPdu| {
        let bytes = ironrdp_core::encode_vec(&pdu).expect("encode");
        drdynvc.process(&bytes).expect("the session goes on")
    };
    let name = "Microsoft::Windows::RDS::Video::Control::v08.01";
    send(DrdynvcServerPdu::Create(CreateRequestPdu::new(
        7,
        name.into(),
    )));
    for id in [7, 8] {
        let data = DataPdu::new(id, vec![1, 2, 3]);
        let answer = send(DrdynvcServerPdu::Data(DrdynvcDataPdu::Data(data)));
        assert!(answer.is_empty(), "channel {id}");
    }
}

#[test]
fn the_advertisement_is_exactly_our_capability_list() {
    let (mut g, _) = gfx::client();
    let adv = g.start(1).unwrap();
    let bytes = ironrdp_core::encode_vec(adv[0].as_ref()).unwrap();
    // Header: CAPSADVERTISE (0x0012), flags 0, then capsSetCount = 9.
    assert_eq!(&bytes[..2], &0x0012u16.to_le_bytes());
    assert_eq!(&bytes[8..10], &9u16.to_le_bytes());
    // First set: V10.7, 4 bytes of flags, AVC_DISABLED | SMALL_CACHE.
    assert_eq!(&bytes[10..14], &V10_7.to_le_bytes());
    assert_eq!(&bytes[14..18], &4u32.to_le_bytes());
    assert_eq!(&bytes[18..22], &(AVC_DISABLED | SMALL_CACHE).to_le_bytes());
    // Last set: V8 with SMALL_CACHE.
    let n = bytes.len();
    assert_eq!(&bytes[n - 12..n - 8], &V8.to_le_bytes());
    assert_eq!(&bytes[n - 4..], &SMALL_CACHE.to_le_bytes());
    // The stand-in decoder doesn't add any AVC set: every one of the nine versions is ours.
    let versions: Vec<u32> = (0..9)
        .scan(10usize, |off, _| {
            let v = u32::from_le_bytes(bytes[*off..*off + 4].try_into().unwrap());
            let len = u32::from_le_bytes(bytes[*off + 4..*off + 8].try_into().unwrap()) as usize;
            *off += 8 + len;
            Some(v)
        })
        .collect();
    assert_eq!(
        versions,
        [
            V10_7,
            0x000A_0600,
            0x000A_0502,
            0x000A_0400,
            0x000A_0301,
            0x000A_0200,
            V10,
            0x0008_0105,
            V8
        ]
    );
}

#[test]
fn a_frame_is_acknowledged_and_composited() {
    let (mut g, diag) = started();
    let out = feed(
        &mut g,
        &[
            caps_confirm(V10_7, AVC_DISABLED | SMALL_CACHE),
            reset(64, 32),
            create_surface(1, 64, 32),
            map_to_output(1, 0, 0),
            start(7),
            solid_fill(1, [0x10, 0x20, 0xF0], [4, 2, 12, 6]),
            end(7),
        ],
    )
    .unwrap();
    assert!(gfx::confirm_problem(&g).is_none());
    // RDPGFX_FRAME_ACKNOWLEDGE_PDU: queueDepth, frameId = 7, totalFramesDecoded = 1 (2.2.2.13, mandatory).
    let ack = out
        .iter()
        .find(|m| m[..2] == FRAMEACKNOWLEDGE.to_le_bytes())
        .expect("a frame acknowledgement");
    assert_eq!(ack.len(), 20);
    assert_eq!(&ack[4..8], &20u32.to_le_bytes());
    assert_eq!(&ack[12..16], &7u32.to_le_bytes());
    assert_eq!(&ack[16..20], &1u32.to_le_bytes());
    assert_eq!(lock(&diag).reset, Some((64, 32)));

    let mut image = DecodedImage::new(PixelFormat::BgrA32, 16, 16);
    let c = ironrdp_session::composite_graphics_pipeline(&mut g, &mut image).unwrap();
    assert!(c.reset);
    assert_eq!((image.width(), image.height()), (64, 32));
    // BGRA in the session image.
    assert_eq!(&pixel(&image, 4, 2)[..3], &[0x10, 0x20, 0xF0]);
    assert_eq!(&pixel(&image, 11, 5)[..3], &[0x10, 0x20, 0xF0]);
    assert_eq!(
        &pixel(&image, 12, 6)[..3],
        &[0, 0, 0],
        "right/bottom are exclusive"
    );
}

#[test]
fn surface_copies_and_the_cache_reach_the_image() {
    let (mut g, _) = started();
    feed(
        &mut g,
        &[
            caps_confirm(V10, AVC_DISABLED | SMALL_CACHE),
            reset(32, 16),
            create_surface(1, 32, 16),
            map_to_output(1, 0, 0),
            start(1),
            solid_fill(1, [0xFF, 0, 0], [0, 0, 4, 4]),
            // SurfaceToSurface: src 1 rect (0,0,4,4) to (8,0).
            pdu(
                SURFACETOSURFACE,
                &B::default()
                    .u16(1)
                    .u16(1)
                    .rect(0, 0, 4, 4)
                    .u16(1)
                    .u16(8)
                    .u16(0)
                    .0,
            ),
            // SurfaceToCache: surface 1, cacheKey, slot 1, rect (0,0,4,4).
            pdu(
                SURFACETOCACHE,
                &B::default()
                    .u16(1)
                    .u32(0xABCD)
                    .u32(0)
                    .u16(1)
                    .rect(0, 0, 4, 4)
                    .0,
            ),
            // CacheToSurface: slot 1 to surface 1 at (16,8).
            pdu(
                CACHETOSURFACE,
                &B::default().u16(1).u16(1).u16(1).u16(16).u16(8).0,
            ),
            end(1),
        ],
    )
    .unwrap();
    let mut image = DecodedImage::new(PixelFormat::BgrA32, 32, 16);
    ironrdp_session::composite_graphics_pipeline(&mut g, &mut image).unwrap();
    assert_eq!(pixel(&image, 9, 1)[0], 0xFF, "copied by SurfaceToSurface");
    assert_eq!(pixel(&image, 17, 9)[0], 0xFF, "pasted from the cache");
    assert_eq!(pixel(&image, 5, 5)[0], 0);
    // Evicting the slot, then pasting it, is refused or ignored, never a crash.
    let _ = feed(
        &mut g,
        &[
            pdu(EVICTCACHEENTRY, &B::default().u16(1).0),
            start(2),
            pdu(
                CACHETOSURFACE,
                &B::default().u16(1).u16(1).u16(1).u16(0).u16(0).0,
            ),
            end(2),
            pdu(DELETESURFACE, &B::default().u16(1).0),
        ],
    );
}

#[test]
fn uncompressed_wire_to_surface_draws_its_pixels() {
    let (mut g, _) = started();
    // 2×1 pixels XRGB (B, G, R, X).
    let bitmap = [1u8, 2, 3, 0, 4, 5, 6, 0];
    feed(
        &mut g,
        &[
            caps_confirm(V10_7, AVC_DISABLED | SMALL_CACHE),
            reset(8, 8),
            create_surface(1, 8, 8),
            map_to_output(1, 0, 0),
            start(1),
            pdu(
                WIRETOSURFACE1,
                &B::default()
                    .u16(1)
                    .u16(0x0000) // RDPGFX_CODECID_UNCOMPRESSED
                    .u8(0x20)
                    .rect(2, 3, 4, 4)
                    .u32(bitmap.len() as u32)
                    .bytes(&bitmap)
                    .0,
            ),
            end(1),
        ],
    )
    .unwrap();
    let mut image = DecodedImage::new(PixelFormat::BgrA32, 8, 8);
    ironrdp_session::composite_graphics_pipeline(&mut g, &mut image).unwrap();
    assert_eq!(&pixel(&image, 2, 3)[..3], &[1, 2, 3]);
    assert_eq!(&pixel(&image, 3, 3)[..3], &[4, 5, 6]);
}

#[test]
fn a_confirm_we_never_offered_is_a_problem() {
    // V10 with flags 0 means "AVC allowed": we never advertised that.
    let (mut g, _) = started();
    feed(&mut g, &[caps_confirm(V10, 0)]).unwrap();
    assert!(gfx::confirm_problem(&g).unwrap().contains("didn't offer"));
    // An unknown version: IronRDP goes active with no capabilities; we refuse it.
    let (mut g, _) = started();
    feed(&mut g, &[caps_confirm(0x000F_0000, 0)]).unwrap();
    assert!(gfx::confirm_problem(&g).unwrap().contains("doesn't know"));
    // V10.1 (implies AVC, never advertised).
    let (mut g, _) = started();
    feed(
        &mut g,
        &[pdu(
            CAPSCONFIRM,
            &B::default().u32(0x000A_0100).u32(16).bytes(&[0; 16]).0,
        )],
    )
    .unwrap();
    assert!(gfx::confirm_problem(&g).is_some());
}

#[test]
fn h264_frames_are_recorded_although_avc_is_disabled() {
    for codec in [0x000Bu16, 0x000E] {
        let (mut g, diag) = started();
        // AVC420: RDPGFX_AVC420_METABLOCK with no regions, then no NAL data; AVC444: info word only.
        let data: Vec<u8> = if codec == 0x000B {
            B::default().u32(0).0
        } else {
            B::default().u32(4).u32(0).0
        };
        let _ = feed(
            &mut g,
            &[
                caps_confirm(V10_7, AVC_DISABLED | SMALL_CACHE),
                reset(16, 16),
                create_surface(1, 16, 16),
                start(1),
                pdu(
                    WIRETOSURFACE1,
                    &B::default()
                        .u16(1)
                        .u16(codec)
                        .u8(0x20)
                        .rect(0, 0, 16, 16)
                        .u32(data.len() as u32)
                        .bytes(&data)
                        .0,
                ),
                end(1),
            ],
        );
        assert!(lock(&diag).avc_seen, "codec {codec:#x}");
    }
}

#[test]
fn unhandled_pdus_are_counted_by_kind_only() {
    let (mut g, diag) = started();
    feed(
        &mut g,
        &[
            caps_confirm(V10_7, AVC_DISABLED | SMALL_CACHE),
            reset(16, 16),
            create_surface(1, 16, 16),
            // A client-to-server PDU coming from the server: FrameAcknowledge (queueDepth, frameId, total).
            pdu(FRAMEACKNOWLEDGE, &B::default().u32(0).u32(1).u32(1).0),
            pdu(FRAMEACKNOWLEDGE, &B::default().u32(0).u32(2).u32(2).0),
        ],
    )
    .unwrap();
    assert_eq!(lock(&diag).summary(), "FrameAcknowledge \u{d7}2");
    // MapSurfaceToWindow (RemoteApp) is IronRDP's to handle: not counted.
    feed(
        &mut g,
        &[pdu(
            MAPSURFACETOWINDOW,
            &B::default().u16(1).u32(5).u32(0).u32(16).u32(16).0,
        )],
    )
    .unwrap();
    assert_eq!(lock(&diag).summary(), "FrameAcknowledge \u{d7}2");
    // An unknown command id is an error, never skipped silently.
    assert!(feed(&mut g, &[pdu(0x00FF, &[0; 4])]).is_err());
}

#[test]
fn hostile_sizes_are_refused_or_bounded() {
    // A ResetGraphics past IronRDP's output budget is refused (an error), and recorded.
    let (mut g, diag) = started();
    let r = feed(
        &mut g,
        &[
            caps_confirm(V10_7, AVC_DISABLED | SMALL_CACHE),
            reset(32_000, 32_000),
        ],
    );
    assert!(r.is_err());
    assert_eq!(lock(&diag).reset_rejected, Some((32_000, 32_000)));

    // Surfaces at the per-edge limit don't allocate beyond the compositor budget: many 16k×16k requests later, the
    // pipeline is still alive and a small surface still works.
    let (mut g, _) = started();
    let mut pdus = vec![
        caps_confirm(V10_7, AVC_DISABLED | SMALL_CACHE),
        reset(64, 64),
    ];
    for id in 2..40u16 {
        pdus.push(create_surface(id, 16_384, 16_384));
    }
    pdus.push(create_surface(1, 64, 64));
    pdus.push(map_to_output(1, 0, 0));
    pdus.push(start(1));
    pdus.push(solid_fill(1, [9, 9, 9], [0, 0, 1, 1]));
    pdus.push(end(1));
    feed(&mut g, &pdus).unwrap();

    // A fill or a wire-to-surface far outside the surface is clipped or refused, never a panic.
    let (mut g, _) = started();
    let _ = feed(
        &mut g,
        &[
            caps_confirm(V10_7, AVC_DISABLED | SMALL_CACHE),
            reset(16, 16),
            create_surface(1, 16, 16),
            map_to_output(1, 0, 0),
            start(1),
            solid_fill(1, [1, 1, 1], [0, 0, 0xFFFF, 0xFFFF]),
            pdu(
                WIRETOSURFACE1,
                &B::default()
                    .u16(1)
                    .u16(0)
                    .u8(0x20)
                    .rect(0, 0, 0xFFFF, 0xFFFF)
                    .u32(8)
                    .bytes(&[0; 8])
                    .0,
            ),
            // A bitmapDataLength larger than what follows.
            pdu(
                WIRETOSURFACE1,
                &B::default()
                    .u16(1)
                    .u16(0)
                    .u8(0x20)
                    .rect(0, 0, 1, 1)
                    .u32(u32::MAX)
                    .0,
            ),
            end(1),
        ],
    );
    // A PDU length larger than the message: IronRDP never sizes anything from it (each body has its own layout),
    // so it allocates nothing and the confirm is still read.
    let (mut g, _) = started();
    let mut bad = caps_confirm(V10_7, AVC_DISABLED | SMALL_CACHE);
    bad[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    let _ = g.process(1, &wrap_uncompressed(&bad));
    assert!(g.is_active());
    // Shorter than its own header: refused.
    let mut short = caps_confirm(V10_7, AVC_DISABLED | SMALL_CACHE);
    short[4..8].copy_from_slice(&4u32.to_le_bytes());
    let (mut g, _) = started();
    assert!(g.process(1, &wrap_uncompressed(&short)).is_err());
}

/// Fuzz-ish: a valid frame with bytes flipped, truncated and repeated, thousands of times, through the same path
/// the session uses. It must never panic; errors are fine. Deterministic (xorshift), so a failure reproduces.
#[test]
fn mutated_streams_never_panic() {
    let base = [
        caps_confirm(V10_7, AVC_DISABLED | SMALL_CACHE),
        reset(64, 64),
        create_surface(1, 64, 64),
        map_to_output(1, 0, 0),
        start(1),
        solid_fill(1, [1, 2, 3], [0, 0, 8, 8]),
        pdu(
            SURFACETOSURFACE,
            &B::default()
                .u16(1)
                .u16(1)
                .rect(0, 0, 8, 8)
                .u16(1)
                .u16(8)
                .u16(8)
                .0,
        ),
        pdu(
            SURFACETOCACHE,
            &B::default().u16(1).u32(1).u32(0).u16(1).rect(0, 0, 8, 8).0,
        ),
        pdu(
            CACHETOSURFACE,
            &B::default().u16(1).u16(1).u16(1).u16(32).u16(32).0,
        ),
        pdu(
            WIRETOSURFACE1,
            &B::default()
                .u16(1)
                .u16(0x000A) // Planar, garbage body
                .u8(0x20)
                .rect(0, 0, 4, 4)
                .u32(6)
                .bytes(&[0x10, 0, 0, 0, 0, 0])
                .0,
        ),
        pdu(
            WIRETOSURFACE1,
            &B::default()
                .u16(1)
                .u16(0x0008) // ClearCodec, garbage body
                .u8(0x20)
                .rect(0, 0, 4, 4)
                .u32(4)
                .bytes(&[0, 0, 0, 0])
                .0,
        ),
        end(1),
    ]
    .concat();
    let mut s: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    for _ in 0..3000 {
        let mut m = base.clone();
        for _ in 0..(next() % 8 + 1) {
            let i = (next() as usize) % m.len();
            m[i] = next() as u8;
        }
        if next() % 4 == 0 {
            m.truncate((next() as usize) % m.len());
        }
        let (mut g, _) = started();
        let _ = g.process(1, &wrap_uncompressed(&m));
        let mut image = DecodedImage::new(PixelFormat::BgrA32, 64, 64);
        let _ = ironrdp_session::composite_graphics_pipeline(&mut g, &mut image);
        let _ = gfx::confirm_problem(&g);
    }
}
