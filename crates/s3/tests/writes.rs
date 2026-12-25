//! Uploads and deletes, data-loss cases first: whatever goes wrong, the old object is whole, or the error says that
//! it may not be.

mod mock;

use mock::*;
use myxterm_s3::*;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, ReadBuf};

const PART: usize = 64 * 1024;

fn bucket() -> BucketName {
    BucketName::new("bucket").unwrap()
}

fn obj(key: &str) -> Object {
    Object::new(bucket(), Key::new(key).unwrap())
}

fn bytes(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 31 % 253) as u8).collect()
}

fn small_parts(m: &Mock) -> Config {
    let mut c = m.config();
    c.part_size = PART as u64;
    c
}

fn client(c: Config) -> Client {
    Client::new(c, credentials(false)).unwrap()
}

fn when(condition: Condition) -> PutOptions {
    PutOptions {
        condition,
        content_type: None,
    }
}

async fn put(c: &Client, key: &str, data: &[u8], cond: Condition) -> Result<Stored, WriteError> {
    let (mut src, len) = (data, data.len() as u64);
    c.upload(
        &obj(key),
        &mut src,
        len,
        &when(cond),
        &CancellationToken::new(),
    )
    .await
}

/// A source that fails, or cancels a token, after some bytes.
struct Breaks {
    left: usize,
    cancel: Option<CancellationToken>,
}

