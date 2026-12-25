//! Requests, listings, downloads, TLS and refusals against the in-process server. Every request's signature is
//! checked there, so each success here is also a signature test with its own second implementation.

mod mock;

use mock::*;
use myxterm_s3::*;
use std::time::{Duration, Instant};

fn bucket() -> BucketName {
    BucketName::new("bucket").unwrap()
}

fn obj(key: &str) -> Object {
    Object::new(bucket(), Key::new(key).unwrap())
}

fn client(m: &Mock) -> Client {
    Client::new(m.config(), credentials(m.opts.token)).unwrap()
}

async fn download(c: &Client, key: &str) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    let d = c.get(&obj(key), &GetOptions::default()).await?;
    d.read_to(&mut out).await?;
    Ok(out)
}

fn names(l: &Listing) -> Vec<&str> {
    l.files.iter().map(|f| f.name.as_str()).collect()
}

#[tokio::test]
async fn buckets_and_folders() {
    let m = Mock::start(Opts {
        token: true,
        ..Opts::default()
    })
    .await;
    m.st()
        .buckets
        .insert("Old_Bucket".into(), Default::default());
    for k in [
        "a.txt",
        "dir/",
        "dir/x",
        "dir/sub/y",
        "dir/we ird+(ü)&<>'\".txt",
    ] {
        m.put(k, k.as_bytes());
    }
    let c = client(&m);
    let b = c.list_buckets().await.unwrap();
    assert_eq!(b.buckets.len(), 1);
    assert_eq!(b.buckets[0].name, bucket());
    assert_eq!(b.buckets[0].created, Some(1_767_323_045));
    assert_eq!((b.skipped.count, b.truncated), (1, false));

    let l = c.list_folder(&bucket(), &Prefix::root()).await.unwrap();
    assert_eq!(names(&l), ["a.txt"]);
    assert_eq!(l.folders, ["dir"]);
    assert!(!l.marker && !l.truncated);
    assert_eq!(l.files[0].size, Some(5));
    assert_eq!(l.files[0].modified, Some(1_767_323_045));

    let dir = Prefix::root().folder("dir").unwrap();
    let l = c.list_folder(&bucket(), &dir).await.unwrap();
    assert_eq!(names(&l), ["we ird+(ü)&<>'\".txt", "x"]);
    assert_eq!(l.folders, ["sub"]);
    assert!(l.marker);
    // A listed name leads back to the object, whatever is in it.
    for f in &l.files {
        let o = Object::new(bucket(), dir.file(&f.name).unwrap());
        assert_eq!(c.head(&o).await.unwrap().etag, f.etag);
    }
    c.check_bucket(&bucket()).await.unwrap();
    let e = c.check_bucket(&BucketName::new("nope").unwrap()).await;
    assert!(matches!(e, Err(Error::NoSuchBucket)), "{e:?}");
    assert!(m.st().bad.is_empty(), "{:?}", m.st().bad);
}

/// Both forms of a listing (`encoding-type` honoured or not) give the same names.
#[tokio::test]
async fn a_server_that_does_not_encode_keys() {
    let m = Mock::start(Opts {
        encode_keys: false,
        ..Opts::default()
    })
    .await;
    m.put("100%+.txt", b"x");
    let l = client(&m)
        .list_folder(&bucket(), &Prefix::root())
        .await
        .unwrap();
    assert_eq!(names(&l), ["100%+.txt"]);
}

