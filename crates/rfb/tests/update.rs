//! Server messages after the handshake against reference encoders written here from rfbproto.rst ("Raw", "CopyRect",
//! "RRE", "Hextile", "ZRLE", "DesktopSize Pseudo-encoding", "LastRect Pseudo-encoding"; read 2026-12-11).
//!
//! Every stream is decoded whole, byte by byte, at every two-way split (or a window of them) and with random reads,
//! and must give the same pixels, events and error (split invariance). Hostile input must end in a typed error, never
//! a panic, an out-of-bounds write or unbounded work.

#![allow(clippy::arithmetic_side_effects)]

use flate2::{Compress, Compression, FlushCompress};
use myxterm_rfb::messages::{ENCODINGS, encoding};
use myxterm_rfb::update::{Canvas, DecodeError, Decoder, Event, Limits, MAX_CUT_TEXT, Rect};

const LIMITS: Limits = Limits {
    max_width: 4096,
    max_height: 4096,
    max_pixels: 4096 * 2048,
};

/// A test image: B, G, R per pixel.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Image {
    w: u16,
    h: u16,
    px: Vec<[u8; 3]>,
}

impl Image {
    fn new(w: u16, h: u16, seed: u64, colours: u32) -> Image {
        let mut x = seed | 1;
        let px = (0..usize::from(w) * usize::from(h))
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let c = (x % u64::from(colours)) as u32;
                // Distinct colours, spread out.
                let v = c.wrapping_mul(0x9E37_79B9);
                [v as u8, (v >> 8) as u8, (v >> 16) as u8]
            })
            .collect();
        Image { w, h, px }
    }

    fn at(&self, x: u16, y: u16) -> [u8; 3] {
        self.px[usize::from(y) * usize::from(self.w) + usize::from(x)]
    }

    /// What the decoder must leave on the canvas where `r` was sent.
    fn paint(&self, canvas: &mut [u8], cw: u16, r: Rect) {
        for y in r.y..r.y + r.height {
            for x in r.x..r.x + r.width {
                let i = (usize::from(y) * usize::from(cw) + usize::from(x)) * 4;
                let p = self.at(x, y);
                canvas[i..i + 4].copy_from_slice(&[p[0], p[1], p[2], 255]);
            }
        }
    }
}

fn wire(p: [u8; 3]) -> [u8; 4] {
    [p[0], p[1], p[2], 0]
}

fn rect_header(r: Rect, enc: i32) -> Vec<u8> {
    let mut v = Vec::new();
    for n in [r.x, r.y, r.width, r.height] {
        v.extend_from_slice(&n.to_be_bytes());
    }
    v.extend_from_slice(&enc.to_be_bytes());
    v
}

fn update(rects: &[Vec<u8>]) -> Vec<u8> {
    let mut v = vec![0, 0];
    v.extend_from_slice(&(rects.len() as u16).to_be_bytes());
    for r in rects {
        v.extend_from_slice(r);
    }
    v
}

fn r(x: u16, y: u16, width: u16, height: u16) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Reference encoders

fn raw(img: &Image, rc: Rect) -> Vec<u8> {
    let mut v = rect_header(rc, encoding::RAW);
    for y in rc.y..rc.y + rc.height {
        for x in rc.x..rc.x + rc.width {
            v.extend_from_slice(&wire(img.at(x, y)));
        }
    }
    v
}

fn rre(img: &Image, rc: Rect) -> Vec<u8> {
    let bg = img.at(rc.x, rc.y);
    let mut subs = Vec::new();
    let mut n = 0u32;
    for y in 0..rc.height {
        // Runs of one colour in a row become one sub-rectangle.
        let mut x = 0;
        while x < rc.width {
            let p = img.at(rc.x + x, rc.y + y);
            let mut run = 1;
            while x + run < rc.width && img.at(rc.x + x + run, rc.y + y) == p {
                run += 1;
            }
            if p != bg {
                subs.extend_from_slice(&wire(p));
                for v in [x, y, run, 1] {
                    subs.extend_from_slice(&v.to_be_bytes());
                }
                n += 1;
            }
            x += run;
        }
    }
    let mut v = rect_header(rc, encoding::RRE);
    v.extend_from_slice(&n.to_be_bytes());
    v.extend_from_slice(&wire(bg));
    v.extend_from_slice(&subs);
    v
}