impl AsyncRead for Breaks {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.left == 0 {
            return match &self.cancel {
                Some(c) => {
                    c.cancel();
                    cx.waker().wake_by_ref();
                    Poll::Pending
                }
                None => Poll::Ready(Err(std::io::Error::other("the disk is gone"))),
            };
        }
        let n = self.left.min(buf.remaining()).min(10_000);
        buf.put_slice(&vec![7; n]);
        self.left -= n;
        Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn small_and_large_uploads_arrive_whole() {
    let m = Mock::start(Opts::default()).await;
    for sums in [false, true] {
        let mut cfg = small_parts(&m);
        cfg.stored_checksums = sums;
        let c = client(cfg);
        for n in [0, 1, PART - 1, PART, PART + 1, 3 * PART, 3 * PART + 5] {
            let data = bytes(n);
            let s = put(&c, "dir/f", &data, Condition::Overwrite).await.unwrap();
            assert_eq!(m.get("dir/f").unwrap(), data, "{n}");
            assert_eq!(s.size, n as u64);
            assert_eq!(s.guarantee, Guarantee::None);
            let o = m.obj("dir/f").unwrap();
            assert_eq!(s.etag.as_str(), o.etag);
            assert_eq!(o.sha256.is_some(), sums && n <= PART);
            let mut back = Vec::new();
            let d = c.get(&obj("dir/f"), &GetOptions::default()).await.unwrap();
            let how = d.read_to(&mut back).await.unwrap();
            assert_eq!(how == Integrity::Sha256, sums && n <= PART);
            assert_eq!(back, data);
        }
        assert!(c.open_uploads().is_empty());
    }
    assert!(m.st().uploads.is_empty());
    assert!(m.st().bad.is_empty());
}

/// The defaults for AWS: stored checksums, enforced conditions, real part sizes.
#[tokio::test]
async fn an_aws_multipart_upload() {
    let (ca, cert, key) = ca_signed(&["*.s3.us-east-1.amazonaws.com"]);
    let m = Mock::start(Opts {
        tls: Some(server_config(cert, key)),
        virtual_host: true,
        ..Opts::default()
    })
    .await;
    let mut cfg = Config::new(Endpoint::aws(Region::new("us-east-1").unwrap()).unwrap());
    cfg.trust = Trust::Roots(vec![ca]);
    cfg.connect_to = Some(m.addr);
    let mut tiny = cfg.clone();
    tiny.part_size = 1 << 20;
    let r = Client::new(tiny, credentials(false));
    assert!(matches!(r, Err(Error::Config(_))), "AWS refuses such parts");
    cfg.part_size = MIN_PART_SIZE;
    let c = client(cfg);
    let data = bytes(MIN_PART_SIZE as usize + 100);
    let s = put(&c, "big", &data, Condition::MustNotExist)
        .await
        .unwrap();
    assert_eq!(s.guarantee, Guarantee::Enforced);
    assert!(m.get("big").unwrap() == data);
    let r = m.last("CompleteMultipartUpload");
    assert_eq!(r.headers["if-none-match"], "*");
    assert_eq!(r.headers["x-amz-mp-object-size"], data.len().to_string());
    assert!(
        m.last("UploadPart")
            .headers
            .contains_key("x-amz-checksum-sha256")
    );
}

#[tokio::test]
async fn an_existing_object_is_not_replaced_unasked() {
    let m = Mock::start(Opts::default()).await;
    let c = client(small_parts(&m));
    m.put("f", b"old");
    for data in [bytes(10), bytes(3 * PART)] {
        for cond in [Condition::MustNotExist, Condition::CheckedBefore] {
            let e = put(&c, "f", &data, cond).await.unwrap_err();
            assert!(matches!(e.error, Error::AlreadyExists), "{e:?}");
            assert!(!e.maybe_written && e.leftover.is_none());
        }
    }
    assert_eq!(m.get("f").unwrap(), b"old");
    assert_eq!(m.count("PutObject") + m.count("CreateMultipartUpload"), 0);
}

/// Another program writes the name between the look and the write.
#[tokio::test]
async fn the_race_for_a_name() {
    let m = Mock::start(Opts::default()).await;
    let c = client(small_parts(&m));
    m.fail("PutObject", What::Race("f", b"theirs"));
    let e = put(&c, "f", b"ours", Condition::MustNotExist)
        .await
        .unwrap_err();
    assert!(matches!(e.error, Error::AlreadyExists), "{e:?}");
    assert!(!e.maybe_written);
    assert_eq!(m.get("f").unwrap(), b"theirs");

    m.fail("CompleteMultipartUpload", What::Race("g", b"theirs"));
    let e = put(&c, "g", &bytes(3 * PART), Condition::MustNotExist)
        .await
        .unwrap_err();
    assert!(matches!(e.error, Error::AlreadyExists), "{e:?}");
    assert!(!e.maybe_written && e.leftover.is_none(), "{e:?}");
    assert_eq!(m.get("g").unwrap(), b"theirs");
    assert!(m.st().uploads.is_empty(), "the parts are gone");
    // Seen at work, so the promise is a stronger one from now on.
    let s = put(&c, "h", b"x", Condition::MustNotExist).await.unwrap();
    assert_eq!(s.guarantee, Guarantee::Enforced);

    // A long upload is checked a second time before it counts, on servers that enforce nothing too.
    let m = Mock::start(Opts {
        conditions: Conditions::Ignore,
        ..Opts::default()
    })
    .await;
    let c = client(small_parts(&m));
    m.fail_n("UploadPart", 1, 1, What::Race("g", b"theirs"));
    let e = put(&c, "g", &bytes(3 * PART), Condition::MustNotExist)
        .await
        .unwrap_err();
    assert!(matches!(e.error, Error::AlreadyExists), "{e:?}");
    assert_eq!(m.get("g").unwrap(), b"theirs");
    assert!(m.st().uploads.is_empty());
}

#[tokio::test]
async fn replacing_only_the_version_that_was_seen() {
    let m = Mock::start(Opts::default()).await;
    let c = client(small_parts(&m));
    let v = ETag::parse(&m.put("f", b"v1").etag).unwrap();
    for n in [10, 3 * PART] {
        let v = ETag::parse(&m.put("f", b"v1").etag).unwrap();
        put(&c, "f", &bytes(n), Condition::Replace(v))
            .await
            .unwrap();
        assert_eq!(m.get("f").unwrap(), bytes(n));
    }
    m.put("f", b"v2");
    let e = put(&c, "f", b"x", Condition::Replace(v.clone())).await;
    assert!(matches!(e.unwrap_err().error, Error::ObjectChanged));
    // Changed after the look.
    m.put("f", b"v1");
    m.fail("PutObject", What::Race("f", b"v3"));
    let e = put(&c, "f", b"x", Condition::Replace(v.clone())).await;
    assert!(matches!(e.unwrap_err().error, Error::ObjectChanged));
    assert_eq!(m.get("f").unwrap(), b"v3");
    let e = put(&c, "gone", b"x", Condition::Replace(v)).await;
    assert!(matches!(e.unwrap_err().error, Error::ObjectChanged));
    assert_eq!(m.get("gone"), None);
}

/// What a server does with the condition is reported, never assumed.
#[tokio::test]
async fn servers_without_conditional_writes() {
    let m = Mock::start(Opts {
        conditions: Conditions::Refuse,
        ..Opts::default()
    })
    .await;
    let c = client(small_parts(&m));
    for _ in 0..2 {
        let e = put(&c, "f", b"x", Condition::MustNotExist)
            .await
            .unwrap_err();
        assert!(
            matches!(e.error, Error::ConditionalWritesUnsupported),
            "{e:?}"
        );
        assert!(!e.maybe_written);
    }
    let e = put(&c, "f", &bytes(3 * PART), Condition::MustNotExist).await;
    assert!(matches!(
        e.unwrap_err().error,
        Error::ConditionalWritesUnsupported
    ));
    assert!(m.st().uploads.is_empty() && m.get("f").is_none());
    let s = put(&c, "f", b"x", Condition::CheckedBefore).await.unwrap();
    assert_eq!(s.guarantee, Guarantee::CheckedBefore);
    // It was the condition, so the server isn't asked again.
    let puts = m.count("PutObject");
    let e = put(&c, "g", b"x", Condition::MustNotExist).await;
    assert!(matches!(
        e.unwrap_err().error,
        Error::ConditionalWritesUnsupported
    ));
    assert_eq!(m.count("PutObject"), puts);

    for (conditions, want) in [
        (Conditions::Enforce, ConditionalWrites::Enforced),
        (Conditions::Ignore, ConditionalWrites::Ignored),
        (Conditions::Refuse, ConditionalWrites::Refused),
    ] {
        let m = Mock::start(Opts {
            conditions,
            ..Opts::default()
        })
        .await;
        m.put("mine", b"x");
        let c = client(small_parts(&m));
        let s = put(&c, "f", b"x", Condition::MustNotExist).await;
        if want == ConditionalWrites::Refused {
            assert!(s.is_err());
        } else {
            // It worked, which proves nothing about the condition.
            assert_eq!(s.unwrap().guarantee, Guarantee::CheckedBefore);
        }
        let got = c.probe_conditional_writes(&bucket(), &Prefix::root()).await;
        assert_eq!(got.unwrap(), want);
        let left: Vec<_> = m.st().buckets["bucket"].keys().cloned().collect();
        assert!(!left.iter().any(|k| k.contains("probe")), "{left:?}");
        let e = put(&c, "g", b"x", Condition::MustNotExist).await;
        match want {
            ConditionalWrites::Enforced => {
                assert_eq!(e.unwrap().guarantee, Guarantee::Enforced);
            }
            _ => assert!(matches!(
                e.unwrap_err().error,
                Error::ConditionalWritesUnsupported
            )),
        }
    }
}

/// "I couldn't look" is not "the name is free".
#[tokio::test]
async fn a_failed_look_stops_the_write() {
    let m = Mock::start(Opts::default()).await;
    m.put("f", b"old");
    let c = client(small_parts(&m));
    for what in [
        What::Reply(403, vec![], vec![]),
        What::Reply(500, vec![], vec![]),
        What::Close,
    ] {
        m.fail_n("HeadObject", 0, 10, what);
        let e = put(&c, "f", b"new", Condition::MustNotExist).await;
        assert!(e.is_err());
        m.st().faults.clear();
    }
    assert_eq!(m.count("PutObject"), 0);
    assert_eq!(m.get("f").unwrap(), b"old");
}

#[tokio::test]
async fn a_source_of_the_wrong_length_writes_nothing() {
    let m = Mock::start(Opts::default()).await;
    m.put("f", b"old");
    let c = client(small_parts(&m));
    let data = bytes(3 * PART);
    for announced in [
        10,
        PART,
        2 * PART + 7,
        data.len() - 1,
        data.len() + 1,
        5 * PART,
    ] {
        let e = c
            .upload(
                &obj("f"),
                &mut &data[..],
                announced as u64,
                &when(Condition::Overwrite),
                &CancellationToken::new(),
            )
            .await
            .unwrap_err();
        let ok = match e.error {
            Error::SourceTooShort { got, .. } => announced > data.len() && got == data.len() as u64,
            Error::SourceTooLong { .. } => announced < data.len(),
            _ => false,
        };
        assert!(ok, "{announced}: {e:?}");
        assert!(!e.maybe_written && e.leftover.is_none());
    }
    // A source that can't be read any further.
    for left in [100, 2 * PART + 100] {
        let mut src = Breaks { left, cancel: None };
        let len = 4 * PART as u64;
        let opts = when(Condition::Overwrite);
        let e = c
            .upload(&obj("f"), &mut src, len, &opts, &CancellationToken::new())
            .await
            .unwrap_err();
        assert!(matches!(e.error, Error::Source(_)), "{e:?}");
    }
    assert_eq!(m.get("f").unwrap(), b"old");
    assert!(m.st().uploads.is_empty());
}

#[tokio::test]
async fn cancelling_leaves_the_old_object_and_no_parts() {
    let m = Mock::start(Opts::default()).await;
    m.put("f", b"old");
    let c = client(small_parts(&m));
    // While reading, for a single request and in the third part.
    for (left, len) in [(100, PART), (2 * PART + 100, 4 * PART)] {
        let cancel = CancellationToken::new();
        let mut src = Breaks {
            left,
            cancel: Some(cancel.clone()),
        };
        let opts = when(Condition::Overwrite);
        let e = c
            .upload(&obj("f"), &mut src, len as u64, &opts, &cancel)
            .await
            .unwrap_err();
        assert!(matches!(e.error, Error::Cancelled), "{e:?}");
        assert!(!e.maybe_written && e.leftover.is_none(), "{e:?}");
    }
    assert_eq!(m.count("PutObject"), 0);
    assert_eq!(m.count("UploadPart"), 2);
    assert_eq!(m.count("CompleteMultipartUpload"), 0);
    assert!(m.st().uploads.is_empty());
    assert_eq!(m.get("f").unwrap(), b"old");

    // While the server is silent after all bytes were sent: it may still do it, and the error says so.
    for (op, n) in [("PutObject", 100), ("CompleteMultipartUpload", 3 * PART)] {
        m.fail(op, What::Silence);
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            stop.cancel();
        });
        let data = bytes(n);
        let opts = when(Condition::Overwrite);
        let e = c
            .upload(&obj("f"), &mut &data[..], n as u64, &opts, &cancel)
            .await
            .unwrap_err();
        assert!(matches!(e.error, Error::Cancelled), "{e:?}");
        assert!(e.maybe_written);
        assert_eq!(e.leftover.is_some(), op != "PutObject");
    }
    // The leftover is known and can be removed.
    let left = c.open_uploads();
    assert_eq!(left.len(), 1);
    assert!(c.upload_is_open(&left[0]).await.unwrap());
    let r = c.abort_upload(&left[0]).await.unwrap();
    assert_eq!(r, AbortState::Aborted);
    assert!(c.open_uploads().is_empty() && m.st().uploads.is_empty());
    assert_eq!(c.abort_upload(&left[0]).await.unwrap(), AbortState::Gone);
    assert_eq!(m.get("f").unwrap(), b"old");
}

