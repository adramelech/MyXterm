//! Strips of an image region: clamped to the image, cut to fit one message, never a panic on server-derived numbers.

use myxterm_helper::{Region, nonce_from, write_region};
use myxterm_remote_display::pipe::{MAX_MESSAGE, strip_rows};

const TAG: u8 = 0x42;

/// (x, y, w, h) of every frame, and that the pixel bytes are the image's.
fn frames(out: &[u8], pixels: &[u8], stride: usize) -> Vec<(u16, u16, u16, u16)> {
    let mut v = Vec::new();
    let mut at = 0;
    while at < out.len() {
        let len = u32::from_le_bytes(out[at..at + 4].try_into().unwrap()) as usize;
        assert!(len <= MAX_MESSAGE);
        assert_eq!(out[at + 4], TAG);
        let f = |i: usize| u16::from_le_bytes([out[at + 5 + 2 * i], out[at + 6 + 2 * i]]);
        let (x, y, w, h) = (f(0), f(1), f(2), f(3));
        assert_eq!(len, 9 + usize::from(w) * usize::from(h) * 4);
        let body = &out[at + 13..at + 4 + len];
        for row in 0..usize::from(h) {
            let src = (usize::from(y) + row) * stride + usize::from(x) * 4;
            let n = usize::from(w) * 4;
            assert_eq!(&body[row * n..(row + 1) * n], &pixels[src..src + n]);
        }
        v.push((x, y, w, h));
        at += 4 + len;
    }
    v
}

fn image(w: usize, h: usize) -> Vec<u8> {
    (0..w * h * 4).map(|i| (i * 7 % 251) as u8).collect()
}

fn region(x: u16, y: u16, width: u32, height: u32) -> Region {
    Region {
        x,
        y,
        width,
        height,
    }
}

#[test]
fn regions_are_clamped_to_the_image() {
    let px = image(10, 8);
    let mut out = Vec::new();
    write_region(&mut out, TAG, &px, 40, 10, 8, region(2, 3, 4, 2)).unwrap();
    assert_eq!(frames(&out, &px, 40), vec![(2, 3, 4, 2)]);
    out.clear();
    write_region(
        &mut out,
        TAG,
        &px,
        40,
        10,
        8,
        region(8, 6, 100_000, u32::MAX),
    )
    .unwrap();
    assert_eq!(frames(&out, &px, 40), vec![(8, 6, 2, 2)]);
    for r in [
        region(10, 0, 1, 1),
        region(0, 8, 1, 1),
        region(0, 0, 0, 5),
        region(3, 3, 5, 0),
        region(u16::MAX, u16::MAX, u32::MAX, u32::MAX),
    ] {
        out.clear();
        write_region(&mut out, TAG, &px, 40, 10, 8, r).unwrap();
        assert!(out.is_empty(), "{r:?}");
    }
    // An empty image.
    write_region(&mut out, TAG, &[], 0, 0, 0, region(0, 0, 1, 1)).unwrap();
    assert!(out.is_empty());
}

#[test]
fn wide_regions_are_cut_into_strips() {
    let (w, h) = (4096usize, 600usize);
    let px = image(w, h);
    let mut out = Vec::new();
    write_region(
        &mut out,
        TAG,
        &px,
        w * 4,
        w as u16,
        h as u16,
        region(0, 0, w as u32, h as u32),
    )
    .unwrap();
    let f = frames(&out, &px, w * 4);
    let strip = strip_rows(w as u16);
    assert!(f.len() > 1);
    assert!(
        f.iter()
            .all(|&(x, _, fw, fh)| x == 0 && usize::from(fw) == w && fh <= strip)
    );
    assert_eq!(
        f.iter()
            .map(|&(_, _, _, fh)| usize::from(fh))
            .sum::<usize>(),
        h
    );
    assert!(f.windows(2).all(|p| p[0].1 + p[0].3 == p[1].1));
}

#[test]
fn short_pixels_are_an_error_not_a_panic() {
    let px = image(10, 8);
    let mut out = Vec::new();
    assert!(write_region(&mut out, TAG, &px[..100], 40, 10, 8, region(0, 0, 10, 8)).is_err());
    assert!(write_region(&mut out, TAG, &px, usize::MAX, 10, 8, region(0, 5, 1, 1)).is_err());
}

#[test]
fn a_failing_random_source_gives_no_nonce() {
    assert_eq!(nonce_from(|_| Err(())), None);
    assert_eq!(
        nonce_from(|b| {
            b.copy_from_slice(&[1, 0, 0, 0, 0, 0, 0, 0]);
            Ok(())
        }),
        Some(1)
    );
}
