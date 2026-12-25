//! Copy and rename: the source is there until the copy is proven.

mod mock;

use mock::*;
use myxterm_s3::*;

const PART: usize = 50_000;

fn obj(key: &str) -> Object {
    Object::new(BucketName::new("bucket").unwrap(), Key::new(key).unwrap())
}

fn etag(o: &Obj) -> ETag {
    ETag::parse(&o.etag).unwrap()
}

/// Copies up to `PART` bytes in one request, larger ones in parts of that size.
fn client(m: &Mock) -> Client {
    let mut c = m.config();
    c.copy_single_max = PART as u64;
    c.copy_part_size = PART as u64;
    Client::new(c, credentials(false)).unwrap()
}

fn big() -> Vec<u8> {
    (0..3 * PART + 17).map(|i| (i * 13 % 251) as u8).collect()
}

const SSE: [(&str, &str); 3] = [
    ("x-amz-server-side-encryption", "aws:kms"),
    (
        "x-amz-server-side-encryption-aws-kms-key-id",
        "arn:aws:kms:eu-central-1:0:key/not-real",
    ),
    ("x-amz-server-side-encryption-bucket-key-enabled", "true"),
];

const SSE_C: &str = "x-amz-server-side-encryption-customer-algorithm";

const META: [(&str, &str); 4] = [
    ("content-type", "text/plain"),
    ("cache-control", "no-store"),
    ("x-amz-meta-owner", "someone  else"),
    ("x-amz-storage-class", "STANDARD_IA"),
];

async fn copy(c: &Client, a: &str, b: &str, o: &CopyOptions) -> Result<Copied, WriteError> {
    c.copy(&obj(a), &obj(b), o, &CancellationToken::new()).await
}

async fn rename(c: &Client, a: &str, b: &str) -> Result<Copied, RenameError> {
    let o = CopyOptions::default();
    c.rename(&obj(a), &obj(b), &o, &CancellationToken::new())
        .await
}

#[tokio::test]
async fn copies_keep_content_and_metadata() {
    let m = Mock::start(Opts::default()).await;
    let c = client(&m);
    for data in [b"small".to_vec(), big()] {
        let name = format!("ä +%/{}", data.len());
        let src = m.put_with(&name, &data, &META);
        let r = copy(&c, &name, "copy", &CopyOptions::default())
            .await
            .unwrap();
        let o = m.obj("copy").unwrap();
        assert_eq!(o.data, data);
        assert_eq!(o.headers, src.headers);
        assert_eq!(r.size, data.len() as u64);
        assert_eq!(r.same_etag, data.len() < PART);
        assert_eq!(m.get(&name).unwrap(), data);
        c.delete(&obj("copy"), None).await.unwrap();
    }
    assert_eq!(m.count("UploadPartCopy"), 4);
    assert!(m.st().uploads.is_empty() && c.open_uploads().is_empty());
    let e = copy(&c, "x", "x", &CopyOptions::default()).await;
    assert!(matches!(e.unwrap_err().error, Error::SameObject));
}

#[tokio::test]
async fn a_copy_replaces_nothing_unasked_and_only_copies_what_was_seen() {
    let m = Mock::start(Opts::default()).await;
    let c = client(&m);
    for data in [b"new".to_vec(), big()] {
        let seen = etag(&m.put("a", &data));
        m.put("b", b"old");
        let e = copy(&c, "a", "b", &CopyOptions::default()).await;
        assert!(matches!(e.unwrap_err().error, Error::AlreadyExists));
        // Written between the look and the copy.
        c.delete(&obj("b"), None).await.unwrap();
        let op = if data.len() < PART {
            "CopyObject"
        } else {
            "CompleteMultipartUpload"
        };
        m.fail(op, What::Race("b", b"theirs"));
        let e = copy(&c, "a", "b", &CopyOptions::default()).await;
        let e = e.unwrap_err();
        assert!(matches!(e.error, Error::AlreadyExists), "{e:?}");
        assert!(!e.maybe_written);
        assert_eq!(m.get("b").unwrap(), b"theirs");

        // The source changes: before, and in the middle.
        let o = CopyOptions {
            condition: Condition::Overwrite,
            source: Some(seen),
        };
        let op = if data.len() < PART {
            "CopyObject"
        } else {
            "UploadPartCopy"
        };
        m.fail_n(
            op,
            usize::from(data.len() > PART),
            1,
            What::Race("a", b"changed"),
        );
        let e = copy(&c, "a", "b", &o).await.unwrap_err();
        assert!(matches!(e.error, Error::ObjectChanged), "{e:?}");
        let e = copy(&c, "a", "b", &o).await.unwrap_err();
        assert!(matches!(e.error, Error::ObjectChanged), "{e:?}");
        assert_eq!(m.get("b").unwrap(), b"theirs");
        assert!(m.st().uploads.is_empty());
    }
}