/// Hextile. `force_raw` sends every tile raw; otherwise tiles with at most `max_subrects` runs become sub-rectangles
/// (one colour: foreground; more: coloured), with background and foreground carried over where rfbproto allows.
fn hextile(img: &Image, rc: Rect, force_raw: bool) -> Vec<u8> {
    let mut v = rect_header(rc, encoding::HEXTILE);
    let (mut bg, mut fg): (Option<[u8; 3]>, Option<[u8; 3]>) = (None, None);
    let mut ty = 0;
    while ty < rc.height {
        let th = 16.min(rc.height - ty);
        let mut tx = 0;
        while tx < rc.width {
            let tw = 16.min(rc.width - tx);
            let (x0, y0) = (rc.x + tx, rc.y + ty);
            let tile_bg = img.at(x0, y0);
            let mut runs = Vec::new();
            for y in 0..th {
                let mut x = 0;
                while x < tw {
                    let p = img.at(x0 + x, y0 + y);
                    let mut run = 1;
                    while x + run < tw && img.at(x0 + x + run, y0 + y) == p {
                        run += 1;
                    }
                    if p != tile_bg {
                        runs.push((p, x, y, run));
                    }
                    x += run;
                }
            }
            let colours: std::collections::BTreeSet<[u8; 3]> = runs.iter().map(|r| r.0).collect();
            if force_raw || runs.len() > 255 {
                v.push(1);
                for y in 0..th {
                    for x in 0..tw {
                        v.extend_from_slice(&wire(img.at(x0 + x, y0 + y)));
                    }
                }
                bg = None;
                fg = None;
            } else {
                let mut sub = 0u8;
                let mut body = Vec::new();
                if bg != Some(tile_bg) {
                    sub |= 2;
                    body.extend_from_slice(&wire(tile_bg));
                    bg = Some(tile_bg);
                }
                let one = colours.len() == 1;
                if !runs.is_empty() {
                    sub |= 8;
                    if one {
                        let c = *colours.iter().next().unwrap();
                        if fg != Some(c) {
                            sub |= 4;
                            body.extend_from_slice(&wire(c));
                            fg = Some(c);
                        }
                    } else {
                        sub |= 16;
                    }
                    body.push(runs.len() as u8);
                    for (p, x, y, run) in &runs {
                        if !one {
                            body.extend_from_slice(&wire(*p));
                        }
                        body.push(((*x as u8) << 4) | (*y as u8));
                        body.push(((*run - 1) as u8) << 4); // height 1
                    }
                    if !one {
                        fg = None;
                    }
                }
                v.push(sub);
                v.extend_from_slice(&body);
            }
            tx += 16;
        }
        ty += 16;
    }
    v
}

#[derive(Clone, Copy, Debug)]
enum Zmode {
    Auto,
    Raw,
    PlainRle,
}

fn cpixel(p: [u8; 3]) -> [u8; 3] {
    p
}

fn runs_of(pixels: &[[u8; 3]]) -> Vec<([u8; 3], usize)> {
    let mut out: Vec<([u8; 3], usize)> = Vec::new();
    for p in pixels {
        match out.last_mut() {
            Some((q, n)) if q == p => *n += 1,
            _ => out.push((*p, 1)),
        }
    }
    out
}

fn run_length(mut n: usize, v: &mut Vec<u8>) {
    n -= 1;
    while n >= 255 {
        v.push(255);
        n -= 255;
    }
    v.push(n as u8);
}

fn zrle_tile(pixels: &[[u8; 3]], tw: usize, mode: Zmode) -> Vec<u8> {
    let mut v = Vec::new();
    let mut palette: Vec<[u8; 3]> = Vec::new();
    for p in pixels {
        if !palette.contains(p) {
            palette.push(*p);
        }
    }
    match mode {
        Zmode::Raw => {
            v.push(0);
            pixels.iter().for_each(|p| v.extend_from_slice(&cpixel(*p)));
        }
        Zmode::PlainRle => {
            v.push(128);
            for (p, n) in runs_of(pixels) {
                v.extend_from_slice(&cpixel(p));
                run_length(n, &mut v);
            }
        }
        Zmode::Auto if palette.len() == 1 => {
            v.push(1);
            v.extend_from_slice(&cpixel(palette[0]));
        }
        Zmode::Auto if palette.len() <= 16 => {
            v.push(palette.len() as u8);
            palette
                .iter()
                .for_each(|p| v.extend_from_slice(&cpixel(*p)));
            let bits = match palette.len() {
                2 => 1,
                3 | 4 => 2,
                _ => 4,
            };
            for row in pixels.chunks(tw) {
                let (mut byte, mut used) = (0u8, 0);
                for p in row {
                    let i = palette.iter().position(|q| q == p).unwrap() as u8;
                    byte |= i << (8 - used - bits);
                    used += bits;
                    if used == 8 {
                        v.push(byte);
                        (byte, used) = (0, 0);
                    }
                }
                if used > 0 {
                    v.push(byte);
                }
            }
        }
        Zmode::Auto if palette.len() <= 127 => {
            v.push(128 + palette.len() as u8);
            palette
                .iter()
                .for_each(|p| v.extend_from_slice(&cpixel(*p)));
            for (p, n) in runs_of(pixels) {
                let i = palette.iter().position(|q| *q == p).unwrap() as u8;
                if n == 1 {
                    v.push(i);
                } else {
                    v.push(i | 128);
                    run_length(n, &mut v);
                }
            }
        }
        Zmode::Auto => return zrle_tile(pixels, tw, Zmode::PlainRle),
    }
    v
}

/// The uncompressed ZRLE body of `rc` (tiles of 64 x 64, row by row).
fn zrle_plain(img: &Image, rc: Rect, mode: Zmode) -> Vec<u8> {
    let mut v = Vec::new();
    let mut ty = 0;
    while ty < rc.height {
        let th = 64.min(rc.height - ty);
        let mut tx = 0;
        while tx < rc.width {
            let tw = 64.min(rc.width - tx);
            let mut pixels = Vec::new();
            for y in 0..th {
                for x in 0..tw {
                    pixels.push(img.at(rc.x + tx + x, rc.y + ty + y));
                }
            }
            v.extend_from_slice(&zrle_tile(&pixels, usize::from(tw), mode));
            tx += 64;
        }
        ty += 64;
    }
    v
}

