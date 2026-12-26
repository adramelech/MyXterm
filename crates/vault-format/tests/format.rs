//! Format behaviour: round trips, error classes for every header byte, truncation, tampering with a valid
//! checksum, padding, re-key (B3) and device slots.

mod common;

use chacha20poly1305::{AeadInOut, KeyInit, XChaCha20Poly1305};
use common::{PASSWORD, SeqRng, fix_crc, header_len, off, small};
use myxterm_vault_format::{
    self as vf, DeviceKey, Error, KdfParams, Limits, MAX_DEVICE_SLOTS, MAX_FILE_LEN, OsRng, PAD,
};

const PAYLOAD: &[u8] = b"three credentials would live here";

fn class(r: Result<(vf::Unlocked, vf::Payload), Error>) -> Error {
    r.expect_err("must fail")
}

trait ErrOf {
    fn err_class(self) -> Error;
}

impl<T> ErrOf for Result<T, Error> {
    fn err_class(self) -> Error {
        match self {
            Ok(_) => panic!("expected an error"),
            Err(e) => e,
        }
    }
}

/// A vault with one password slot and two device slots, sealed with `PAYLOAD`.
fn sample() -> (Vec<u8>, DeviceKey, DeviceKey) {
    let mut rng = SeqRng(7);
    let (_, mut v) = vf::create(PASSWORD, small(), &mut rng).expect("create");
    let d1 = DeviceKey::generate(&mut rng).expect("device key");
    let d2 = DeviceKey::generate(&mut rng).expect("device key");
    v.add_device_slot(&d1, PAYLOAD, &mut rng).expect("slot 1");
    let bytes = v.add_device_slot(&d2, PAYLOAD, &mut rng).expect("slot 2");
    (bytes, d1, d2)
}

#[test]
fn round_trip_and_generation() {
    let mut rng = OsRng;
    let (empty, mut v) = vf::create(PASSWORD, small(), &mut rng).expect("create");
    assert_eq!(v.generation(), 1);
    let (_, p) = vf::open(&empty, PASSWORD).expect("open empty");
    assert!(p.is_empty());

    let bytes = v.seal(PAYLOAD, &mut rng).expect("seal");
    assert_eq!(v.generation(), 2);
    let (opened, p) = vf::open(&bytes, PASSWORD).expect("open");
    assert_eq!(&*p, PAYLOAD);
    assert_eq!(opened.info(), v.info());
    assert_eq!(vf::peek(&bytes).expect("peek").generation, 2);
    assert_eq!(&*v.read(&bytes).expect("read"), PAYLOAD);
    assert!(!format!("{v:?}").contains("dk"));
}

#[test]
fn sealing_twice_gives_different_bytes() {
    let mut rng = OsRng;
    let (_, mut v) = vf::create(PASSWORD, small(), &mut rng).expect("create");
    let a = v.seal(PAYLOAD, &mut rng).expect("seal a");
    let b = v.seal(PAYLOAD, &mut rng).expect("seal b");
    assert_ne!(a, b);
    // Not only the generation: the ciphertext differs too (fresh payload nonce).
    let n = header_len(&a) + 4;
    assert_ne!(a[n..], b[n..]);
    // Two vaults with the same password share nothing.
    let (x, _) = vf::create(PASSWORD, small(), &mut rng).expect("create x");
    let (y, _) = vf::create(PASSWORD, small(), &mut rng).expect("create y");
    assert_ne!(x[off::VAULT_ID..], y[off::VAULT_ID..]);
}

#[test]
fn file_size_is_a_padding_multiple_and_hides_the_exact_count() {
    let mut rng = SeqRng(1);
    let (_, mut v) = vf::create(PASSWORD, small(), &mut rng).expect("create");
    let mut lens = Vec::new();
    for size in [0usize, 1, 100, 3000, 3800, 3900, 4096, 10_000, 100_000] {
        let bytes = v.seal(&vec![0xab; size], &mut rng).expect("seal");
        assert_eq!(bytes.len() % PAD, 0, "payload {size}");
        assert_eq!(
            &*vf::open(&bytes, PASSWORD).expect("open").1,
            &vec![0xab; size][..]
        );
        lens.push(bytes.len());
    }
    // 0, 1, 100 and 3000 payload bytes all give one 4 KiB file.
    assert_eq!(&lens[..4], &[4096, 4096, 4096, 4096]);
    assert_eq!(lens[6], 8192);
}

