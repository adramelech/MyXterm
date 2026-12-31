//! The S3 back end through [`Files`], against the mock server of crates/s3 (it checks every signature). Data-loss cases
//! first: whatever goes wrong, the old object is whole, a stranger's object is never replaced without a question, and
//! an answer that was lost is told as that.

#[path = "../../s3/tests/mock/mod.rs"]
mod s3_mock;
mod s3_open;

use myxterm_files::{
    Commit, ConflictChoice, ConflictPolicy, DeleteItem, Event, Mode, Op, SourceAfter,
    UnfinishedUpload, UploadState, Verified,
};
use myxterm_s3::Config;
use s3_mock::*;
use s3_open::*;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const PART: usize = 64 * 1024;

struct T {
    m: Mock,
    o: Open,
    dir: PathBuf,
    _stop: tokio::sync::oneshot::Sender<()>,
}

fn start_with(opts: Opts, change: impl FnOnce(&mut Config)) -> T {
    let (m, stop) = server(opts);
    let mut c = m.config();
    c.part_size = PART as u64;
    change(&mut c);
    let o = Open::start(login(c, vault()));
    assert_eq!(o.ready(), "/bucket");
    T {
        m,
        o,
        dir: temp(),
        _stop: stop,
    }
}

fn start(conditions: Conditions) -> T {
    start_with(
        Opts {
            conditions,
            ..Opts::default()
        },
        |_| {},
    )
}

fn bytes(n: usize, seed: u8) -> Vec<u8> {
    (0..n).map(|i| (i * 31 % 251) as u8 ^ seed).collect()
}

/// The two ways an object is written: one request, and in parts.
const SIZES: [(usize, &str); 2] = [(1000, "PutObject"), (3 * PART, "CompleteMultipartUpload")];