/// Every way a copy can fail or lie. The source is never deleted.
#[tokio::test]
async fn a_rename_that_fails_keeps_the_source() {
    let m = Mock::start(Opts::default()).await;
    let error = || error_xml("InternalError", "");
    let xml = |s: &str| s.as_bytes().to_vec();
    let cases = [
        (
            "CopyObject",
            What::Reply(200, vec![], error()),
            RenameState::MaybeCopied,
        ),
        (
            "CopyObject",
            What::Reply(500, vec![], error()),
            RenameState::MaybeCopied,
        ),
        (
            "CopyObject",
            What::Reply(403, vec![], error_xml("AccessDenied", "")),
            RenameState::NotCopied,
        ),
        ("CopyObject", What::Close, RenameState::MaybeCopied),
        ("CopyObject", What::DoThenClose, RenameState::MaybeCopied),
        ("CopyObject", What::Cut(20), RenameState::MaybeCopied),
        // "Done", but it isn't.
        (
            "CopyObject",
            What::Reply(
                200,
                vec![],
                xml("<CopyObjectResult><ETag>\"abc\"</ETag></CopyObjectResult>"),
            ),
            RenameState::MaybeCopied,
        ),
        (
            "CopyObject",
            What::Reply(200, vec![], xml("<CopyObjectResult/>")),
            RenameState::MaybeCopied,
        ),
        (
            "CopyObject",
            What::Replace("ETag>&quot;", "ETag>&quot;0"),
            RenameState::MaybeCopied,
        ),
    ];
    for (i, (op, what, state)) in cases.into_iter().enumerate() {
        let c = client(&m);
        let to = format!("to{i}");
        m.put("from", b"data");
        m.fail(op, what.clone());
        let e = rename(&c, "from", &to).await.unwrap_err();
        assert_eq!(e.state, state, "{what:?}: {e:?}");
        assert_eq!(m.get("from").unwrap(), b"data", "{what:?}");
    }
    // The copy can't be looked at, or has another size.
    for (i, what) in [
        What::Reply(403, vec![], vec![]),
        What::Header("content-length", Some("3".into())),
        What::Header("etag", Some("\"other\"".into())),
    ]
    .into_iter()
    .enumerate()
    {
        let c = client(&m);
        // The looks at source (twice) and target come first.
        m.fail_n("HeadObject", 3, 1, what.clone());
        let e = rename(&c, "from", &format!("look{i}")).await.unwrap_err();
        assert_eq!(e.state, RenameState::MaybeCopied, "{what:?}: {e:?}");
        assert_eq!(m.get("from").unwrap(), b"data");
    }
    assert_eq!(m.count("DeleteObject"), 0);

    // In parts.
    m.put("from", &big());
    for (op, what) in [
        ("CreateMultipartUpload", What::Reply(403, vec![], error())),
        (
            "UploadPartCopy",
            What::Reply(400, vec![], error_xml("InvalidRequest", "")),
        ),
        ("CompleteMultipartUpload", What::Reply(200, vec![], error())),
    ] {
        m.fail(op, what);
        let e = rename(&client(&m), "from", "to").await.unwrap_err();
        assert_eq!(e.state, RenameState::NotCopied, "{op}: {e:?}");
        assert!(e.leftover.is_none());
        assert_eq!(m.get("from").unwrap(), big());
        assert_eq!(m.get("to"), None);
    }
    m.fail("CompleteMultipartUpload", What::DoThenClose);
    let e = rename(&client(&m), "from", "to").await.unwrap_err();
    assert_eq!(e.state, RenameState::MaybeCopied);
    assert_eq!(m.count("DeleteObject"), 0);
}

