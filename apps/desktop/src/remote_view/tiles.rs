//! The remote picture as GPU tiles: the framebuffer is cut into [`TILE`]-pixel squares; only damaged tiles are
//! re-uploaded, and they are painted letterboxed into the pane ([`Fit`]).

use gpui::{Bounds, Corners, Pixels, RenderImage, Window, point, px, size as gsize};
use myxterm_remote_display::{Damage, Fit, Framebuffer, Rect};
use std::sync::Arc;

/// Tile side in remote pixels: with its [`BORDER`] an image is 256, which packs a texture atlas without waste.
pub const TILE: u16 = 254;

/// Pixels of the neighbouring tiles each tile's image carries on every side.
pub const BORDER: u16 = 1;

/// What the uploaded tiles are from.
#[derive(Clone, Copy, Default)]
pub struct Uploaded {
    generation: u64,
    exact: bool,
}

impl Uploaded {
    /// Whether a pane now at `bounds` needs another frame: the tiles about to be painted were uploaded for a picture
    /// drawn pixel for pixel and are stretched now, or the other way round (review RDP_WIN_KEY_462_R1 A2).
    pub fn outdated(&self, bounds: Bounds<Pixels>, remote: (u16, u16), device: f32) -> bool {
        self.other_than(place(bounds, remote, device))
    }

    /// [`Self::outdated`] for a picture placed `at`.
    pub fn other_than(&self, at: Placed) -> bool {
        at.remote.0 != 0 && at.exact != self.exact
    }
}

/// One uploaded tile.
pub struct Tile {
    pub rect: Rect,
    pub image: Arc<RenderImage>,
}

/// The tiles of a `w` x `h` desktop: [`TILE`]-sized squares in rows, the last row and column cut to the edge.
pub fn tiles_for(w: u16, h: u16) -> Vec<Rect> {
    let mut out = Vec::new();
    let mut y = 0;
    while y < h {
        let th = TILE.min(h - y);
        let mut x = 0;
        while x < w {
            let tw = TILE.min(w - x);
            out.push(Rect { x, y, w: tw, h: th });
            x += tw;
        }
        y += th;
    }
    out
}

/// The indices of the tiles `damage` touches (all of them when it is full).
pub fn stale(tiles: &[Rect], damage: &Damage) -> Vec<usize> {
    if damage.is_empty() {
        return Vec::new();
    }
    (0..tiles.len())
        .filter(|&i| damage.is_full() || damage.rects().iter().any(|r| r.intersects(&tiles[i])))
        .collect()
}

/// One tile as an image, with a border of [`BORDER`] pixel on every side: the neighbours' pixels, or the desktop's own
/// edge pixels repeated at its rim. Only the inside is drawn ([`crop`]); the border is what the GPU blends with when
/// the picture is stretched, so two tiles meet in the same colour (#354). The helper's alpha byte is forced opaque
/// (remote pixels are never transparent).
pub fn tile_image(fb: &Framebuffer, r: Rect) -> Option<Arc<RenderImage>> {
    fb.check_rect(r).ok()?;
    let (w, h) = (usize::from(r.w + 2 * BORDER), usize::from(r.h + 2 * BORDER));
    // What of the bordered tile lies on the desktop.
    let x0 = r.x.saturating_sub(BORDER);
    let x1 = (r.x + r.w + BORDER).min(fb.width());
    let before = usize::from(x0 + BORDER - r.x);
    let inner = usize::from(x1 - x0);
    let mut buf = vec![0u8; w * h * 4];
    for (i, row) in buf.chunks_exact_mut(w * 4).enumerate() {
        let y = (usize::from(r.y) + i)
            .saturating_sub(usize::from(BORDER))
            .min(usize::from(fb.height()) - 1);
        let start = y * fb.stride() + usize::from(x0) * 4;
        row[before * 4..(before + inner) * 4]
            .copy_from_slice(fb.data().get(start..start + inner * 4)?);
        if before > 0 {
            row.copy_within(before * 4..(before + 1) * 4, 0);
        }
        if before + inner < w {
            row.copy_within(
                (before + inner - 1) * 4..(before + inner) * 4,
                (before + inner) * 4,
            );
        }
        for px in row.as_chunks_mut::<4>().0 {
            px[3] = 0xFF;
        }
    }
    let img = image::RgbaImage::from_raw(w as u32, h as u32, buf)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(img)])))
}