/// One zlib stream per connection, sync-flushed per rectangle, as servers do.
fn compress(z: &mut Compress, plain: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(plain.len() + plain.len() / 8 + 1024);
    let before = z.total_in();
    z.compress_vec(plain, &mut out, FlushCompress::Sync)
        .unwrap();
    assert_eq!(
        (z.total_in() - before) as usize,
        plain.len(),
        "output buffer large enough"
    );
    out
}

fn zrle(img: &Image, rc: Rect, mode: Zmode, z: &mut Compress) -> Vec<u8> {
    zrle_body(rc, &compress(z, &zrle_plain(img, rc, mode)))
}

fn zrle_body(rc: Rect, compressed: &[u8]) -> Vec<u8> {
    let mut v = rect_header(rc, encoding::ZRLE);
    v.extend_from_slice(&(compressed.len() as u32).to_be_bytes());
    v.extend_from_slice(compressed);
    v
}

fn zlib() -> Compress {
    Compress::new(Compression::default(), true)
}

// ---------------------------------------------------------------------------------------------------------------
// Driving

#[derive(Debug, PartialEq, Eq)]
struct Run {
    canvas: Vec<u8>,
    size: (u16, u16),
    events: Vec<Event>,
    error: Option<DecodeError>,
}

fn drive(w: u16, h: u16, stream: &[u8], chunk: &dyn Fn(usize, usize) -> usize) -> Run {
    let mut dec = Decoder::new(w, h, LIMITS, &ENCODINGS).unwrap();
    dec.requested_update();
    let mut size = (w, h);
    let mut canvas = vec![7u8; usize::from(w) * usize::from(h) * 4];
    let mut events = Vec::new();
    let mut off = 0;
    let mut reads = 0;
    let mut error = None;
    'reads: while off < stream.len() {
        let n = chunk(reads, off).max(1);
        reads += 1;
        let end = (off + n).min(stream.len());
        let mut data = &stream[off..end];
        loop {
            let mut cv = Canvas::new(size.0, size.1, &mut canvas).unwrap();
            match dec.feed(data, &mut cv) {
                Ok(fed) => {
                    assert!(fed.consumed <= data.len());
                    data = &data[fed.consumed..];
                    match fed.event {
                        Some(Event::Resize { width, height }) => {
                            events.push(Event::Resize { width, height });
                            size = (width, height);
                            canvas = vec![7u8; usize::from(width) * usize::from(height) * 4];
                        }
                        Some(e) => events.push(e),
                        None => {
                            assert!(data.is_empty(), "no event means every byte was taken");
                            break;
                        }
                    }
                }
                Err(e) => {
                    // Poisoned for good.
                    let mut cv = Canvas::new(size.0, size.1, &mut canvas).unwrap();
                    assert_eq!(dec.feed(b"\0", &mut cv), Err(e));
                    error = Some(e);
                    break 'reads;
                }
            }
        }
        off = end;
    }
    // Drain an event still pending after the last byte.
    if error.is_none() {
        loop {
            let mut cv = Canvas::new(size.0, size.1, &mut canvas).unwrap();
            match dec.feed(&[], &mut cv) {
                Ok(fed) => match fed.event {
                    Some(e) => events.push(e),
                    None => break,
                },
                Err(e) => {
                    error = Some(e);
                    break;
                }
            }
        }
    }
    Run {
        canvas,
        size,
        events,
        error,
    }
}

/// Decodes at many read patterns and checks they agree; returns the whole-stream run.
fn run(w: u16, h: u16, stream: &[u8]) -> Run {
    let whole = |_: usize, _: usize| usize::MAX / 2;
    let reference = drive(w, h, stream, &whole);
    assert_eq!(drive(w, h, stream, &|_, _| 1), reference, "byte by byte");
    let len = stream.len();
    let splits: Vec<usize> = if len <= 700 {
        (1..len).collect()
    } else {
        (1..300)
            .chain(len - 300..len)
            .chain((300..len - 300).step_by(97))
            .collect()
    };
    for split in splits {
        let chunk = |_: usize, at: usize| {
            if at < split {
                split - at
            } else {
                usize::MAX / 2
            }
        };
        assert_eq!(drive(w, h, stream, &chunk), reference, "split at {split}");
    }
    let mut x: u64 = 0xD1B5_4A32_D192_ED03;
    for round in 0..24 {
        let sizes: Vec<usize> = (0..61)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                [1, 2, 3, 5, 7, 64, 1000, 4096][(x % 8) as usize] + (x >> 40) as usize % 3
            })
            .collect();
        let chunk = |i: usize, _: usize| sizes[i % sizes.len()];
        assert_eq!(
            drive(w, h, stream, &chunk),
            reference,
            "random reads {round}"
        );
    }
    reference
}

fn expected(img: &Image, rects: &[Rect]) -> Vec<u8> {
    let mut canvas = vec![7u8; usize::from(img.w) * usize::from(img.h) * 4];
    for rc in rects {
        img.paint(&mut canvas, img.w, *rc);
    }
    canvas
}

