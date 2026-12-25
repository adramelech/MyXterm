//! The app ends: it waits for S3 connections to take the parts of unfinished uploads off the server. In a file of its
//! own because it counts every S3 connection of the process.

#[path = "../../s3/tests/mock/mod.rs"]
mod s3_mock;
mod s3_open;

use s3_mock::*;
use s3_open::*;
use std::time::{Duration, Instant};

#[test]
fn quitting_waits_for_the_parts_to_be_removed() {
    let (m, _stop) = server(Opts::default());
    let mut c = m.config();
    c.part_size = 5 << 20;
    let o = Open::start(login(c, vault()));
    o.ready();
    let quick = Duration::from_millis(200);
    assert!(!myxterm_files::wait_s3_closed(quick), "it is still open");

    let file = temp().join("f");
    std::fs::write(&file, vec![1; 11 << 20]).unwrap();
    m.fail("CompleteMultipartUpload", What::Silence);
    o.files.upload(file, "/bucket");
    let end = Instant::now() + Duration::from_secs(20);
    while m.count("CompleteMultipartUpload") == 0 {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(m.st().uploads.len(), 1);
    drop(o.files);
    assert!(myxterm_files::wait_s3_closed(Duration::from_secs(20)));
    assert!(m.st().uploads.is_empty());
    assert!(myxterm_files::wait_s3_closed(Duration::ZERO), "none left");
}