/// `r` with its border, for the damage test: a change right beside a tile is in its border too.
fn with_border(r: Rect) -> Rect {
    let (x, y) = (r.x.saturating_sub(BORDER), r.y.saturating_sub(BORDER));
    Rect {
        x,
        y,
        w: r.x + r.w + BORDER - x,
        h: r.y + r.h + BORDER - y,
    }
}

/// Re-uploads what changed: every tile after a size change (`generation` moved, or no tiles yet), else only the
/// damaged ones. Replaced images go to `retired` (the caller drops them from the window's atlas). `exact`: the picture is
/// drawn pixel for pixel, so the borders are never seen and a change beside a tile leaves it alone; when that ends,
/// every tile is uploaded once.
pub fn upload(
    fb: &mut Framebuffer,
    tiles: &mut Vec<Tile>,
    retired: &mut Vec<Arc<RenderImage>>,
    state: &mut Uploaded,
    exact: bool,
) {
    let (w, h) = (fb.width(), fb.height());
    if w == 0 || h == 0 {
        return;
    }
    let damage = fb.take_damage();
    let borders_stale = std::mem::replace(&mut state.exact, exact) && !exact;
    if fb.generation() != state.generation || tiles.is_empty() || borders_stale {
        state.generation = fb.generation();
        retired.extend(tiles.drain(..).map(|t| t.image));
        for rect in tiles_for(w, h) {
            if let Some(image) = tile_image(fb, rect) {
                tiles.push(Tile { rect, image });
            }
        }
        return;
    }
    let rects: Vec<Rect> = tiles
        .iter()
        .map(|t| if exact { t.rect } else { with_border(t.rect) })
        .collect();
    for i in stale(&rects, &damage) {
        let t = &mut tiles[i];
        if let Some(image) = tile_image(fb, t.rect) {
            retired.push(std::mem::replace(&mut t.image, image));
        }
    }
}

/// The connection ended: its picture goes. The next one has a framebuffer of its own that counts its sizes from the start,
/// so tiles left over would pass for its own, in the old size at the top left (issue #475).
pub fn forget(tiles: &mut Vec<Tile>, retired: &mut Vec<Arc<RenderImage>>, state: &mut Uploaded) {
    retired.extend(tiles.drain(..).map(|t| t.image));
    *state = Uploaded::default();
}

/// Paints `tiles` of a `remote` desktop letterboxed into `bounds`, aspect kept.
///
/// Every tile edge is snapped to a whole device pixel (#354): at a fractional display scale (125 %, 150 %) or a
/// fractional fit the edges would otherwise fall between pixels, and the GPU's edge blending left a visible grid of
/// lines where tiles meet. Both edges of a tile come from the same function of the remote coordinate, so the right
/// edge of one tile is exactly the left edge of the next: no gap and no overlap. A stretched tile is blended with its
/// neighbours' pixels at its edges ([`tile_image`]), and a desktop of the pane's own pixel size is not stretched at all
/// ([`place`]).
pub fn paint(
    bounds: Bounds<Pixels>,
    remote: (u16, u16),
    tiles: Vec<(Rect, Arc<RenderImage>)>,
    window: &mut Window,
) {
    let (w, h) = remote;
    paint_part(bounds, Rect { x: 0, y: 0, w, h }, tiles, window);
}

/// [`paint`] for one `part` of the desktop: `tiles` are those it touches, and nothing beside it is drawn.
pub fn paint_part(
    bounds: Bounds<Pixels>,
    part: Rect,
    tiles: Vec<(Rect, Arc<RenderImage>)>,
    window: &mut Window,
) {
    if part.is_empty() {
        return;
    }
    let at = place(bounds, (part.w, part.h), window.scale_factor());
    paint_at(at, part, tiles, window);
}

/// [`paint_part`] with the part placed `at`.
pub fn paint_at(at: Placed, part: Rect, tiles: Vec<(Rect, Arc<RenderImage>)>, window: &mut Window) {
    let device = window.scale_factor();
    let across = |start, len| at.span(at.x, part.x, device, start, len);
    let down = |start, len| at.span(at.y, part.y, device, start, len);
    let area = |r: Rect| {
        let ((left, right), (top, bottom)) = (across(r.x, r.w), down(r.y, r.h));
        Bounds {
            origin: point(px(left), px(top)),
            size: gsize(px(right - left), px(bottom - top)),
        }
    };
    let mask = gpui::ContentMask { bounds: area(part) };
    window.with_content_mask(Some(mask), |window| {
        for (r, img) in tiles {
            let tb = area(r);
            let _ = window.paint_image(tb, crop(tb, r), Corners::default(), img, 0, false);
        }
    });
}