#[tokio::test]
async fn a_rename_deletes_exactly_what_it_copied() {
    let m = Mock::start(Opts::default()).await;
    let c = client(&m);
    for data in [b"data".to_vec(), big()] {
        m.put("from", &data);
        rename(&c, "from", "to").await.unwrap();
        assert_eq!(m.get("from"), None);
        assert_eq!(m.get("to").unwrap(), data);
        c.delete(&obj("to"), None).await.unwrap();
    }
    let ops = m.ops();
    let at = |op| ops.iter().position(|o| *o == op).unwrap();
    assert!(at("CopyObject") < at("DeleteObject"));

    // Somebody writes a new "from" after the copy: that one isn't deleted.
    m.put("from", b"data");
    m.fail_n("HeadObject", 4, 1, What::Race("from", b"newer"));
    let e = rename(&c, "from", "to").await.unwrap_err();
    assert_eq!(e.state, RenameState::BothExist, "{e:?}");
    assert!(matches!(e.error, Error::ObjectChanged));
    assert_eq!(m.get("from").unwrap(), b"newer");
    assert_eq!(m.get("to").unwrap(), b"data");

    m.put("from", b"data");
    m.fail(
        "DeleteObject",
        What::Reply(403, vec![], error_xml("AccessDenied", "")),
    );
    let e = rename(&c, "from", "to2").await.unwrap_err();
    assert_eq!(e.state, RenameState::BothExist);
    m.fail("DeleteObject", What::DoThenClose);
    let e = rename(&c, "from", "to3").await.unwrap_err();
    assert_eq!(e.state, RenameState::SourceUnknown);
    assert_eq!(m.get("to3").unwrap(), b"data");
}

#[tokio::test]
async fn nothing_is_lost_without_a_word() {
    let m = Mock::start(Opts::default()).await;
    let c = client(&m);
    let lost = |e: Error, what: &str| {
        assert!(
            matches!(&e, Error::CopyWouldLose(w) if w.contains(what)),
            "{e:?}"
        );
    };
    let tags = [("x-amz-tagging-count", "2")];
    m.put_with("big", &big(), &tags);
    let e = copy(&c, "big", "b", &CopyOptions::default()).await;
    lost(e.unwrap_err().error, "tags");
    // One request copies them on the server.
    m.put_with("small", b"x", &tags);
    copy(&c, "small", "s", &CopyOptions::default())
        .await
        .unwrap();
    m.put_with(
        "site",
        b"x",
        &[("x-amz-website-redirect-location", "/other")],
    );
    let e = copy(&c, "site", "s2", &CopyOptions::default()).await;
    lost(e.unwrap_err().error, "redirect");
    m.put_with("locked", b"x", &[("x-amz-object-lock-mode", "COMPLIANCE")]);
    let e = rename(&c, "locked", "l").await.unwrap_err();
    lost(e.error, "lock");
    assert_eq!(e.state, RenameState::NotCopied);
    assert!(m.get("l").is_none() && m.get("locked").is_some());
    m.put_with("own-key", b"x", &[(SSE_C, "AES256")]);
    let e = rename(&c, "own-key", "o").await.unwrap_err();
    lost(e.error, "encryption");
    assert!(m.get("o").is_none() && m.get("own-key").is_some());

    // The settings of the encryption go along, and a server that drops them is found out before the source goes.
    for data in [b"x".to_vec(), big()] {
        m.st().buckets.get_mut("bucket").unwrap().remove("moved");
        let src = m.put_with("kms", &data, &SSE);
        rename(&c, "kms", "moved").await.unwrap();
        assert_eq!(m.obj("moved").unwrap().headers, src.headers);
        for (h, v) in [
            (SSE[0].0, Some("AES256")),
            (SSE[1].0, Some("another")),
            (SSE[1].0, None),
            (SSE[2].0, None),
        ] {
            m.st().buckets.get_mut("bucket").unwrap().remove("moved");
            m.put_with("kms", &data, &SSE);
            // The last look. A small copy comes after three others, one in parts after five.
            let skip = if data.len() < PART { 3 } else { 5 };
            m.fail_n("HeadObject", skip, 1, What::Header(h, v.map(Into::into)));
            let e = rename(&c, "kms", "moved").await.unwrap_err();
            assert!(matches!(e.error, Error::NotConfirmed(_)), "{h}: {e:?}");
            assert_eq!(e.state, RenameState::MaybeCopied);
            assert!(m.get("kms").is_some());
            assert!(m.st().faults.iter().all(Fault::is_used), "{h}");
        }
    }
}

