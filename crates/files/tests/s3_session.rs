//! An S3 connection as the app opens it ([`Files::start_s3_sign_in`]): what the UI is told, what is sent when, and what
//! ends a connection that worked. Loopback mock only.

#[path = "../../s3/tests/mock/mod.rs"]
mod s3_mock;
mod s3_open;

use myxterm_files::ftp_signin::{FtpPassword, Remember};
use myxterm_files::{Event, S3Stop};
use myxterm_s3::{BucketName, CertPin, Prefix};
use myxterm_vault::{Credential, Kind, Secret};
use s3_mock::*;
use s3_open::*;
use std::time::Duration;

fn tls() -> (Mock, tokio::sync::oneshot::Sender<()>, [u8; 32]) {
    let (cert, key) = self_signed(&["localhost"]);
    let fp: [u8; 32] = <sha2::Sha256 as sha2::Digest>::digest(cert.as_ref()).into();
    let (m, stop) = server(Opts {
        tls: Some(server_config(cert, key)),
        ..Opts::default()
    });
    (m, stop, fp)
}

fn stopped(o: &Open) -> S3Stop {
    match o.next() {
        Event::S3Stopped(s) => {
            assert!(!format!("{s:?} {}", s.reason()).contains(SECRET));
            // Nothing runs on the handle any more.
            assert!(o.rx.recv_timeout(Duration::from_secs(5)).is_err());
            s
        }
        e => panic!("expected S3Stopped, got {e:?}"),
    }
}

/// A credential of the store for the mock's key.
fn stored(v: &Store, secret: &str, change: impl FnOnce(&mut Credential)) -> FtpPassword {
    let mut c = Credential::new("ops", Kind::Password);
    c.username = Some(ID.into());
    c.hosts = vec!["127.0.0.1".into()];
    c.allow_unencrypted = true;
    change(&mut c);
    let secret = Secret::from_slice(secret.as_bytes());
    FtpPassword::Stored {
        credential: v.lock().unwrap().add(c, &secret).unwrap(),
        confirmed: false,
    }
}

fn id_of(p: &FtpPassword) -> String {
    match p {
        FtpPassword::Stored { credential, .. } => credential.clone(),
        FtpPassword::Typed { .. } => panic!("typed"),
    }
}

/// An untrusted certificate stops before a key ID or a signature is sent; so does another one than the pinned.
#[test]
fn a_certificate_is_judged_before_anything_is_signed() {
    let (m, _stop, fp) = tls();
    let o = Open::start(login(m.config(), vault()));
    match stopped(&o) {
        S3Stop::Untrusted { host, info } => {
            assert_eq!((host.as_str(), info.sha256), ("localhost", fp));
        }
        s => panic!("{s:?}"),
    }
    let mut c = m.config();
    c.pinned_cert = Some(CertPin([7; 32]));
    match stopped(&Open::start(login(c, vault()))) {
        S3Stop::CertificateChanged {
            port,
            pinned,
            presented,
            ..
        } => assert_eq!(
            (port, pinned, presented.sha256),
            (m.addr.port(), [7; 32], fp)
        ),
        s => panic!("{s:?}"),
    }
    assert!(m.ops().is_empty(), "{:?}", m.ops());

    let mut c = m.config();
    c.pinned_cert = Some(CertPin(fp));
    let o = Open::start(login(c, vault()));
    assert!(!o.signed_in().unencrypted_credential);
    assert!(matches!(o.next(), Event::Ready { .. }));
    assert_eq!(m.ops(), ["ListObjectsV2"], "one cheap request");
}

#[test]
fn a_start_folder_is_home() {
    let (m, _stop) = server(Opts::default());
    let mut l = login(m.config(), vault());
    l.folder = Prefix::new("backups/ü").unwrap();
    assert_eq!(Open::start(l).ready(), "/bucket/backups/ü");
    // Without a bucket the buckets are home.
    let mut l = login(m.config(), vault());
    l.bucket = None;
    assert_eq!(Open::start(l).ready(), "/");
    assert_eq!(m.last("ListBuckets").body, b"");
}