/// Where a desktop is drawn: its top left corner in the window and the logical pixels one remote pixel takes. The mouse
/// is mapped back with the same numbers ([`Placed::to_remote`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    x: f32,
    y: f32,
    scale: f32,
    remote: (u16, u16),
    /// One remote pixel is one device pixel.
    pub exact: bool,
}

/// Device pixels of the pane a desktop may leave free and still be drawn pixel for pixel: the size asked for is rounded
/// down and its width even ([`myxterm_rdp::proto::valid_size`]). Stretched over that rest it would be blurred.
const SPARE: f32 = 2.5;

/// Places a `remote` desktop in the pane at `bounds`: pixel for pixel in the top left corner when it is as large as the
/// pane in device pixels, else fitted, aspect kept, centred ([`Fit`]).
pub fn place(bounds: Bounds<Pixels>, remote: (u16, u16), device: f32) -> Placed {
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let (x, y) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let same =
        |pane: f32, remote: u16| (-0.01..SPARE).contains(&(pane * device - f32::from(remote)));
    // On whole device pixels, as the tiles are ([`snapped_span`]).
    let whole = |v: f32| {
        if device > 0.0 {
            (v * device).round() / device
        } else {
            v
        }
    };
    if device > 0.0 && same(w, remote.0) && same(h, remote.1) {
        return Placed {
            x: whole(x),
            y: whole(y),
            scale: 1.0 / device,
            remote,
            exact: true,
        };
    }
    let fit = Fit::new(w, h, remote.0, remote.1);
    Placed {
        x: whole(x + fit.x),
        y: whole(y + fit.y),
        scale: fit.w / f32::from(remote.0.max(1)),
        remote,
        exact: false,
    }
}

/// How much of the pane's edge shows the edge of a picture larger than the pane: nobody has to reach the last pixel.
const PAN_MARGIN: f32 = 0.1;

/// Places a `remote` desktop with `percent` device pixels per remote pixel. A side larger than the pane is moved by
/// `pointer`, a point of the window: at the pane's edge it shows the desktop's edge, in between it moves along, so every
/// part is reached without a scroll bar and nothing moves by itself. A smaller side is centred.
pub fn place_zoomed(
    bounds: Bounds<Pixels>,
    remote: (u16, u16),
    device: f32,
    percent: u16,
    pointer: gpui::Point<Pixels>,
) -> Placed {
    let device = if device > 0.0 { device } else { 1.0 };
    let scale = f32::from(percent.max(1)) / 100.0 / device;
    let along = |start: Pixels, pane: Pixels, at: Pixels, remote: u16| {
        let (start, pane, at) = (f32::from(start), f32::from(pane), f32::from(at));
        let spare = pane - f32::from(remote) * scale;
        let share = if spare >= 0.0 || pane <= 0.0 {
            0.5
        } else {
            (((at - start) / pane - PAN_MARGIN) / (1.0 - 2.0 * PAN_MARGIN)).clamp(0.0, 1.0)
        };
        ((start + spare * share) * device).round() / device
    };
    let (o, s) = (bounds.origin, bounds.size);
    Placed {
        x: along(o.x, s.width, pointer.x, remote.0),
        y: along(o.y, s.height, pointer.y, remote.1),
        scale,
        remote,
        exact: percent == 100,
    }
}

impl Placed {
    /// [`snapped_span`] for a desktop whose pixel `from` is drawn at `origin`.
    fn span(&self, origin: f32, from: u16, device: f32, start: u16, len: u16) -> (f32, f32) {
        let origin = origin - f32::from(from) * self.scale;
        snapped_span(origin, self.scale, device, start, len)
    }

    /// A point of the window as a remote pixel, clamped to the desktop (a drag that leaves keeps its edge).
    pub fn to_remote(self, at: gpui::Point<Pixels>) -> (u16, u16) {
        let map = |v: f32, origin: f32, max: u16| {
            if max == 0 || self.scale <= 0.0 {
                return 0;
            }
            // A point exactly on a pixel's edge belongs to that pixel, whatever the division makes of it.
            let r = ((v - origin) / self.scale + 0.001).floor();
            r.clamp(0.0, f32::from(max - 1)) as u16
        };
        (
            map(f32::from(at.x), self.x, self.remote.0),
            map(f32::from(at.y), self.y, self.remote.1),
        )
    }
}

