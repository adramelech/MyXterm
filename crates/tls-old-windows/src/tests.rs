use super::*;
use rustls::pki_types::{PrivatePkcs8KeyDer, ServerName};
use rustls::{
    ClientConfig, ClientConnection, ContentType, ProtocolVersion, RootCertStore, ServerConfig,
    ServerConnection,
};
use std::io::{Read, Write};
use std::sync::Arc;

const TEXT: &[u8] = b"MyXterm to an old Windows server!";
const SEQ: u64 = 7;
/// Made with Python's `hmac` and `openssl enc -aes-128-cbc -nopad`: MAC key 00..1f, key 40..4f, IV 80..8f, record 7 of
/// application data in TLS 1.2. The second has 32 bytes more padding, which a server may add.
const SEALED: &str = "e279d8de46ccdc0f8beaf5951f7c6f8f29d5de326a946adfb04d47665dacca3258ca8cf1b13ac3fd1d69c2f3dd1cc6c3\
                      20ff7f15e8c9e63d47be41e13ac232f1f8320f8c6ea068b33b5fde0f0c489337";
const PADDED: &str = "e279d8de46ccdc0f8beaf5951f7c6f8f29d5de326a946adfb04d47665dacca3258ca8cf1b13ac3fd1d69c2f3dd1cc6c3\
                      20ff7f15e8c9e63d47be41e13ac232f178da45452df079fd87595578e74d2d62c9834b3a08f0bba7fc4e3a441c93324d\
                      0d122e2c199c96329a961b85e5a65642";

fn bytes<const N: usize>(from: u8) -> [u8; N] {
    std::array::from_fn(|i| from + i as u8)
}

fn hex(s: &str) -> Vec<u8> {
    let digit = |b: u8| (b as char).to_digit(16).expect("hex") as u8;
    s.as_bytes()
        .chunks(2)
        .map(|p| digit(p[0]) << 4 | digit(p[1]))
        .collect()
}

fn ctx(way: Way) -> Ctx {
    Ctx::new(&bytes::<MAC>(0), &bytes::<KEY>(0x40), way).expect("a context")
}

fn ad() -> [u8; AD] {
    ad_of(make_tls12_aad(
        SEQ,
        ContentType::ApplicationData,
        ProtocolVersion::TLSv1_2,
        TEXT.len(),
    ))
}

/// A record as it comes from the wire: the IV in front.
fn open(d: &mut Decrypter, sealed: &[u8], seq: u64) -> Result<Vec<u8>, Error> {
    let mut wire = [&bytes::<BLOCK>(0x80), sealed].concat();
    let msg = InboundOpaqueMessage::new(
        ContentType::ApplicationData,
        ProtocolVersion::TLSv1_2,
        &mut wire,
    );
    d.decrypt(msg, seq).map(|m| m.payload.to_vec())
}

#[test]
fn records_are_what_other_software_makes_of_them() {
    let mut buf = vec![0; sealed_len(TEXT.len())];
    buf[..TEXT.len()].copy_from_slice(TEXT);
    ctx(Way::Seal)
        .seal(&bytes(0x80), &ad(), &mut buf, TEXT.len())
        .expect("sealed");
    assert_eq!(buf, hex(SEALED));
    for sealed in [SEALED, PADDED] {
        let mut d = Decrypter(Some(ctx(Way::Open)));
        assert_eq!(open(&mut d, &hex(sealed), SEQ).as_deref(), Ok(TEXT));
    }
}