impl T {
    fn file(&self, name: &str, data: &[u8]) -> PathBuf {
        let p = self.dir.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, data).unwrap();
        p
    }

    fn upload(&self, data: &[u8]) -> u64 {
        self.o.files.upload(self.file("f", data), "/bucket")
    }

    fn done(&self) -> (String, Verified, Commit, SourceAfter) {
        match self.o.next() {
            Event::TransferDone {
                local_or_remote,
                verified,
                commit,
                source,
                ..
            } => (local_or_remote, verified, commit, source),
            e => panic!("expected TransferDone, got {e:?}"),
        }
    }

    fn failed(&self) -> String {
        match self.o.next() {
            Event::TransferFailed { message, .. } => message,
            e => panic!("expected TransferFailed, got {e:?}"),
        }
    }

    fn unknown(&self) -> String {
        match self.o.next() {
            Event::TransferUnknown {
                target, message, ..
            } => {
                assert_eq!(target, "/bucket/f");
                message
            }
            e => panic!("expected TransferUnknown, got {e:?}"),
        }
    }

    /// The question about `/bucket/f`, and the size it shows for the server's file.
    fn asked(&self) -> (u64, u64) {
        match self.o.next() {
            Event::Conflict {
                id,
                upload: true,
                target,
                remote_size,
                ..
            } => {
                assert_eq!(target, "/bucket/f");
                (id, remote_size)
            }
            e => panic!("expected Conflict, got {e:?}"),
        }
    }

    fn answer(&self, id: u64, c: ConflictChoice) {
        self.o.files.resolve(id, c, false);
    }

    fn operate(&self, dir: &str, op: Op) -> Result<Vec<String>, String> {
        self.o.files.operate(dir, op, 2);
        match self.o.next() {
            Event::Listing { entries, .. } => Ok(names(&entries)),
            Event::OperationFailed { message } => {
                self.o.listing();
                Err(message)
            }
            e => panic!("{e:?}"),
        }
    }

    fn delete(&self, dir: &str, name: &str, is_dir: bool) -> Result<Vec<String>, String> {
        let items = vec![DeleteItem::new(name, is_dir)];
        self.operate(
            dir,
            Op::Delete {
                items,
                recursive: is_dir,
            },
        )
    }

    fn rename(&self, dir: &str, from: &str, to: &str) -> Result<Vec<String>, String> {
        let (from, to) = (from.into(), to.into());
        self.operate(dir, Op::Rename { from, to })
    }

    fn until(&self, what: &str, ok: impl Fn(&Mock) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !ok(&self.m) {
            assert!(Instant::now() < end, "{what}: {:?}", self.m.ops());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Closing the connection also ends its last requests.
    fn close(self) -> Mock {
        self.close_and_hear().0
    }

    /// Also what was told of unfinished uploads since the start.
    fn close_and_hear(self) -> (Mock, Vec<(String, UploadState)>) {
        let T { m, o, .. } = self;
        let Open {
            files,
            rx,
            unfinished,
        } = o;
        let mut told = unfinished.into_inner();
        drop(files);
        // The worker holds the other end until it is through.
        while let Ok(e) = rx.recv_timeout(Duration::from_secs(20)) {
            if let Event::UnfinishedUpload { upload, state } = e {
                told.push((upload.upload_id, state));
            }
        }
        (m, told)
    }

    /// The handle is dropped: the uploads that end as unknown, until the worker is through.
    fn heard_after_the_end(self) -> Vec<(u64, String)> {
        let Open { files, rx, .. } = self.o;
        drop(files);
        let mut heard = Vec::new();
        while let Ok(e) = rx.recv_timeout(Duration::from_secs(20)) {
            match e {
                Event::TransferUnknown { id, target, .. } => heard.push((id, target)),
                Event::FolderDone {
                    id, at, summary, ..
                } if summary.unknown == 1 && summary.files == 0 => heard.push((id, at)),
                Event::TransferDone { .. } | Event::TransferFailed { .. } => panic!("{e:?}"),
                _ => {}
            }
        }
        heard
    }

    /// The next word about an unfinished upload of `/bucket/f`.
    fn unfinished(&self) -> (UnfinishedUpload, UploadState) {
        loop {
            match self.o.rx.recv_timeout(Duration::from_secs(20)).unwrap() {
                Event::UnfinishedUpload { upload, state } => {
                    assert_eq!(upload.path, "/bucket/f");
                    return (upload, state);
                }
                Event::TransferStarted { .. } | Event::TransferProgress { .. } => {}
                e => panic!("{e:?}"),
            }
        }
    }
}

fn entries(dir: &Path) -> Vec<String> {
    let all = std::fs::read_dir(dir).unwrap();
    let mut n: Vec<_> = all
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    n.sort();
    n
}

// -- Uploads.

#[test]
fn uploads_arrive_whole_and_are_called_what_they_are() {
    for conditions in [Conditions::Enforce, Conditions::Ignore, Conditions::Refuse] {
        let t = start(conditions);
        for n in [0, 1, PART, PART + 1, 5 * PART + 7] {
            let data = bytes(n, 1);
            let name = format!("ü {n}.bin");
            t.o.files.upload(t.file(&name, &data), "/bucket/new/dir");
            let (at, verified, commit, _) = t.done();
            assert_eq!(at, format!("/bucket/new/dir/{name}"));
            assert_eq!(t.m.get(&format!("new/dir/{name}")).unwrap(), data);
            assert!(matches!(verified, Verified::Size { .. }), "{verified:?}");
            // Nothing has shown yet that this server looks at the condition.
            assert_eq!(commit, Commit::ObjectChecked);
        }
        assert!(t.m.st().uploads.is_empty() && t.m.st().bad.is_empty());
        assert_eq!(t.o.names("/bucket/new"), ["dir/"]);
    }
}

#[test]
fn an_existing_object_is_asked_about_and_only_the_shown_version_is_replaced() {
    for (n, _) in SIZES {
        let t = start(Conditions::Enforce);
        t.m.put("f", b"old");
        let data = bytes(n, 2);
        // Kept.
        let id = t.upload(&data);
        assert_eq!(t.asked(), (id, 3));
        t.answer(id, ConflictChoice::Skip);
        assert!(matches!(t.o.next(), Event::TransferSkipped { .. }));
        assert_eq!(t.m.get("f").unwrap(), b"old");
        // Both kept.
        let id = t.upload(&data);
        t.asked();
        t.answer(id, ConflictChoice::Rename);
        assert_eq!(t.done().0, "/bucket/f (1)");
        assert_eq!(t.m.get("f").unwrap(), b"old");
        assert_eq!(t.m.get("f (1)").unwrap(), data);
        // Another version of the same size and time while the question is open: asked again.
        let id = t.upload(&data);
        t.asked();
        t.m.put("f", b"OLD");
        t.answer(id, ConflictChoice::Overwrite);
        assert_eq!(t.asked(), (id, 3));
        assert_eq!(t.m.get("f").unwrap(), b"OLD");
        t.answer(id, ConflictChoice::Overwrite);
        t.done();
        assert_eq!(t.m.get("f").unwrap(), data);
        assert!(t.m.st().uploads.is_empty());
    }
}

/// Someone writes the free name in the instant before our commit reaches the server.
#[test]
fn an_object_that_appears_at_the_commit_is_never_replaced_unasked() {
    for (n, commit) in SIZES {
        let t = start(Conditions::Enforce);
        t.m.fail(commit, What::Race("f", b"theirs"));
        let data = bytes(n, 3);
        let id = t.upload(&data);
        assert_eq!(t.asked(), (id, 6));
        assert_eq!(t.m.get("f").unwrap(), b"theirs");
        assert!(t.m.st().uploads.is_empty());
        t.answer(id, ConflictChoice::Overwrite);
        // The server has shown that it enforces "must not exist", which says nothing about "still this version".
        assert_eq!(t.done().2, Commit::ObjectChecked);
        t.m.st().buckets.get_mut("bucket").unwrap().clear();
        t.upload(&data);
        assert_eq!(t.done().2, Commit::Object);
        assert_eq!(t.m.get("f").unwrap(), data);
    }
}

/// The user agreed to replace one version, and it is another one by the time of the commit.
#[test]
fn an_object_replaced_at_the_commit_is_asked_about_again() {
    for (n, commit) in SIZES {
        let t = start(Conditions::Enforce);
        t.m.put("f", b"old");
        let id = t.upload(&bytes(n, 4));
        t.asked();
        t.m.fail(commit, What::Race("f", b"new"));
        t.answer(id, ConflictChoice::Overwrite);
        assert_eq!(t.asked(), (id, 3));
        assert_eq!(t.m.get("f").unwrap(), b"new");
        t.answer(id, ConflictChoice::Skip);
        assert!(matches!(t.o.next(), Event::TransferSkipped { .. }));
        assert_eq!(t.m.get("f").unwrap(), b"new");
        assert!(t.m.st().uploads.is_empty());
    }
}

/// A standing "replace all" covers the object as it is now; one that went away leaves a free name.
#[test]
fn a_policy_decides_about_a_change_at_the_commit() {
    for (n, commit) in SIZES {
        let t = start(Conditions::Enforce);
        let data = bytes(n, 5);
        for (policy, at) in [
            (ConflictPolicy::Overwrite, "/bucket/f"),
            (ConflictPolicy::Rename, "/bucket/f (1)"),
        ] {
            t.m.st().buckets.get_mut("bucket").unwrap().clear();
            t.o.files.set_conflict_policy(policy);
            t.m.fail(commit, What::Race("f", b"theirs"));
            t.upload(&data);
            assert_eq!(t.done().0, at);
            assert_eq!(t.m.get(&at[8..]).unwrap(), data);
        }
        assert_eq!(t.m.get("f").unwrap(), b"theirs");
        t.o.files.set_conflict_policy(ConflictPolicy::Overwrite);
        t.m.fail(commit, What::Reply(404, vec![], error_xml("NoSuchKey", "")));
        t.m.put("f", b"old");
        t.upload(&data);
        t.done();
        assert_eq!(t.m.get("f").unwrap(), data);
    }
}

/// Servers that ignore or refuse conditions: the look right before the commit still sees what appeared while the
/// parts were sent.
#[test]
fn without_enforced_conditions_a_change_during_the_upload_is_seen() {
    for conditions in [Conditions::Ignore, Conditions::Refuse] {
        let t = start(conditions);
        // Refuse: the first attempt only finds that out.
        let skip = if conditions == Conditions::Refuse {
            3
        } else {
            0
        };
        let race = What::Race("f", b"theirs");
        t.m.fail_n("UploadPart", skip, 1, race.clone());
        let id = t.upload(&bytes(3 * PART, 6));
        assert_eq!(t.asked(), (id, 6));
        assert_eq!(t.m.get("f").unwrap(), b"theirs");
        t.m.fail("UploadPart", What::Race("f", b"THEIRS"));
        t.answer(id, ConflictChoice::Overwrite);
        assert_eq!(t.asked(), (id, 6));
        assert_eq!(t.m.get("f").unwrap(), b"THEIRS");
        t.answer(id, ConflictChoice::Overwrite);
        assert_eq!(t.done().2, Commit::ObjectChecked);
        assert!(t.m.st().uploads.is_empty());
    }
}

#[test]
fn a_folder_with_the_name_is_not_a_file_to_replace() {
    let t = start(Conditions::Enforce);
    t.m.put("f/x", b"x");
    t.o.files.set_conflict_policy(ConflictPolicy::Overwrite);
    t.upload(b"new");
    assert!(t.failed().contains("a folder named f"));
    assert_eq!(t.m.count("PutObject"), 0);
}

#[test]
fn cancelling_leaves_the_old_object_and_no_open_upload() {
    let t = start(Conditions::Enforce);
    t.o.files.set_conflict_policy(ConflictPolicy::Overwrite);
    t.m.put("f", b"old");
    // In the second part.
    t.m.fail_n("UploadPart", 1, 1, What::Silence);
    let id = t.upload(&bytes(4 * PART, 7));
    t.until("the second part", |m| m.count("UploadPart") == 2);
    assert_eq!(t.m.st().uploads.len(), 1);
    t.o.files.cancel(id);
    assert!(matches!(t.o.next(), Event::TransferCancelled { .. }));
    assert_eq!(t.m.get("f").unwrap(), b"old");
    assert!(t.m.st().uploads.is_empty());
    assert_eq!(t.m.count("CompleteMultipartUpload"), 0);
    // Closing the tab in the middle is the same.
    t.m.fail_n("UploadPart", 1, 1, What::Silence);
    t.upload(&bytes(4 * PART, 7));
    t.until("the second part", |m| m.count("UploadPart") == 4);
    let m = t.close();
    assert_eq!(m.get("f").unwrap(), b"old");
    assert!(m.st().uploads.is_empty());
}

#[test]
fn parts_that_could_not_be_removed_are_named_and_tried_again_at_the_end() {
    let t = start(Conditions::Enforce);
    let no = || What::Reply(403, vec![], error_xml("AccessDenied", "no"));
    t.m.fail_n("UploadPart", 1, 1, no());
    t.m.fail("AbortMultipartUpload", no());
    t.upload(&bytes(3 * PART, 8));
    let m = t.failed();
    assert!(
        m.contains("no (AccessDenied)") && m.contains("nothing was written"),
        "{m}"
    );
    assert!(m.contains("bucket/f are still stored"), "{m}");
    // A cancel says it too: "cancelled" alone would hide what is left.
    t.m.fail_n("UploadPart", 1, 1, What::Silence);
    t.m.fail("AbortMultipartUpload", no());
    let before = t.m.count("UploadPart");
    let id = t.upload(&bytes(3 * PART, 8));
    t.until("the second part", |m| m.count("UploadPart") == before + 2);
    t.o.files.cancel(id);
    let m = t.failed();
    assert!(
        m.starts_with("cancelled") && m.contains("still stored"),
        "{m}"
    );
    assert_eq!(t.m.st().uploads.len(), 2);
    let (m, told) = t.close_and_hear();
    assert!(m.st().uploads.is_empty());
    let (one, two) = ("upload+1/=".to_string(), "upload+2/=".to_string());
    let of = |id: &str| -> Vec<_> {
        let mine = told.iter().filter(|(i, _)| i == id);
        mine.map(|(_, s)| s.clone()).collect()
    };
    assert_eq!(of(&one), [UploadState::Kept, UploadState::Removed]);
    assert_eq!(of(&two), [UploadState::Kept, UploadState::Removed]);
    assert_eq!(m.get("f"), None);
}

/// The commit was sent and the connection broke: not "done", not "failed", and nothing sends it again.
#[test]
fn a_lost_answer_is_unknown_and_never_repeated() {
    for (n, commit) in SIZES {
        for (what, written) in [(What::DoThenClose, true), (What::Close, false)] {
            let t = start(Conditions::Enforce);
            t.o.files.set_conflict_policy(ConflictPolicy::Overwrite);
            t.o.files.set_retry_wait(Duration::from_millis(1));
            t.m.put("f", b"old");
            t.m.fail(commit, what);
            t.upload(&bytes(n, 9));
            let m = t.unknown();
            assert!(m.contains("may or may not") && m.contains("look at"), "{m}");
            assert_eq!(m.contains("still stored"), n > PART, "{m}");
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(t.m.count(commit), 1, "sent once");
            let now = t.m.get("f").unwrap();
            assert_eq!(
                now,
                if written {
                    bytes(n, 9)
                } else {
                    b"old".to_vec()
                }
            );
            // Left alone while the server may be putting it together. At the end it is asked about, and what the
            // server still has is removed: later nobody would know of it.
            assert_eq!(t.m.count("AbortMultipartUpload"), 0);
            let (m, told) = t.close_and_hear();
            assert!(m.st().uploads.is_empty());
            let states: Vec<_> = told.into_iter().map(|(_, s)| s).collect();
            let end = if written {
                UploadState::Gone
            } else {
                UploadState::Removed
            };
            let want = [UploadState::Kept, end];
            assert_eq!(states, want[..if n > PART { 2 } else { 0 }]);
        }
    }
}

/// The tab is closed, or connected again, while the last step has no answer: the file may be there. Said for an empty
/// one too, whose bytes tell nothing, and in the summary of a folder.
#[test]
fn a_commit_given_up_with_the_connection_is_unknown() {
    let sizes = [(0, "PutObject"), SIZES[0], SIZES[1]];
    for (n, commit) in sizes {
        let t = start(Conditions::Enforce);
        t.m.fail(commit, What::Silence);
        let id = t.upload(&bytes(n, 4));
        t.until("the commit", |m| m.count(commit) == 1);
        assert_eq!(
            t.heard_after_the_end(),
            [(id, "/bucket/f".to_string())],
            "{n}"
        );
    }
    let t = start(Conditions::Enforce);
    t.file("tree/a", b"a");
    t.m.fail_n("PutObject", 1, 1, What::Silence);
    let tree = t.dir.join("tree");
    let id = (t.o.files).upload_batch_as(vec![tree], "/bucket", Mode::Copy)[0];
    t.until("the file", |m| m.count("PutObject") == 2);
    assert_eq!(t.heard_after_the_end(), [(id, "/bucket/tree".to_string())]);

    // Before that step nothing can be there.
    let t = start(Conditions::Enforce);
    t.m.fail("UploadPart", What::Silence);
    t.upload(&bytes(2 * PART, 4));
    t.until("a part", |m| m.count("UploadPart") > 0);
    assert!(t.heard_after_the_end().is_empty());
}

/// An old connection still talks for a moment: what it says of its transfers can't be meant for the next one's.
#[test]
fn transfers_of_two_connections_have_different_ids() {
    let ids = [0, 1].map(|_| start(Conditions::Enforce).upload(b"x"));
    assert_ne!(ids[0], ids[1]);
}

#[test]
fn a_cancel_after_the_commit_was_sent_is_unknown_too() {
    let t = start(Conditions::Enforce);
    t.m.fail("CompleteMultipartUpload", What::Silence);
    let id = t.upload(&bytes(2 * PART, 10));
    t.until("the commit", |m| m.count("CompleteMultipartUpload") == 1);
    t.o.files.cancel(id);
    assert!(t.unknown().contains("already on its way"));
}

/// A folder counts it apart, and a move keeps the source.
#[test]
fn an_unknown_file_in_a_moved_folder_keeps_its_source() {
    let t = start(Conditions::Enforce);
    t.file("tree/a", b"a");
    t.file("tree/b", b"b");
    t.m.fail("PutObject", What::DoThenReply(200, vec![])); // the folder's own marker
    t.m.fail_n("PutObject", 1, 1, What::Close);
    let tree = t.dir.join("tree");
    let id =
        t.o.files
            .upload_batch_as(vec![tree.clone()], "/bucket", Mode::Move);
    match t.o.next() {
        Event::FolderDone {
            id: got, summary, ..
        } => {
            assert_eq!(id, [got]);
            assert_eq!((summary.files, summary.unknown, summary.failed), (1, 1, 0));
            assert_eq!(summary.moved, Some((1, 2)));
            assert!(!summary.complete());
            assert!(summary.describe().contains("1 with an unknown outcome"));
            assert_eq!(summary.errors.len(), 1);
        }
        e => panic!("{e:?}"),
    }
    assert_eq!(entries(&tree).len(), 1);
}

/// A server that stops answering in the middle: given up, tidied up, and started again by the queue.
#[test]
fn a_stalled_upload_is_tried_again_from_the_start() {
    let t = start_with(Opts::default(), |c| {
        c.answer_timeout = Duration::from_millis(200);
        c.stall_timeout = Duration::from_millis(200);
        c.retries = 1;
    });
    t.o.files.set_retry_wait(Duration::from_millis(1));
    t.m.fail_n("UploadPart", 1, 2, What::Silence);
    let data = bytes(3 * PART, 11);
    t.upload(&data);
    match t.o.next() {
        Event::TransferRetry { attempt: 1, .. } => {}
        e => panic!("{e:?}"),
    }
    t.done();
    assert_eq!(t.m.get("f").unwrap(), data);
    assert_eq!(t.m.count("AbortMultipartUpload"), 1);
    assert!(t.m.st().uploads.is_empty());
}

#[test]
fn two_files_move_at_once() {
    let t = start_with(Opts::default(), |c| {
        c.answer_timeout = Duration::from_secs(1)
    });
    // The first one hangs in its second part until the client gives that request up.
    t.m.fail_n("UploadPart", 1, 1, What::Silence);
    let big =
        t.o.files
            .upload(t.file("big", &bytes(3 * PART, 12)), "/bucket");
    t.until("the big one", |m| m.count("UploadPart") == 2);
    let small = t.o.files.upload(t.file("small", b"small"), "/bucket");
    let ids: Vec<u64> = (0..2)
        .map(|_| match t.o.next() {
            Event::TransferDone { id, .. } => id,
            e => panic!("{e:?}"),
        })
        .collect();
    assert_eq!(ids, [small, big]);
    assert_eq!(t.m.get("big").unwrap(), bytes(3 * PART, 12));
    // And two in parts that take turns, each whole at the end.
    let a =
        t.o.files
            .upload(t.file("a", &bytes(9 * PART, 13)), "/bucket");
    let b =
        t.o.files
            .upload(t.file("b", &bytes(9 * PART + 1, 14)), "/bucket");
    t.done();
    t.done();
    assert!(a != b);
    assert_eq!(t.m.get("a").unwrap(), bytes(9 * PART, 13));
    assert_eq!(t.m.get("b").unwrap(), bytes(9 * PART + 1, 14));
}

/// A file that changes while it is read is read once more: what is committed is what is there now, never a mix
/// (BUG-246).
#[test]
fn a_local_file_that_changes_is_read_again() {
    let t = start_with(Opts::default(), |c| {
        c.answer_timeout = Duration::from_secs(1)
    });
    t.o.files.set_conflict_policy(ConflictPolicy::Overwrite);
    t.m.put("f", b"old");
    // Longer, shorter, and written anew with the same length.
    for len in [17 * PART, 8 * PART, 16 * PART] {
        let before = t.m.count("UploadPart");
        t.m.fail_n("UploadPart", 0, 1, What::Silence); // until it is given up
        // More than the pipe and the parts in flight hold, so that reading isn't over yet.
        t.upload(&bytes(16 * PART, 15));
        t.until("a part", |m| m.count("UploadPart") > before);
        let f = std::fs::OpenOptions::new()
            .write(true)
            .open(t.dir.join("f"));
        let f = f.unwrap();
        f.set_len(len as u64).unwrap();
        f.set_modified(std::time::SystemTime::now() - Duration::from_secs(60))
            .unwrap();
        t.done();
        let now = std::fs::read(t.dir.join("f")).unwrap();
        assert_eq!(now.len(), len);
        assert!(t.m.get("f").unwrap() == now, "{len}");
        assert!(t.m.st().uploads.is_empty());
    }
}

// -- Downloads.

#[test]
fn downloads_are_whole_or_nothing() {
    let t = start_with(Opts::default(), |c| c.stored_checksums = true);
    let get = |key: &str| {
        t.o.files
            .download(format!("/bucket/{key}"), t.dir.join("in"))
    };
    let read = |name: &str| std::fs::read(t.dir.join("in").join(name)).unwrap();
    std::fs::create_dir(t.dir.join("in")).unwrap();
    // A stored SHA-256 is compared; without one it is the size.
    t.upload(b"with a checksum");
    assert!(matches!(t.done().1, Verified::Sha256(_)));
    get("f");
    assert!(matches!(t.done().1, Verified::Sha256(_)));
    assert_eq!(read("f"), b"with a checksum");
    let data = bytes(10 * PART, 16);
    t.m.put("plain", &data);
    get("plain");
    let how = t.done().1;
    assert!(
        matches!(&how, Verified::Size { checksum_unavailable: Some(why) } if why.contains("keeps no SHA-256")),
        "{how:?}"
    );
    assert_eq!(read("plain"), data);
    let time = std::fs::metadata(t.dir.join("in/plain")).unwrap();
    let time = time
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH);
    assert_eq!(time.unwrap().as_secs(), 1_767_323_045);
    std::fs::remove_dir_all(t.dir.join("in")).unwrap();
    std::fs::create_dir(t.dir.join("in")).unwrap();

    // Broken twice: it goes on where it stopped, with the same version only.
    t.m.fail_n("GetObject", 0, 2, What::Cut(3 * PART));
    get("plain");
    t.done();
    assert_eq!(read("plain"), data);
    let last = t.m.last("GetObject");
    assert_eq!(last.headers["range"], format!("bytes={}-", 6 * PART));
    assert!(last.headers.contains_key("if-match"));
    std::fs::remove_file(t.dir.join("in/plain")).unwrap();

    // Another version in between: an error, never a mixture.
    t.m.fail("GetObject", What::Cut(3 * PART));
    t.m.fail("GetObject", What::Race("plain", b"another version"));
    get("plain");
    let m = t.failed();
    assert!(m.contains("changed on the server"), "{m}");
    // Bytes that aren't the ones the checksum was stored for.
    t.m.fail("GetObject", What::Replace("checksum", "Checksum"));
    get("f");
    let m = t.failed();
    assert!(m.contains("checksum"), "{m}");
    assert!(entries(&t.dir.join("in")).is_empty());
}