#[test]
fn wrong_password_and_nfc() {
    let mut rng = SeqRng(2);
    // Created with a decomposed "é", opened with the composed one (and vice versa).
    let (bytes, _) = vf::create("pass cafe\u{301} phrase", small(), &mut rng).expect("create");
    vf::open(&bytes, "pass caf\u{e9} phrase").expect("composed");
    vf::open(&bytes, "pass cafe\u{301} phrase").expect("decomposed");
    assert_eq!(
        class(vf::open(&bytes, "pass cafe phrase")),
        Error::WrongPassword
    );
    assert_eq!(class(vf::open(&bytes, "")), Error::WrongPassword);
    assert_eq!(
        class(vf::open(&bytes, &"x".repeat(5000))),
        Error::WrongPassword
    );
}

#[test]
fn create_refuses_empty_and_overlong_passwords() {
    let mut rng = SeqRng(3);
    assert_eq!(
        vf::create("", small(), &mut rng).err_class(),
        Error::InvalidPassword
    );
    assert_eq!(
        vf::create(&"a".repeat(4097), small(), &mut rng).err_class(),
        Error::InvalidPassword
    );
    vf::create(&"a".repeat(4096), small(), &mut rng).expect("4096 bytes is fine");
}

#[test]
fn every_header_byte_flipped_is_the_right_class() {
    let (bytes, d1, _) = sample();
    let n = header_len(&bytes);
    assert_eq!(n, off::DEV0 + 2 * off::DEV_LEN);
    for i in 0..n + 4 {
        for mask in [0x01u8, 0x80, 0xff] {
            let mut b = bytes.clone();
            b[i] ^= mask;
            let expected = if i < 8 {
                Error::NotAVault
            } else {
                Error::Damaged
            };
            assert_eq!(
                class(vf::open(&b, PASSWORD)),
                expected,
                "byte {i} mask {mask:#x}"
            );
            assert_eq!(
                class(vf::open_with_device_key(&b, &d1)),
                expected,
                "byte {i} (device)"
            );
            assert_eq!(vf::peek(&b).err_class(), expected, "byte {i} (peek)");
        }
    }
}

#[test]
fn sampled_payload_bytes_flipped_are_damaged() {
    let (bytes, d1, _) = sample();
    let start = header_len(&bytes) + 4;
    let mut positions: Vec<usize> = (start..start + 24).collect(); // payload nonce
    positions.extend((start + 24..bytes.len() - 16).step_by(97)); // ciphertext
    positions.extend(bytes.len() - 16..bytes.len()); // tag
    positions.push(bytes.len() - 17); // last padding byte
    for i in positions {
        let mut b = bytes.clone();
        b[i] ^= 0x01;
        assert_eq!(
            class(vf::open_with_device_key(&b, &d1)),
            Error::Damaged,
            "byte {i}"
        );
    }
    // The password path too, on a sparser sample (each runs the KDF).
    for i in (start..bytes.len()).step_by(511) {
        let mut b = bytes.clone();
        b[i] ^= 0x01;
        assert_eq!(class(vf::open(&b, PASSWORD)), Error::Damaged, "byte {i}");
    }
}

#[test]
fn truncation_at_every_length_and_extension_are_damaged() {
    let (bytes, d1, _) = sample();
    for len in 0..bytes.len() {
        let cut = &bytes[..len];
        assert_eq!(class(vf::open(cut, PASSWORD)), Error::Damaged, "len {len}");
        assert_eq!(
            class(vf::open_with_device_key(cut, &d1)),
            Error::Damaged,
            "len {len}"
        );
    }
    let mut longer = bytes.clone();
    longer.push(0);
    assert_eq!(class(vf::open(&longer, PASSWORD)), Error::Damaged);
    longer.resize(bytes.len() + PAD, 0);
    assert_eq!(class(vf::open(&longer, PASSWORD)), Error::Damaged);
    assert_eq!(class(vf::open(b"hello, world", PASSWORD)), Error::NotAVault);
    assert_eq!(class(vf::open(b"MYX", PASSWORD)), Error::Damaged);
    assert_eq!(class(vf::open(b"PK", PASSWORD)), Error::NotAVault);
}

