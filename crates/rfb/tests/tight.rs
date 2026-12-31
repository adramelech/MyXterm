//! The Tight encoding against a reference encoder written here from rfbproto.rst ("Tight Encoding"; read 2026-12-31), at
//! every split of the stream; and clipboard messages. The pictures in `data/` were made here with `cjpeg -quality 92` from
//! the gradient of [`gradient`].

#![allow(clippy::arithmetic_side_effects)]

use flate2::{Compress, Compression, FlushCompress};
use myxterm_rfb::clipboard;
use myxterm_rfb::messages::{ENCODINGS, encoding, encodings};
use myxterm_rfb::update::{
    Canvas, DecodeError, Decoder, Event, Limits, MAX_CUT_TEXT, MAX_CUT_TEXT_READ, Rect,
};

const LIMITS: Limits = Limits {
    max_width: 4096,
    max_height: 4096,
    max_pixels: 4096 * 2048,
};
const W: u16 = 40;
const H: u16 = 24;

type Rgb = [u8; 3];

fn gradient(x: u16, y: u16) -> Rgb {
    let top = |v: u16| v.min(255) as u8;
    [top(x * 6), top(y * 10), top(x * 3 + y * 4)]
}

/// Four colours in blocks.
fn blocks(x: u16, y: u16) -> Rgb {
    [[1, 2, 3], [200, 0, 9], [0, 255, 0], [255; 3]][usize::from((x / 7 + y / 5) % 4)]
}

fn two(x: u16, y: u16) -> Rgb {
    [[10, 20, 30], [255, 254, 0]][usize::from((x ^ y) & 1)]
}

/// The four streams of a connection.
struct Streams([Compress; 4]);

impl Streams {
    fn new() -> Streams {
        Streams(std::array::from_fn(|_| {
            Compress::new(Compression::default(), true)
        }))
    }
    fn pack(&mut self, i: u8, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() + 1000);
        self.0[usize::from(i)]
            .compress_vec(data, &mut out, FlushCompress::Sync)
            .unwrap();
        out
    }
}

fn head(r: Rect) -> Vec<u8> {
    let mut v = Vec::new();
    for n in [r.x, r.y, r.width, r.height] {
        v.extend_from_slice(&n.to_be_bytes());
    }
    v.extend_from_slice(&encoding::TIGHT.to_be_bytes());
    v
}

fn length(n: usize) -> Vec<u8> {
    match n {
        0..=0x7f => vec![n as u8],
        0x80..=0x3fff => vec![n as u8 | 0x80, (n >> 7) as u8],
        _ => vec![n as u8 | 0x80, (n >> 7) as u8 | 0x80, (n >> 14) as u8],
    }
}

#[derive(Clone, Copy)]
enum How {
    Copy,
    Palette,
    Gradient,
}

fn basic(img: fn(u16, u16) -> Rgb, r: Rect, how: How, stream: u8, z: &mut Streams) -> Vec<u8> {
    let at = |x: u16, y: u16| img(r.x + x, r.y + y);
    let mut out = head(r);
    let mut data = Vec::new();
    match how {
        How::Copy => {
            out.push(stream << 4);
            for y in 0..r.height {
                (0..r.width).for_each(|x| data.extend(at(x, y)));
            }
        }
        How::Palette => {
            let mut colours: Vec<Rgb> = Vec::new();
            let mut index = Vec::new();
            for y in 0..r.height {
                let mut row = Vec::new();
                for x in 0..r.width {
                    let c = at(x, y);
                    let i = colours.iter().position(|k| *k == c).unwrap_or_else(|| {
                        colours.push(c);
                        colours.len() - 1
                    });
                    row.push(i as u8);
                }
                index.push(row);
            }
            out.extend([(stream | 4) << 4, 1, (colours.len() - 1) as u8]);
            colours.iter().for_each(|c| out.extend(c));
            for row in index {
                if colours.len() == 2 {
                    for eight in row.chunks(8) {
                        data.push(
                            (0..8).fold(0, |b, i| b << 1 | eight.get(i).copied().unwrap_or(0)),
                        );
                    }
                } else {
                    data.extend(row);
                }
            }
        }
        How::Gradient => {
            out.extend([(stream | 4) << 4, 2]);
            let known = |x: i32, y: i32, i: usize| {
                if x < 0 || y < 0 {
                    0
                } else {
                    i32::from(at(x as u16, y as u16)[i])
                }
            };
            for y in 0..i32::from(r.height) {
                for x in 0..i32::from(r.width) {
                    for i in 0..3 {
                        let guess =
                            known(x - 1, y, i) + known(x, y - 1, i) - known(x - 1, y - 1, i);
                        data.push((known(x, y, i) - guess.clamp(0, 255)) as u8);
                    }
                }
            }
        }
    }
    if data.len() < 12 {
        out.extend(data);
    } else {
        let packed = z.pack(stream, &data);
        out.extend(length(packed.len()));
        out.extend(packed);
    }
    out
}