/// Replaced after the look and before the first byte, by something of the same size.
#[test]
fn a_download_is_of_the_version_that_was_looked_at() {
    let t = start(Conditions::Enforce);
    std::fs::create_dir(t.dir.join("in")).unwrap();
    t.m.put("f", b"old");
    t.m.fail("GetObject", What::Race("f", b"new"));
    t.o.files.download("/bucket/f", t.dir.join("in"));
    assert!(t.failed().contains("changed on the server"));
    assert!(entries(&t.dir.join("in")).is_empty());
    t.o.files.download("/bucket/f", t.dir.join("in"));
    t.done();
    assert_eq!(std::fs::read(t.dir.join("in/f")).unwrap(), b"new");
}

// -- Browsing and operations.

#[test]
fn names_that_cannot_be_shown_are_counted() {
    let t = start(Conditions::Enforce);
    for k in [
        "d/file",
        "d/sub/x",
        "d/line\nbreak",
        "d//double",
        "d/../up",
        "d/back\\slash",
        // One name for two things: the one with content is shown.
        "d/both",
        "d/both/x",
        "d/empty",
        "d/empty/x",
    ] {
        t.m.put(k, if k == "d/empty" { b"" } else { b"x" });
    }
    let (all, hidden) = t.o.list("/bucket/d");
    assert_eq!(names(&all), ["empty/", "sub/", "both", "file"]);
    assert_eq!((hidden.entries, hidden.more), (4 + 2, false));
    let file = all.iter().find(|e| e.name == "file").unwrap();
    assert_eq!((file.size, file.mtime), (1, Some(1_767_323_045)));
    // A folder that isn't there and an empty one are the same; a file is a file.
    assert_eq!(t.o.names("/bucket/nothing"), [""; 0]);
    t.o.files.list("/bucket/d/file", 3);
    assert!(matches!(t.o.next(), Event::NotADirectory { size: 1, .. }));
    // What a deleted folder still holds is said, and stays.
    let m = t.delete("/bucket", "d", true).unwrap_err();
    assert!(m.contains("isn't empty") && m.contains("can't read"), "{m}");
    assert!(t.m.get("d/line\nbreak").is_some() && t.m.get("d//double").is_some());
    assert!(t.m.get("d/file").is_none());
}