#[test]
fn tampering_with_a_recomputed_checksum() {
    let (bytes, d1, _) = sample();
    let edit = |f: &dyn Fn(&mut Vec<u8>)| {
        let mut b = bytes.clone();
        f(&mut b);
        fix_crc(&mut b);
        b
    };
    let put_u32 =
        |b: &mut Vec<u8>, at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());

    // Format and suite.
    let b = edit(&|b| b[off::FORMAT] = 2);
    assert_eq!(
        class(vf::open(&b, PASSWORD)),
        Error::NewerFormat { format: 2 }
    );
    let b = edit(&|b| b[off::FORMAT..off::FORMAT + 2].copy_from_slice(&0xffffu16.to_le_bytes()));
    assert_eq!(
        class(vf::open(&b, PASSWORD)),
        Error::NewerFormat { format: 0xffff }
    );
    assert_eq!(
        class(vf::open(&edit(&|b| b[off::FORMAT] = 0), PASSWORD)),
        Error::Damaged
    );
    assert_eq!(
        class(vf::open(&edit(&|b| b[off::SUITE] = 2), PASSWORD)),
        Error::Damaged
    );
    // Slot layout.
    assert_eq!(
        class(vf::open(&edit(&|b| b[off::SLOT_COUNT] = 0), PASSWORD)),
        Error::Damaged
    );
    assert_eq!(
        class(vf::open(&edit(&|b| b[off::SLOT_COUNT] = 2), PASSWORD)),
        Error::Damaged
    );
    assert_eq!(
        class(vf::open(&edit(&|b| b[off::SLOT_COUNT] = 5), PASSWORD)),
        Error::Damaged
    );
    assert_eq!(
        class(vf::open(&edit(&|b| b[off::SLOT0] = 2), PASSWORD)),
        Error::Damaged
    );
    assert_eq!(
        class(vf::open(&edit(&|b| b[off::DEV0] = 1), PASSWORD)),
        Error::Damaged
    );
    assert_eq!(
        class(vf::open(&edit(&|b| b[off::DEV0] = 3), PASSWORD)),
        Error::Damaged
    );
    // Two device slots with the same id.
    let dup = edit(&|b| {
        let first: Vec<u8> = b[off::DEV0 + 1..off::DEV0 + 17].to_vec();
        b[off::DEV0 + off::DEV_LEN + 1..off::DEV0 + off::DEV_LEN + 17].copy_from_slice(&first);
    });
    assert_eq!(class(vf::open(&dup, PASSWORD)), Error::Damaged);
    // header_len that disagrees with the slots (CRC moved to match).
    let mut b = bytes.clone();
    let n = header_len(&b) - 1;
    b[off::HEADER_LEN..off::HEADER_LEN + 2].copy_from_slice(&(n as u16).to_le_bytes());
    fix_crc(&mut b);
    assert_eq!(class(vf::open(&b, PASSWORD)), Error::Damaged);

    // KDF parameters out of range: refused, no KDF.
    for (m, t, p) in [
        (4 << 20, 3, 1),
        (u32::MAX, 3, 1),
        ((1 << 20) + 1, 3, 1),
        (64, 17, 1),
        (64, 0, 1),
        (64, 1, 0),
        (64, 1, 9),
        (7, 1, 1),
        (63, 1, 8),
    ] {
        let b = edit(&|b| {
            put_u32(b, off::M_KIB, m);
            put_u32(b, off::T, t);
            b[off::P] = p;
        });
        assert_eq!(
            class(vf::open(&b, PASSWORD)),
            Error::ParamsOutOfRange,
            "m {m} t {t} p {p}"
        );
        assert_eq!(
            class(vf::open_with_device_key(&b, &d1)),
            Error::ParamsOutOfRange
        );
        assert_eq!(vf::peek(&b).err_class(), Error::ParamsOutOfRange);
    }

    // Slot edits: the password no longer unwraps the DK.
    for (name, at) in [
        ("salt", off::SALT),
        ("nonce", off::PW_NONCE),
        ("wrapped", off::PW_WRAPPED),
        ("vault_id", off::VAULT_ID),
        ("key_id", off::KEY_ID),
    ] {
        let b = edit(&|b| b[at] ^= 1);
        assert_eq!(
            class(vf::open(&b, PASSWORD)),
            Error::WrongPassword,
            "{name}"
        );
    }
    let b = edit(&|b| put_u32(b, off::T, 2));
    assert_eq!(
        class(vf::open(&b, PASSWORD)),
        Error::WrongPassword,
        "t edited within range"
    );
    let b = edit(&|b| put_u32(b, off::M_KIB, 128));
    assert_eq!(
        class(vf::open(&b, PASSWORD)),
        Error::WrongPassword,
        "m edited within range"
    );
    // Device slot id edited: that device key no longer finds or unwraps a slot.
    let b = edit(&|b| b[off::DEV0 + 1] ^= 1);
    assert_eq!(
        class(vf::open_with_device_key(&b, &d1)),
        Error::WrongDeviceKey
    );
    let b = edit(&|b| b[off::DEV0 + 17] ^= 1);
    assert_eq!(
        class(vf::open_with_device_key(&b, &d1)),
        Error::WrongDeviceKey
    );
    // Generation edited (rollback / replay with a forged counter): slots unwrap, payload fails.
    let b = edit(&|b| b[off::GENERATION] ^= 1);
    assert_eq!(class(vf::open(&b, PASSWORD)), Error::Damaged);
    assert_eq!(class(vf::open_with_device_key(&b, &d1)), Error::Damaged);
    // Dropping a device slot (and fixing header_len, slot count and CRC) breaks the payload AAD.
    let mut b = bytes.clone();
    let n = header_len(&b);
    b.drain(n - off::DEV_LEN..n);
    b[off::SLOT_COUNT] = 2;
    b[off::HEADER_LEN..off::HEADER_LEN + 2]
        .copy_from_slice(&((n - off::DEV_LEN) as u16).to_le_bytes());
    b.extend(std::iter::repeat_n(0, off::DEV_LEN)); // keep the length a PAD multiple
    fix_crc(&mut b);
    assert_eq!(class(vf::open(&b, PASSWORD)), Error::Damaged);
}

