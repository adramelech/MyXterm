//! Protocol tests against the in-process mock server (tests/mock). FTP_COMMANDER_R1 §6 acceptance 11-15, 25.

mod mock;

use mock::{Mock, Opts, ca_with_leaves, self_signed, server_config, server_config_with};
use myxterm_ftp::{
    CertPin, Config, Credentials, EntryKind, Error, ListSource, Modified, Password, Security,
    Session, Trust, sha256_fingerprint,
};
use std::time::Duration;

const CANARY: &str = "CANARY-7f3a-secret";

fn config(mock: &Mock, security: Security) -> Config {
    let mut c = Config::new(mock.addr.ip().to_string(), security);
    c.port = mock.addr.port();
    c.connect_timeout = Duration::from_secs(5);
    c.reply_timeout = Duration::from_secs(5);
    c.data_timeout = Duration::from_secs(5);
    c
}

fn tls_config(mock: &Mock, trust: Trust, pin: Option<CertPin>) -> Config {
    let mut c = config(mock, Security::ExplicitTls);
    c.host = "localhost".into();
    c.trust = trust;
    c.pinned_cert = pin;
    c
}

fn user(pass: &str) -> Credentials {
    Credentials::User {
        user: "tester".into(),
        password: Password::from_slice(pass.as_bytes()),
        account: None,
    }
}