#[test]
fn folders_are_markers_and_prefixes() {
    let t = start(Conditions::Enforce);
    t.o.files.mkdir("/bucket", "new", 1);
    assert_eq!(names(&t.o.listing().0), ["new/"]);
    assert_eq!(t.m.get("new/").unwrap(), b"");
    t.m.put("implied/x", b"x");
    t.m.put("file", b"x");
    for name in ["new", "implied", "file"] {
        t.o.files.mkdir("/bucket", name, 1);
        match t.o.next() {
            Event::OperationFailed { message } => {
                assert!(message.contains("already exists"), "{message}");
            }
            e => panic!("{e:?}"),
        }
        t.o.listing();
    }
    // Without a marker the folder goes with its last file; with one, by its marker.
    assert_eq!(
        t.delete("/bucket", "implied", true).unwrap(),
        ["new/", "file"]
    );
    assert_eq!(t.delete("/bucket", "new", true).unwrap(), ["file"]);
    // Not recursive, and something is in it.
    t.m.put("full/", b"");
    t.m.put("full/x", b"x");
    let items = vec![DeleteItem::new("full", true)];
    let op = Op::Delete {
        items,
        recursive: false,
    };
    assert!(
        t.operate("/bucket", op)
            .unwrap_err()
            .contains("isn't empty")
    );
    assert!(t.m.get("full/x").is_some() && t.m.get("full/").is_some());
    // Data in the marker itself: shown as something hidden, and never deleted.
    t.m.put("data/", b"somebody's data");
    let (all, hidden) = t.o.list("/bucket/data");
    assert!(all.is_empty() && hidden.entries == 1);
    let m = t.delete("/bucket", "data", true).unwrap_err();
    assert!(m.contains("15 bytes of data"), "{m}");
    assert!(t.m.get("data/").is_some());
    // The whole tree, counted first.
    for i in 0..30 {
        t.m.put(&format!("tree/{}/{i}", i % 3), b"x");
    }
    t.o.files.count("/bucket", vec!["tree".into()], 5);
    match t.o.next() {
        Event::Counted {
            items, truncated, ..
        } => assert_eq!((items, truncated), (34, false)),
        e => panic!("{e:?}"),
    }
    t.delete("/bucket", "tree", true).unwrap();
    assert!(
        !t.m.st().buckets["bucket"]
            .keys()
            .any(|k| k.starts_with("tree"))
    );
}