/// SYNC-001: several computers seal under one data key, and the key alone (from the OS store) opens and writes them.
#[test]
fn the_data_key_opens_its_own_files_only() {
    let mut rng = OsRng;
    let (first, mut a) = vf::create(PASSWORD, small(), &mut rng).expect("create");
    let dk = a.data_key();
    let (mut b, _) = vf::open_with_data_key(&first, &dk).expect("the key opens it");
    let theirs = b.seal(b"from b", &mut rng).expect("seal");
    assert_eq!(&*a.read(&theirs).expect("read"), b"from b");
    assert_eq!(
        &*vf::open(&theirs, PASSWORD).expect("password").1,
        b"from b"
    );
    assert_eq!(
        vf::peek(&first).expect("peek").salt,
        vf::peek(&theirs).expect("peek").salt
    );
    a.rekey("another password", small(), b"", &mut rng)
        .expect("rekey");
    let after = a.seal(b"new", &mut rng).expect("seal");
    assert_eq!(class(vf::open_with_data_key(&after, &dk)), Error::Damaged);
}

#[test]
fn rekey_revokes_the_old_password_and_the_old_data_key() {
    let mut rng = OsRng;
    let (_, mut v) = vf::create(PASSWORD, small(), &mut rng).expect("create");
    let dev = DeviceKey::generate(&mut rng).expect("device");
    let before = v
        .add_device_slot(&dev, PAYLOAD, &mut rng)
        .expect("device slot");
    let old_info = vf::peek(&before).expect("peek");
    let old_dk = v.data_key_for_tests();
    let (old_unlocked, _) = vf::open(&before, PASSWORD).expect("old opens");

    let after = v
        .rekey("a different master password", small(), PAYLOAD, &mut rng)
        .expect("rekey");
    let new_info = vf::peek(&after).expect("peek");
    assert_eq!(new_info.vault_id, old_info.vault_id);
    assert_ne!(new_info.key_id, old_info.key_id);
    assert_eq!(new_info.generation, old_info.generation + 1);
    assert!(new_info.device_slots.is_empty(), "device slots are dropped");
    assert_ne!(
        after[off::SALT..off::SALT + 32],
        before[off::SALT..off::SALT + 32],
        "new salt"
    );
    assert_ne!(v.data_key_for_tests(), old_dk, "new data key");

    // The old password does not open the new file; the new one does.
    assert_eq!(class(vf::open(&after, PASSWORD)), Error::WrongPassword);
    assert_eq!(
        &*vf::open(&after, "a different master password")
            .expect("new opens")
            .1,
        PAYLOAD
    );
    // The old device key does not either.
    assert_eq!(
        class(vf::open_with_device_key(&after, &dev)),
        Error::WrongDeviceKey
    );
    // A holder of the old DK is told the key changed...
    assert_eq!(old_unlocked.read(&after).err_class(), Error::StaleKey);
    // ...and the old DK really cannot decrypt the new payload, even with the right AAD, nonce and tag.
    let n = header_len(&after);
    let body = n + 4;
    let nonce: [u8; 24] = after[body..body + 24].try_into().expect("nonce");
    let tag: [u8; 16] = after[after.len() - 16..].try_into().expect("tag");
    let mut ct = after[body + 24..after.len() - 16].to_vec();
    let old = XChaCha20Poly1305::new((&old_dk).into());
    assert!(
        old.decrypt_inout_detached(
            (&nonce).into(),
            &after[..n],
            ct.as_mut_slice().into(),
            (&tag).into()
        )
        .is_err()
    );
    let new = XChaCha20Poly1305::new((&v.data_key_for_tests()).into());
    new.decrypt_inout_detached(
        (&nonce).into(),
        &after[..n],
        ct.as_mut_slice().into(),
        (&tag).into(),
    )
    .expect("new DK");
    // And the old file still opens with the old password (old copies stay readable; documented).
    vf::open(&before, PASSWORD).expect("old copy");
}