/// The keys lie in the PRF's output as RFC 5246 §6.3 orders them, and are cut out of it as rustls does it
/// (`tls12::ConnectionSecrets::make_key_block`): "key" twice, then "fixed IV" twice, the client's first. The record is
/// the one that Python and openssl made, so a MAC key taken for the AES key shows.
#[test]
fn the_key_block_is_cut_as_the_rfc_says() {
    let mut block = [0xEE; 96];
    block[..32].copy_from_slice(&bytes::<32>(0)); // client_write_MAC_key
    block[64..80].copy_from_slice(&bytes::<16>(0x40)); // client_write_key
    let shape = Cbc.key_block_shape();
    assert_eq!((shape.explicit_nonce_len, shape.enc_key_len), (0, 32));
    let (keys, ivs) = block.split_at(2 * shape.enc_key_len);
    assert_eq!(ivs.len(), 2 * shape.fixed_iv_len);
    let key = || AeadKey::from(<[u8; 32]>::try_from(&keys[..shape.enc_key_len]).expect("32"));
    let iv = &ivs[..shape.fixed_iv_len];

    let mut wire = [&bytes::<BLOCK>(0x80)[..], &hex(SEALED)].concat();
    let msg = InboundOpaqueMessage::new(
        ContentType::ApplicationData,
        ProtocolVersion::TLSv1_2,
        &mut wire,
    );
    let mut d = Cbc.decrypter(key(), iv);
    assert_eq!(d.decrypt(msg, SEQ).expect("opened").payload, TEXT);

    // Our own record, whose IV is random, is read with the keys by name.
    let mut e = Cbc.encrypter(key(), iv, &[]);
    let sent = e.encrypt(plain(TEXT), SEQ).expect("sealed");
    let mut wire = sent.payload.as_ref().to_vec();
    assert_eq!(wire.len(), e.encrypted_payload_len(TEXT.len()));
    let (iv, sealed) = wire.split_at_mut(BLOCK);
    let iv: [u8; BLOCK] = (&*iv).try_into().expect("16");
    assert_eq!(ctx(Way::Open).open(&iv, &ad(), sealed), Some(TEXT.len()));
}

fn plain(text: &[u8]) -> OutboundPlainMessage<'_> {
    OutboundPlainMessage {
        typ: ContentType::ApplicationData,
        version: ProtocolVersion::TLSv1_2,
        payload: text.into(),
    }
}

#[test]
fn empty_and_too_long_records() {
    let there_and_back = |text: &[u8]| {
        let sent = Encrypter(Some(ctx(Way::Seal))).encrypt(plain(text), SEQ);
        let mut wire = sent.expect("sealed").payload.as_ref().to_vec();
        let msg = InboundOpaqueMessage::new(
            ContentType::ApplicationData,
            ProtocolVersion::TLSv1_2,
            &mut wire,
        );
        let mut d = Decrypter(Some(ctx(Way::Open)));
        d.decrypt(msg, SEQ).map(|m| m.payload.to_vec())
    };
    // OpenSSL and old Windows send empty records in front of others.
    assert_eq!(there_and_back(&[]), Ok(Vec::new()));
    assert_eq!(there_and_back(&[5; MAX_PLAIN]), Ok(vec![5; MAX_PLAIN]));
    let long = there_and_back(&[5; MAX_PLAIN + 1]);
    assert_eq!(long, Err(Error::PeerSentOversizedRecord));
    // Without keys nothing goes out or comes in.
    assert!(Encrypter(None).encrypt(plain(TEXT), SEQ).is_err());
    assert!(open(&mut Decrypter(None), &hex(SEALED), SEQ).is_err());
}

/// The library is linked once: another version than aws-lc-rs's would come as a second copy.
#[test]
fn one_copy_of_the_library() {
    for lock in [
        include_str!("../../../Cargo.lock"),
        include_str!("../../../engines/rdp-engine/Cargo.lock"),
    ] {
        assert_eq!(lock.matches("name = \"aws-lc-sys\"\n").count(), 1);
    }
}

#[test]
fn every_broken_record_is_the_same_error() {
    let mut d = Decrypter(Some(ctx(Way::Open)));
    let good = hex(PADDED);
    // Each byte: text, MAC, padding and its length.
    for i in 0..good.len() {
        for bit in [0x01, 0x80] {
            let mut bad = good.clone();
            bad[i] ^= bit;
            assert_eq!(open(&mut d, &bad, SEQ), Err(Error::DecryptError), "{i}");
        }
    }
    // Any other length, whole blocks or not, and nothing at all.
    for len in 0..good.len() {
        assert_eq!(
            open(&mut d, &good[..len], SEQ),
            Err(Error::DecryptError),
            "{len}"
        );
    }
    // Sent again, or in another order.
    assert_eq!(open(&mut d, &good, SEQ + 1), Err(Error::DecryptError));
    // Shorter than the IV.
    let mut tiny = [0; 5];
    let msg = InboundOpaqueMessage::new(
        ContentType::ApplicationData,
        ProtocolVersion::TLSv1_2,
        &mut tiny,
    );
    assert!(d.decrypt(msg, 0).is_err());
    // None of that broke the keys.
    assert_eq!(open(&mut d, &good, SEQ).as_deref(), Ok(TEXT));
}