#[test]
fn buckets_are_shown_and_never_touched() {
    let t = start(Conditions::Enforce);
    t.m.st().buckets.insert("other".into(), Default::default());
    t.m.put("x", b"x");
    assert_eq!(t.o.names("/"), ["bucket/", "other/"]);
    for r in [
        t.delete("/", "bucket", true),
        t.rename("/", "other", "another"),
    ] {
        assert!(r.unwrap_err().contains("buckets aren't"));
    }
    t.o.files.mkdir("/", "created", 1);
    match t.o.next() {
        Event::OperationFailed { message } => assert!(message.contains("buckets aren't")),
        e => panic!("{e:?}"),
    }
    t.o.listing();
    t.o.files.upload(t.file("f", b"x"), "/");
    let m = t.failed();
    assert!(m.contains("inside a bucket") || m.contains("bucket"), "{m}");
    assert!(t.m.get("x").is_some());
    assert_eq!(t.m.st().buckets.len(), 2);
    // A key that may not list buckets still shows the session's own.
    let no = What::Reply(403, vec![], error_xml("AccessDenied", "no"));
    t.m.fail("ListBuckets", no);
    assert_eq!(t.o.names("/"), ["bucket/"]);
}

#[test]
fn a_file_is_renamed_by_copy_and_delete() {
    for conditions in [Conditions::Enforce, Conditions::Refuse] {
        let t = start(conditions);
        t.m.put("a", b"data");
        t.m.put("taken", b"other");
        t.m.put("dir/x", b"x");
        assert_eq!(
            t.rename("/bucket", "a", "b ü").unwrap(),
            ["dir/", "b ü", "taken"]
        );
        assert_eq!(t.m.get("b ü").unwrap(), b"data");
        for to in ["taken", "dir"] {
            let m = t.rename("/bucket", "b ü", to).unwrap_err();
            assert!(m.contains("already exists"), "{m}");
        }
        let m = t.rename("/bucket", "dir", "dir2").unwrap_err();
        assert!(m.contains("can't rename a folder"), "{m}");
        assert_eq!(t.m.get("dir/x").unwrap(), b"x");
        // The old name can't be deleted: both are there, and that is said.
        t.m.fail(
            "DeleteObject",
            What::Reply(403, vec![], error_xml("AccessDenied", "no")),
        );
        let m = t.rename("/bucket", "b ü", "c").unwrap_err();
        assert!(m.contains("both are there"), "{m}");
        assert!(t.m.get("b ü").is_some() && t.m.get("c").is_some());
    }
    // Written by someone else at the last moment.
    let t = start(Conditions::Enforce);
    t.m.put("a", b"data");
    t.m.fail("CopyObject", What::Race("b", b"theirs"));
    let m = t.rename("/bucket", "a", "b").unwrap_err();
    assert!(m.contains("already exists; nothing was renamed"), "{m}");
    assert_eq!(t.m.get("a").unwrap(), b"data");
    assert_eq!(t.m.get("b").unwrap(), b"theirs");
}