#[tokio::test]
async fn pages_limits_and_unusable_keys() {
    let m = Mock::start(Opts {
        page: 3,
        ..Opts::default()
    })
    .await;
    for i in 0..10 {
        m.put(&format!("f{i}"), b"");
    }
    for k in ["//x", "..", "a\nb", "back\\slash"] {
        m.put(k, b"");
    }
    let l = client(&m)
        .list_folder(&bucket(), &Prefix::root())
        .await
        .unwrap();
    assert_eq!(
        (l.files.len(), l.skipped.count, l.truncated),
        (10, 4, false)
    );
    assert_eq!(m.count("ListObjectsV2"), 5);

    let mut cfg = m.config();
    cfg.max_entries = 7;
    let c = Client::new(cfg, credentials(false)).unwrap();
    let l = c.list_folder(&bucket(), &Prefix::root()).await.unwrap();
    assert!(l.truncated);
    assert_eq!(l.files.len() + l.skipped.count as usize, 7);

    // "There is more" without a way to get it, and the same page again and again.
    let c = client(&m);
    m.fail(
        "ListObjectsV2",
        What::Replace("NextContinuationToken", "Other"),
    );
    let l = c.list_folder(&bucket(), &Prefix::root()).await.unwrap();
    assert!(l.truncated && l.files.len() < 10);
    let body = b"<ListBucketResult><IsTruncated>true</IsTruncated><NextContinuationToken>t</NextContinuationToken></ListBucketResult>";
    m.fail_n(
        "ListObjectsV2",
        0,
        100,
        What::Reply(200, vec![], body.to_vec()),
    );
    let before = m.count("ListObjectsV2");
    let l = c.list_folder(&bucket(), &Prefix::root()).await.unwrap();
    assert!(l.truncated);
    assert_eq!(m.count("ListObjectsV2") - before, 2);
}

#[tokio::test]
async fn hostile_xml_is_refused_within_limits() {
    let m = Mock::start(Opts::default()).await;
    let c = client(&m);
    let deep = format!(
        "<ListBucketResult>{}{}</ListBucketResult>",
        "<a>".repeat(500),
        "</a>".repeat(500)
    );
    let bomb = "<!DOCTYPE x [<!ENTITY a \"aaaaaaaaaa\"><!ENTITY b \"&a;&a;\">]><ListBucketResult>&b;</ListBucketResult>";
    let many = format!(
        "<ListBucketResult>{}</ListBucketResult>",
        "<a/>".repeat(200_000)
    );
    let entity = "<ListBucketResult><Prefix>&xxe;</Prefix></ListBucketResult>";
    for bad in [deep.as_str(), bomb, &many, entity, "\0\0\0", "{\"json\":1}"] {
        m.fail(
            "ListObjectsV2",
            What::Reply(200, vec![], bad.as_bytes().to_vec()),
        );
        let e = c.list_folder(&bucket(), &Prefix::root()).await.unwrap_err();
        assert!(matches!(e, Error::Xml(_)), "{e:?}");
    }
    m.fail(
        "ListObjectsV2",
        What::Reply(200, vec![], b"<html><body>login</body></html>".to_vec()),
    );
    let e = c.list_folder(&bucket(), &Prefix::root()).await.unwrap_err();
    assert!(matches!(e, Error::Protocol(_)), "{e:?}");
    // 9 MiB announced and sent: stopped at 8.
    m.fail(
        "ListObjectsV2",
        What::Reply(200, vec![], vec![b' '; 9 << 20]),
    );
    let e = c.list_folder(&bucket(), &Prefix::root()).await.unwrap_err();
    assert!(matches!(e, Error::ResponseTooLarge(_)), "{e:?}");
    let e = {
        let long = vec![("x-junk", "a".repeat(300_000))];
        m.fail("ListObjectsV2", What::Reply(200, long, vec![]));
        c.list_folder(&bucket(), &Prefix::root()).await.unwrap_err()
    };
    assert!(matches!(e, Error::Protocol(_)), "{e:?}");
}

/// A listing cut in the middle never looks like a shorter folder; it is asked for again.
#[tokio::test]
async fn a_cut_listing_is_repeated_not_believed() {
    let m = Mock::start(Opts::default()).await;
    for i in 0..20 {
        m.put(&format!("f{i:02}"), b"");
    }
    let c = client(&m);
    m.fail("ListObjectsV2", What::Cut(900));
    // Cut off, but with a length that says it is all.
    let part = b"<ListBucketResult><Contents><Key>f00</Key></Contents>".to_vec();
    m.fail("ListObjectsV2", What::Reply(200, vec![], part));
    let l = c.list_folder(&bucket(), &Prefix::root()).await.unwrap();
    assert_eq!(l.files.len(), 20);
    assert_eq!(m.count("ListObjectsV2"), 3);

    m.fail_n("ListObjectsV2", 0, 100, What::Cut(900));
    let e = c.list_folder(&bucket(), &Prefix::root()).await;
    assert!(matches!(e, Err(Error::Io(_))), "{e:?}");
    assert_eq!(m.count("ListObjectsV2"), 3 + 4, "three repeats, no more");
}