fn damage_then_end(rects: &[Rect]) -> Vec<Event> {
    let mut v: Vec<Event> = rects.iter().map(|r| Event::Damage(*r)).collect();
    v.push(Event::UpdateEnd);
    v
}

// ---------------------------------------------------------------------------------------------------------------
// Each encoding against its reference

#[test]
fn raw_rectangles() {
    let img = Image::new(70, 40, 1, 1 << 24);
    let rects = [
        r(0, 0, 70, 40),
        r(3, 5, 1, 1),
        r(69, 39, 1, 1),
        r(10, 0, 0, 0),
    ];
    let s = update(&rects.iter().map(|rc| raw(&img, *rc)).collect::<Vec<_>>());
    let out = run(70, 40, &s);
    assert_eq!(out.error, None);
    // The empty rectangle draws nothing and reports nothing.
    assert_eq!(out.events, damage_then_end(&rects[..3]));
    assert_eq!(out.canvas, expected(&img, &rects));
}

#[test]
fn rre_rectangles() {
    for colours in [1, 2, 5, 1000] {
        let img = Image::new(48, 20, colours as u64 * 7, colours);
        let rects = [r(0, 0, 48, 20), r(5, 3, 11, 9)];
        let s = update(&rects.iter().map(|rc| rre(&img, *rc)).collect::<Vec<_>>());
        let out = run(48, 20, &s);
        assert_eq!(out.error, None, "{colours} colours");
        assert_eq!(out.events, damage_then_end(&rects));
        assert_eq!(out.canvas, expected(&img, &rects));
    }
}

#[test]
fn hextile_rectangles() {
    for (colours, force_raw) in [
        (1, false),
        (2, false),
        (3, false),
        (40, false),
        (1 << 24, false),
        (5, true),
    ] {
        let img = Image::new(53, 37, colours as u64 + 11, colours);
        // Partial tiles on the right and bottom edges.
        let rects = [r(0, 0, 53, 37), r(17, 2, 20, 33)];
        let s = update(
            &rects
                .iter()
                .map(|rc| hextile(&img, *rc, force_raw))
                .collect::<Vec<_>>(),
        );
        let out = run(53, 37, &s);
        assert_eq!(out.error, None, "{colours} colours, raw {force_raw}");
        assert_eq!(out.canvas, expected(&img, &rects));
        assert_eq!(out.events, damage_then_end(&rects));
    }
}

#[test]
fn hextile_mixed_raw_and_carried_colours() {
    // Large flat areas with a noisy band: raw tiles between tiles that carry colours over.
    let mut img = Image::new(64, 48, 3, 2);
    let noise = Image::new(64, 48, 99, 1 << 24);
    for y in 16..32 {
        for x in 0..64 {
            let i = y * 64 + x;
            img.px[i] = noise.px[i];
        }
    }
    let rc = r(0, 0, 64, 48);
    let out = run(64, 48, &update(&[hextile(&img, rc, false)]));
    assert_eq!(out.error, None);
    assert_eq!(out.canvas, expected(&img, &[rc]));
}

#[test]
fn zrle_every_subencoding() {
    let cases: &[(u32, Zmode)] = &[
        (1, Zmode::Auto),       // solid
        (2, Zmode::Auto),       // 1-bit palette
        (3, Zmode::Auto),       // 2-bit
        (4, Zmode::Auto),       // 2-bit
        (9, Zmode::Auto),       // 4-bit
        (16, Zmode::Auto),      // 4-bit
        (17, Zmode::Auto),      // palette RLE
        (127, Zmode::Auto),     // palette RLE, largest palette
        (1 << 24, Zmode::Auto), // plain RLE
        (1 << 24, Zmode::Raw),  // raw
        (3, Zmode::PlainRle),   // long runs through the 255-byte continuation
    ];
    let mut z = zlib();
    let mut stream = Vec::new();
    let mut want = Vec::new();
    for (i, (colours, mode)) in cases.iter().enumerate() {
        let img = Image::new(150, 70, i as u64 + 5, *colours);
        let rc = r(0, 0, 150, 70);
        // One zlib stream across all rectangles and updates.
        stream.extend_from_slice(&update(&[zrle(&img, rc, *mode, &mut z)]));
        want.push(img);
    }
    // Decode update by update: the last image wins, but every update must decode cleanly in sequence.
    let out = run(150, 70, &stream);
    assert_eq!(out.error, None);
    assert_eq!(
        out.canvas,
        expected(want.last().unwrap(), &[r(0, 0, 150, 70)])
    );
    assert_eq!(out.events.len(), cases.len() * 2);
}

#[test]
fn zrle_tiles_at_the_edges_and_a_sub_rectangle() {
    let img = Image::new(200, 130, 77, 6);
    let mut z = zlib();
    let rects = [r(0, 0, 200, 130), r(63, 63, 66, 2), r(199, 129, 1, 1)];
    let s = update(
        &rects
            .iter()
            .map(|rc| zrle(&img, *rc, Zmode::Auto, &mut z))
            .collect::<Vec<_>>(),
    );
    let out = run(200, 130, &s);
    assert_eq!(out.error, None);
    assert_eq!(out.canvas, expected(&img, &rects));
}