#[test]
fn a_key_the_server_refuses_is_told_apart_from_other_failures() {
    let (m, _stop) = server(Opts::default());
    let mut l = login(m.config(), vault());
    l.password = typed("wrong-canary", None);
    match stopped(&Open::start(l)) {
        S3Stop::Refused { reason, stored } => {
            assert!(!reason.contains("wrong-canary"), "{reason}");
            assert_eq!(stored, None);
        }
        s => panic!("{s:?}"),
    }
    // A missing bucket, and another region: the key is fine.
    let mut l = login(m.config(), vault());
    l.bucket = Some(BucketName::new("missing").unwrap());
    assert!(matches!(stopped(&Open::start(l)), S3Stop::Failed { .. }));
    let (other, _stop) = server(Opts {
        region: "eu-west-1",
        ..Opts::default()
    });
    let v = vault();
    let password = stored(&v, SECRET, |_| {});
    let id = id_of(&password);
    let mut l = login(other.config(), v.clone());
    l.password = password;
    // Told which region it is, the client signs for that one.
    Open::start(l).ready();
    let mut l = login(other.config(), v.clone());
    l.password = FtpPassword::Stored {
        credential: id.clone(),
        confirmed: false,
    };
    let no = error_xml("AuthorizationHeaderMalformed", "another region");
    other.fail_n("ListObjectsV2", 0, 9, What::Reply(400, vec![], no));
    let s = stopped(&Open::start(l));
    assert!(matches!(s, S3Stop::Failed { .. }), "{s:?}");
    assert!(!v.lock().unwrap().is_rejected(&id));
    // A key that may not list the buckets, and no bucket given.
    let mut l = login(m.config(), vault());
    l.bucket = None;
    let no = What::Reply(403, vec![], error_xml("AccessDenied", "no"));
    m.fail("ListBuckets", no);
    let s = stopped(&Open::start(l));
    assert!(matches!(s, S3Stop::BucketNeeded { .. }), "{s:?}");
}

/// Refused once, a stored key is marked and not sent again.
#[test]
fn a_refused_stored_key_is_not_used_again() {
    let (m, _stop) = server(Opts::default());
    let v = vault();
    let password = stored(&v, "changed-since", |_| {});
    let id = id_of(&password);
    let again = FtpPassword::Stored {
        credential: id.clone(),
        confirmed: false,
    };
    let mut l = login(m.config(), v.clone());
    l.password = password;
    match stopped(&Open::start(l)) {
        S3Stop::Refused { stored, .. } => assert_eq!(stored, Some(id.clone())),
        s => panic!("{s:?}"),
    }
    assert!(v.lock().unwrap().is_rejected(&id));
    let asked = m.ops().len();
    let mut l = login(m.config(), v);
    l.password = again;
    let s = stopped(&Open::start(l));
    assert!(matches!(s, S3Stop::Vault { .. }), "{s:?}");
    assert_eq!(m.ops().len(), asked);
}

/// The vault's rules, each before anything is sent: ask first, the right host, plain http only where the credential
/// says so, and never on PROD.
#[test]
fn a_stored_key_is_used_only_where_it_may_be() {
    let (m, _stop) = server(Opts::default());
    let refused = |change: fn(&mut Credential), prod: bool| {
        let v = vault();
        let mut l = login(m.config(), v.clone());
        l.password = stored(&v, SECRET, change);
        l.prod = prod;
        let s = stopped(&Open::start(l));
        assert!(matches!(s, S3Stop::Vault { .. }), "{s:?}");
        assert!(m.ops().is_empty(), "{:?}", m.ops());
    };
    refused(|c| c.require_presence = true, false);
    refused(|c| c.hosts = vec!["other.example".into()], false);
    refused(|c| c.allow_unencrypted = false, false);
    refused(|_| {}, true);

    let v = vault();
    let mut l = login(m.config(), v.clone());
    // The credential's own name wins.
    l.user = "SOMEBODYELSE0000".into();
    let id = id_of(&stored(&v, SECRET, |c| c.require_presence = true));
    l.password = FtpPassword::Stored {
        credential: id,
        confirmed: true,
    };
    let o = Open::start(l);
    let s = o.signed_in();
    assert!(s.unencrypted_credential);
    assert_eq!(s.user, ID);
}

#[test]
fn a_typed_key_is_remembered_only_once_it_works_and_only_as_ticked() {
    let (m, _stop) = server(Opts::default());
    let run = |secret: &str, allow_unencrypted: bool, prod: bool| {
        let v = vault();
        let mut l = login(m.config(), v.clone());
        let remember = Remember {
            session: "s1".into(),
            allow_unencrypted,
        };
        l.password = typed(secret, Some(remember));
        l.prod = prod;
        let o = Open::start(l);
        let e = o.next();
        let kept = v.lock().unwrap().list().len();
        (e, kept)
    };
    let (e, kept) = run("wrong", true, false);
    assert!(matches!(e, Event::S3Stopped(S3Stop::Refused { .. })));
    assert_eq!(kept, 0);
    for (allow, prod, stored) in [(true, false, 1), (false, false, 0), (true, true, 0)] {
        let (e, kept) = run(SECRET, allow, prod);
        let Event::S3SignedIn(s) = e else {
            panic!("{e:?}")
        };
        let answer = s.remembered.expect("ticked");
        assert_eq!((answer.is_ok(), kept), (stored == 1, stored), "{answer:?}");
        if !allow {
            assert!(answer.unwrap_err().starts_with("plain http"));
        }
    }
}

