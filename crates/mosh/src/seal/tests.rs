#![allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use super::*;

type Usual = Ocb3<aes::Aes128, U12, U16>;

/// RFC 7253, appendix A: (bytes of A, bytes of P, C). A and P count up from 0; the nonce ends in the line's number.
const RFC: [(usize, usize, &str); 16] = [
    (0, 0, "785407bfffc8ad9edcc5520ac9111ee6"),
    (8, 8, "6820b3657b6f615a5725bda0d3b4eb3a257c9af1f8f03009"),
    (8, 0, "81017f8203f081277152fade694a0a00"),
    (0, 8, "45dd69f8f5aae72414054cd1f35d82760b2cd00d2f99bfa9"),
    (
        16,
        16,
        "571d535b60b277188be5147170a9a22c3ad7a4ff3835b8c5701c1ccec8fc3358",
    ),
    (16, 0, "8cf761b6902ef764462ad86498ca6b97"),
    (
        0,
        16,
        "5ce88ec2e0692706a915c00aeb8b2396f40e1c743f52436bdf06d8fa1eca343d",
    ),
    (
        24,
        24,
        "1ca2207308c87c010756104d8840ce1952f09673a448a122c92c62241051f57356d7f3c90bb0e07f",
    ),
    (24, 0, "6dc225a071fc1b9f7c69f93b0f1e10de"),
    (
        0,
        24,
        "221bd0de7fa6fe993eccd769460a0af2d6cded0c395b1c3ce725f32494b9f914d85c0b1eb38357ff",
    ),
    (
        32,
        32,
        "bd6f6c496201c69296c11efd138a467abd3c707924b964deaffc40319af5a48540fbba186c5553c68ad9f592a79a4240",
    ),
    (32, 0, "fe80690bee8a485d11f32965bc9d2a32"),
    (
        0,
        32,
        "2942bfc773bda23cabc6acfd9bfd5835bd300f0973792ef46040c53f1432bcdfb5e1dde3bc18a5f840b52e653444d5df",
    ),
    (
        40,
        40,
        "d5ca91748410c1751ff8a2f618255b68a0a12e093ff454606e59f9c1d0ddc54b65e8628e568bad7aed07ba06a4a69483a7035490c5769e60",
    ),
    (40, 0, "c5cd9d1850c141e358649994ee701b68"),
    (
        0,
        40,
        "4412923493c57d5de0d700f753cce0d1d2d95060122e9f15a5ddbfc5787e50b5cc55ee507bcb084e479ad363ac366b95a98ca5f3000b1479",
    ),
];

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn up(n: usize) -> Vec<u8> {
    (0..n as u8).collect()
}

fn key(from: u8) -> SessionKey {
    let mut text = String::new();
    let bytes: Vec<u8> = (from..from + 16).chain([0, 0]).collect();
    for c in bytes.chunks(3) {
        let v = u32::from(c[0]) << 16 | u32::from(c[1]) << 8 | u32::from(c[2]);
        for s in [18, 12, 6, 0] {
            let six = (v >> s & 63) as usize;
            text.push(
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"[six] as char,
            );
        }
    }
    SessionKey::from_text(&text.as_bytes()[..22]).unwrap()
}

fn sealed(c: &mut Channel, plain: &[u8]) -> Vec<u8> {
    let mut d = Datagram::default();
    c.seal(&mut d, |b| {
        b[..plain.len()].copy_from_slice(plain);
        plain.len()
    })
    .unwrap();
    d.bytes().to_vec()
}

#[test]
fn rfc_vectors() {
    let long = Usual::new(&Array(*key(0).bytes()));
    let short = Cipher::new(&Array(*key(0).bytes()));
    for (i, (a, p, c)) in RFC.iter().enumerate() {
        let mut n = Array([
            0xbb, 0xaa, 0x99, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, 0,
        ]);
        n[11] = i as u8;
        for long_table in [true, false] {
            let mut b = up(*p);
            let tag = if long_table {
                long.encrypt_inout_detached(&n, &up(*a), b.as_mut_slice().into())
            } else {
                short.encrypt_inout_detached(&n, &up(*a), b.as_mut_slice().into())
            };
            b.extend(tag.unwrap());
            assert_eq!(b, hex(c), "line {i}");
            let (body, tag) = b.split_at_mut(*p);
            let tag = Array(<[u8; 16]>::try_from(&*tag).unwrap());
            short
                .decrypt_inout_detached(&n, &up(*a), (&mut *body).into(), &tag)
                .unwrap();
            assert_eq!(body, up(*p));
        }
    }
}

#[test]
fn rfc_iterated() {
    let mut k = [0u8; 16];
    k[15] = 128;
    let o = Usual::new(&Array(k));
    let n = |v: u32| {
        let mut n = Array([0u8; 12]);
        n[8..].copy_from_slice(&v.to_be_bytes());
        n
    };
    let mut c = Vec::new();
    for i in 0..128u32 {
        let s = vec![0u8; i as usize];
        for (at, a, p) in [(1, &s[..], &s[..]), (2, &[], &s), (3, &s, &[])] {
            let mut b = p.to_vec();
            let tag = o.encrypt_inout_detached(&n(3 * i + at), a, b.as_mut_slice().into());
            c.extend(b);
            c.extend(tag.unwrap());
        }
    }
    assert_eq!(c.len(), 22_400);
    let tag = o
        .encrypt_inout_detached(&n(385), &c, (&mut [][..]).into())
        .unwrap();
    assert_eq!(tag[..], hex("67e944d23256c5e0b6c61fa22fdf1ea2"));
}