fn update(rects: &[Vec<u8>]) -> Vec<u8> {
    let mut v = vec![0, 0];
    v.extend_from_slice(&(rects.len() as u16).to_be_bytes());
    rects.iter().for_each(|r| v.extend(r));
    v
}

type Run = (Vec<u8>, Vec<Event>, Vec<Vec<u8>>, Option<DecodeError>);

fn drive(stream: &[u8], cuts: &[usize]) -> Run {
    let mut dec = Decoder::new(W, H, LIMITS, &encodings(true, true)).unwrap();
    dec.requested_update();
    dec.keep_cut_text();
    let mut px = vec![7u8; usize::from(W) * usize::from(H) * 4];
    let (mut events, mut texts) = (Vec::new(), Vec::new());
    let mut from = 0;
    for to in cuts.iter().copied().chain([stream.len(), stream.len()]) {
        let mut data = &stream[from..to];
        from = to;
        loop {
            match dec.feed(data, &mut Canvas::new(W, H, &mut px).unwrap()) {
                Ok(f) => {
                    data = &data[f.consumed..];
                    if let Some(Event::CutText { kept: true, .. }) = f.event {
                        texts.push(dec.cut_text().to_vec());
                    }
                    match f.event {
                        Some(e) => events.push(e),
                        None => break,
                    }
                }
                Err(e) => return (px, events, texts, Some(e)),
            }
        }
    }
    (px, events, texts, None)
}

fn run(stream: &[u8]) -> Run {
    let whole = drive(stream, &[]);
    let every: Vec<usize> = (1..stream.len()).collect();
    assert_eq!(drive(stream, &every), whole, "byte by byte");
    for at in every {
        assert_eq!(drive(stream, &[at]), whole, "split at {at}");
    }
    whole
}

fn error(rect: Vec<u8>) -> Option<DecodeError> {
    run(&update(&[rect])).3
}

fn r(x: u16, y: u16, width: u16, height: u16) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn shows(px: &[u8], r: Rect, img: fn(u16, u16) -> Rgb, off: u8) {
    for y in r.y..r.y + r.height {
        for x in r.x..r.x + r.width {
            let i = (usize::from(y) * usize::from(W) + usize::from(x)) * 4;
            let want = img(x, y);
            let got = [px[i + 2], px[i + 1], px[i]];
            let near = got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= off);
            assert!(near && px[i + 3] == 255, "{x},{y}: {got:?} for {want:?}");
        }
    }
}

