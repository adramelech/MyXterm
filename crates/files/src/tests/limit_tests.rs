//! A speed limit that changes in the middle of a file (XFER-001), on this machine's own `sftp-server`. The files are longer than
//! what is asked for ahead (16 MiB), and nothing in them repeats: a piece that is missing, twice or elsewhere shows.

use super::*;

const MIB: u64 = 1 << 20;
/// A copy is held at the end of a piece, up to one behind the mark: so much less may be paid for until the next mark.
const PAST: u64 = CHUNK as u64;

/// Each 8 bytes say where they are.
fn numbered(len: u64) -> Vec<u8> {
    (0..len / 8)
        .flat_map(|i| (i ^ 0x5eed_0000_0000).to_le_bytes())
        .collect()
}

impl Harness {
    /// Holds the copy that runs next, or now, once `at` bytes of this try moved.
    fn hold_at(&self, at: u64) {
        self.files.control.pause_at.store(at, Ordering::Relaxed);
    }

    /// Goes on with `rate`, and is held again at `at`.
    fn go_on(&self, limiter: &Limiter, rate: u64, at: Option<u64>) {
        limiter.set(rate);
        if let Some(at) = at {
            self.hold_at(at);
        }
        self.files.set_paused(false);
    }

    fn limited(&self, rate: u64) -> Arc<Limiter> {
        let l = Arc::new(Limiter::new(rate));
        self.files.set_limiter(l.clone());
        l
    }
}

fn at_least(begun: std::time::Instant, bytes: u64, rate: u64) {
    let (took, paid) = (begun.elapsed().as_secs_f64(), bytes as f64 / rate as f64);
    assert!(took > paid * 0.9, "{took} s for {paid} s");
}

fn is_whole(at: &Path, data: &[u8]) {
    let there = std::fs::read(at).expect("read");
    assert_eq!(sha256_hex(&there), sha256_hex(data));
    assert!(there == data);
}

/// No limit, 512 KiB/s, none, 5 MiB/s: with everything asked for ahead when the first limit comes.
#[test]
fn a_limit_set_in_the_middle_of_a_download_changes_no_byte() {
    let Some(h) = Harness::start("limit-middle") else {
        return;
    };
    let data = numbered(48 * MIB);
    std::fs::write(h.dir.join("remote/big.bin"), &data).expect("write");
    let limiter = h.limited(0);
    h.hold_at(4 * MIB);
    let id = (h.files).download(format!("{}/big.bin", h.remote()), h.local());
    paused_midway(&h);
    let begun = std::time::Instant::now();
    h.go_on(&limiter, MIB / 2, Some(5 * MIB));
    paused_midway(&h);
    at_least(begun, MIB - PAST, MIB / 2);
    h.go_on(&limiter, 0, Some(36 * MIB));
    paused_midway(&h);
    let begun = std::time::Instant::now();
    h.go_on(&limiter, 5 * MIB, None);
    let (at, verified, _) = h.done();
    at_least(begun, 11 * MIB, 5 * MIB);
    assert_eq!(verified, Verified::Sha256(sha256_hex(&data)), "{id}");
    is_whole(Path::new(&at), &data);
    assert!(h.leftovers().is_empty());
}

/// Cut off under a limit, and Retry goes on from the kept part: unlimited, then limited, then unlimited.
#[test]
fn a_retry_from_a_kept_part_takes_a_limit_in_the_middle() {
    let (Some(server), Some(mut h)) = (sftp_server(), Harness::start("limit-retry")) else {
        return;
    };
    let kept = Arc::new(Kept::default());
    h.files.set_kept(kept.clone());
    let data = numbered(40 * MIB);
    std::fs::write(h.dir.join("remote/big.bin"), &data).expect("write");
    h.limited(20 * MIB);
    h.cut_after(6 * MIB);
    assert_eq!(kept.len(), 1);
    h.reconnect(Transport::Local(server), &kept);
    let limiter = h.limited(0);
    h.hold_at(3 * MIB);
    h.get_big();
    paused_midway(&h);
    let begun = std::time::Instant::now();
    h.go_on(&limiter, MIB, Some(4 * MIB));
    paused_midway(&h);
    at_least(begun, MIB - PAST, MIB);
    h.go_on(&limiter, 0, None);
    let (continued, verified) = h.continued();
    let Some(Continued::From(from)) = continued else {
        panic!("{continued:?}")
    };
    assert!(from >= 6 * MIB, "{from}");
    assert_eq!(verified, Verified::Sha256(sha256_hex(&data)));
    is_whole(&h.local().join("big.bin"), &data);
    assert_eq!((kept.len(), h.leftovers().len()), (0, 0));
}

/// From server to server: the one connection reads, the other one pays.
#[test]
fn a_copy_between_servers_takes_a_limit_in_the_middle() {
    let (Some(a), Some(b)) = (
        Harness::start("limit-relay-from"),
        Harness::start("limit-relay-to"),
    ) else {
        return;
    };
    let data = numbered(48 * MIB);
    std::fs::write(a.dir.join("remote/big.bin"), &data).expect("write");
    let limiter = b.limited(0);
    a.files.set_limiter(limiter.clone());
    b.hold_at(4 * MIB);
    let from = vec![format!("{}/big.bin", a.remote())];
    b.files.copy_from(&a.files.lender(), from, b.remote());
    paused_midway(&b);
    let begun = std::time::Instant::now();
    b.go_on(&limiter, MIB / 2, Some(5 * MIB));
    paused_midway(&b);
    at_least(begun, MIB - PAST, MIB / 2);
    b.go_on(&limiter, 0, Some(36 * MIB));
    paused_midway(&b);
    b.go_on(&limiter, 8 * MIB, None);
    let (at, verified, _) = b.done();
    assert_eq!(verified, Verified::Sha256(sha256_hex(&data)));
    is_whole(Path::new(&at), &data);
    for h in [&a, &b] {
        assert_eq!(temp_files_under(&h.dir), Vec::<String>::new());
    }
}