#[test]
fn folders_are_copied_and_moved() {
    let t = start(Conditions::Enforce);
    for (n, d) in [("tree/a", "a"), ("tree/sub/b", "b")] {
        t.file(n, d.as_bytes());
    }
    std::fs::create_dir(t.dir.join("tree/none")).unwrap();
    let tree = t.dir.join("tree");
    (t.o.files).upload_batch_as(vec![tree.clone()], "/bucket", Mode::Move);
    let done = |t: &T| match t.o.next() {
        Event::FolderDone { summary, .. } => summary,
        e => panic!("{e:?}"),
    };
    let s = done(&t);
    assert!(s.complete() && s.files == 2, "{s:?}");
    assert!(!tree.exists());
    assert_eq!(t.o.names("/bucket/tree"), ["none/", "sub/", "a"]);
    // Back again: the folders without a marker vanish with their files, the others by their markers.
    t.m.put("tree/implied/c", b"c");
    let back = t.dir.join("back");
    std::fs::create_dir(&back).unwrap();
    (t.o.files).download_batch_as(vec!["/bucket/tree".into()], back.clone(), Mode::Move);
    let s = done(&t);
    assert!(s.complete(), "{s:?}");
    assert_eq!(s.moved, Some((3 + 4, 0)));
    assert_eq!(std::fs::read(back.join("tree/implied/c")).unwrap(), b"c");
    assert!(t.m.st().buckets["bucket"].is_empty());
}