/// Every filter, the four streams going on from rectangle to rectangle, short data, a fill, and a stream begun anew.
#[test]
fn every_kind_of_rectangle_is_drawn() {
    let all = r(0, 0, W, H);
    let mut z = Streams::new();
    for (img, how) in [
        (gradient as fn(u16, u16) -> Rgb, How::Copy),
        (gradient, How::Gradient),
        (blocks, How::Palette),
        (two, How::Palette),
    ] {
        let halves = [r(0, 0, 23, H), r(23, 0, W - 23, H)];
        let rects = halves.map(|h| basic(img, h, how, 1, &mut z));
        let mut z2 = Streams::new();
        std::mem::swap(&mut z, &mut z2);
        let (px, events, _, e) = run(&update(&rects));
        assert_eq!(e, None);
        shows(&px, all, img, 0);
        assert_eq!(events.len(), 3);
    }
    // 1x3 pixels: 9 bytes, not compressed; 2 colours in a byte per row.
    let mut z = Streams::new();
    let small = r(5, 5, 1, 3);
    for how in [How::Copy, How::Gradient] {
        let (px, _, _, e) = run(&update(&[basic(gradient, small, how, 0, &mut z)]));
        assert_eq!(e, None);
        shows(&px, small, gradient, 0);
    }
    let (px, _, _, e) = run(&update(&[basic(
        two,
        r(2, 2, 9, 5),
        How::Palette,
        2,
        &mut z,
    )]));
    assert_eq!(e, None);
    shows(&px, r(2, 2, 9, 5), two, 0);
    let mut fill = head(all);
    fill.extend([0x80, 200, 100, 50]);
    let (px, _, _, e) = run(&update(&[fill]));
    assert_eq!(e, None);
    shows(&px, all, |_, _| [200, 100, 50], 0);

    // The control byte of the second rectangle begins stream 3 anew.
    let mut z = Streams::new();
    let one = basic(blocks, all, How::Palette, 3, &mut z);
    let mut two_ = basic(gradient, all, How::Copy, 3, &mut Streams::new());
    assert!(run(&update(&[one.clone(), two_.clone()])).3.is_some());
    two_[12] |= 1 << 3;
    let (px, _, _, e) = run(&update(&[one, two_]));
    assert_eq!(e, None);
    shows(&px, all, gradient, 0);
}

fn jpeg(r: Rect, file: &[u8]) -> Vec<u8> {
    let mut v = head(r);
    v.push(0x90);
    v.extend(length(file.len()));
    v.extend_from_slice(file);
    v
}

#[test]
fn pictures_are_drawn_and_only_at_their_own_size() {
    let all = r(0, 0, W, H);
    let exact: &[u8] = include_bytes!("data/exact.jpg");
    let half: &[u8] = include_bytes!("data/half.jpg");
    let grey: &[u8] = include_bytes!("data/grey.jpg");
    let (px, _, _, e) = run(&update(&[jpeg(all, exact)]));
    assert_eq!(e, None);
    shows(&px, all, gradient, 8);
    let (px, _, _, e) = run(&update(&[jpeg(all, half)]));
    assert_eq!(e, None);
    shows(&px, all, gradient, 16);
    let (px, _, _, e) = run(&update(&[jpeg(all, grey)]));
    assert_eq!(e, None);
    assert!(
        px.as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[0] == p[1] && p[1] == p[2])
    );

    let bad = Some(DecodeError::TightJpeg);
    assert_eq!(error(jpeg(r(0, 0, W - 1, H), exact)), bad);
    assert_eq!(error(jpeg(r(0, 0, 8, 8), exact)), bad);
    assert_eq!(error(jpeg(all, b"not a picture")), bad);
    assert_eq!(error(jpeg(all, &[])), bad);
    assert_eq!(error(jpeg(all, &exact[..100])), bad);
}