/// A dropped future can't tidy up; the upload stays on the books, and only ours.
#[tokio::test]
async fn a_dropped_upload_is_a_known_leftover() {
    let m = Mock::start(Opts::default()).await;
    m.st().uploads.insert(
        "someone-else".into(),
        Upload {
            key: "f".into(),
            ..Upload::default()
        },
    );
    let c = client(small_parts(&m));
    m.fail_n("UploadPart", 1, 1, What::Silence);
    let data = bytes(4 * PART);
    let up = put(&c, "f", &data, Condition::Overwrite);
    let r = tokio::time::timeout(Duration::from_millis(300), up).await;
    assert!(r.is_err());
    let left = c.open_uploads();
    assert_eq!(left.len(), 1);
    // As after a restart: rebuilt from what the app wrote down.
    let again = client(small_parts(&m));
    let u = UploadRef::new(left[0].object.clone(), left[0].upload_id()).unwrap();
    assert!(again.upload_is_open(&u).await.unwrap());
    again.abort_upload(&u).await.unwrap();
    assert!(!c.upload_is_open(&left[0]).await.unwrap());
    assert!(c.open_uploads().is_empty());
    let st = m.st();
    assert_eq!(st.uploads.keys().collect::<Vec<_>>(), ["someone-else"]);
}

