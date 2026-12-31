//! From server to server (SFTP-112): two engines on this machine's own `sftp-server`, each with its folder.

use super::*;

/// The server the files come from, and the one they go to.
fn two(tag: &str) -> Option<(Harness, Harness)> {
    let from = Harness::start(&format!("{tag}-from"))?;
    Some((from, Harness::start(&format!("{tag}-to"))?))
}

impl Harness {
    fn puts(&self, name: &str, data: &[u8]) -> String {
        std::fs::write(self.dir.join("remote").join(name), data).expect("write");
        format!("{}/{name}", self.remote())
    }

    fn takes(&self, from: &Harness, paths: &[&str]) -> Vec<u64> {
        let paths = paths.iter().map(|p| format!("{}/{p}", from.remote()));
        (self.files).copy_from(&from.files.lender(), paths.collect(), self.remote())
    }

    fn fails(&self) -> String {
        match self.next_quiet() {
            Event::TransferFailed { message, .. } => message,
            e => panic!("expected TransferFailed, got {e:?}"),
        }
    }
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

/// Nothing of a copy is ever on this computer, and no temporary file stays on either server.
fn nothing_left(both: [&Harness; 2]) {
    for h in both {
        assert_eq!(temp_files_under(&h.dir), Vec::<String>::new());
        assert_eq!(std::fs::read_dir(h.local()).expect("ls").count(), 0);
    }
}

#[test]
fn a_file_goes_from_one_server_to_the_other_verified() {
    let Some((a, b)) = two("relay") else { return };
    let big = pattern(3 * CHUNK + 77);
    a.puts("big.bin", &big);
    a.puts("empty", b"");
    let ids = b.takes(&a, &["big.bin", "empty"]);
    assert_eq!(ids.len(), 2);
    for _ in 0..2 {
        let (at, verified, _) = b.done();
        assert!(at.starts_with(&b.remote()), "{at}");
        // A server without a checksum says so; it is never called verified by checksum then.
        match verified {
            Verified::Sha256(_) => {}
            Verified::Size {
                checksum_unavailable,
            } => assert!(checksum_unavailable.is_some()),
            v => panic!("{v:?}"),
        }
    }
    assert_eq!(b.remote_file("big.bin"), big);
    assert!(b.dir.join("remote/empty").is_file());
    assert_eq!(a.remote_file("big.bin"), big, "a copy, never a move");
    nothing_left([&a, &b]);
}

#[test]
fn a_taken_name_is_asked_about_with_the_sizes_of_both_servers() {
    let Some((a, b)) = two("relay-clash") else {
        return;
    };
    a.puts("c.txt", b"from a");
    b.puts("c.txt", b"old");
    let id = b.takes(&a, &["c.txt"])[0];
    let (cid, target, theirs, ours) = b.conflict();
    assert_eq!((cid, theirs, ours), (id, 6, 3));
    assert_eq!(target, format!("{}/c.txt", b.remote()));
    b.files.resolve(id, ConflictChoice::Skip, false);
    assert_eq!(b.skipped(), id);
    assert_eq!(b.remote_file("c.txt"), b"old");

    let id = b.takes(&a, &["c.txt"])[0];
    b.conflict();
    b.files.resolve(id, ConflictChoice::Overwrite, false);
    b.done();
    assert_eq!(b.remote_file("c.txt"), b"from a");
    nothing_left([&a, &b]);
}

#[cfg(unix)]
#[test]
fn a_folder_goes_over_whole_and_its_links_are_not_followed() {
    let Some((a, b)) = two("relay-tree") else {
        return;
    };
    let big = make_tree(&a.dir.join("remote/src"));
    let id = b.takes(&a, &["src"])[0];
    let (done, at, s) = b.folder_done();
    assert_eq!((done, at), (id, format!("{}/src", b.remote())));
    assert_eq!(
        (s.files, s.folders, s.links_skipped, s.failed),
        (3, 4, 2, 0),
        "{s:?}"
    );
    let r = b.dir.join("remote/src");
    assert_eq!(std::fs::read(r.join("sub/b.bin")).expect("read"), big);
    assert!(r.join("empty").is_dir());
    assert!(std::fs::symlink_metadata(r.join("dirlink")).is_err());
    assert!(std::fs::symlink_metadata(r.join("filelink")).is_err());
    nothing_left([&a, &b]);

    b.takes(&a, &["src/dirlink"]);
    let why = b.fails();
    assert!(why.contains("link to a folder"), "{why}");
}

/// Two connections can lead to one server.
#[test]
fn a_folder_is_not_copied_into_itself_through_a_second_connection() {
    let Some((a, b)) = two("relay-self") else {
        return;
    };
    std::fs::create_dir_all(a.dir.join("remote/src/in")).expect("mkdir");
    std::fs::write(a.dir.join("remote/src/f"), b"x").expect("write");
    let src = format!("{}/src", a.remote());
    let lender = a.files.lender();
    for into in [format!("{src}/in"), a.remote()] {
        b.files.copy_from(&lender, vec![src.clone()], into);
        let why = b.fails();
        assert!(why.contains("is in the folder that is copied"), "{why}");
    }
    assert!(!a.dir.join("remote/src/in/src").exists());
    assert_eq!(a.remote_file("src/f"), b"x");
    nothing_left([&a, &b]);
}

/// The same path on another server is another folder: here the server the files come from doesn't see the mark.
#[test]
fn the_same_path_on_another_server_is_not_the_same_folder() {
    let Some((a, b)) = two("relay-same-path") else {
        return;
    };
    std::fs::create_dir_all(a.dir.join("remote/src")).expect("mkdir");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let real = a.files.tx.clone();
    let other = std::thread::spawn(move || {
        while let Some(r) = rx.blocking_recv() {
            match r {
                Request::Lend(relay::Ask::Look { path, reply, .. })
                    if path.contains(".here.myxterm-") =>
                {
                    let _ = reply.send(Err("no such file".into()));
                }
                r => drop(real.send(r)),
            }
        }
    });
    let lender = Lender(tx.downgrade());
    b.files
        .copy_from(&lender, vec![format!("{}/src", a.remote())], a.remote());
    let (_, at, s) = b.folder_done();
    assert_eq!((at, s.failed), (format!("{}/src", a.remote()), 0));
    drop(tx);
    other.join().expect("join");
    nothing_left([&a, &b]);
}

#[test]
fn a_connection_that_is_gone_ends_the_copy_and_keeps_what_was_there() {
    let Some((a, b)) = two("relay-gone") else {
        return;
    };
    a.puts("f", b"new");
    b.puts("f", b"old");
    let id = b.takes(&a, &["f"])[0];
    b.conflict();
    let lender = a.files.lender();
    let path = format!("{}/f", a.remote());
    drop(a);
    b.files.resolve(id, ConflictChoice::Overwrite, false);
    let why = b.fails();
    assert!(why.contains("the files come from ended"), "{why}");
    b.files.copy_from(&lender, vec![path], b.remote());
    let why = b.fails();
    assert!(why.contains("the files come from ended"), "{why}");
    assert_eq!(b.remote_file("f"), b"old");
    assert_eq!(temp_files_under(&b.dir), Vec::<String>::new());
}

/// The bytes stop without an end: that is no file.
#[tokio::test]
async fn an_end_that_was_not_announced_is_an_error() {
    use tokio::io::AsyncReadExt as _;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let lender = Lender(tx.downgrade());
    for whole in [true, false] {
        let mut incoming = lender.read("/f");
        let Some(Request::Lend(relay::Ask::Read { path, out })) = rx.recv().await else {
            panic!("no question");
        };
        assert_eq!(path, "/f");
        out.send(Ok(b"half".to_vec())).await.expect("send");
        if whole {
            out.send(Ok(Vec::new())).await.expect("send");
        }
        drop(out);
        let mut got = Vec::new();
        assert_eq!(incoming.read_to_end(&mut got).await.is_ok(), whole);
        assert_eq!(got, b"half");
    }
}

#[test]
fn a_cancelled_copy_leaves_nothing() {
    let Some((a, b)) = two("relay-cancel") else {
        return;
    };
    a.puts("big", &pattern(64 * CHUNK));
    b.files.set_paused(true);
    let id = b.takes(&a, &["big"])[0];
    b.files.cancel(id);
    b.files.set_paused(false);
    match b.next() {
        Event::TransferCancelled { id: gone, .. } => assert_eq!(gone, id),
        e => panic!("{e:?}"),
    }
    assert!(!b.dir.join("remote/big").exists());
    nothing_left([&a, &b]);
}

/// SFTP with everything it does, on half of the stack that a thread has: see `tests/stack.rs`, which does the same with
/// FTP and S3.
#[test]
fn sftp_and_a_copy_between_servers_fit_on_a_small_stack() {
    const CHILD: &str = "MYXTERM_TEST_SMALL_STACK";
    const DEEP: usize = 60;
    if std::env::var_os(CHILD).is_none() {
        let name = concat!(
            module_path!(),
            "::sftp_and_a_copy_between_servers_fit_on_a_small_stack"
        );
        let name = name.split_once("::").expect("in the crate").1;
        let out = std::process::Command::new(std::env::current_exe().expect("this test"))
            .args(["--exact", name, "--nocapture", "--test-threads=1"])
            .env("RUST_MIN_STACK", (1 << 20).to_string())
            .env(CHILD, "1")
            .output()
            .expect("run");
        let said = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{}\n{said}", out.status);
        assert!(said.contains("1 passed"), "{said}");
        return;
    }
    let Some((a, b)) = two("small-stack") else {
        return;
    };
    let deep = "d/".repeat(DEEP);
    std::fs::create_dir_all(a.dir.join("remote/tree").join(&deep)).expect("mkdir");
    a.puts("tree/f", &pattern(700_000));
    a.puts(&format!("tree/{deep}last"), b"x");
    b.takes(&a, &["tree"]);
    let (_, _, s) = b.folder_done();
    assert_eq!((s.files, s.failed), (2, 0), "{s:?}");
    // Up and down again.
    let here = b.local().join("up");
    std::fs::create_dir_all(here.join("in")).expect("mkdir");
    std::fs::write(here.join("in/f"), pattern(300_000)).expect("write");
    b.files.upload(here, b.remote());
    assert_eq!(b.folder_done().2.failed, 0);
    let down = b.local().join("down");
    std::fs::create_dir_all(&down).expect("mkdir");
    b.files
        .download_batch(vec![format!("{}/up", b.remote())], down);
    assert_eq!(b.folder_done().2.failed, 0);
    // Edited, asked about, and written over.
    let remote = b.dir.join("remote/up/in/f");
    let (_, baseline) = b.read_whole(&remote);
    std::fs::write(&remote, b"theirs").expect("write");
    let id = b.files.save_edit(Contents::new(pattern(9)), baseline);
    b.edit_question();
    b.files.answer_save(id, EditAnswer::Proceed);
    assert!(matches!(b.next_quiet(), Event::EditUploaded { .. }));
    assert_eq!(b.remote_file("up/in/f"), pattern(9));
    // As deep as a delete goes.
    let op = Op::Delete {
        items: vec![DeleteItem::new("tree", true)],
        recursive: true,
    };
    b.files.operate(b.remote(), op, 2);
    assert!(matches!(b.next_quiet(), Event::Listing { .. }));
    assert!(!b.dir.join("remote/tree").exists());
}