/// 10,000 messages of 0 to 1,192 bytes, sealed by our channel, against OpenSSL (Python `cryptography` 46.0.3,
/// `AESOCB3`) on 2026-12-31. Its results are kept as one tag over all of them.
#[test]
fn equals_openssl() {
    let mut x = 1u64;
    let mut random = || {
        x = x
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (x >> 33) as usize
    };
    let mut ours = Channel::client(key(100));
    let mut all = Vec::new();
    for i in 0..10_000u64 {
        let n = random() % 1193;
        let m: Vec<u8> = (0..n).map(|_| random() as u8).collect();
        let p = sealed(&mut ours, &m[..n.min(MAX_PLAIN)]);
        assert_eq!(p[..8], i.to_be_bytes());
        all.extend_from_slice(&p[8..]);
    }
    assert_eq!(all.len(), 6_107_064);
    let o = Usual::new(&Array(*key(100).bytes()));
    let tag = o
        .encrypt_inout_detached(&Array([0xff; 12]), &all, (&mut [][..]).into())
        .unwrap();
    assert_eq!(tag[..], hex("acbe2dd04e489e4a25b293f936ac7c84"));
}

/// The rule of this file: never the same number twice, whatever happens to a packet.
#[test]
fn numbers_only_go_up() {
    let mut c = Channel::client(key(1));
    let mut last = None;
    for i in 0..5_000usize {
        let p = sealed(&mut c, &vec![7; i % (MAX_PLAIN + 1)]);
        let n = u64::from_be_bytes(p[..8].try_into().unwrap());
        assert!(n & TO_CLIENT == 0 && last.is_none_or(|l| n == l + 1));
        last = Some(n);
    }
    // Opening packets doesn't change it.
    let mut server = Channel::server(&key(1));
    let mut from_server = sealed(&mut server, b"abcd");
    c.open(&mut from_server).unwrap();
    assert_eq!(sealed(&mut c, b"")[..8], 5_000u64.to_be_bytes());
}

#[test]
fn stops_when_the_numbers_are_used_up() {
    let mut c = Channel::client(key(1));
    c.next = LAST_NUMBER - 1;
    let mut d = Datagram::default();
    assert_eq!(c.seal(&mut d, |_| 4), Ok(()));
    for _ in 0..3 {
        assert_eq!(
            c.seal(&mut d, |_| panic!("nothing is written any more")),
            Err(UsedUp)
        );
        assert_eq!(c.next, LAST_NUMBER);
    }
}

#[test]
fn a_wrong_tag_leaves_nothing() {
    let (mut c, mut s) = (Channel::client(key(1)), Channel::server(&key(1)));
    let text = b"the text of the packet, longer than two blocks of the cipher";
    let good = sealed(&mut s, text);
    for at in 8..good.len() {
        let mut p = good.clone();
        p[at] ^= 1;
        assert_eq!(c.open(&mut p), Err(Refused::Tag));
        assert!(p[8..p.len() - 16].iter().all(|b| *b == 0), "byte {at}");
    }
    // Another number means another nonce.
    let mut p = good.clone();
    p[7] = 9;
    assert_eq!(c.open(&mut p), Err(Refused::Tag));
    // None of that used up the number, and the right one still opens.
    let mut p = good.clone();
    assert_eq!(
        c.open(&mut p),
        Ok(Opened {
            fresh: true,
            plain: &text[..]
        })
    );
}

#[test]
fn length_direction_and_repeats() {
    let (mut c, mut s) = (Channel::client(key(1)), Channel::server(&key(1)));
    for n in [0, 1, 7, 8, 24, 27, 2049, 65_000] {
        assert_eq!(c.open(&mut vec![0x80; n]), Err(Refused::Length), "{n}");
    }
    let mut own = sealed(&mut c, b"abcd");
    assert_eq!(c.open(&mut own), Err(Refused::Direction));

    let all: Vec<Vec<u8>> = (0..200u8).map(|i| sealed(&mut s, &[i; 5])).collect();
    let mut open = |i: usize| c.open(&mut all[i].clone()).map(|o| (o.fresh, o.plain[0]));
    assert_eq!(open(3), Ok((true, 3)));
    assert_eq!(open(3), Err(Refused::Again));
    assert_eq!(open(1), Ok((false, 1)));
    assert_eq!(open(1), Err(Refused::Again));
    assert_eq!(open(80), Ok((true, 80)));
    assert_eq!(open(17), Ok((false, 17)));
    assert_eq!(open(16), Err(Refused::Again), "too old to tell");
    assert_eq!(open(3), Err(Refused::Again));
    assert_eq!(open(199), Ok((true, 199)));
    assert_eq!(open(80), Err(Refused::Again));
    assert_eq!(open(136), Ok((false, 136)));
    assert_eq!(open(135), Err(Refused::Again));
}