/// The connection breaks around a PUT: it is never sent twice, and "maybe" is said where it is true.
#[tokio::test]
async fn a_lost_answer_is_not_a_failure() {
    let m = Mock::start(Opts::default()).await;
    let c = client(small_parts(&m));
    for (what, written) in [(What::Close, false), (What::DoThenClose, true)] {
        m.put("f", b"old");
        m.fail("PutObject", what);
        let before = m.count("PutObject");
        let e = put(&c, "f", b"new", Condition::Overwrite)
            .await
            .unwrap_err();
        assert!(e.error.outcome_unknown() && e.maybe_written, "{e:?}");
        assert_eq!(m.count("PutObject") - before, 1);
        let want: &[u8] = if written { b"new" } else { b"old" };
        assert_eq!(m.get("f").unwrap(), want);
    }
    // Complete: done or not, the client can't know. The parts aren't aborted under a server still at work.
    for what in [
        What::DoThenClose,
        What::Close,
        What::Reply(200, vec![], b"   \n".to_vec()),
        What::Replace("ETag", "Nothing"),
    ] {
        m.put("f", b"old");
        m.fail("CompleteMultipartUpload", what);
        let aborts = m.count("AbortMultipartUpload");
        let e = put(&c, "f", &bytes(2 * PART), Condition::Overwrite)
            .await
            .unwrap_err();
        assert!(e.error.outcome_unknown() && e.maybe_written, "{e:?}");
        assert!(e.leftover.is_some());
        assert_eq!(m.count("AbortMultipartUpload"), aborts);
    }
}

/// "200 OK" with an error inside, and plain failures of the last step.
#[tokio::test]
async fn a_failed_complete_is_seen_and_tidied_up() {
    let m = Mock::start(Opts::default()).await;
    let old = ETag::parse(&m.put("f", b"old").etag).unwrap();
    let c = client(small_parts(&m));
    let error = || error_xml("InternalError", "We encountered an internal error.");
    for what in [
        What::Reply(200, vec![], error()),
        What::Reply(500, vec![], error()),
        What::Reply(503, vec![], error_xml("SlowDown", "")),
        What::Reply(400, vec![], error_xml("InvalidPart", "")),
        What::Reply(409, vec![], error_xml("ConditionalRequestConflict", "")),
    ] {
        m.fail("CompleteMultipartUpload", what);
        let e = put(&c, "f", &bytes(2 * PART), Condition::Replace(old.clone()))
            .await
            .unwrap_err();
        // The upload is gone and the name has what it had, so nothing was put together.
        assert!(!e.maybe_written && e.leftover.is_none(), "{e:?}");
        assert!(!e.error.outcome_unknown(), "{e:?}");
        assert!(m.st().uploads.is_empty());
        assert_eq!(m.get("f").unwrap(), b"old");
    }
    // The server did it and then said "I failed": the upload is gone, so it may be the object now.
    m.fail("CompleteMultipartUpload", What::DoThenReply(500, error()));
    let e = put(&c, "f", &bytes(2 * PART), Condition::Overwrite)
        .await
        .unwrap_err();
    assert!(e.maybe_written && e.leftover.is_none(), "{e:?}");
    assert!(c.open_uploads().is_empty());

    // The same, and the server says "removed" to the abort of an upload it no longer has. For a free name and for a
    // version that was seen.
    for cond in [None, Some(ETag::parse(&m.obj("f").unwrap().etag).unwrap())] {
        let name = if cond.is_some() { "f" } else { "new" };
        m.fail("CompleteMultipartUpload", What::DoThenReply(500, error()));
        m.fail("AbortMultipartUpload", What::Reply(204, vec![], vec![]));
        let cond = cond.map_or(Condition::MustNotExist, Condition::Replace);
        let e = put(&c, name, &bytes(3 * PART), cond).await.unwrap_err();
        assert!(e.maybe_written, "{name}: {e:?}");
        assert_eq!(m.get(name).unwrap(), bytes(3 * PART));
    }
}