#[test]
fn copy_rect_overlapping_both_ways() {
    let img = Image::new(40, 30, 5, 1 << 24);
    let full = raw(&img, r(0, 0, 40, 30));
    for (sx, sy, dst) in [
        (0, 0, r(3, 2, 20, 15)),
        (5, 6, r(2, 1, 30, 20)),
        (10, 0, r(0, 0, 10, 30)),
        (0, 0, r(0, 0, 40, 30)),
    ] {
        let mut copy = rect_header(dst, encoding::COPY_RECT);
        copy.extend_from_slice(&u16::to_be_bytes(sx));
        copy.extend_from_slice(&u16::to_be_bytes(sy));
        let s = update(&[full.clone(), copy]);
        let out = run(40, 30, &s);
        assert_eq!(out.error, None);
        // Reference: memmove semantics on a copy of the source pixels.
        let mut want = expected(&img, &[r(0, 0, 40, 30)]);
        let src = want.clone();
        for y in 0..dst.height {
            for x in 0..dst.width {
                let from = ((usize::from(sy + y) * 40) + usize::from(sx + x)) * 4;
                let to = ((usize::from(dst.y + y) * 40) + usize::from(dst.x + x)) * 4;
                want[to..to + 4].copy_from_slice(&src[from..from + 4]);
            }
        }
        assert_eq!(out.canvas, want, "copy from ({sx},{sy}) to {dst:?}");
    }
}

#[test]
fn every_encoding_in_one_update_then_more_messages() {
    let img = Image::new(96, 64, 13, 12);
    let mut z = zlib();
    let rects = [
        r(0, 0, 32, 32),
        r(32, 0, 32, 32),
        r(64, 0, 32, 32),
        r(0, 32, 48, 32),
        r(48, 32, 48, 32),
    ];
    let bodies = vec![
        raw(&img, rects[0]),
        rre(&img, rects[1]),
        hextile(&img, rects[2], false),
        zrle(&img, rects[3], Zmode::Auto, &mut z),
        hextile(&img, rects[4], true),
    ];
    let mut s = update(&bodies);
    s.push(2); // Bell
    s.extend_from_slice(&[3, 0, 0, 0, 0, 0, 0, 5]);
    s.extend_from_slice(b"hello"); // ServerCutText, discarded
    s.extend_from_slice(&update(&[])); // An empty update
    let out = run(96, 64, &s);
    assert_eq!(out.error, None);
    assert_eq!(out.canvas, expected(&img, &rects));
    let mut want = damage_then_end(&rects);
    want.extend([
        Event::Bell,
        Event::CutText {
            len: 5,
            kept: false,
        },
        Event::UpdateEnd,
    ]);
    assert_eq!(out.events, want);
}

// ---------------------------------------------------------------------------------------------------------------
// Pseudo-encodings

#[test]
fn desktop_size_and_last_rect() {
    let img = Image::new(30, 20, 2, 9);
    // A resize, then pixels for the new size in the same update (rect count 0xFFFF ended by LastRect).
    let mut s = vec![0, 0, 0xff, 0xff];
    s.extend_from_slice(&rect_header(r(0, 0, 30, 20), encoding::DESKTOP_SIZE));
    s.extend_from_slice(&raw(&img, r(0, 0, 30, 20)));
    s.extend_from_slice(&rect_header(r(0, 0, 0, 0), encoding::LAST_RECT));
    let out = run(10, 10, &s);
    assert_eq!(out.error, None);
    assert_eq!(out.size, (30, 20));
    assert_eq!(
        out.events,
        vec![
            Event::Resize {
                width: 30,
                height: 20
            },
            Event::Damage(r(0, 0, 30, 20)),
            Event::UpdateEnd
        ]
    );
    assert_eq!(out.canvas, expected(&img, &[r(0, 0, 30, 20)]));
    // A resize as the only rectangle: Resize, then UpdateEnd.
    let out = run(
        10,
        10,
        &update(&[rect_header(r(0, 0, 8, 6), encoding::DESKTOP_SIZE)]),
    );
    assert_eq!(
        out.events,
        vec![
            Event::Resize {
                width: 8,
                height: 6
            },
            Event::UpdateEnd
        ]
    );
    // Limits.
    for (w, h, e) in [
        (0, 5, DecodeError::DesktopEmpty),
        (5, 0, DecodeError::DesktopEmpty),
        (
            4097,
            5,
            DecodeError::DesktopTooLarge {
                width: 4097,
                height: 5,
            },
        ),
        (
            4096,
            2049,
            DecodeError::DesktopTooLarge {
                width: 4096,
                height: 2049,
            },
        ),
        (
            u16::MAX,
            u16::MAX,
            DecodeError::DesktopTooLarge {
                width: u16::MAX,
                height: u16::MAX,
            },
        ),
    ] {
        let out = run(
            10,
            10,
            &update(&[rect_header(r(0, 0, w, h), encoding::DESKTOP_SIZE)]),
        );
        assert_eq!(out.error, Some(e));
    }
}