#[tokio::test]
async fn downloads_are_complete_or_an_error() {
    let m = Mock::start(Opts::default()).await;
    let data: Vec<u8> = (0..1_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
    m.put("f", &data);
    m.put("empty", b"");
    let c = client(&m);
    assert_eq!(download(&c, "f").await.unwrap(), data);
    assert_eq!(download(&c, "empty").await.unwrap(), b"");

    m.fail("GetObject", What::Cut(700_000));
    let e = download(&c, "f").await.unwrap_err();
    assert!(
        matches!(e, Error::Truncated { expected: 1_000_000, got } if got <= 700_000),
        "{e:?}"
    );
    m.fail("GetObject", What::Header("content-length", None));
    // Without a length the end can't be told from a cut.
    m.fail(
        "GetObject",
        What::Reply(
            200,
            vec![
                ("transfer-encoding", "chunked".into()),
                ("content-length", "x".into()),
            ],
            vec![],
        ),
    );
    assert_eq!(download(&c, "f").await.unwrap(), data);
    assert!(download(&c, "f").await.is_err());

    let e = download(&c, "nope").await.unwrap_err();
    assert!(matches!(e, Error::NotFound), "{e:?}");
}

#[tokio::test]
async fn ranges_and_versions() {
    let m = Mock::start(Opts::default()).await;
    let old = m.put("f", b"0123456789");
    let c = client(&m);
    let v = ETag::parse(&old.etag).unwrap();
    let get = |start, end, if_match| {
        let c = c.clone();
        async move {
            let range = Some(ByteRange { start, end });
            let d = c.get(&obj("f"), &GetOptions { range, if_match }).await?;
            assert_eq!(d.info().size, 10);
            let mut out = Vec::new();
            assert_eq!(d.read_to(&mut out).await?, Integrity::Length);
            Ok::<_, Error>(out)
        }
    };
    assert_eq!(get(4, None, Some(v.clone())).await.unwrap(), b"456789");
    assert_eq!(get(2, Some(3), None).await.unwrap(), b"23");
    assert_eq!(get(8, Some(100), None).await.unwrap(), b"89");
    assert!(get(10, None, None).await.is_err());

    // Servers that answer something else than was asked.
    m.fail(
        "GetObject",
        What::Reply(200, vec![], b"0123456789".to_vec()),
    );
    assert!(matches!(get(4, None, None).await, Err(Error::Protocol(_))));
    m.fail(
        "GetObject",
        What::Header("content-range", Some("bytes 0-5/10".into())),
    );
    assert!(matches!(get(4, None, None).await, Err(Error::Protocol(_))));

    // Continuing a download of an object that was replaced meanwhile.
    m.put("f", b"abcdefghij");
    let e = get(4, None, Some(v.clone())).await;
    assert!(matches!(e, Err(Error::ObjectChanged)), "{e:?}");
    // The same with a server that ignores If-Match.
    m.fail(
        "GetObject",
        What::Reply(
            206,
            vec![
                ("content-range", "bytes 4-9/10".into()),
                ("etag", "\"other\"".into()),
            ],
            b"efghij".to_vec(),
        ),
    );
    let e = get(4, None, Some(v)).await;
    assert!(matches!(e, Err(Error::ObjectChanged)), "{e:?}");
}

/// The path, the query and the headers on the wire are the signed ones; secrets are only where they belong.
#[tokio::test]
async fn what_is_sent() {
    let m = Mock::start(Opts {
        token: true,
        ..Opts::default()
    })
    .await;
    let key = "a b/ü+%2F?#[]!'()*;:@&=,~.txt";
    m.put(key, b"x");
    let c = client(&m);
    assert_eq!(download(&c, key).await.unwrap(), b"x");
    let r = m.last("GetObject");
    assert_eq!(
        r.path,
        "/bucket/a%20b/%C3%BC%2B%252F%3F%23%5B%5D%21%27%28%29%2A%3B%3A%40%26%3D%2C~.txt"
    );
    let all = format!("{r:?}");
    assert!(!all.contains(SECRET));
    assert_eq!(r.headers["x-amz-security-token"], TOKEN);
    assert_eq!(r.headers["user-agent"], "MyXterm");
    assert!(!r.query.contains("Token") && !r.query.contains("Signature"));
    assert!(m.st().bad.is_empty());
    for s in [SECRET, TOKEN, ID] {
        assert!(!format!("{c:?}").contains(s));
    }
}

#[tokio::test]
async fn refusals_are_typed_short_and_scrubbed() {
    let m = Mock::start(Opts {
        token: true,
        ..Opts::default()
    })
    .await;
    let c = client(&m);
    let list = async |status, code: &str, message: &str| {
        m.fail_n(
            "ListObjectsV2",
            0,
            1,
            What::Reply(status, vec![], error_xml(code, message)),
        );
        c.list_folder(&bucket(), &Prefix::root()).await.unwrap_err()
    };
    let e = list(403, "AccessDenied", "no way").await;
    assert!(
        matches!(&e, Error::AccessDenied(t) if t.message == "no way"),
        "{e:?}"
    );
    let e = list(403, "InvalidAccessKeyId", &format!("{ID} is unknown")).await;
    assert!(matches!(&e, Error::SignInRejected(_)), "{e:?}");
    assert!(!format!("{e} {e:?}").contains(ID));
    let leak = format!(
        "got {TOKEN} and {SECRET} \u{1b}[31m\u{202e}{}",
        "x".repeat(5000)
    );
    let e = list(400, "Weird", &leak.replace('\u{1b}', "")).await;
    let text = format!("{e} {e:?}");
    assert!(!text.contains(TOKEN) && !text.contains(SECRET), "{text}");
    assert!(!text.contains('\u{202e}') && text.len() < 2000);
    assert!(matches!(
        list(404, "NoSuchBucket", "").await,
        Error::NoSuchBucket
    ));
    assert!(matches!(
        list(501, "NotImplemented", "").await,
        Error::Unsupported(_)
    ));
    assert!(matches!(
        list(400, "ExpiredToken", "").await,
        Error::SignInRejected(_)
    ));
    // Not S3 at all.
    m.fail(
        "ListObjectsV2",
        What::Reply(403, vec![], b"<html>proxy</html>".to_vec()),
    );
    let e = c.list_folder(&bucket(), &Prefix::root()).await;
    assert!(matches!(e, Err(Error::AccessDenied(_))), "{e:?}");

    // A wrong clock, with and without a body to say it in.
    let date = || vec![("date", "Fri, 02 Jan 2032 03:04:05 GMT".to_string())];
    let body = error_xml("RequestTimeTooSkewed", "");
    m.fail("ListObjectsV2", What::Reply(403, date(), body));
    let e = c.list_folder(&bucket(), &Prefix::root()).await.unwrap_err();
    assert!(
        matches!(e, Error::ClockSkew { server_ahead: Some(s) } if s > 86400),
        "{e:?}"
    );
    assert!(e.to_string().contains("ahead"), "{e}");
    m.fail("HeadObject", What::Reply(403, date(), vec![]));
    let e = c.head(&obj("x")).await;
    assert!(matches!(e, Err(Error::ClockSkew { .. })), "{e:?}");
}

/// The signature, the key and the token never go where a redirect points, not even once.
#[tokio::test]
async fn redirects_are_not_followed() {
    let m = Mock::start(Opts::default()).await;
    let elsewhere = Mock::start(Opts::default()).await;
    m.put("f", b"x");
    let c = client(&m);
    let to = format!("http://{}/bucket/f", elsewhere.addr);
    for status in [301, 302, 303, 307, 308] {
        for op in ["GetObject", "PutObject", "ListObjectsV2"] {
            let h = vec![("location", to.clone())];
            m.fail(op, What::Reply(status, h, vec![]));
        }
        let e = download(&c, "f").await;
        assert!(matches!(e, Err(Error::Redirected)), "{e:?}");
        let e = c.list_folder(&bucket(), &Prefix::root()).await;
        assert!(matches!(e, Err(Error::Redirected)), "{e:?}");
        let opts = PutOptions::default();
        let e = c
            .upload(
                &obj("n"),
                &mut &b"y"[..],
                1,
                &opts,
                &CancellationToken::new(),
            )
            .await;
        assert!(matches!(e.unwrap_err().error, Error::Redirected));
    }
    // An endpoint name in the error body isn't used either.
    let body = format!(
        "<Error><Code>PermanentRedirect</Code><Endpoint>{}</Endpoint></Error>",
        elsewhere.addr
    );
    m.fail("GetObject", What::Reply(301, vec![], body.into()));
    let e = download(&c, "f").await;
    assert!(matches!(e, Err(Error::WrongRegion { hint: None })), "{e:?}");
    assert_eq!(elsewhere.st().conns, 0);
}

#[tokio::test]
async fn a_region_hint_changes_only_the_signature() {
    let m = Mock::start(Opts {
        region: "eu-west-3",
        ..Opts::default()
    })
    .await;
    m.put("f", b"x");
    let c = client(&m);
    assert_eq!(download(&c, "f").await.unwrap(), b"x");
    assert_eq!(m.count("GetObject"), 2);
    // Remembered for the bucket.
    assert_eq!(download(&c, "f").await.unwrap(), b"x");
    assert_eq!(m.count("GetObject"), 3);
    // A HEAD learns it from the header.
    let c = client(&m);
    c.head(&obj("f")).await.unwrap();

    // Hints that lead in circles end after one step.
    let ask = |region: &str| {
        let b = format!(
            "<Error><Code>AuthorizationHeaderMalformed</Code><Region>{region}</Region></Error>"
        );
        What::Reply(400, vec![], b.into())
    };
    let c = client(&m);
    m.fail("GetObject", ask("r-1"));
    m.fail("GetObject", ask("r-2"));
    let e = download(&c, "f").await;
    assert!(
        matches!(e, Err(Error::WrongRegion { hint: Some(_) })),
        "{e:?}"
    );
    m.fail("GetObject", ask("evil/../x\r\n"));
    let e = download(&client(&m), "f").await;
    assert!(matches!(e, Err(Error::SignInRejected(_))), "{e:?}");
}

/// Two AWS regions behind one local server: the host changes with the region, the certificate is checked for it.
#[tokio::test]
async fn aws_hosts_follow_a_checked_region() {
    let (ca, cert, key) = ca_signed(&[
        "*.s3.us-east-1.amazonaws.com",
        "*.s3.eu-west-1.amazonaws.com",
    ]);
    let m = Mock::start(Opts {
        tls: Some(server_config(cert, key)),
        region: "eu-west-1",
        virtual_host: true,
        ..Opts::default()
    })
    .await;
    m.put("f", b"x");
    let mut cfg = Config::new(Endpoint::aws(Region::new("us-east-1").unwrap()).unwrap());
    cfg.trust = Trust::Roots(vec![ca]);
    cfg.connect_to = Some(m.addr);
    let c = Client::new(cfg.clone(), credentials(false)).unwrap();
    assert_eq!(download(&c, "f").await.unwrap(), b"x");
    let hosts: Vec<_> = m
        .st()
        .log
        .iter()
        .map(|r| r.headers["host"].clone())
        .collect();
    assert_eq!(
        hosts,
        [
            "bucket.s3.us-east-1.amazonaws.com",
            "bucket.s3.eu-west-1.amazonaws.com"
        ]
    );
    // A "region" that would make another host.
    for bad in [
        "attacker.example/",
        "evil",
        "cn-north-1",
        "eu-west-1.evil-2",
    ] {
        let c = Client::new(cfg.clone(), credentials(false)).unwrap();
        let h = vec![("x-amz-bucket-region", bad.to_string())];
        m.fail("GetObject", What::Reply(301, h, vec![]));
        let e = download(&c, "f").await;
        assert!(matches!(e, Err(Error::Redirected)), "{bad}: {e:?}");
    }
}

#[tokio::test]
async fn untrusted_and_changed_certificates_stop_before_the_request() {
    let (cert, key) = self_signed(&["localhost"]);
    let m = Mock::start(Opts {
        tls: Some(server_config(cert.clone(), key)),
        ..Opts::default()
    })
    .await;
    m.put("f", b"x");
    let mut cfg = m.config();
    let connect = |cfg: &Config| Client::new(cfg.clone(), credentials(false)).unwrap();

    let e = download(&connect(&cfg), "f").await.unwrap_err();
    let Error::UntrustedCertificate { host, info } = e else {
        panic!("{e:?}")
    };
    assert_eq!(host, "localhost");
    // Trusted by its fingerprint, as the app does after asking.
    cfg.pinned_cert = Some(CertPin(info.sha256));
    assert_eq!(download(&connect(&cfg), "f").await.unwrap(), b"x");

    cfg.pinned_cert = Some(CertPin([7; 32]));
    let requests = m.st().log.len();
    let e = download(&connect(&cfg), "f").await.unwrap_err();
    assert!(matches!(e, Error::CertificateChanged { .. }), "{e:?}");
    assert_eq!(m.st().log.len(), requests, "no request after a refusal");

    // A pin is for one name: never for the host names of buckets, and useless without TLS.
    let region = Region::new("us-east-1").unwrap();
    for (a, s) in [
        (Addressing::VirtualHost, Security::Tls),
        (Addressing::Path, Security::Unencrypted),
    ] {
        let e = Endpoint::custom("s3.test", None, region.clone(), a, s).unwrap();
        let mut c = Config::new(e);
        c.pinned_cert = Some(CertPin([7; 32]));
        let r = Client::new(c, credentials(false));
        assert!(matches!(r, Err(Error::Config(_))));
    }
}

#[tokio::test]
async fn names_in_the_certificate_are_checked() {
    let (ca, cert, key) = ca_signed(&["other.example"]);
    let m = Mock::start(Opts {
        tls: Some(server_config(cert, key)),
        ..Opts::default()
    })
    .await;
    let mut cfg = m.config();
    cfg.trust = Trust::Roots(vec![ca]);
    let c = Client::new(cfg, credentials(false)).unwrap();
    let e = c.list_buckets().await;
    assert!(
        matches!(e, Err(Error::UntrustedCertificate { .. })),
        "{e:?}"
    );
    assert!(m.st().log.is_empty());
}

#[tokio::test]
async fn silence_and_dripping_end_in_time() {
    let m = Mock::start(Opts::default()).await;
    m.put("f", &[1; 100_000]);
    let mut cfg = m.config();
    cfg.retries = 1;
    cfg.stall_timeout = Duration::from_millis(200);
    cfg.answer_timeout = Duration::from_millis(400);
    let c = Client::new(cfg, credentials(false)).unwrap();
    let t = Instant::now();
    m.fail_n("ListObjectsV2", 0, 2, What::Silence);
    let e = c.list_folder(&bucket(), &Prefix::root()).await;
    assert!(matches!(e, Err(Error::Timeout(_))), "{e:?}");
    assert_eq!(m.count("ListObjectsV2"), 2);
    // Every byte is "progress", but an XML answer has a deadline as a whole.
    m.fail_n("ListObjectsV2", 0, 2, What::Drip);
    let e = c.list_folder(&bucket(), &Prefix::root()).await;
    assert!(matches!(e, Err(Error::Timeout(_))), "{e:?}");
    m.fail("GetObject", What::StallAfter(5000));
    let e = download(&c, "f").await;
    assert!(matches!(e, Err(Error::Timeout(_))), "{e:?}");
    assert!(t.elapsed() < Duration::from_secs(4), "{:?}", t.elapsed());
}

#[tokio::test]
async fn slow_down_is_obeyed_and_bounded() {
    let m = Mock::start(Opts::default()).await;
    m.put("f", b"x");
    let c = client(&m);
    let busy = || What::Reply(503, vec![], error_xml("SlowDown", "later"));
    m.fail_n("GetObject", 0, 2, busy());
    assert_eq!(download(&c, "f").await.unwrap(), b"x");
    m.fail_n("GetObject", 0, 50, busy());
    let before = m.count("GetObject");
    let e = download(&c, "f").await;
    assert!(matches!(e, Err(Error::SlowDown(_))), "{e:?}");
    assert_eq!(m.count("GetObject") - before, 4);
}

/// Connections are reused one after another, a dead one is replaced without an error, and a dropped operation
/// closes its own.
#[tokio::test]
async fn connections() {
    let m = Mock::start(Opts::default()).await;
    m.put("f", &[1; 200_000]);
    let c = client(&m);
    for _ in 0..5 {
        c.list_folder(&bucket(), &Prefix::root()).await.unwrap();
        download(&c, "f").await.unwrap();
    }
    assert_eq!(m.st().conns, 1);
    // The server hangs up on the kept connection just when the next request comes.
    m.fail("GetObject", What::Close);
    download(&c, "f").await.unwrap();
    assert_eq!(m.st().conns, 2);

    m.fail("GetObject", What::StallAfter(1000));
    let mut d = c.get(&obj("f"), &GetOptions::default()).await.unwrap();
    d.chunk().await.unwrap().unwrap();
    assert_eq!(m.st().open, 1);
    drop(d);
    c.close_idle_connections();
    for _ in 0..100 {
        if m.st().open == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("a connection is still open");
}

#[tokio::test]
async fn an_unreachable_server_is_named() {
    let m = Mock::start(Opts::default()).await;
    let mut cfg = m.config();
    // A port that was just free.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    cfg.connect_to = Some(l.local_addr().unwrap());
    drop(l);
    let c = Client::new(cfg, credentials(false)).unwrap();
    let e = c.list_buckets().await.unwrap_err();
    assert!(
        matches!(&e, Error::Connect(t) if t.contains("127.0.0.1")),
        "{e:?}"
    );
}

/// The client runs no task and keeps no timer, not even with a connection kept for later: its runtime is empty.
#[test]
fn an_idle_client_runs_nothing() {
    let server = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let m = server.block_on(Mock::start(Opts::default()));
    m.put("f", &[1; 100_000]);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let c = client(&m);
        c.list_folder(&bucket(), &Prefix::root()).await.unwrap();
        download(&c, "f").await.unwrap();
        // Finished connection attempts are reaped on the next turn.
        tokio::task::yield_now().await;
        let tasks = tokio::runtime::Handle::current()
            .metrics()
            .num_alive_tasks();
        assert_eq!((m.st().open, tasks), (1, 0));
    });
}