/// Where the whole image of tile `r`, border included, lies when its inside is drawn at `inside`.
fn crop(inside: Bounds<Pixels>, r: Rect) -> Bounds<Pixels> {
    let sx = f32::from(inside.size.width) / f32::from(r.w) * f32::from(BORDER);
    let sy = f32::from(inside.size.height) / f32::from(r.h) * f32::from(BORDER);
    Bounds {
        origin: point(inside.origin.x - px(sx), inside.origin.y - px(sy)),
        size: gsize(
            inside.size.width + px(2.0 * sx),
            inside.size.height + px(2.0 * sy),
        ),
    }
}

/// The logical start and end of a tile that covers remote pixels `start .. start + len`, placed at `origin` with
/// `scale` logical pixels per remote pixel, both ends rounded to a whole device pixel (`device` = window scale
/// factor). Adjacent tiles share the edge value because it depends only on the remote coordinate. The origin is rounded
/// first, so at one device pixel per remote pixel every tile keeps its exact size.
pub fn snapped_span(origin: f32, scale: f32, device: f32, start: u16, len: u16) -> (f32, f32) {
    let device = if device.is_finite() && device > 0.0 {
        device
    } else {
        1.0
    };
    let origin = (origin * device).round();
    let edge = |at: u16| (origin + f32::from(at) * scale * device).round() / device;
    (edge(start), edge(start.saturating_add(len)))
}

#[cfg(test)]
mod snap_tests {
    use super::*;

    /// PROTO-105: a monitor's part of the desktop is drawn from the window's corner; a tile over the edge of two
    /// monitors begins outside one window and ends outside the other.
    #[test]
    fn a_part_of_the_desktop_is_drawn_from_its_own_corner() {
        let bounds = Bounds::new(point(px(0.0), px(32.0)), gsize(px(960.0), px(508.0)));
        for (from, left) in [(0, 896.0), (1920, -64.0)] {
            let at = place(bounds, (1920, 1016), 2.0);
            assert_eq!((at.scale, at.exact), (0.5, true));
            // The tile 1792..2048 of a desktop with two monitors of 1920.
            assert_eq!(at.span(at.x, from, 2.0, 1792, 256), (left, left + 128.0));
            assert_eq!(at.span(at.y, 0, 2.0, 0, 256), (32.0, 160.0));
        }
    }