/// A move's source is deleted only while it is the version that was downloaded.
#[test]
fn a_moved_object_that_changed_is_kept() {
    let t = start(Conditions::Enforce);
    // The looks after the download: its checksum, before the delete, and the delete's own.
    for look in [3, 4, 5] {
        t.m.put("f", b"old");
        t.m.fail_n("HeadObject", look, 1, What::Race("f", b"new"));
        let to = t.dir.join(format!("in{look}"));
        std::fs::create_dir(&to).unwrap();
        (t.o.files).download_batch_as(vec!["/bucket/f".into()], to.clone(), Mode::Move);
        match t.done().3 {
            SourceAfter::KeptBecause(why) => assert!(why.contains("changed"), "{why}"),
            s => panic!("{s:?}"),
        }
        assert_eq!(std::fs::read(to.join("f")).unwrap(), b"old");
        assert_eq!(t.m.get("f").unwrap(), b"new");
    }
    // The same the other way: another version is on the server when the upload is looked at.
    t.m.st().buckets.get_mut("bucket").unwrap().clear();
    let f = t.file("f", b"mine");
    t.m.fail_n("HeadObject", 2, 1, What::Race("f", b"else"));
    (t.o.files).upload_batch_as(vec![f.clone()], "/bucket", Mode::Move);
    let (_, verified, _, source) = t.done();
    assert!(
        matches!(verified, Verified::NotVerified { .. }),
        "{verified:?}"
    );
    assert!(matches!(source, SourceAfter::KeptBecause(_)));
    assert!(f.exists());
}

#[test]
fn what_s3_cannot_do_is_refused() {
    let t = start(Conditions::Enforce);
    t.m.put("f", b"x");
    let op = Op::Chmod {
        name: "f".into(),
        mode: 0o600,
    };
    assert!(
        t.operate("/bucket", op)
            .unwrap_err()
            .contains("no permission bits")
    );
    (t.o.files).download_edit("/bucket/f", t.dir.join("edit"));
    assert!(t.failed().contains("needs SFTP"));
    (t.o.files).upload_direct(t.file("f", b"new"), "/bucket");
    assert!(t.failed().contains("in-place"));
    assert_eq!(t.m.get("f").unwrap(), b"x");
}

/// Two objects whose names this computer's disk takes for one: neither replaces the other, and a move deletes only
/// what was saved. (On a disk that tells them apart, all of them arrive.)
#[test]
fn names_the_disk_takes_for_one_never_replace_each_other() {
    let names = ["Report.txt", "report.txt", "caf\u{e9}", "cafe\u{301}"];
    let one_name = |a: &str, b: &str| {
        let dir = temp();
        std::fs::write(dir.join(a), a).unwrap();
        dir.join(b).exists()
    };
    let same = [(0, 1), (2, 3)];
    let same = same.map(|(a, b)| u64::from(one_name(names[a], names[b])));
    let same: u64 = same.iter().sum();
    for there in [false, true] {
        let t = start(Conditions::Enforce);
        t.o.files.set_conflict_policy(ConflictPolicy::Overwrite);
        for n in names {
            t.m.put(&format!("tree/{n}"), format!("the data of {n}").as_bytes());
        }
        let back = t.dir.join("back");
        std::fs::create_dir_all(back.join("tree")).unwrap();
        if there {
            std::fs::write(back.join("tree/REPORT.TXT"), "older").unwrap();
        }
        (t.o.files).download_batch_as(vec!["/bucket/tree".into()], back.clone(), Mode::Move);
        let s = match t.o.next() {
            Event::FolderDone { summary, .. } => summary,
            e => panic!("{e:?}"),
        };
        assert_eq!((s.files, s.failed), (4 - same, same), "{s:?}");
        assert!(s.errors.iter().all(|e| e.contains("same name")), "{s:?}");
        let tree = back.join("tree");
        let here = entries(&tree)
            .into_iter()
            .map(|n| std::fs::read_to_string(tree.join(n)).unwrap());
        let here: Vec<_> = here.collect();
        for n in names {
            let data = format!("the data of {n}");
            let left = t.m.get(&format!("tree/{n}"));
            assert_ne!(here.contains(&data), left.is_some(), "{n}: {here:?}");
        }
    }
}