#[tokio::test]
async fn what_a_folder_holds_and_a_marker_with_data() {
    for page in [1, 1000] {
        let m = Mock::start(Opts {
            page,
            ..Opts::default()
        })
        .await;
        for k in ["empty/", "deep/a/b/c", "both/", "both/x", "odd/\n"] {
            m.put(k, b"");
        }
        m.put("data/", b"not nothing");
        let c = client(&m);
        for (dir, marker, more) in [
            ("empty", true, false),
            ("deep", false, true),
            ("both", true, true),
            ("odd", false, true),
            ("data", true, false),
            ("dee", false, false),
        ] {
            let dir = Prefix::new(dir).unwrap();
            let got = c.folder_content(&bucket(), &dir).await.unwrap();
            assert_eq!(got, FolderContent { marker, more }, "{dir:?} {page}");
        }
        let root = c.folder_content(&bucket(), &Prefix::root()).await.unwrap();
        assert!(root.more && !root.marker);
        // A marker with content is shown as something that isn't listed.
        let data = Prefix::new("data").unwrap();
        let l = c.list_folder(&bucket(), &data).await.unwrap();
        assert!(l.marker && l.files.is_empty());
        assert_eq!(l.skipped.count, 1);
    }
}

#[tokio::test]
async fn the_stored_checksum_can_be_asked_for() {
    use sha2::Digest;
    let m = Mock::start(Opts::default()).await;
    let mut cfg = m.config();
    m.put("plain", b"abc");
    let c = Client::new(cfg.clone(), credentials(false)).unwrap();
    assert_eq!(c.stored_sha256(&obj("plain")).await.unwrap(), None);
    cfg.stored_checksums = true;
    let c = Client::new(cfg, credentials(false)).unwrap();
    let opts = PutOptions::default();
    let stop = CancellationToken::new();
    c.upload(&obj("f"), &mut &b"abc"[..], 3, &opts, &stop)
        .await
        .unwrap();
    let want: [u8; 32] = sha2::Sha256::digest(b"abc").into();
    assert_eq!(c.stored_sha256(&obj("f")).await.unwrap(), Some(want));
    let gone = c.stored_sha256(&obj("gone")).await;
    assert!(matches!(gone, Err(Error::NotFound)));
}