#[test]
fn rekey_refuses_bad_passwords_and_keeps_state() {
    let mut rng = SeqRng(4);
    let (_, mut v) = vf::create(PASSWORD, small(), &mut rng).expect("create");
    let info = v.info();
    assert_eq!(
        v.rekey("", small(), PAYLOAD, &mut rng).err_class(),
        Error::InvalidPassword
    );
    assert_eq!(v.info(), info);
}

#[test]
fn device_slots() {
    let mut rng = SeqRng(5);
    let (_, mut v) = vf::create(PASSWORD, small(), &mut rng).expect("create");
    let keys: Vec<DeviceKey> = (0..MAX_DEVICE_SLOTS + 1)
        .map(|_| DeviceKey::generate(&mut rng).expect("key"))
        .collect();
    let mut bytes = Vec::new();
    for k in &keys[..MAX_DEVICE_SLOTS] {
        bytes = v.add_device_slot(k, PAYLOAD, &mut rng).expect("add");
    }
    assert_eq!(
        v.add_device_slot(&keys[MAX_DEVICE_SLOTS], PAYLOAD, &mut rng)
            .err_class(),
        Error::SlotsFull
    );
    assert_eq!(
        v.add_device_slot(&keys[0], PAYLOAD, &mut rng).err_class(),
        Error::DuplicateDeviceSlot
    );
    for k in &keys[..MAX_DEVICE_SLOTS] {
        let (u, p) = vf::open_with_device_key(&bytes, k).expect("device open");
        assert_eq!(&*p, PAYLOAD);
        assert_eq!(u.info(), v.info());
    }
    assert_eq!(
        class(vf::open_with_device_key(&bytes, &keys[MAX_DEVICE_SLOTS])),
        Error::WrongDeviceKey
    );
    // Right id, wrong key bytes.
    let forged = DeviceKey::from_bytes(*keys[0].id(), &[0x11; 32]);
    assert_eq!(
        class(vf::open_with_device_key(&bytes, &forged)),
        Error::WrongDeviceKey
    );
    assert!(format!("{forged:?}").contains("redacted"));

    let bytes = v
        .remove_device_slot(keys[1].id(), PAYLOAD, &mut rng)
        .expect("remove");
    assert_eq!(
        class(vf::open_with_device_key(&bytes, &keys[1])),
        Error::WrongDeviceKey
    );
    vf::open_with_device_key(&bytes, &keys[0]).expect("others stay");
    assert_eq!(
        v.remove_device_slot(keys[1].id(), PAYLOAD, &mut rng)
            .err_class(),
        Error::NoSuchDeviceSlot
    );
    vf::open(&bytes, PASSWORD).expect("password still opens");
}