#[test]
fn a_canvas_of_the_old_size_after_a_resize_is_refused() {
    let mut dec = Decoder::new(10, 10, LIMITS, &ENCODINGS).unwrap();
    dec.requested_update();
    let mut px = vec![0u8; 400];
    let s = update(&[rect_header(r(0, 0, 8, 6), encoding::DESKTOP_SIZE)]);
    let fed = dec
        .feed(&s, &mut Canvas::new(10, 10, &mut px).unwrap())
        .unwrap();
    assert_eq!(
        fed.event,
        Some(Event::Resize {
            width: 8,
            height: 6
        })
    );
    assert_eq!(dec.size(), (8, 6));
    assert_eq!(
        dec.feed(&[], &mut Canvas::new(10, 10, &mut px).unwrap()),
        Err(DecodeError::CanvasMismatch)
    );
    assert!(Canvas::new(10, 10, &mut px[..399]).is_none());
}

// ---------------------------------------------------------------------------------------------------------------
// Hostile input

fn error_of(w: u16, h: u16, s: &[u8]) -> Option<DecodeError> {
    run(w, h, s).error
}

#[test]
fn rectangles_outside_the_desktop() {
    for rc in [
        r(0, 0, 11, 10),
        r(0, 0, 10, 11),
        r(10, 0, 1, 1),
        r(u16::MAX, u16::MAX, 2, 2),
        r(5, 5, u16::MAX, 1),
    ] {
        for enc in [
            encoding::RAW,
            encoding::COPY_RECT,
            encoding::RRE,
            encoding::HEXTILE,
            encoding::ZRLE,
        ] {
            let s = update(&[rect_header(rc, enc)]);
            assert_eq!(
                error_of(10, 10, &s),
                Some(DecodeError::OutOfBounds(rc)),
                "{rc:?} {enc}"
            );
        }
    }
    // CopyRect from outside.
    let mut s = rect_header(r(0, 0, 5, 5), encoding::COPY_RECT);
    s.extend_from_slice(&[0, 6, 0, 0]);
    assert_eq!(
        error_of(10, 10, &update(&[s])),
        Some(DecodeError::OutOfBounds(r(6, 0, 5, 5)))
    );
}

#[test]
fn unrequested_encodings_and_messages() {
    for enc in [
        3,
        4,
        6,
        7,
        8,
        9,
        15,
        17,
        21,
        50,
        -239,
        -258,
        -308,
        -313,
        i32::MIN,
        i32::MAX,
    ] {
        let s = update(&[rect_header(r(0, 0, 1, 1), enc)]);
        assert_eq!(
            error_of(4, 4, &s),
            Some(DecodeError::UnrequestedEncoding(enc)),
            "{enc}"
        );
    }
    // A decoder that asked only for Raw refuses ZRLE.
    let mut dec = Decoder::new(4, 4, LIMITS, &[encoding::RAW]).unwrap();
    dec.requested_update();
    let mut px = vec![0u8; 64];
    let s = update(&[rect_header(r(0, 0, 1, 1), encoding::ZRLE)]);
    assert_eq!(
        dec.feed(&s, &mut Canvas::new(4, 4, &mut px).unwrap()),
        Err(DecodeError::UnrequestedEncoding(encoding::ZRLE))
    );
    // SetColourMapEntries is drained and ignored (true colour was set); what follows still decodes.
    let mut cm = vec![1, 0, 0, 0, 0, 2];
    cm.extend_from_slice(&[0xab; 12]);
    cm.push(2);
    let out = run(4, 4, &cm);
    assert_eq!((out.error, out.events), (None, vec![Event::Bell]));
    for t in [4u8, 5, 150, 255] {
        assert_eq!(error_of(4, 4, &[t]), Some(DecodeError::UnknownMessage(t)));
    }
    let mut cut = vec![3, 0, 0, 0];
    cut.extend_from_slice(&(MAX_CUT_TEXT + 1).to_be_bytes());
    assert_eq!(
        error_of(4, 4, &cut),
        Some(DecodeError::CutTextTooLong(MAX_CUT_TEXT + 1))
    );
    let mut cut = vec![3, 0, 0, 0];
    cut.extend_from_slice(&u32::MAX.to_be_bytes());
    assert_eq!(
        error_of(4, 4, &cut),
        Some(DecodeError::CutTextTooLong(u32::MAX))
    );
}

#[test]
fn rre_and_hextile_subrects_must_stay_inside() {
    let mut s = rect_header(r(2, 2, 4, 4), encoding::RRE);
    s.extend_from_slice(&1u32.to_be_bytes());
    s.extend_from_slice(&[0; 4]);
    s.extend_from_slice(&[9, 9, 9, 0]);
    s.extend_from_slice(&[0, 3, 0, 0, 0, 2, 0, 1]); // x 3 + w 2 > 4
    assert_eq!(
        error_of(10, 10, &update(&[s])),
        Some(DecodeError::SubrectOutOfBounds)
    );
    // Hextile: a 16-wide sub-rectangle starting at x 1 in a 16-wide tile.
    let mut s = rect_header(r(0, 0, 16, 16), encoding::HEXTILE);
    s.extend_from_slice(&[2 | 4 | 8, 1, 1, 1, 0, 2, 2, 2, 0, 1, 0x10, 0xf0]);
    assert_eq!(
        error_of(16, 16, &update(&[s])),
        Some(DecodeError::SubrectOutOfBounds)
    );
    // In a partial tile (5 x 5), a 6-high sub-rectangle.
    let mut s = rect_header(r(0, 0, 5, 5), encoding::HEXTILE);
    s.extend_from_slice(&[2 | 4 | 8, 1, 1, 1, 0, 2, 2, 2, 0, 1, 0x00, 0x05]);
    assert_eq!(
        error_of(5, 5, &update(&[s])),
        Some(DecodeError::SubrectOutOfBounds)
    );
}