#[test]
fn what_no_encoder_writes_ends_the_connection() {
    let all = r(0, 0, W, H);
    let with = |b: &[u8]| {
        let mut v = head(all);
        v.extend_from_slice(b);
        error(v)
    };
    assert_eq!(with(&[0xa0]), Some(DecodeError::TightControl(10)));
    assert_eq!(with(&[0xf0]), Some(DecodeError::TightControl(15)));
    assert_eq!(with(&[0x40, 3]), Some(DecodeError::TightFilter(3)));
    assert_eq!(with(&[0x40, 1, 0]), Some(DecodeError::TightPalette));
    assert_eq!(with(&[0x00, 4, 1, 2, 3, 4]), Some(DecodeError::Inflate));
    let packed = |data: &[u8], start: &[u8]| {
        let z = Streams::new().pack(0, data);
        let mut v = start.to_vec();
        v.extend(length(z.len()));
        v.extend(z);
        with(&v)
    };
    let full = usize::from(W) * usize::from(H);
    assert_eq!(
        packed(&vec![0; full * 3 + 1], &[0]),
        Some(DecodeError::TightTrailingData)
    );
    assert_eq!(
        packed(&vec![0; full * 3 - 1], &[0]),
        Some(DecodeError::TightTruncated)
    );
    // Index 3 of 3 colours.
    let three = [0x40, 1, 2, 0, 0, 0, 1, 1, 1, 2, 2, 2];
    assert_eq!(
        packed(&vec![3; full], &three),
        Some(DecodeError::TightPalette)
    );

    let mut dec = Decoder::new(4096, 1, LIMITS, &encodings(true, false)).unwrap();
    dec.requested_update();
    let mut px = vec![0; 4096 * 4];
    let mut canvas = Canvas::new(4096, 1, &mut px).unwrap();
    let wide = update(&[head(r(0, 0, 2049, 1))]);
    assert_eq!(
        dec.feed(&wide, &mut canvas),
        Err(DecodeError::TightTooWide(2049))
    );
    // A picture of more than 4 million pixels.
    let mut dec = Decoder::new(2048, 2049, LIMITS, &encodings(true, false)).unwrap();
    dec.requested_update();
    let mut px = vec![0; 2048 * 2049 * 4];
    let mut large = update(&[head(r(0, 0, 2048, 2049))]);
    large.push(0x90);
    assert_eq!(
        dec.feed(&large, &mut Canvas::new(2048, 2049, &mut px).unwrap()),
        Err(DecodeError::TightJpeg)
    );
    let mut dec = Decoder::new(W, H, LIMITS, &ENCODINGS).unwrap();
    dec.requested_update();
    let mut px = vec![0; full * 4];
    assert_eq!(
        dec.feed(
            &update(&[head(all)]),
            &mut Canvas::new(W, H, &mut px).unwrap()
        ),
        Err(DecodeError::UnrequestedEncoding(encoding::TIGHT))
    );
}

/// Bytes from nowhere after a Tight header: an error or a wait, never a panic.
#[test]
fn rubbish_never_panics() {
    let mut x: u64 = 0x1234_5678_9abc_def1;
    for _ in 0..3000 {
        let mut v = head(r(3, 3, 30, 20));
        for _ in 0..60 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            v.push(x as u8);
        }
        v[12] &= 0x9f;
        let _ = drive(&update(&[v]), &[20]);
    }
}

/// Plain text, a message of the extension, and one that is too long, which is dropped and ends nothing.
#[test]
fn clipboard_data_is_kept_up_to_its_cap() {
    let mut s = vec![3, 0, 0, 0, 0, 0, 0, 3];
    s.extend_from_slice(b"abc");
    s.extend_from_slice(&[3, 0, 0, 0, 0, 0, 0, 0]);
    let mut ext = clipboard::provide("Привет").unwrap();
    ext[0] = 3;
    let body = ext[8..].to_vec();
    s.extend(ext);
    let cut = |len, kept, extended| Event::CutText {
        len,
        kept,
        extended,
    };
    let (_, events, texts, e) = run(&s);
    assert_eq!(e, None);
    let len = body.len() as u32;
    assert_eq!(
        events,
        [
            cut(3, true, false),
            cut(0, true, false),
            cut(len, true, true)
        ]
    );
    assert_eq!(texts, [b"abc".to_vec(), Vec::new(), body.clone()]);
    assert_eq!(
        clipboard::parse(&body),
        clipboard::Message::Provide("Привет".into())
    );

    let long = MAX_CUT_TEXT + 1;
    let mut s = vec![3, 0, 0, 0];
    s.extend_from_slice(&long.to_be_bytes());
    s.resize(s.len() + long as usize, b'a');
    s.push(2);
    let (_, events, texts, e) = drive(&s, &[]);
    assert_eq!(e, None);
    assert_eq!(events, [cut(long, false, false), Event::Bell]);
    assert!(texts.is_empty());

    // Beyond every reason it is an error at once, before a byte of it was read.
    let mut s = vec![3, 0, 0, 0];
    let huge = MAX_CUT_TEXT_READ + 1;
    s.extend_from_slice(&huge.to_be_bytes());
    assert_eq!(drive(&s, &[]).3, Some(DecodeError::CutTextLength(huge)));
}