#[test]
fn read_and_reload() {
    let mut rng = SeqRng(6);
    let (first, mut v) = vf::create(PASSWORD, small(), &mut rng).expect("create");
    let (mut other_process, _) = vf::open(&first, PASSWORD).expect("open");
    let newer = v.seal(PAYLOAD, &mut rng).expect("seal");
    assert_eq!(other_process.generation(), 1);
    assert_eq!(&*other_process.read(&newer).expect("read"), PAYLOAD);
    assert_eq!(other_process.generation(), 1, "read changes nothing");
    assert_eq!(&*other_process.reload(&newer).expect("reload"), PAYLOAD);
    assert_eq!(other_process.generation(), 2);

    let (foreign, _) = vf::create(PASSWORD, small(), &mut rng).expect("other vault");
    assert_eq!(v.read(&foreign).err_class(), Error::OtherVault);
    assert_eq!(v.reload(&foreign).err_class(), Error::OtherVault);
}

#[test]
fn size_limits() {
    let mut rng = SeqRng(8);
    let (_, mut v) = vf::create(PASSWORD, small(), &mut rng).expect("create");
    assert_eq!(
        v.seal(&vec![0; MAX_FILE_LEN], &mut rng).err_class(),
        Error::TooLarge
    );
    assert_eq!(v.generation(), 1, "a refused seal changes nothing");
    let big = v
        .seal(&vec![7; MAX_FILE_LEN - PAD], &mut rng)
        .expect("largest payload that fits");
    assert_eq!(big.len(), MAX_FILE_LEN);
    assert_eq!(
        vf::open(&big, PASSWORD).expect("open").1.len(),
        MAX_FILE_LEN - PAD
    );
    let mut too_big = big;
    too_big.push(0);
    assert_eq!(class(vf::open(&too_big, PASSWORD)), Error::TooLarge);
    let tight = Limits {
        max_file_len: 8192,
        ..Limits::default()
    };
    let (small_file, _) = vf::create(PASSWORD, small(), &mut rng).expect("create");
    vf::open_with_limits(&small_file, PASSWORD, &tight).expect("fits");
}

#[test]
fn kdf_params_floor_ceiling_and_calibration() {
    use std::time::Duration;
    assert_eq!(
        KdfParams::new(65536, 3, 1).expect("floor"),
        KdfParams::LOW_MEMORY
    );
    assert_eq!(
        KdfParams::new(262144, 3, 1).expect("default"),
        KdfParams::DEFAULT
    );
    assert_eq!(
        KdfParams::new(65535, 3, 1).err_class(),
        Error::ParamsNotAllowed
    );
    assert_eq!(
        KdfParams::new(65536, 2, 1).err_class(),
        Error::ParamsNotAllowed
    );
    assert_eq!(
        KdfParams::new((1 << 20) + 1, 3, 1).err_class(),
        Error::ParamsNotAllowed
    );
    assert_eq!(
        KdfParams::new(65536, 17, 1).err_class(),
        Error::ParamsNotAllowed
    );
    assert_eq!(
        KdfParams::new(65536, 3, 9).err_class(),
        Error::ParamsNotAllowed
    );
    assert_eq!(
        KdfParams::new(65536, 3, 0).err_class(),
        Error::ParamsNotAllowed
    );
    assert_eq!(KdfParams::for_total_memory(2 << 30), KdfParams::LOW_MEMORY);
    assert_eq!(KdfParams::for_total_memory(16 << 30), KdfParams::DEFAULT);

    let d = KdfParams::DEFAULT;
    assert_eq!(
        d.calibrated(Duration::from_millis(600)).t(),
        3,
        "already slow enough"
    );
    assert_eq!(d.calibrated(Duration::from_millis(500)).t(), 3);
    assert_eq!(d.calibrated(Duration::from_millis(250)).t(), 6);
    assert_eq!(d.calibrated(Duration::from_millis(200)).t(), 8);
    assert_eq!(d.calibrated(Duration::from_millis(100)).t(), 10, "capped");
    assert_eq!(d.calibrated(Duration::ZERO).t(), 10);
    assert_eq!(
        d.calibrated(Duration::from_millis(200)).m_kib(),
        d.m_kib(),
        "m is kept"
    );
}