#[tokio::test]
async fn a_cancelled_rename_keeps_the_source() {
    let m = Mock::start(Opts::default()).await;
    let c = client(&m);
    for (data, op) in [
        (b"data".to_vec(), "CopyObject"),
        (big(), "UploadPartCopy"),
        (big(), "CompleteMultipartUpload"),
    ] {
        m.put("from", &data);
        m.fail(op, What::Silence);
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let before = m.count(op);
        let press = async {
            // Once the server has the request that it never answers.
            while m.count(op) == before {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            stop.cancel();
        };
        let options = CopyOptions::default();
        let (from, to) = (obj("from"), obj("to"));
        let (e, ()) = tokio::join!(c.rename(&from, &to, &options, &cancel), press);
        let e = e.unwrap_err();
        assert!(matches!(e.error, Error::Cancelled), "{e:?}");
        let want = if op == "UploadPartCopy" {
            RenameState::NotCopied
        } else {
            RenameState::MaybeCopied
        };
        assert_eq!(e.state, want, "{op}");
        assert_eq!(e.leftover.is_some(), op == "CompleteMultipartUpload");
        assert_eq!(m.get("from").unwrap(), data);
    }
    assert_eq!(m.count("DeleteObject"), 0);
}

#[tokio::test]
async fn copies_on_servers_without_conditions() {
    let m = Mock::start(Opts {
        conditions: Conditions::Refuse,
        ..Opts::default()
    })
    .await;
    let c = client(&m);
    m.put("a", b"x");
    let e = copy(&c, "a", "b", &CopyOptions::default()).await;
    let e = e.unwrap_err();
    assert!(matches!(e.error, Error::ConditionalWritesUnsupported));
    assert!(m.get("b").is_none());
    let o = CopyOptions {
        condition: Condition::CheckedBefore,
        source: None,
    };
    let r = c
        .rename(&obj("a"), &obj("b"), &o, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(r.guarantee, Guarantee::CheckedBefore);
    assert_eq!((m.get("a"), m.get("b")), (None, Some(b"x".to_vec())));
}

/// 501 can mean anything in the request. Conditions are written off only when the same copy works without one.
#[tokio::test]
async fn an_unrelated_501_says_nothing_about_conditions() {
    let m = Mock::start(Opts::default()).await;
    let c = client(&m);
    m.put_with("a", b"x", &[("x-amz-storage-class", "ODD")]);
    m.put("plain", b"y");
    let no = || What::Reply(501, vec![], error_xml("NotImplemented", "that class"));
    m.fail_n("CopyObject", 0, 2, no());
    let e = copy(&c, "a", "b", &CopyOptions::default()).await;
    let e = e.unwrap_err();
    assert!(matches!(e.error, Error::ConditionalWritesUnsupported));
    let checked = CopyOptions {
        condition: Condition::CheckedBefore,
        source: None,
    };
    let e = copy(&c, "a", "b", &checked).await.unwrap_err();
    assert!(matches!(e.error, Error::Unsupported(_)), "{e:?}");
    // So the next one is conditional again.
    copy(&c, "plain", "c", &CopyOptions::default())
        .await
        .unwrap();
    assert_eq!(m.last("CopyObject").headers["if-none-match"], "*");
    // And another copy that works without a condition proves nothing about this one.
    m.fail("CopyObject", no());
    let e = copy(&c, "a", "b", &CopyOptions::default()).await;
    assert!(e.is_err());
    copy(&c, "plain", "d", &checked).await.unwrap();
    copy(&c, "plain", "e", &CopyOptions::default())
        .await
        .unwrap();
}
