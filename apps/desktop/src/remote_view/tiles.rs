//! The remote picture as GPU tiles: the framebuffer is cut into [`TILE`]-pixel squares; only damaged tiles are
//! re-uploaded, and they are painted letterboxed into the pane ([`Fit`]).

use gpui::{Bounds, Corners, Pixels, RenderImage, Window, point, px, size as gsize};
use myxterm_remote_display::{Damage, Fit, Framebuffer, Rect};
use std::sync::Arc;

/// Tile side in remote pixels.
pub const TILE: u16 = 256;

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

/// One tile as an image. The helper's alpha byte is forced opaque (remote pixels are never transparent).
pub fn tile_image(fb: &Framebuffer, r: Rect) -> Option<Arc<RenderImage>> {
    let mut buf = vec![0u8; usize::from(r.w) * usize::from(r.h) * 4];
    fb.copy_rect(r, &mut buf).ok()?;
    for px in buf.as_chunks_mut::<4>().0 {
        px[3] = 0xFF;
    }
    let img = image::RgbaImage::from_raw(u32::from(r.w), u32::from(r.h), buf)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(img)])))
}

/// Re-uploads what changed: every tile after a size change (`generation` moved, or no tiles yet), else only the
/// damaged ones. Replaced images go to `retired` (the caller drops them from the window's atlas).
pub fn upload(
    fb: &mut Framebuffer,
    tiles: &mut Vec<Tile>,
    retired: &mut Vec<Arc<RenderImage>>,
    generation: &mut u64,
) {
    let (w, h) = (fb.width(), fb.height());
    if w == 0 || h == 0 {
        return;
    }
    let damage = fb.take_damage();
    if fb.generation() != *generation || tiles.is_empty() {
        *generation = fb.generation();
        retired.extend(tiles.drain(..).map(|t| t.image));
        for rect in tiles_for(w, h) {
            if let Some(image) = tile_image(fb, rect) {
                tiles.push(Tile { rect, image });
            }
        }
        return;
    }
    let rects: Vec<Rect> = tiles.iter().map(|t| t.rect).collect();
    for i in stale(&rects, &damage) {
        let t = &mut tiles[i];
        if let Some(image) = tile_image(fb, t.rect) {
            retired.push(std::mem::replace(&mut t.image, image));
        }
    }
}

/// Paints `tiles` of a `remote` desktop letterboxed into `bounds`, aspect kept.
pub fn paint(
    bounds: Bounds<Pixels>,
    remote: (u16, u16),
    tiles: Vec<(Rect, Arc<RenderImage>)>,
    window: &mut Window,
) {
    if remote.0 == 0 || remote.1 == 0 {
        return;
    }
    let fit = Fit::new(
        f32::from(bounds.size.width),
        f32::from(bounds.size.height),
        remote.0,
        remote.1,
    );
    let scale = fit.w / f32::from(remote.0);
    for (r, img) in tiles {
        let origin = point(
            bounds.origin.x + px(fit.x + f32::from(r.x) * scale),
            bounds.origin.y + px(fit.y + f32::from(r.y) * scale),
        );
        let tb = Bounds {
            origin,
            size: gsize(px(f32::from(r.w) * scale), px(f32::from(r.h) * scale)),
        };
        let _ = window.paint_image(tb, tb, Corners::default(), img, 0, false);
    }
}