/// A server that knows one condition doesn't have to know the other.
#[tokio::test]
async fn enforced_is_said_only_of_what_was_seen_enforced() {
    let m = Mock::start(Opts {
        conditions: Conditions::IgnoreIfMatch,
        ..Opts::default()
    })
    .await;
    let c = client(small_parts(&m));
    for (op, n) in [("PutObject", 10), ("CompleteMultipartUpload", 2 * PART)] {
        m.fail(op, What::Race("f", b"theirs"));
        let e = put(&c, "f", &bytes(n), Condition::MustNotExist).await;
        assert!(matches!(e.unwrap_err().error, Error::AlreadyExists));
        let seen = || ETag::parse(&m.obj("f").unwrap().etag).unwrap();
        let s = put(&c, "f", &bytes(n), Condition::Replace(seen())).await;
        assert_eq!(s.unwrap().guarantee, Guarantee::CheckedBefore, "{op}");
        c.delete(&obj("f"), None).await.unwrap();
    }
    // Where it is seen at work, it is said.
    let m = Mock::start(Opts::default()).await;
    let c = client(small_parts(&m));
    let v = ETag::parse(&m.put("f", b"v1").etag).unwrap();
    m.fail("PutObject", What::Race("f", b"v2"));
    let e = put(&c, "f", b"x", Condition::Replace(v)).await;
    assert!(matches!(e.unwrap_err().error, Error::ObjectChanged));
    let v = ETag::parse(&m.obj("f").unwrap().etag).unwrap();
    let s = put(&c, "f", b"x", Condition::Replace(v)).await.unwrap();
    assert_eq!(s.guarantee, Guarantee::Enforced);
    let s = put(&c, "g", b"x", Condition::MustNotExist).await.unwrap();
    assert_eq!(s.guarantee, Guarantee::CheckedBefore);
}

/// The cancel comes while the connection for the last step is still being made: nothing was asked for yet.
#[tokio::test]
async fn a_cancel_before_the_last_step_is_a_plain_cancel() {
    let (cert, key) = self_signed(&["localhost"]);
    let run = async |cancel_at: Option<usize>| {
        let cancel = CancellationToken::new();
        let m = Mock::start(Opts {
            tls: Some(server_config(cert.clone(), key.clone_key())),
            cancel_at: cancel_at.map(|n| (n, cancel.clone())),
            ..Opts::default()
        })
        .await;
        let mut cfg = small_parts(&m);
        cfg.trust = Trust::Roots(vec![cert.clone()]);
        let c = client(cfg);
        let data = bytes(3 * PART);
        let opts = when(Condition::MustNotExist);
        let r = c
            .upload(&obj("f"), &mut &data[..], data.len() as u64, &opts, &cancel)
            .await;
        (m, c, r)
    };
    let (m, _, r) = run(None).await;
    r.unwrap();
    let last = m.last("CompleteMultipartUpload").conn;
    let (m, c, r) = run(Some(last)).await;
    let e = r.unwrap_err();
    assert!(matches!(e.error, Error::Cancelled), "{e:?}");
    assert!(!e.maybe_written && e.leftover.is_none(), "{e:?}");
    assert_eq!(m.count("CompleteMultipartUpload"), 0);
    assert!(m.st().uploads.is_empty() && c.open_uploads().is_empty());
}