#[test]
fn hextile_colours_must_be_set_before_use() {
    // First tile without a background.
    let mut s = rect_header(r(0, 0, 4, 4), encoding::HEXTILE);
    s.push(0);
    assert_eq!(
        error_of(4, 4, &update(&[s])),
        Some(DecodeError::HextileNoColour)
    );
    // Foreground never set.
    let mut s = rect_header(r(0, 0, 4, 4), encoding::HEXTILE);
    s.extend_from_slice(&[2 | 8, 1, 1, 1, 0, 1, 0x00, 0x00]);
    assert_eq!(
        error_of(4, 4, &update(&[s])),
        Some(DecodeError::HextileNoColour)
    );
    // Background after a raw tile is not carried over.
    let mut s = rect_header(r(0, 0, 32, 1), encoding::HEXTILE);
    s.push(1);
    s.extend_from_slice(&[0; 16 * 4]);
    s.push(0);
    assert_eq!(
        error_of(32, 1, &update(&[s])),
        Some(DecodeError::HextileNoColour)
    );
    // Foreground after a coloured tile is not carried over.
    let mut s = rect_header(r(0, 0, 32, 1), encoding::HEXTILE);
    s.extend_from_slice(&[2 | 8 | 16, 1, 1, 1, 0, 1, 5, 5, 5, 0, 0x00, 0x00]);
    s.extend_from_slice(&[8, 1, 0x00, 0x00]);
    assert_eq!(
        error_of(32, 1, &update(&[s])),
        Some(DecodeError::HextileNoColour)
    );
    // Colours do not carry from one rectangle to the next.
    let mut a = rect_header(r(0, 0, 4, 4), encoding::HEXTILE);
    a.extend_from_slice(&[2, 1, 1, 1, 0]);
    let mut b = rect_header(r(4, 0, 4, 4), encoding::HEXTILE);
    b.push(0);
    assert_eq!(
        error_of(8, 4, &update(&[a, b])),
        Some(DecodeError::HextileNoColour)
    );
}

#[test]
fn work_is_capped_per_update() {
    // 12 bytes per full-rectangle RRE sub-rectangle: without the cap a few MB could repaint 4K thousands of times.
    let n = 40u32;
    let mut s = rect_header(r(0, 0, 64, 64), encoding::RRE);
    s.extend_from_slice(&n.to_be_bytes());
    s.extend_from_slice(&[0; 4]);
    for _ in 0..n {
        s.extend_from_slice(&[1, 2, 3, 0, 0, 0, 0, 0, 0, 64, 0, 64]);
    }
    assert_eq!(
        error_of(64, 64, &update(&[s])),
        Some(DecodeError::WorkBudget)
    );
    // 15 full repaints fit; the budget starts again with each update.
    let one = |n: u32| {
        let mut s = rect_header(r(0, 0, 64, 64), encoding::RRE);
        s.extend_from_slice(&n.to_be_bytes());
        s.extend_from_slice(&[0; 4]);
        for _ in 0..n {
            s.extend_from_slice(&[1, 2, 3, 0, 0, 0, 0, 0, 0, 64, 0, 64]);
        }
        update(&[s])
    };
    let s = [one(15), one(15), one(15)].concat();
    assert_eq!(error_of(64, 64, &s), None);
    // Rectangle area is capped at 4x the desktop: four full-size CopyRects fit, a fifth does not.
    let copy = || {
        let mut c = rect_header(r(0, 0, 64, 64), encoding::COPY_RECT);
        c.extend_from_slice(&[0, 0, 0, 0]);
        c
    };
    assert_eq!(error_of(64, 64, &update(&vec![copy(); 4])), None);
    assert_eq!(
        error_of(64, 64, &update(&vec![copy(); 5])),
        Some(DecodeError::AreaBudget)
    );
    // Zero-area rectangles cost nothing but bytes; a LastRect stream of them ends normally.
    let mut s = vec![0, 0, 0xff, 0xff];
    for _ in 0..1000 {
        s.extend_from_slice(&rect_header(r(3, 3, 0, 0), encoding::RAW));
    }
    s.extend_from_slice(&rect_header(r(0, 0, 0, 0), encoding::LAST_RECT));
    assert_eq!(run_once(64, 64, &s).events, vec![Event::UpdateEnd]);
}

#[test]
fn no_update_before_the_first_request() {
    let mut dec = Decoder::new(4, 4, LIMITS, &ENCODINGS).unwrap();
    let mut px = vec![0u8; 64];
    // A bell is fine; an update is not.
    let fed = dec
        .feed(&[2], &mut Canvas::new(4, 4, &mut px).unwrap())
        .unwrap();
    assert_eq!(fed.event, Some(Event::Bell));
    assert_eq!(
        dec.feed(&update(&[]), &mut Canvas::new(4, 4, &mut px).unwrap()),
        Err(DecodeError::UpdateBeforeRequest)
    );
}