#[test]
fn keys_of_another_length_are_refused() {
    assert!(Ctx::new(&[0; 31], &[0; KEY], Way::Open).is_none());
    assert!(Ctx::new(&[0; MAC], &[0; 32], Way::Open).is_none());
    let buf = &mut [0; 64][..];
    assert!(ctx(Way::Seal).seal(&[0; 16], &ad(), buf, 40).is_none());
    // A context for one direction does nothing in the other.
    assert!(ctx(Way::Open).seal(&[0; 16], &ad(), buf, 20).is_none());
    assert!(ctx(Way::Seal).open(&[0; 16], &ad(), buf).is_none());
}

#[test]
fn it_is_one_suite_more_and_the_last_choice() {
    let (usual, ours) = (rustls::crypto::aws_lc_rs::default_provider(), provider());
    let names = |p: &CryptoProvider| -> Vec<CipherSuite> {
        p.cipher_suites.iter().map(|s| s.suite()).collect()
    };
    let (usual, ours) = (names(&usual), names(&ours));
    assert_eq!(ours.split_last(), Some((&OURS, &usual[..])));
}

const OURS: CipherSuite = CipherSuite::TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA256;

/// A server with an RSA certificate that has only `suites`, and a client with `client`.
fn pair(suites: &[CipherSuite], client: CryptoProvider) -> (ClientConnection, ServerConnection) {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_RSA_SHA256).expect("key");
    let cert = rcgen::CertificateParams::new(vec!["old.example".into()])
        .and_then(|p| p.self_signed(&key))
        .expect("certificate");
    let mut roots = RootCertStore::empty();
    roots.add(cert.der().clone()).expect("root");
    let mut server = provider();
    server.cipher_suites.retain(|s| suites.contains(&s.suite()));
    let server = ServerConfig::builder_with_provider(Arc::new(server))
        .with_protocol_versions(&[&rustls::version::TLS12])
        .expect("versions")
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .expect("server");
    let client = ClientConfig::builder_with_provider(Arc::new(client))
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = ServerName::try_from("old.example").expect("name");
    (
        ClientConnection::new(Arc::new(client), name).expect("client"),
        ServerConnection::new(Arc::new(server)).expect("server"),
    )
}

/// What one side has to send goes to the other.
fn pass(c: &mut ClientConnection, s: &mut ServerConnection) -> Result<(), Error> {
    while c.wants_write() || s.wants_write() {
        let mut wire = Vec::new();
        while c.wants_write() {
            c.write_tls(&mut wire).expect("memory");
        }
        let mut rest = &wire[..];
        while !rest.is_empty() {
            s.read_tls(&mut rest).expect("memory");
            s.process_new_packets()?;
        }
        wire.clear();
        while s.wants_write() {
            s.write_tls(&mut wire).expect("memory");
        }
        let mut rest = &wire[..];
        while !rest.is_empty() {
            c.read_tls(&mut rest).expect("memory");
            c.process_new_packets()?;
        }
    }
    Ok(())
}

#[test]
fn a_server_that_has_nothing_else_is_reached() {
    let (mut c, mut s) = pair(&[OURS], provider());
    pass(&mut c, &mut s).expect("handshake");
    assert_eq!(c.negotiated_cipher_suite().map(|s| s.suite()), Some(OURS));
    assert!(is_old(c.negotiated_cipher_suite()));
    // Every length around a block, and the longest record.
    for n in (1..=65).chain([MAX_PLAIN - 1, MAX_PLAIN, MAX_PLAIN + 1]) {
        let text: Vec<u8> = (0..n).map(|i| i as u8).collect();
        c.writer().write_all(&text).expect("written");
        s.writer().write_all(&text).expect("written");
        pass(&mut c, &mut s).expect("passed");
        let mut got = vec![0; n];
        s.reader().read_exact(&mut got).expect("read");
        assert_eq!(got, text, "to the server, {n}");
        got.fill(0);
        c.reader().read_exact(&mut got).expect("read");
        assert_eq!(got, text, "to the client, {n}");
    }
    // Without it: what users of 1.0.1 saw.
    let usual = rustls::crypto::aws_lc_rs::default_provider();
    let (mut c, mut s) = pair(&[OURS], usual);
    assert!(pass(&mut c, &mut s).is_err());
}

#[test]
fn a_server_that_has_a_better_one_takes_that() {
    let gcm = CipherSuite::TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256;
    let (mut c, mut s) = pair(&[OURS, gcm], provider());
    pass(&mut c, &mut s).expect("handshake");
    assert_eq!(c.negotiated_cipher_suite().map(|s| s.suite()), Some(gcm));
    assert!(!is_old(c.negotiated_cipher_suite()) && !is_old(None));
}