/// AWS says "access denied" for a free name too when the key may not list the whole bucket. That isn't "free", even
/// though AWS documents that it enforces the condition: a listing decides, or nobody.
#[tokio::test]
async fn a_denied_look_is_never_a_free_name() {
    let (ca, cert, key) = ca_signed(&["*.s3.us-east-1.amazonaws.com"]);
    let m = Mock::start(Opts {
        tls: Some(server_config(cert, key)),
        virtual_host: true,
        conditions: Conditions::Ignore,
        ..Opts::default()
    })
    .await;
    let mut cfg = Config::new(Endpoint::aws(Region::new("us-east-1").unwrap()).unwrap());
    cfg.trust = Trust::Roots(vec![ca]);
    cfg.connect_to = Some(m.addr);
    let c = client(cfg);
    let denied = || What::Reply(403, vec![], vec![]);
    m.put("f", b"old");
    m.put("free-not", b"x");
    m.fail("HeadObject", denied());
    let e = put(&c, "f", b"new", Condition::MustNotExist).await;
    assert!(matches!(e.unwrap_err().error, Error::AlreadyExists));
    m.fail("HeadObject", denied());
    put(&c, "free", b"new", Condition::MustNotExist)
        .await
        .unwrap();
    m.fail("HeadObject", denied());
    m.fail("ListObjectsV2", denied());
    let e = put(&c, "f", b"new", Condition::MustNotExist).await;
    assert!(matches!(e.unwrap_err().error, Error::AccessDenied(_)));
    // A rename too.
    m.put("a", b"mine");
    m.fail_n("HeadObject", 2, 1, denied());
    let o = CopyOptions::default();
    let stop = CancellationToken::new();
    let e = c.rename(&obj("a"), &obj("f"), &o, &stop).await.unwrap_err();
    assert_eq!(e.state, RenameState::NotCopied, "{e:?}");
    assert_eq!(m.get("f").unwrap(), b"old");
    assert_eq!(m.get("a").unwrap(), b"mine");
}

#[tokio::test]
async fn parts_are_repeated_and_a_failed_abort_is_reported() {
    let m = Mock::start(Opts::default()).await;
    let c = client(small_parts(&m));
    m.fail_n("UploadPart", 1, 1, What::DoThenClose);
    m.fail(
        "UploadPart",
        What::Reply(503, vec![], error_xml("SlowDown", "")),
    );
    let data = bytes(3 * PART + 9);
    put(&c, "f", &data, Condition::Overwrite).await.unwrap();
    assert_eq!(m.get("f").unwrap(), data);

    m.fail_n(
        "UploadPart",
        1,
        1,
        What::Reply(403, vec![], error_xml("AccessDenied", "")),
    );
    m.fail_n(
        "AbortMultipartUpload",
        0,
        1,
        What::Reply(403, vec![], error_xml("AccessDenied", "")),
    );
    let e = put(&c, "f", &data, Condition::Overwrite).await.unwrap_err();
    assert!(matches!(e.error, Error::AccessDenied(_)), "{e:?}");
    assert!(!e.maybe_written);
    assert_eq!(c.open_uploads(), [*e.leftover.unwrap()]);
}

/// What the server stored has to be what was sent.
#[tokio::test]
async fn wrong_answers_about_the_stored_bytes() {
    let m = Mock::start(Opts::default()).await;
    let mut cfg = small_parts(&m);
    cfg.stored_checksums = true;
    let c = client(cfg);
    let reply = |code| What::Reply(400, vec![], error_xml(code, ""));
    for code in ["BadDigest", "XAmzContentSHA256Mismatch"] {
        m.fail("PutObject", reply(code));
        let e = put(&c, "f", b"x", Condition::Overwrite).await.unwrap_err();
        assert!(matches!(e.error, Error::ChecksumMismatch(_)), "{e:?}");
        assert!(!e.maybe_written);
    }
    for (h, v) in [
        ("etag", None),
        ("etag", Some("\"\"".to_string())),
        ("x-amz-checksum-sha256", Some("AAAA".to_string())),
    ] {
        m.fail("PutObject", What::Header(h, v));
        let e = put(&c, "f", b"x", Condition::Overwrite).await.unwrap_err();
        assert!(matches!(e.error, Error::NotConfirmed(_)), "{e:?}");
        assert!(e.maybe_written);
    }
    // A multipart object of another size than was sent.
    m.fail(
        "HeadObject",
        What::Header("content-length", Some("5".into())),
    );
    let e = put(&c, "f", &bytes(3 * PART), Condition::Overwrite)
        .await
        .unwrap_err();
    assert!(matches!(e.error, Error::NotConfirmed(_)), "{e:?}");
    // A download that isn't what was uploaded.
    put(&c, "g", b"hello", Condition::Overwrite).await.unwrap();
    m.st()
        .buckets
        .get_mut("bucket")
        .unwrap()
        .get_mut("g")
        .unwrap()
        .data = b"hellO".to_vec();
    let d = c.get(&obj("g"), &GetOptions::default()).await.unwrap();
    let e = d.read_to(&mut Vec::new()).await;
    assert!(matches!(e, Err(Error::DownloadChecksumMismatch)), "{e:?}");
}

#[tokio::test]
async fn files_beyond_the_limits_are_refused_before_anything_is_sent() {
    let m = Mock::start(Opts::default()).await;
    let mut cfg = m.config();
    cfg.part_size = 1024;
    cfg.max_part_size = 1024;
    let c = client(cfg);
    let e = c
        .upload(
            &obj("f"),
            &mut tokio::io::empty(),
            1024 * MAX_PARTS + 1,
            &when(Condition::Overwrite),
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(e.error, Error::TooLarge(_)), "{e:?}");
    assert!(m.st().log.is_empty());
}

