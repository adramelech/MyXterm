//! One run against a real server, never by itself: `cargo test -p myxterm-s3 --test live -- --ignored --nocapture`
//! with these variables:
//!
//! - `MYXTERM_S3_BUCKET`, `MYXTERM_S3_ACCESS_KEY`, `MYXTERM_S3_SECRET_KEY`, optionally `MYXTERM_S3_SESSION_TOKEN`
//! - `MYXTERM_S3_REGION` (default `us-east-1`)
//! - `MYXTERM_S3_ENDPOINT`: `https://host[:port]` of a compatible server; without it, AWS
//! - `MYXTERM_S3_VIRTUAL_HOST=1`: the bucket in the host name (AWS always does that)
//! - `MYXTERM_S3_ALLOW_UNENCRYPTED=1`: needed for an `http://` endpoint
//!
//! It writes about 11 MiB under a new folder with a random name and deletes exactly the objects it made.
//! If it fails halfway, that folder (`myxterm-live-test-…`) stays.

use myxterm_s3::*;
use std::hash::{BuildHasher, Hasher, RandomState};
use zeroize::Zeroizing;

fn var(name: &str) -> Option<String> {
    std::env::var(format!("MYXTERM_S3_{name}"))
        .ok()
        .filter(|v| !v.is_empty())
}

fn need(name: &str) -> String {
    var(name).unwrap_or_else(|| panic!("MYXTERM_S3_{name} isn't set"))
}

fn config() -> Config {
    let region = Region::new(&var("REGION").unwrap_or("us-east-1".into())).unwrap();
    let endpoint = match var("ENDPOINT") {
        None => Endpoint::aws(region),
        Some(url) => {
            let addressing = match var("VIRTUAL_HOST") {
                Some(_) => Addressing::VirtualHost,
                None => Addressing::Path,
            };
            let security = match var("ALLOW_UNENCRYPTED") {
                Some(_) if url.starts_with("http://") => Security::Unencrypted,
                _ => Security::Tls,
            };
            Endpoint::from_url(&url, region, addressing, security)
        }
    };
    let mut c = Config::new(endpoint.unwrap());
    c.part_size = MIN_PART_SIZE;
    c
}

#[tokio::test]
#[ignore = "needs a real server and an access key, given by environment variables"]
async fn a_round_trip_on_a_real_server() {
    let secret = |n| Zeroizing::new(need(n));
    let creds = Credentials::new(
        secret("ACCESS_KEY"),
        secret("SECRET_KEY"),
        var("SESSION_TOKEN").map(Zeroizing::new),
    )
    .unwrap();
    let c = Client::new(config(), creds).unwrap();
    let bucket = BucketName::new(&need("BUCKET")).unwrap();
    let cancel = CancellationToken::new();
    match c.list_buckets().await {
        Ok(b) => println!("{} buckets, {} unusable", b.buckets.len(), b.skipped.count),
        Err(e) => println!("listing buckets: {e}"),
    }
    c.check_bucket(&bucket).await.unwrap();

    let rand = RandomState::new().build_hasher().finish();
    let dir = Prefix::new(&format!("myxterm-live-test-{rand:016x}")).unwrap();
    let object = |name: &str| Object::new(bucket.clone(), dir.file(name).unwrap());
    let mut made = vec![dir.marker().unwrap()];
    c.new_folder(&bucket, &dir).await.unwrap();
    let writes = c.probe_conditional_writes(&bucket, &dir).await.unwrap();
    println!("conditional writes: {writes:?}");
    let condition = match writes {
        ConditionalWrites::Enforced => Condition::MustNotExist,
        _ => Condition::CheckedBefore,
    };
    let opts = PutOptions {
        condition: condition.clone(),
        content_type: Some("text/plain".into()),
    };

    let small = b"hello from the live test".to_vec();
    let large: Vec<u8> = (0..MIN_PART_SIZE as usize + 12_345)
        .map(|i| (i * 31 % 253) as u8)
        .collect();
    for (name, data) in [("small ä+&'().txt", &small), ("large.bin", &large)] {
        let o = object(name);
        made.push(o.key.clone());
        let len = data.len() as u64;
        let s = c
            .upload(&o, &mut &data[..], len, &opts, &cancel)
            .await
            .unwrap();
        println!("{name}: {s:?}");
        let e = c.upload(&o, &mut &data[..], len, &opts, &cancel).await;
        assert!(matches!(e.unwrap_err().error, Error::AlreadyExists));
        let mut back = Vec::new();
        let d = c.get(&o, &GetOptions::default()).await.unwrap();
        println!("{name}: checked by {:?}", d.read_to(&mut back).await);
        assert!(back == *data);
        let part = GetOptions {
            range: Some(ByteRange {
                start: 5,
                end: Some(9),
            }),
            if_match: Some(s.etag),
        };
        let mut back = Vec::new();
        let d = c.get(&o, &part).await.unwrap();
        d.read_to(&mut back).await.unwrap();
        assert_eq!(back, data[5..=9]);
    }
    let l = c.list_folder(&bucket, &dir).await.unwrap();
    assert_eq!((l.files.len(), l.skipped.count, l.marker), (2, 0, true));

    let copy = CopyOptions {
        condition,
        source: None,
    };
    made.push(object("renamed").key);
    let r = c
        .rename(
            &object("small ä+&'().txt"),
            &object("renamed"),
            &copy,
            &cancel,
        )
        .await;
    println!("rename: {r:?}");
    r.unwrap();
    let e = c.head(&object("small ä+&'().txt")).await;
    assert!(matches!(e, Err(Error::NotFound)), "{e:?}");

    let r = c.delete_many(&bucket, &made).await;
    println!("delete: {r:?}");
    assert!(r.results.iter().all(|(_, o)| *o == DeleteOutcome::Deleted));
    assert!(c.open_uploads().is_empty());
    let l = c.list_folder(&bucket, &dir).await.unwrap();
    assert!(l.files.is_empty() && !l.marker);
}