/// A listing that names a file twice shows it once.
#[test]
fn a_file_listed_twice_is_shown_once() {
    let t = start(Conditions::Enforce);
    t.m.put("a", b"1");
    t.m.put("b", b"1");
    t.m.fail(
        "ListObjectsV2",
        What::Replace("<Key>b</Key>", "<Key>a</Key>"),
    );
    let (entries, not_shown) = t.o.list("/bucket");
    assert_eq!((names(&entries), not_shown.entries), (vec!["a".into()], 1));
}

/// The connection stays open: the parts are looked at once the server must be through with them.
#[test]
fn an_unanswered_commit_is_cleared_up_later() {
    for written in [true, false] {
        let t = start_with(Opts::default(), |c| {
            c.commit_timeout = Duration::from_millis(400);
        });
        let what = if written {
            What::DoThenClose
        } else {
            What::Close
        };
        t.m.fail("CompleteMultipartUpload", what);
        t.upload(&bytes(2 * PART, 3));
        assert_eq!(t.unfinished().1, UploadState::Kept);
        t.unknown();
        assert_eq!(t.m.count("ListParts"), 0);
        let want = if written {
            UploadState::Gone
        } else {
            UploadState::Removed
        };
        assert_eq!(t.unfinished().1, want);
        assert!(t.m.st().uploads.is_empty());
        assert_eq!(t.m.get("f").is_some(), written);
        assert!(t.close_and_hear().1.is_empty(), "told once");
    }
}

#[test]
fn an_unfinished_upload_is_removed_on_demand() {
    let t = start(Conditions::Enforce);
    t.m.fail("CompleteMultipartUpload", What::Close);
    t.upload(&bytes(2 * PART, 3));
    let (up, _) = t.unfinished();
    t.unknown();
    t.m.fail(
        "AbortMultipartUpload",
        What::Reply(403, vec![], error_xml("AccessDenied", "no")),
    );
    t.o.files.remove_unfinished(up.clone());
    let (_, s) = t.unfinished();
    assert!(
        matches!(&s, UploadState::Failed(w) if w.contains("no")),
        "{s:?}"
    );
    t.o.files.remove_unfinished(up.clone());
    assert_eq!(t.unfinished(), (up.clone(), UploadState::Removed));
    assert!(t.m.st().uploads.is_empty());
    t.o.files.remove_unfinished(up);
    assert_eq!(t.unfinished().1, UploadState::Gone);
    assert!(t.close_and_hear().1.is_empty());
}

/// A rename copies on the server, which can take minutes: it has a stop of its own, and the next one is untouched.
#[test]
fn a_rename_can_be_stopped() {
    let t = start(Conditions::Enforce);
    t.m.put("a", b"data");
    t.m.fail("CopyObject", What::Silence);
    let rename = |generation, to: &str| {
        let (from, to) = ("a".into(), to.into());
        t.o.files
            .operate("/bucket", Op::Rename { from, to }, generation);
    };
    rename(7, "b");
    t.until("the copy", |m| m.count("CopyObject") == 1);
    // Another one's number does nothing.
    t.o.files.cancel_operation(6);
    std::thread::sleep(Duration::from_millis(100));
    let asked = Instant::now();
    t.o.files.cancel_operation(7);
    match t.o.next() {
        Event::OperationFailed { message } => assert!(
            message.contains("cancelled; the old name is untouched"),
            "{message}"
        ),
        e => panic!("{e:?}"),
    }
    assert!(asked.elapsed() < Duration::from_secs(3));
    t.o.listing();
    // Stopped while it waits behind something slow: it never starts.
    t.m.fail("ListObjectsV2", What::StallAfter(5));
    t.o.files.list("/bucket", 8);
    rename(9, "b");
    t.o.files.cancel_operation(9);
    // The listing is asked for again and arrives.
    assert!(matches!(t.o.next(), Event::Listing { generation: 8, .. }));
    match t.o.next() {
        Event::OperationFailed { message } => {
            assert!(message.contains("nothing was renamed"), "{message}")
        }
        e => panic!("{e:?}"),
    }
    t.o.listing();
    assert_eq!(t.m.count("CopyObject"), 1);
    rename(9, "b");
    assert_eq!(names(&t.o.listing().0), ["b"]);
}

/// New objects say what they are; a replaced one stays what it was, and what can't be kept is said.
#[test]
fn an_object_keeps_its_settings_and_a_new_one_gets_a_type() {
    let t = start(Conditions::Enforce);
    t.o.files.set_conflict_policy(ConflictPolicy::Overwrite);
    let ty = |k: &str| t.m.obj(k).unwrap().headers["content-type"].clone();
    for (name, want) in [
        ("index.html", "text/html"),
        ("x.unknown", "application/octet-stream"),
    ] {
        t.o.files.upload(t.file(name, b"x"), "/bucket");
        t.done();
        assert_eq!(ty(name), want);
    }
    let old = [
        ("content-type", "text/x-own"),
        ("cache-control", "no-store"),
        ("x-amz-meta-a", "b"),
        ("x-amz-tagging-count", "2"),
    ];
    t.m.put_with("index.html", b"old", &old);
    t.o.files.upload(t.file("index.html", b"new"), "/bucket");
    match t.o.next() {
        Event::SettingsLost { target, what, .. } => {
            assert_eq!(
                (target.as_str(), what),
                ("/bucket/index.html", vec!["tags"])
            );
        }
        e => panic!("{e:?}"),
    }
    t.done();
    let now = t.m.obj("index.html").unwrap();
    assert_eq!(now.data, b"new");
    let want = old[..3].iter().map(|(k, v)| (k.to_string(), v.to_string()));
    assert_eq!(now.headers, want.collect());
}