#[tokio::test]
async fn deleting() {
    let m = Mock::start(Opts::default()).await;
    let c = client(m.config());
    let v = ETag::parse(&m.put("f", b"1").etag).unwrap();
    m.put("f", b"2");
    let e = c.delete(&obj("f"), Some(&v)).await;
    assert!(matches!(e, Err(Error::ObjectChanged)), "{e:?}");
    assert_eq!(m.count("DeleteObject"), 0);
    m.put("f", b"1");
    c.delete(&obj("f"), Some(&v)).await.unwrap();
    assert_eq!(m.get("f"), None);
    c.delete(&obj("f"), None).await.unwrap();

    // Every server is asked to enforce it; one that can't still gets the look right before.
    m.put("f", b"1");
    m.fail("DeleteObject", What::Race("f", b"theirs"));
    let e = c.delete(&obj("f"), Some(&v)).await;
    assert!(matches!(e, Err(Error::ObjectChanged)), "{e:?}");
    assert_eq!(m.get("f").unwrap(), b"theirs");
    let no = |status, code| What::Reply(status, vec![], error_xml(code, ""));
    for no in [no(501, "NotImplemented"), no(400, "InvalidArgument")] {
        let c = client(m.config());
        m.put("f", b"1");
        m.fail("DeleteObject", no.clone());
        c.delete(&obj("f"), Some(&v)).await.unwrap();
        assert_eq!(m.get("f"), None);
        // Changed while the first request was refused.
        let c = client(m.config());
        m.put("f", b"1");
        m.fail("DeleteObject", no);
        m.fail_n("HeadObject", 1, 1, What::Race("f", b"theirs"));
        let e = c.delete(&obj("f"), Some(&v)).await;
        assert!(matches!(e, Err(Error::ObjectChanged)), "{e:?}");
        assert_eq!(m.get("f").unwrap(), b"theirs");
    }

    // The answer is lost, someone writes a new object under the name: a blind second try would delete that.
    m.put("f", b"1");
    let before = m.count("DeleteObject");
    m.fail("DeleteObject", What::DoThenClose);
    let e = c.delete(&obj("f"), None).await.unwrap_err();
    assert!(e.outcome_unknown(), "{e:?}");
    assert_eq!(m.count("DeleteObject") - before, 1);
    // "Slow down" means not done, so that is repeated.
    m.put("f", b"1");
    m.fail(
        "DeleteObject",
        What::Reply(503, vec![], error_xml("SlowDown", "")),
    );
    c.delete(&obj("f"), None).await.unwrap();
    assert_eq!(m.get("f"), None);
}

#[tokio::test]
async fn batch_delete_answers_for_every_key() {
    let m = Mock::start(Opts::default()).await;
    let c = client(m.config());
    let mut keys: Vec<Key> = (0..1500)
        .map(|i| Key::new(format!("k{i}")).unwrap())
        .collect();
    keys[3] = Key::new("a<b>&'\"ü").unwrap();
    keys[7] = Key::new("locked").unwrap();
    for k in &keys {
        m.put(k.as_str(), b"");
    }
    m.put("bystander", b"");
    let r = c.delete_many(&bucket(), &keys).await;
    assert!(r.error.is_none());
    assert_eq!(m.count("DeleteObjects"), 2);
    assert_eq!(r.results.len(), keys.len());
    for (i, (k, o)) in r.results.iter().enumerate() {
        assert_eq!(k, &keys[i]);
        assert_eq!(matches!(o, DeleteOutcome::Refused(_)), i == 7, "{k}: {o:?}");
        assert!(i == 7 || *o == DeleteOutcome::Deleted);
    }
    let left: Vec<_> = m.st().buckets["bucket"].keys().cloned().collect();
    assert_eq!(left, ["bystander", "locked"]);

    // A key the answer doesn't mention, then a lost answer: known as unknown. The rest isn't tried.
    let keys: Vec<Key> = (0..2500)
        .map(|i| Key::new(format!("n{i}")).unwrap())
        .collect();
    m.fail(
        "DeleteObjects",
        What::Replace("<Key>n5</Key>", "<Key>zz</Key>"),
    );
    m.fail("DeleteObjects", What::DoThenClose);
    let r = c.delete_many(&bucket(), &keys).await;
    assert!(r.error.unwrap().outcome_unknown());
    assert_eq!(r.results.len(), 2500);
    assert_eq!(r.results[5].1, DeleteOutcome::Unknown);
    assert_eq!(r.results[6].1, DeleteOutcome::Deleted);
    assert_eq!(r.results[1000].1, DeleteOutcome::Unknown);
    assert_eq!(r.results[2000].1, DeleteOutcome::NotTried);
    assert!(c.delete_many(&bucket(), &[]).await.results.is_empty());
}

#[tokio::test]
async fn new_folders() {
    let m = Mock::start(Opts::default()).await;
    let c = client(m.config());
    let p = |s: &str| Prefix::new(s).unwrap();
    c.new_folder(&bucket(), &p("a/b")).await.unwrap();
    assert_eq!(m.get("a/b/").unwrap(), b"");
    m.put("implied/x", b"");
    for there in ["a/b", "implied"] {
        let e = c.new_folder(&bucket(), &p(there)).await.unwrap_err();
        assert!(matches!(e.error, Error::AlreadyExists), "{e:?}");
    }
    let e = c.new_folder(&bucket(), &Prefix::root()).await;
    assert!(matches!(e.unwrap_err().error, Error::Config(_)));
}