/// Deterministic pseudo-random bytes (no RNG dependency).
fn bytes(n: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

async fn round_trip(s: &mut Session, mock: &Mock, path: &[u8], data: &[u8]) {
    let t = s.stor(path, &mut &data[..]).await.unwrap();
    assert_eq!(t.bytes, data.len() as u64);
    assert_eq!(
        mock.file(path).as_deref(),
        Some(data),
        "server has the uploaded bytes"
    );
    let mut back = Vec::new();
    let t = s.retr(path, &mut back).await.unwrap();
    assert_eq!(t.bytes, data.len() as u64);
    assert_eq!(back, data, "downloaded bytes equal");
}

#[tokio::test]
async fn plain_login_mlsd_and_operations() {
    let mock = Mock::start(Opts::default()).await;
    mock.add_dir(b"/pub");
    mock.add_file(b"/pub/readme.txt", b"hello");
    mock.add_dir(b"/pub/-R");
    let mut s = Session::connect(&config(&mock, Security::Unencrypted), &user("pw-for-tests"))
        .await
        .unwrap();
    assert!(!s.is_encrypted());
    assert!(s.features().mlsd && s.features().utf8);
    assert_eq!(s.encoding(), myxterm_ftp::Encoding::Utf8);
    assert_eq!(s.pwd().await.unwrap(), b"/");

    let l = s.list(b"/pub").await.unwrap();
    assert_eq!(l.source, ListSource::Mlsd);
    assert!(l.exact_times());
    let names: Vec<_> = l
        .entries
        .iter()
        .map(|e| (e.name.display().to_string(), e.kind))
        .collect();
    assert!(names.contains(&("readme.txt".into(), EntryKind::File)));
    assert!(names.contains(&("-R".into(), EntryKind::Dir)));
    let readme = l
        .entries
        .iter()
        .find(|e| e.name.raw() == b"readme.txt")
        .unwrap();
    assert_eq!(readme.size, Some(5));
    assert!(matches!(readme.modified, Some(Modified::Exact(_))));

    round_trip(&mut s, &mock, b"/pub/one-mib.bin", &bytes(1 << 20, 7)).await;
    round_trip(&mut s, &mock, b"/pub/empty.bin", b"").await;
    round_trip(&mut s, &mock, b"/pub/one.bin", b"x").await;

    assert_eq!(s.size(b"/pub/readme.txt").await.unwrap(), 5);
    assert_eq!(
        s.mdtm(b"/pub/readme.txt").await.unwrap().unix_secs,
        1_706_745_599
    );
    let e = s.mlst(b"/pub/readme.txt").await.unwrap();
    assert_eq!((e.name.raw(), e.size), (&b"readme.txt"[..], Some(5)));

    s.mkd(b"/pub/new").await.unwrap();
    s.rename(b"/pub/readme.txt", b"/pub/new/readme.txt")
        .await
        .unwrap();
    assert!(mock.file(b"/pub/new/readme.txt").is_some());
    s.dele(b"/pub/new/readme.txt").await.unwrap();
    s.rmd(b"/pub/new").await.unwrap();
    s.cwd(b"/pub").await.unwrap();

    // A server refusal is an error but leaves the session usable.
    let e = s.size(b"/nope").await.unwrap_err();
    assert!(matches!(e, Error::Rejected { verb: "SIZE", .. }), "{e}");
    assert!(matches!(
        s.list(b"relative").await,
        Err(Error::RelativePath)
    ));
    s.list(b"/pub").await.unwrap();
    s.quit().await;

    let log = mock.log();
    assert!(log.iter().any(|l| l == "TYPE I"), "binary mode");
    assert!(
        !log.iter().any(|l| l.starts_with("LIST")),
        "MLSD server: LIST never used"
    );
    assert!(log.iter().any(|l| l == "MLSD /pub"));
    assert!(log.iter().any(|l| l == "PASS pw-for-tests"));
    assert!(
        !log.iter()
            .any(|l| l.starts_with("CCC") || l.starts_with("NOOP") || l.starts_with("PORT"))
    );
}

/// B2: no MLSD → `CWD <abs>` then bare `LIST`; folders named like options are entered, not passed to LIST.
#[tokio::test]
async fn list_fallback_never_passes_a_path_to_list() {
    let mock = Mock::start(Opts {
        feat: vec!["SIZE"],
        ..Opts::default()
    })
    .await;
    for d in [&b"/-R"[..], b"/-la", b"/ leading space"] {
        mock.add_dir(d);
        mock.add_file(&[d, b"/inside.txt"].concat(), b"abc");
    }
    let mut s = Session::connect(&config(&mock, Security::Unencrypted), &user("pw-for-tests"))
        .await
        .unwrap();
    assert!(!s.features().mlsd);
    for d in [&b"/-R"[..], b"/-la", b"/ leading space"] {
        let l = s.list(d).await.unwrap();
        assert_eq!(l.source, ListSource::List);
        assert!(!l.exact_times(), "LIST times are approximate (M7)");
        assert_eq!(l.entries.len(), 1, "{:?}", l);
        assert_eq!(l.entries[0].name.raw(), b"inside.txt");
        assert_eq!(l.entries[0].size, Some(3));
        assert!(matches!(
            l.entries[0].modified,
            Some(Modified::Approximate(_))
        ));
    }
    let log = mock.log();
    for l in &log {
        if l.starts_with("LIST") {
            assert_eq!(l, "LIST", "LIST must never carry an argument");
        }
    }
    assert!(log.iter().any(|l| l == "CWD /-R"));
    assert!(log.iter().any(|l| l == "CWD / leading space"));
    assert!(!log.iter().any(|l| l.starts_with("MLSD")));
    assert!(
        !log.iter().any(|l| l.starts_with("OPTS UTF8")),
        "no UTF8 in FEAT: raw names"
    );
}

/// B3: a PASV reply naming another address is ignored; the data connection goes to the control peer.
#[tokio::test]
async fn pasv_reported_address_is_ignored() {
    let mock = Mock::start(Opts {
        epsv: false,
        ..Opts::default()
    })
    .await;
    mock.add_file(b"/f", b"data");
    let mut c = config(&mock, Security::Unencrypted);
    // If the client used 192.0.2.1 (TEST-NET-1) the connect would time out.
    c.connect_timeout = Duration::from_secs(2);
    let mut s = Session::connect(&c, &user("pw-for-tests")).await.unwrap();
    let mut out = Vec::new();
    s.retr(b"/f", &mut out).await.unwrap();
    s.list(b"/").await.unwrap();
    assert_eq!(out, b"data");
    assert_eq!(
        s.last_pasv_reported().unwrap().ip().octets(),
        [192, 0, 2, 1]
    );
    let peers = mock.data_peers();
    assert_eq!(peers.len(), 2);
    assert!(peers.iter().all(|p| p.ip() == mock::LOOPBACK));
    let log = mock.log();
    assert_eq!(
        log.iter().filter(|l| *l == "EPSV").count(),
        1,
        "EPSV tried once, then remembered as refused"
    );
    assert_eq!(log.iter().filter(|l| *l == "PASV").count(), 2);
}

#[tokio::test]
async fn epsv_is_tried_first() {
    let mock = Mock::start(Opts::default()).await;
    let mut s = Session::connect(&config(&mock, Security::Unencrypted), &user("pw-for-tests"))
        .await
        .unwrap();
    s.list(b"/").await.unwrap();
    s.list(b"/").await.unwrap();
    let log = mock.log();
    assert_eq!(log.iter().filter(|l| *l == "EPSV").count(), 2);
    assert!(!log.iter().any(|l| l == "PASV"));
    assert!(s.last_pasv_reported().is_none());
}

/// IPv6 control connection: EPSV only, never PASV.
#[tokio::test]
async fn ipv6_uses_epsv_only() {
    let mock = Mock::start(Opts {
        ipv6: true,
        epsv: false,
        ..Opts::default()
    })
    .await;
    let mut s = Session::connect(&config(&mock, Security::Unencrypted), &user("pw-for-tests"))
        .await
        .unwrap();
    assert!(s.peer().is_ipv6());
    let e = s.list(b"/").await.unwrap_err();
    assert!(matches!(e, Error::EpsvRequired(_)), "{e}");
    assert!(!mock.log().iter().any(|l| l == "PASV"));

    let mock = Mock::start(Opts {
        ipv6: true,
        ..Opts::default()
    })
    .await;
    mock.add_file(b"/v6", b"six");
    let mut s = Session::connect(&config(&mock, Security::Unencrypted), &user("pw-for-tests"))
        .await
        .unwrap();
    let mut out = Vec::new();
    s.retr(b"/v6", &mut out).await.unwrap();
    assert_eq!(out, b"six");
}

/// B1: names with CR, LF or NUL are refused locally; the server sees no injected command and no EPSV for them.
#[tokio::test]
async fn cr_lf_nul_names_are_refused() {
    let mock = Mock::start(Opts::default()).await;
    mock.add_file(b"/keep", b"precious");
    let mut s = Session::connect(&config(&mock, Security::Unencrypted), &user("pw-for-tests"))
        .await
        .unwrap();
    let before = mock.log().len();
    for bad in [
        &b"/a\r\nDELE /keep"[..],
        b"/a\nDELE /keep",
        b"/a\rDELE /keep",
        b"/a\0b",
    ] {
        assert!(matches!(
            s.dele(bad).await,
            Err(Error::UnsafeArgument { .. })
        ));
        assert!(matches!(
            s.stor(bad, &mut &b"x"[..]).await,
            Err(Error::UnsafeArgument { .. })
        ));
        assert!(matches!(
            s.retr(bad, &mut Vec::new()).await,
            Err(Error::UnsafeArgument { .. })
        ));
        assert!(matches!(
            s.list(bad).await,
            Err(Error::UnsafeArgument { .. })
        ));
        assert!(matches!(
            s.rename(b"/keep", bad).await,
            Err(Error::UnsafeArgument { .. })
        ));
        assert!(matches!(
            s.rename(bad, b"/x").await,
            Err(Error::UnsafeArgument { .. })
        ));
        assert!(matches!(
            s.mkd(bad).await,
            Err(Error::UnsafeArgument { .. })
        ));
    }
    assert_eq!(
        mock.log().len(),
        before,
        "nothing was sent for refused names"
    );
    assert_eq!(mock.file(b"/keep").as_deref(), Some(&b"precious"[..]));
    // Still usable.
    s.list(b"/").await.unwrap();

    // Refused user names and passwords never reach the server either.
    let mock = Mock::start(Opts::default()).await;
    let bad_user = Credentials::User {
        user: "tester\r\nDELE /x".into(),
        password: Password::from_slice(b"p"),
        account: None,
    };
    assert!(matches!(
        Session::connect(&config(&mock, Security::Unencrypted), &bad_user).await,
        Err(Error::UnsafeArgument { .. })
    ));
    assert!(
        !mock
            .log()
            .iter()
            .any(|l| l.starts_with("DELE") || l.starts_with("USER"))
    );
}

/// Raw (non-UTF-8) servers: names keep their bytes, are flagged, and 0xFF is doubled on the wire.
#[tokio::test]
async fn raw_names_and_iac_doubling() {
    let mock = Mock::start(Opts {
        feat: vec!["MLST type*;size*;modify*;", "EPSV"],
        ..Opts::default()
    })
    .await;
    mock.add_file(b"/caf\xE9", b"latin1");
    mock.add_file(b"/a\xFFb", b"iac");
    let mut s = Session::connect(&config(&mock, Security::Unencrypted), &user("pw-for-tests"))
        .await
        .unwrap();
    assert_eq!(s.encoding(), myxterm_ftp::Encoding::Raw);
    let l = s.list(b"/").await.unwrap();
    let cafe = l
        .entries
        .iter()
        .find(|e| e.name.raw() == b"caf\xE9")
        .unwrap();
    assert!(!cafe.name.is_utf8() && cafe.name.disabled_reason().is_some());
    assert_eq!(cafe.name.display(), "caf\\xE9");
    let mut out = Vec::new();
    s.retr(b"/a\xFFb", &mut out).await.unwrap();
    assert_eq!(out, b"iac");
    assert!(
        mock.raw_log().iter().any(|l| l == b"RETR /a\xFF\xFFb"),
        "IAC doubled"
    );
}

/// Bounded listings: an overlong line and garbage are counted, names that could escape the folder are rejected.
#[tokio::test]
async fn hostile_listing_lines_are_counted_not_guessed() {
    let extra = vec![
        vec![b'x'; 10_000],
        b"type=file;size=1; ../../etc/passwd".to_vec(),
        b"type=file;size=1; a/b".to_vec(),
        b"type=cdir; /".to_vec(),
        b"total garbage".to_vec(),
        b"type=file;size=2; after-the-junk".to_vec(),
    ];
    let mock = Mock::start(Opts {
        extra_listing_lines: extra,
        ..Opts::default()
    })
    .await;
    let mut s = Session::connect(&config(&mock, Security::Unencrypted), &user("pw-for-tests"))
        .await
        .unwrap();
    let l = s.list(b"/").await.unwrap();
    assert_eq!(l.unrecognised, 2, "overlong line + garbage");
    assert_eq!(l.rejected_names, 2);
    assert!(!l.truncated);
    assert_eq!(l.entries.len(), 1);
    assert_eq!(l.entries[0].name.raw(), b"after-the-junk");
}

/// m1/m2: the password never shows up in errors or Debug output, even when the server echoes it.
#[tokio::test]
async fn passwords_are_redacted_and_anonymous_is_fixed() {
    let mock = Mock::start(Opts {
        echo_password: true,
        ..Opts::default()
    })
    .await;
    let creds = user(CANARY);
    let cfg = config(&mock, Security::Unencrypted);
    let e = Session::connect(&cfg, &creds).await.unwrap_err();
    assert!(matches!(e, Error::LoginFailed(_)), "{e}");
    for text in [
        format!("{e}"),
        format!("{e:?}"),
        format!("{creds:?}"),
        format!("{cfg:?}"),
    ] {
        assert!(!text.contains(CANARY), "leaked: {text}");
    }
    assert!(
        format!("{e}").contains("***"),
        "echoed password was scrubbed: {e}"
    );
    assert!(
        mock.log().iter().any(|l| l == &format!("PASS {CANARY}")),
        "the server did get it"
    );

    let mock = Mock::start(Opts::default()).await;
    let s = Session::connect(
        &config(&mock, Security::Unencrypted),
        &Credentials::Anonymous,
    )
    .await
    .unwrap();
    assert!(!format!("{s:?}").contains("anonymous@"));
    let log = mock.log();
    assert!(log.iter().any(|l| l == "USER anonymous"));
    assert!(log.iter().any(|l| l == "PASS anonymous@"));
}

/// A dropped (cancelled) operation leaves the session marked broken.
#[tokio::test]
async fn interrupted_operation_poisons_the_session() {
    let mock = Mock::start(Opts::default()).await;
    let mut s = Session::connect(&config(&mock, Security::Unencrypted), &user("pw-for-tests"))
        .await
        .unwrap();
    let mut sink = Vec::new();
    let r = tokio::time::timeout(Duration::from_millis(300), s.retr(b"/slow", &mut sink)).await;
    assert!(r.is_err(), "timed out by the test");
    assert!(matches!(s.list(b"/").await, Err(Error::Poisoned)));
}

/// A download stopped on purpose (cancel, or its reader went away) leaves the login usable: the server's answer to
/// the closed data connection is read, never taken for the next command's.
#[tokio::test]
async fn a_stopped_download_keeps_the_session_in_step() {
    let mock = Mock::start(Opts::default()).await;
    mock.add_file(b"/big", &bytes(16 << 20, 3));
    let mut s = Session::connect(&config(&mock, Security::Unencrypted), &user("pw-for-tests"))
        .await
        .unwrap();
    // Told to stop while nobody reads the pipe.
    let (_rx, mut tx) = tokio::io::duplex(1024);
    let r = s.retr_until(b"/big", &mut tx, async {}).await;
    assert!(matches!(r, Err(Error::Stopped)), "{r:?}");
    assert!(s.is_usable());
    assert_eq!(s.pwd().await.unwrap(), b"/");
    // The reader went away.
    let (rx, mut tx) = tokio::io::duplex(1024);
    drop(rx);
    let r = s.retr(b"/big", &mut tx).await;
    assert!(matches!(r, Err(Error::Stopped)), "{r:?}");
    assert_eq!(s.list(b"/").await.unwrap().entries.len(), 1);
    round_trip(&mut s, &mock, b"/after", b"in step").await;
    let logins = mock.log().iter().filter(|l| l.starts_with("USER")).count();
    assert_eq!(logins, 1);
}

// ---------------------------------------------------------------- FTPS ------------------------------------------

/// B4a: AUTH TLS refused → the connection fails; no USER/PASS is sent; no plain fallback.
#[tokio::test]
async fn auth_tls_refused_never_downgrades() {
    let (cert, key) = self_signed(&["localhost"]);
    let mock = Mock::start(Opts {
        tls: Some(server_config(cert, key)),
        refuse_auth: true,
        ..Opts::default()
    })
    .await;
    let e = Session::connect(&tls_config(&mock, Trust::Platform, None), &user(CANARY))
        .await
        .unwrap_err();
    assert!(matches!(e, Error::TlsRefused(_)), "{e}");
    assert_eq!(mock.log(), ["AUTH TLS"]);

    // A server without TLS at all.
    let mock = Mock::start(Opts::default()).await;
    let e = Session::connect(&tls_config(&mock, Trust::Platform, None), &user(CANARY))
        .await
        .unwrap_err();
    assert!(matches!(e, Error::TlsRefused(_)), "{e}");
    assert_eq!(mock.log(), ["AUTH TLS"]);
}

/// Self-signed certificate, no pin: a typed error with what the card needs; nothing else is sent.
#[tokio::test]
async fn untrusted_certificate_is_described() {
    let (cert, key) = self_signed(&["localhost"]);
    let fp = sha256_fingerprint(&cert);
    let mock = Mock::start(Opts {
        tls: Some(server_config(cert, key)),
        ..Opts::default()
    })
    .await;
    let e = Session::connect(&tls_config(&mock, Trust::Platform, None), &user(CANARY))
        .await
        .unwrap_err();
    let Error::UntrustedCertificate(info) = e else {
        panic!("expected UntrustedCertificate, got {e}")
    };
    assert_eq!(info.sha256, fp);
    assert!(
        info.sans.iter().any(|s| s == "localhost"),
        "{:?}",
        info.sans
    );
    assert!(info.not_before.unwrap() < info.not_after.unwrap());
    assert!(!info.error.is_empty());
    assert_eq!(
        mock.log(),
        ["AUTH TLS"],
        "no password after a failed handshake"
    );
}

/// A TLS 1.3 ticket is good for one connection, and ProFTPD sends none with an upload: after a few uploads it refused
/// every transfer. With 1.2 any number resumes. A server that has only 1.3 still works, and is logged in to once.
#[tokio::test]
async fn many_uploads_in_a_row_all_resume_and_a_server_with_only_tls_1_3_works() {
    let only_13 = [&rustls::version::TLS13];
    for (versions, name) in [(None, "TLSv1_2"), (Some(&only_13), "TLSv1_3")] {
        let (cert, key) = self_signed(&["localhost"]);
        let pin = CertPin(sha256_fingerprint(&cert));
        let mock = Mock::start(Opts {
            tls: Some(match versions {
                None => server_config(cert, key),
                Some(v) => server_config_with(cert, key, v),
            }),
            require_reuse: true,
            ..Opts::default()
        })
        .await;
        let mut s = Session::connect(
            &tls_config(&mock, Trust::Platform, Some(pin)),
            &user("pw-for-tests"),
        )
        .await
        .unwrap();
        assert!(s.tls_version().unwrap().contains(name));
        for i in 0..20 {
            let path = format!("/f{i}");
            let data = bytes(1000, i);
            s.stor(path.as_bytes(), &mut &data[..]).await.unwrap();
        }
        s.quit().await;
        assert_eq!(mock.data_resumed(), [true; 20]);
        let logins = (mock.log().iter())
            .filter(|l| l.starts_with("USER"))
            .count();
        assert_eq!(logins, 1);
    }
}

/// QUEUE2_FTPLAB_R1 A5: servers say "not with TLS 1.2" in different ways, some by hanging up. Tried once more with
/// 1.3; a refused certificate is never tried again.
#[tokio::test]
async fn a_handshake_that_just_ends_is_tried_with_tls_1_3() {
    let (cert, key) = self_signed(&["localhost"]);
    let pin = CertPin(sha256_fingerprint(&cert));
    let mock = Mock::start(Opts {
        tls: Some(server_config(cert, key)),
        drop_first_handshake: true,
        ..Opts::default()
    })
    .await;
    let s = Session::connect(
        &tls_config(&mock, Trust::Platform, Some(pin)),
        &user("pw-for-tests"),
    )
    .await
    .unwrap();
    assert!(s.tls_version().unwrap().contains("TLSv1_3"));

    let (cert, key) = self_signed(&["localhost"]);
    let mock = Mock::start(Opts {
        tls: Some(server_config(cert, key)),
        ..Opts::default()
    })
    .await;
    let r = Session::connect(
        &tls_config(&mock, Trust::Platform, Some(pin)),
        &user("pw-for-tests"),
    )
    .await;
    assert!(matches!(r, Err(Error::CertificateChanged { .. })), "{r:?}");
    let tries = mock.log().iter().filter(|l| l.starts_with("AUTH")).count();
    assert_eq!(tries, 1);
}

/// Pinned self-signed certificate: full session over TLS, data connections resume the control session
/// (the server refuses non-resumed data connections, like vsftpd `require_ssl_reuse=YES`).
#[tokio::test]
async fn pinned_certificate_full_session_with_session_reuse() {
    let (cert, key) = self_signed(&["localhost"]);
    let pin = CertPin(sha256_fingerprint(&cert));
    let mock = Mock::start(Opts {
        tls: Some(server_config(cert, key)),
        require_reuse: true,
        ..Opts::default()
    })
    .await;
    mock.add_file(b"/existing", b"hello over tls");
    let mut s = Session::connect(
        &tls_config(&mock, Trust::Platform, Some(pin)),
        &user("pw-for-tests"),
    )
    .await
    .unwrap();
    assert!(s.is_encrypted());
    let version = s.tls_version().unwrap();
    assert!(
        version.contains("TLSv1_3") || version.contains("TLSv1_2"),
        "{version}"
    );
    let l = s.list(b"/").await.unwrap();
    assert_eq!(l.entries.len(), 1);
    round_trip(&mut s, &mock, b"/upload.bin", &bytes(1 << 20, 99)).await;
    let mut out = Vec::new();
    let t = s.retr(b"/existing", &mut out).await.unwrap();
    assert_eq!(out, b"hello over tls");
    assert_eq!(
        t.tls_clean_close,
        Some(true),
        "the mock ends downloads with close_notify"
    );
    s.quit().await;

    let resumed = mock.data_resumed();
    assert_eq!(resumed.len(), 4);
    assert!(
        resumed.iter().all(|r| *r),
        "every data connection resumed the TLS session: {resumed:?}"
    );
    let log = mock.log();
    assert_eq!(
        &log[..3],
        ["AUTH TLS", "PBSZ 0", "PROT P"],
        "protected before the password is sent"
    );
    assert!(!log.iter().any(|l| l.starts_with("CCC")));
}

/// Servers that only accept PBSZ/PROT after login get them right after it.
#[tokio::test]
async fn pbsz_after_login_when_the_server_wants_it() {
    let (cert, key) = self_signed(&["localhost"]);
    let pin = CertPin(sha256_fingerprint(&cert));
    let mock = Mock::start(Opts {
        tls: Some(server_config(cert, key)),
        pbsz_needs_login: true,
        ..Opts::default()
    })
    .await;
    let mut s = Session::connect(
        &tls_config(&mock, Trust::Platform, Some(pin)),
        &user("pw-for-tests"),
    )
    .await
    .unwrap();
    s.list(b"/").await.unwrap();
    let log = mock.log();
    let pass = log.iter().position(|l| l.starts_with("PASS")).unwrap();
    assert_eq!(&log[pass + 1..pass + 3], ["PBSZ 0", "PROT P"]);
}

/// B4b: PROT P refused → connection fails before the password is sent.
#[tokio::test]
async fn prot_p_refused_fails() {
    let (cert, key) = self_signed(&["localhost"]);
    let pin = CertPin(sha256_fingerprint(&cert));
    let mock = Mock::start(Opts {
        tls: Some(server_config(cert, key)),
        refuse_prot: true,
        ..Opts::default()
    })
    .await;
    let e = Session::connect(
        &tls_config(&mock, Trust::Platform, Some(pin)),
        &user(CANARY),
    )
    .await
    .unwrap_err();
    assert!(matches!(e, Error::ProtRefused(_)), "{e}");
    assert!(
        !mock
            .log()
            .iter()
            .any(|l| l.starts_with("PASS") || l.starts_with("USER"))
    );
}

/// A pinned certificate that changed is a hard stop showing both fingerprints.
#[tokio::test]
async fn changed_certificate_is_a_hard_stop() {
    let (cert, key) = self_signed(&["localhost"]);
    let actual = sha256_fingerprint(&cert);
    let mock = Mock::start(Opts {
        tls: Some(server_config(cert, key)),
        ..Opts::default()
    })
    .await;
    let old = [0x11u8; 32];
    let e = Session::connect(
        &tls_config(&mock, Trust::Platform, Some(CertPin(old))),
        &user(CANARY),
    )
    .await
    .unwrap_err();
    let Error::CertificateChanged { pinned, presented } = &e else {
        panic!("expected CertificateChanged, got {e}")
    };
    assert_eq!(*pinned, old);
    assert_eq!(presented.sha256, actual);
    let text = e.to_string();
    assert!(
        text.contains(&myxterm_ftp::fingerprint_hex(&old))
            && text.contains(&myxterm_ftp::fingerprint_hex(&actual))
    );
    assert_eq!(mock.log(), ["AUTH TLS"]);
}

/// CA-validated path: the name must match; and a data connection with a different (also valid) certificate fails.
#[tokio::test]
async fn ca_validation_name_check_and_data_certificate_mismatch() {
    let (ca, mut leaves) = ca_with_leaves(2);
    let (data_cert, data_key) = leaves.pop().unwrap();
    let (ctl_cert, ctl_key) = leaves.pop().unwrap();
    let roots = Trust::Roots(vec![ca]);

    let mock = Mock::start(Opts {
        tls: Some(server_config(ctl_cert.clone(), ctl_key.clone_key())),
        ..Opts::default()
    })
    .await;
    // Valid chain and name.
    let mut s = Session::connect(
        &tls_config(&mock, roots.clone(), None),
        &user("pw-for-tests"),
    )
    .await
    .unwrap();
    s.list(b"/").await.unwrap();
    // Same certificate, but the session names an IP the certificate is not valid for.
    let mut c = tls_config(&mock, roots.clone(), None);
    c.host = "127.0.0.1".into();
    let e = Session::connect(&c, &user(CANARY)).await.unwrap_err();
    assert!(matches!(e, Error::UntrustedCertificate(_)), "{e}");

    let mock = Mock::start(Opts {
        tls: Some(server_config(ctl_cert, ctl_key)),
        data_tls: Some(server_config(data_cert, data_key)),
        ..Opts::default()
    })
    .await;
    let mut s = Session::connect(&tls_config(&mock, roots, None), &user("pw-for-tests"))
        .await
        .unwrap();
    let e = s.list(b"/").await.unwrap_err();
    assert!(matches!(e, Error::DataCertMismatch), "{e}");
}