/// Temporary keys work and are not stored: they would be useless tomorrow.
#[test]
fn a_session_token_is_used_and_forgotten() {
    let (m, _stop) = server(Opts {
        token: true,
        ..Opts::default()
    });
    let v = vault();
    let mut l = login(m.config(), v.clone());
    l.token = Some(Secret::from_slice(TOKEN.as_bytes()));
    let remember = Remember {
        session: "s1".into(),
        allow_unencrypted: true,
    };
    l.password = typed(SECRET, Some(remember));
    let o = Open::start(l);
    let why = o.signed_in().remembered.unwrap().unwrap_err();
    assert!(why.contains("temporary"), "{why}");
    assert!(v.lock().unwrap().list().is_empty());
    assert!(matches!(o.next(), Event::Ready { .. }));

    // They run out in the middle of the work: over, and nothing is signed with them again.
    let gone = What::Reply(400, vec![], error_xml("ExpiredToken", "expired"));
    m.fail_n("ListObjectsV2", 0, 9, gone);
    o.files.list("/bucket", 1);
    assert!(matches!(o.next(), Event::Error { .. }));
    let Event::Unavailable { reason } = o.next() else {
        panic!("expected Unavailable")
    };
    assert!(reason.contains("didn't accept the access key"), "{reason}");
    let asked = m.ops().len();
    o.files.list("/bucket", 2);
    let s = stopped(&o);
    assert!(matches!(s, S3Stop::Refused { stored: None, .. }), "{s:?}");
    assert_eq!(m.ops().len(), asked);
}

/// A key that is withdrawn while it is in use is marked as well.
#[test]
fn a_stored_key_withdrawn_later_is_marked_rejected() {
    let (m, _stop) = server(Opts::default());
    let v = vault();
    let mut l = login(m.config(), v.clone());
    l.password = stored(&v, SECRET, |_| {});
    let id = id_of(&l.password);
    let o = Open::start(l);
    o.ready();
    let gone = What::Reply(403, vec![], error_xml("InvalidAccessKeyId", "gone"));
    m.put("f", b"data");
    m.fail("GetObject", gone);
    o.files.download("/bucket/f", temp());
    assert!(matches!(o.next(), Event::Unavailable { .. }));
    assert!(matches!(o.next(), Event::TransferFailed { .. }));
    match stopped(&o) {
        S3Stop::Refused { stored, .. } => assert_eq!(stored, Some(id.clone())),
        s => panic!("{s:?}"),
    }
    assert!(v.lock().unwrap().is_rejected(&id));
}

/// Closing the tab ends a sign-in that gets no answer, and a rename that is under way on the server.
#[test]
fn dropping_the_handle_stops_what_is_under_way() {
    let (m, _stop) = server(Opts::default());
    m.fail("ListObjectsV2", What::Silence);
    let o = Open::start(login(m.config(), vault()));
    while m.ops().is_empty() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let Open { files, rx, .. } = o;
    drop(files);
    let ended = std::time::Instant::now();
    assert!(rx.recv_timeout(Duration::from_secs(20)).is_err());
    assert!(ended.elapsed() < Duration::from_secs(3));

    let o = Open::start(login(m.config(), vault()));
    o.ready();
    m.put("a", b"data");
    m.fail("CopyObject", What::Silence);
    let (from, to) = ("a".into(), "b".into());
    o.files
        .operate("/bucket", myxterm_files::Op::Rename { from, to }, 1);
    while m.count("CopyObject") == 0 {
        std::thread::sleep(Duration::from_millis(5));
    }
    let Open { files, rx, .. } = o;
    drop(files);
    let ended = std::time::Instant::now();
    while rx.recv_timeout(Duration::from_secs(20)).is_ok() {}
    assert!(ended.elapsed() < Duration::from_secs(3));
    assert!(m.get("a").is_some());
}

/// Nobody asked about plain http: the key isn't even taken out of the vault.
#[test]
fn plain_http_needs_a_yes() {
    let (m, _stop) = server(Opts::default());
    let mut l = login(m.config(), vault());
    l.plain_http_confirmed = false;
    let o = Open::start(l);
    let stop = stopped(&o);
    assert!(matches!(stop, S3Stop::PlainHttp), "{stop:?}");
    assert!(stop.reason().contains("nothing was sent"));
    assert_eq!(m.st().conns, 0);
}

/// The session says one region and the bucket is in another: what is really used is told, per bucket.
#[test]
fn the_real_region_is_told() {
    let (m, _stop) = server(Opts {
        region: "eu-west-3",
        ..Opts::default()
    });
    (m.st().buckets).insert("other".into(), Default::default());
    let o = Open::start(login(m.config(), vault()));
    assert_eq!(o.signed_in().region, "eu-west-3");
    assert!(matches!(o.next(), Event::Ready { .. }));
    o.list("/bucket");
    o.files.list("/other", 2);
    match o.next() {
        Event::S3Region { bucket, region } => {
            assert_eq!((bucket.as_str(), region.as_str()), ("other", "eu-west-3"));
        }
        e => panic!("{e:?}"),
    }
    o.listing();
    o.list("/other");
}