/// "Replace this version", where the server can't be asked to enforce it.
#[tokio::test]
async fn a_version_can_be_checked_by_the_client_alone() {
    let m = Mock::start(Opts {
        conditions: Conditions::Refuse,
        ..Opts::default()
    })
    .await;
    let c = client(small_parts(&m));
    for n in [10, 2 * PART] {
        m.put("f", b"old");
        let seen = c.head(&obj("f")).await.unwrap().etag.unwrap();
        let e = put(&c, "f", &bytes(n), Condition::Replace(seen.clone()))
            .await
            .unwrap_err();
        assert!(matches!(e.error, Error::ConditionalWritesUnsupported));
        assert_eq!(m.get("f").unwrap(), b"old");
        let s = put(&c, "f", &bytes(n), Condition::ReplaceChecked(seen.clone()))
            .await
            .unwrap();
        assert_eq!(s.guarantee, Guarantee::CheckedBefore);
        assert_eq!(m.get("f").unwrap(), bytes(n));
        let e = put(&c, "f", b"x", Condition::ReplaceChecked(seen))
            .await
            .unwrap_err();
        assert!(matches!(e.error, Error::ObjectChanged), "{e:?}");
        assert_eq!(m.get("f").unwrap(), bytes(n));
    }
    // "New folder" works on such a server too.
    let dir = Prefix::new("dir").unwrap();
    c.new_folder(&bucket(), &dir).await.unwrap();
    assert_eq!(m.get("dir/").unwrap(), b"");
}

/// The look before a small upload comes after its bytes were read: reading can take as long as it likes.
#[tokio::test]
async fn an_object_that_appears_while_the_source_is_read_is_seen() {
    let m = Mock::start(Opts {
        conditions: Conditions::Ignore,
        ..Opts::default()
    })
    .await;
    let c = client(small_parts(&m));
    let (mut tx, mut rx) = tokio::io::duplex(64);
    let up = tokio::spawn(async move {
        let opts = PutOptions::default();
        let stop = CancellationToken::new();
        c.upload(&obj("f"), &mut rx, 4, &opts, &stop).await
    });
    use tokio::io::AsyncWriteExt;
    tx.write_all(b"mi").await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    m.put("f", b"theirs");
    tx.write_all(b"ne").await.unwrap();
    drop(tx);
    let e = up.await.unwrap().unwrap_err();
    assert!(matches!(e.error, Error::AlreadyExists), "{e:?}");
    assert_eq!(m.get("f").unwrap(), b"theirs");
}

/// Replacing the content of an object leaves its settings: a web page stays a web page.
#[tokio::test]
async fn a_replacement_keeps_the_settings() {
    let m = Mock::start(Opts::default()).await;
    let c = client(small_parts(&m));
    let kept = [
        ("content-type", "text/html"),
        ("cache-control", "no-store"),
        ("x-amz-meta-owner", "me"),
        ("x-amz-storage-class", "STANDARD_IA"),
        ("x-amz-server-side-encryption", "aws:kms"),
    ];
    for n in [10, 2 * PART] {
        for (tags, lost) in [(None, vec![]), (Some(()), vec!["tags"])] {
            let mut old = kept.to_vec();
            old.extend(tags.map(|()| ("x-amz-tagging-count", "1")));
            let v = ETag::parse(&m.put_with("index", b"old", &old).etag).unwrap();
            let opts = PutOptions {
                condition: Condition::Replace(v),
                content_type: Some("text/plain".into()),
            };
            let data = bytes(n);
            let stop = CancellationToken::new();
            let s = c
                .upload(&obj("index"), &mut &data[..], n as u64, &opts, &stop)
                .await
                .unwrap();
            assert_eq!(s.lost, lost);
            let now = m.obj("index").unwrap();
            assert_eq!(now.data, data);
            let want = kept.map(|(k, v)| (k.to_string(), v.to_string()));
            assert_eq!(now.headers, want.into());
        }
    }
    let opts = PutOptions {
        condition: Condition::MustNotExist,
        content_type: Some("text/plain".into()),
    };
    let stop = CancellationToken::new();
    c.upload(&obj("new"), &mut &b"x"[..], 1, &opts, &stop)
        .await
        .unwrap();
    assert_eq!(m.obj("new").unwrap().headers["content-type"], "text/plain");
}

/// The server names another region than the one that was typed: the app can show it.
#[tokio::test]
async fn the_region_in_use_is_known() {
    let m = Mock::start(Opts {
        region: "eu-west-3",
        ..Opts::default()
    })
    .await;
    let c = client(m.config());
    assert_eq!(c.region(Some(&bucket())).as_str(), "us-east-1");
    put(&c, "f", b"x", Condition::MustNotExist).await.unwrap();
    assert_eq!(c.region(Some(&bucket())).as_str(), "eu-west-3");
    assert_eq!(c.region(None).as_str(), "us-east-1");
}