#[test]
fn below_floor_files_open_and_are_flagged() {
    let mut rng = SeqRng(9);
    let (bytes, v) = vf::create(PASSWORD, small(), &mut rng).expect("create");
    assert!(v.kdf_below_floor());
    let (u, _) = vf::open(&bytes, PASSWORD).expect("opens");
    assert!(u.kdf_below_floor());
}

#[test]
fn errors_display_without_secrets() {
    for e in [
        Error::NotAVault,
        Error::Damaged,
        Error::WrongPassword,
        Error::NewerFormat { format: 9 },
        Error::ParamsOutOfRange,
        Error::TooLarge,
    ] {
        let text = e.to_string();
        assert!(!text.is_empty());
        assert!(!text.contains(PASSWORD));
    }
    assert!(Error::NewerFormat { format: 9 }.to_string().contains('9'));
}

/// The associated data, not only the checksum: flip every bit of the header **and recompute the checksum**, then try
/// the password path and the device path. Nothing may open, and each failure is one of the expected classes.
#[test]
fn every_header_bit_flipped_with_a_recomputed_checksum_never_opens() {
    let (bytes, d1, _) = sample();
    let n = header_len(&bytes);
    let allowed = |e: Error| {
        matches!(
            e,
            Error::Damaged
                | Error::WrongPassword
                | Error::WrongDeviceKey
                | Error::NotAVault
                | Error::NewerFormat { .. }
                | Error::ParamsOutOfRange
        )
    };
    let mut wrong_password = 0;
    for i in 0..n {
        for bit in 0..8 {
            let mut b = bytes.clone();
            b[i] ^= 1 << bit;
            // Recompute the CRC wherever the (possibly edited) header_len points, when it points inside the file.
            let m = header_len(&b);
            if (12..=4096).contains(&m) && b.len() >= m + 4 {
                fix_crc(&mut b);
            }
            let e = class(vf::open(&b, PASSWORD));
            assert!(allowed(e), "byte {i} bit {bit}: {e:?}");
            if e == Error::WrongPassword {
                wrong_password += 1;
            }
            let e = class(vf::open_with_device_key(&b, &d1));
            assert!(allowed(e), "byte {i} bit {bit} (device): {e:?}");
        }
    }
    // Slot-bound fields (ids, KDF parameters, salt, nonce, wrapped key) report "wrong password", as documented.
    assert!(wrong_password > 0);
}

/// Parameters read back from a file never pass the floor check, even in this test build (only values made by the
/// test-only constructor do). The same check without the test hooks lives in `floor-check`.
#[test]
fn params_read_from_a_file_are_refused_for_writing() {
    let mut rng = SeqRng(10);
    let (bytes, mut v) = vf::create(PASSWORD, small(), &mut rng).expect("create");
    let weak = vf::peek(&bytes).expect("peek").kdf;
    assert_eq!(
        vf::create(PASSWORD, weak, &mut rng).err_class(),
        Error::ParamsNotAllowed
    );
    let own = v.info().kdf;
    assert_eq!(
        v.rekey("new password", own, PAYLOAD, &mut rng).err_class(),
        Error::ParamsNotAllowed
    );
    assert!(!weak.calibrated(std::time::Duration::ZERO).below_floor());
}

#[test]
fn a_large_file_of_another_kind_is_not_a_vault() {
    let mut other = vec![0u8; MAX_FILE_LEN + 1];
    other[..4].copy_from_slice(b"PK\x03\x04");
    assert_eq!(class(vf::open(&other, PASSWORD)), Error::NotAVault);
}