fn zrle_raw_body(rc: Rect, plain: &[u8]) -> Vec<u8> {
    let mut z = zlib();
    zrle_body(rc, &compress(&mut z, plain))
}

#[test]
fn zrle_hostile_tiles() {
    let rc = r(0, 0, 8, 8);
    let cases: &[(&[u8], DecodeError)] = &[
        (&[17], DecodeError::ZrleSubencoding(17)),
        (&[127], DecodeError::ZrleSubencoding(127)),
        (&[129], DecodeError::ZrleSubencoding(129)),
        // 3-colour palette, index 3 used.
        (
            &[
                3, 1, 1, 1, 2, 2, 2, 3, 3, 3, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
            DecodeError::ZrlePaletteIndex,
        ),
        // Palette RLE with 2 colours, index 5.
        (&[130, 1, 1, 1, 2, 2, 2, 5], DecodeError::ZrlePaletteIndex),
        // Plain RLE run of 65 in a 64-pixel tile.
        (&[128, 1, 2, 3, 64], DecodeError::ZrleRunTooLong),
        // Run longer than the tile through 255 continuations.
        (
            &[128, 1, 2, 3, 255, 255, 255, 0],
            DecodeError::ZrleRunTooLong,
        ),
        // Palette RLE run too long.
        (
            &[131, 1, 1, 1, 2, 2, 2, 3, 3, 3, 0x81, 200],
            DecodeError::ZrleRunTooLong,
        ),
    ];
    for (plain, e) in cases {
        let out = run(8, 8, &update(&[zrle_raw_body(rc, plain)]));
        assert_eq!(out.error, Some(*e), "{plain:?}");
    }
}

#[test]
fn zrle_data_must_match_the_tiles_exactly() {
    let rc = r(0, 0, 8, 8);
    // Solid tile, then extra inflated bytes.
    assert_eq!(
        error_of(8, 8, &update(&[zrle_raw_body(rc, &[1, 9, 9, 9, 0])])),
        Some(DecodeError::ZrleTrailingData)
    );
    // Not enough for the tile.
    assert_eq!(
        error_of(8, 8, &update(&[zrle_raw_body(rc, &[0, 1, 2, 3])])),
        Some(DecodeError::ZrleTruncated)
    );
    // Two rectangles, the first claims the second's compressed bytes: decoding the first sees trailing data.
    let img = Image::new(8, 8, 1, 3);
    let mut z = zlib();
    let mut a = compress(&mut z, &zrle_plain(&img, rc, Zmode::Auto));
    let b = compress(&mut z, &zrle_plain(&img, rc, Zmode::Auto));
    a.extend_from_slice(&b);
    assert_eq!(
        error_of(8, 8, &update(&[zrle_body(rc, &a)])),
        Some(DecodeError::ZrleTrailingData)
    );
    // A corrupt stream.
    assert_eq!(
        error_of(
            8,
            8,
            &update(&[zrle_body(rc, &[0x78, 0x9c, 0xff, 0xff, 0xff])])
        ),
        Some(DecodeError::Inflate)
    );
    // A bad tile, then a corrupt block: the tile's error wins at every split (errors in stream order; found by fuzzing).
    let mut z = zlib();
    let mut bad = compress(&mut z, &[130, 1, 1, 1, 2, 2, 2, 5]);
    bad.push(0xff);
    assert_eq!(
        error_of(8, 8, &update(&[zrle_body(rc, &bad)])),
        Some(DecodeError::ZrlePaletteIndex)
    );
    // A compression bomb: 32 MB of zeros behind a solid tile is refused as soon as inflate writes past the tile.
    let mut plain = vec![1, 9, 9, 9];
    plain.resize(32 << 20, 0);
    let out = run_once(8, 8, &update(&[zrle_raw_body(rc, &plain)]));
    assert_eq!(out.error, Some(DecodeError::ZrleTrailingData));
    // An empty ZRLE rectangle with no data is fine; with data that inflates to anything it is not.
    assert_eq!(
        error_of(8, 8, &update(&[zrle_body(r(0, 0, 0, 5), &[])])),
        None
    );
}

/// One whole-stream pass (for inputs too large for every split).
fn run_once(w: u16, h: u16, s: &[u8]) -> Run {
    drive(w, h, s, &|_, _| 65536)
}

#[test]
fn truncated_streams_never_report_more_than_they_drew() {
    // Every prefix of a valid stream ends without an error and without an UpdateEnd it has not reached.
    let img = Image::new(20, 20, 4, 5);
    let mut z = zlib();
    let rects = [r(0, 0, 20, 10), r(0, 10, 20, 10)];
    let s = update(&[
        raw(&img, rects[0]),
        zrle(&img, rects[1], Zmode::Auto, &mut z),
    ]);
    for cut in 0..s.len() {
        let out = run_once(20, 20, &s[..cut]);
        assert_eq!(out.error, None, "cut at {cut}");
        assert!(!out.events.contains(&Event::UpdateEnd), "cut at {cut}");
    }
}