    /// Tiles of a desktop, laid side by side at fractional fits and display scales, meet exactly on whole device
    /// pixels: no gap, no overlap (#354).
    #[test]
    fn adjacent_tiles_share_whole_device_pixel_edges() {
        for device in [1.0_f32, 1.25, 1.5, 1.75, 2.0] {
            for (origin, scale) in [
                (0.0, 1.0),
                (7.3, 0.6667),
                (12.5, 0.8333),
                (3.1, 1.137),
                (0.4, 0.5003),
            ] {
                let tiles = tiles_for(1920, 1080);
                for (i, a) in tiles.iter().enumerate() {
                    let (l, r) = snapped_span(origin, scale, device, a.x, a.w);
                    for v in [l, r] {
                        let d = v * device;
                        assert!(
                            (d - d.round()).abs() < 1e-3,
                            "edge {v} is not on a device pixel at {device}"
                        );
                    }
                    assert!(r > l, "tile {i} has no width");
                    if let Some(b) = tiles.get(i + 1).filter(|b| b.y == a.y) {
                        let (nl, _) = snapped_span(origin, scale, device, b.x, b.w);
                        assert_eq!(
                            r.to_bits(),
                            nl.to_bits(),
                            "gap or overlap between tiles {i} and {}",
                            i + 1
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_whole_picture_keeps_its_size_within_a_device_pixel() {
        for device in [1.0_f32, 1.25, 1.5, 1.75] {
            let (l, r) = snapped_span(10.0, 0.75, device, 0, 1920);
            assert!(((r - l) - 1440.0).abs() <= 1.0 / device + 1e-3);
        }
    }

    fn pane(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(x), px(y)),
            size: gsize(px(w), px(h)),
        }
    }

    /// #354: the desktop asked for in the pane's device pixels, made valid as the helper does (an odd width loses a
    /// pixel), is drawn pixel for pixel, wherever the pane starts and whatever the display scale.
    #[test]
    fn a_desktop_of_the_panes_pixel_size_is_not_stretched() {
        for device in [1.0_f32, 1.25, 1.5, 1.75, 2.0, 2.25, 3.0] {
            for step in 0..400 {
                let (w, h) = (700.0 + step as f32 * 0.37, 420.0 + step as f32 * 0.21);
                let bounds = pane(240.4, 31.3, w, h);
                let remote =
                    myxterm_rdp::proto::valid_size((w * device) as u16, (h * device) as u16);
                let at = place(bounds, remote, device);
                assert!(at.exact, "{device} {w} {h}");
                for t in tiles_for(remote.0, remote.1) {
                    let (l, r) = snapped_span(at.x, at.scale, device, t.x, t.w);
                    assert_eq!(((r - l) * device).round(), f32::from(t.w), "{device} {w}");
                }
            }
        }
        // One of another size is fitted as before.
        let at = place(pane(0.0, 0.0, 800.0, 600.0), (1600, 1200), 1.0);
        assert_eq!((at.x, at.y, at.scale, at.exact), (0.0, 0.0, 0.5, false));
        let at = place(pane(0.0, 0.0, 800.0, 600.0), (1600, 1000), 1.0);
        assert_eq!((at.x, at.y, at.scale, at.exact), (0.0, 50.0, 0.5, false));
    }

    /// PROTO-114: at a size of its own the picture is moved by the pointer, reaches all its edges before the pane's, and
    /// the pointer hits what is drawn below it.
    #[test]
    fn a_zoomed_desktop_follows_the_pointer_and_shows_all_its_edges() {
        let bounds = pane(240.0, 32.0, 1000.0, 600.0);
        for device in [1.0_f32, 1.25, 1.5, 2.0] {
            for percent in [50, 100, 150, 200] {
                let remote = (2560, 1440);
                let at = |x: f32, y: f32| {
                    let p = point(px(240.0 + x), px(32.0 + y));
                    let at = place_zoomed(bounds, remote, device, percent, p);
                    assert_eq!(at.exact, percent == 100);
                    (at, p)
                };
                let wide = 2560.0 * f32::from(percent) / 100.0 / device;
                let (first, p) = at(0.0, 0.0);
                if wide > 1000.0 {
                    assert_eq!((first.x, first.to_remote(p).0), (240.0, 0));
                    let (last, p) = at(999.9, 599.9);
                    assert!((last.x + wide - 1240.0).abs() < 1.0, "{device} {percent}");
                    assert_eq!(last.to_remote(p).0, 2559, "{device} {percent}");
                    let mut before = 0;
                    for x in 0..1000 {
                        let (now, p) = at(x as f32, 300.0);
                        let hit = now.to_remote(p).0;
                        assert!(hit >= before, "never backwards");
                        before = hit;
                    }
                } else {
                    assert!((first.x + wide / 2.0 - 740.0).abs() < 1.0, "centred");
                }
            }
        }
    }

    /// The mouse hits the pixel that is drawn under it, exact or fitted, and stays on the desktop outside it.
    #[test]
    fn the_pointer_is_mapped_back_as_the_picture_is_drawn() {
        for (device, remote) in [
            (1.25_f32, (1250, 750)),
            (1.5, (1500, 900)),
            (1.0, (1920, 1080)),
            (2.0, (1000, 600)),
        ] {
            let at = place(pane(240.4, 31.3, 1000.0, 600.0), remote, device);
            for x in 0..remote.0 {
                let mid = point(
                    px(at.x + (f32::from(x) + 0.5) * at.scale),
                    px(at.y + 0.5 * at.scale),
                );
                assert_eq!(at.to_remote(mid), (x, 0), "{device} {remote:?}");
            }
            let far = |v| point(px(v), px(v));
            assert_eq!(at.to_remote(far(-50.0)), (0, 0));
            assert_eq!(at.to_remote(far(5000.0)), (remote.0 - 1, remote.1 - 1));
        }
    }

    /// Drawn pixel for pixel, a change next to a tile leaves it alone; once stretched, every border is fresh.
    #[test]
    fn borders_cost_nothing_while_they_are_not_seen() {
        let mut fb = Framebuffer::default();
        fb.resize(3 * TILE, 10).expect("size");
        let (mut tiles, mut retired) = (Vec::new(), Vec::new());
        let mut state = Uploaded::default();
        upload(&mut fb, &mut tiles, &mut retired, &mut state, true);
        assert_eq!((tiles.len(), retired.len()), (3, 0));
        let dot = Rect {
            x: TILE,
            y: 0,
            w: 1,
            h: 1,
        };
        fb.write_rect(dot, &[1, 2, 3, 4]).expect("pixel");
        upload(&mut fb, &mut tiles, &mut retired, &mut state, true);
        assert_eq!(retired.len(), 1, "its own tile only");
        upload(&mut fb, &mut tiles, &mut retired, &mut state, false);
        assert_eq!(retired.len(), 4, "all, once");
        fb.write_rect(dot, &[4, 3, 2, 1]).expect("pixel");
        upload(&mut fb, &mut tiles, &mut retired, &mut state, false);
        assert_eq!(retired.len(), 6, "and the neighbour whose border it is");
        // Uploaded for a stretched picture: a pane that now fits it exactly needs a frame more, and the reverse.
        let remote = (3 * TILE, 10);
        let fits = pane(0.0, 0.0, f32::from(remote.0), 10.0);
        let wide = pane(0.0, 0.0, 2000.0, 10.0);
        assert!(state.outdated(fits, remote, 1.0) && !state.outdated(wide, remote, 1.0));
        state.exact = true;
        assert!(!state.outdated(fits, remote, 1.0) && state.outdated(wide, remote, 1.0));
        assert!(!state.outdated(wide, (0, 0), 1.0), "no desktop yet");
        assert_eq!(tiles.len(), 3);
    }

    /// The part of the image GPUI picks (whole texels, `Window::paint_image`) is the tile without its border.
    #[test]
    fn only_the_inside_of_a_tile_is_drawn() {
        for (w, h) in [(TILE, TILE), (113, 7), (1, 1)] {
            for scale in [0.31_f32, 0.8, 1.0, 1.25, 2.5] {
                let r = Rect { x: 0, y: 0, w, h };
                let inside = Bounds {
                    origin: point(px(13.6), px(4.0)),
                    size: gsize(px(f32::from(w) * scale), px(f32::from(h) * scale)),
                };
                let all = crop(inside, r);
                let texels = f32::from(w + 2 * BORDER);
                let first = (inside.origin.x - all.origin.x) / all.size.width * texels;
                let count = inside.size.width / all.size.width * texels;
                assert_eq!((first.round(), count.round()), (1.0, f32::from(w)));
            }
        }
    }

    /// Neighbouring tiles carry each other's edge pixels; at the desktop's rim the edge pixel is repeated.
    #[test]
    fn a_tiles_border_holds_its_neighbours_pixels() {
        let mut fb = Framebuffer::default();
        fb.resize(300, 3).expect("size");
        let all = Rect {
            x: 0,
            y: 0,
            w: 300,
            h: 3,
        };
        let px: Vec<u8> = (0..3u8)
            .flat_map(|y| (0..300u16).flat_map(move |x| [(x % 251) as u8, y, 9, 0]))
            .collect();
        fb.write_rect(all, &px).expect("pixels");
        let tiles = tiles_for(300, 3);
        assert_eq!(tiles.len(), 2);
        let at = |t: &Rect, x: usize, y: usize| {
            let img = tile_image(&fb, *t).expect("image");
            let w = usize::from(t.w + 2 * BORDER);
            let b = img.as_bytes(0).expect("frame");
            b[(y * w + x) * 4..][..4].to_vec()
        };
        assert_eq!(at(&tiles[0], 0, 0), [0, 0, 9, 255], "rim repeated");
        assert_eq!(at(&tiles[0], 1, 1), [0, 0, 9, 255], "first pixel");
        assert_eq!(
            at(&tiles[0], 255, 2),
            [3, 1, 9, 255],
            "the next tile's first"
        );
        assert_eq!(at(&tiles[1], 0, 2), [2, 1, 9, 255], "the last tile's last");
        assert_eq!(at(&tiles[1], 47, 4), [48, 2, 9, 255], "rim repeated");
        // A change in the first pixel column of the second tile is in the first one's border.
        let mut d = Damage::default();
        d.add(Rect {
            x: TILE,
            y: 0,
            w: 1,
            h: 1,
        });
        let bordered: Vec<Rect> = tiles.iter().map(|t| with_border(*t)).collect();
        assert_eq!(stale(&bordered, &d), [0, 1]);
    }

    #[test]
    fn a_bad_scale_factor_falls_back_to_one() {
        assert_eq!(snapped_span(0.4, 1.0, 0.0, 0, 10), (0.0, 10.0));
        assert_eq!(snapped_span(0.4, 1.0, f32::NAN, 0, 10), (0.0, 10.0));
    }
}
