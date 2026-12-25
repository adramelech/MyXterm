# SFTP and transfers at scale — results 2026-11-30

Features: SFTP-001 (engine, pipelining), XFER-001 (queue), XFER-002 (integrity). Harness: `crates/files/tests/scale.rs`
(how to run it is in its header). Budget lines: `PERFORMANCE_BUDGET.md` ("SFTP 1 GB @ 50 ms RTT" ≥ 1.0× OpenSSH
`sftp`, "SFTP 10k × 4 KiB @ 50 ms RTT" ≥ 10× `sftp -r`).

All numbers below were measured; nothing is extrapolated. "MiB/s" is file bytes / wall time from submitting the
transfer to its verified `TransferDone`/`FolderDone` (verification and commit included). OpenSSH numbers are wall
time of one `sftp -b` / `scp` process for the same files on the same server (no checksum, no fsync, no temp file).

## Method

- **Machine (macOS runs):** MacBook Pro M1 Pro (8 CPU), 16 GB, APFS SSD, macOS 26.6; release build of the test
  (`cargo test --release`); other work running on the machine at the same time (numbers are indicative, not lab-grade).
- **Targets:**
  - `local`: the system OpenSSH `sftp-server` on pipes behind the engine's `Channels` seam (no SSH, no network);
    baseline `sftp -D /usr/libexec/sftp-server`.
  - `local, 50 ms RTT`: the same through `tests/support/delay_pipe.py` (25 ms each way). Both MyXterm and the
    `sftp -D` baseline go through the relay. **The relay has no SSH channel window**: OpenSSH `sftp` keeps 64
    requests of up to 255 KiB in flight there, which a real SSH session (2 MiB channel window) would not allow, so
    the `sftp` numbers at 50 ms are an upper bound for the baseline, not a real link.
  - `ssh`: OpenSSH sshd (macOS system `/usr/sbin/sshd`, run as the user on 127.0.0.1) through a private
    ControlMaster, i.e. the system-OpenSSH transport the app uses; baseline `sftp`/`scp` over the same master.
- **Data:** a seeded generator streamed to disk in 1 MiB chunks (never held in memory); small files 4 KiB each in
  50 folders two levels deep plus an empty folder. "SHA-256 verify" = the default (engine hashes both sides and
  compares); "size verify" = checksums off.
- **Peak RSS growth:** RSS of the test process (the engine runs on a thread in it) sampled with `ps` every 25 ms
  during the transfer, minus RSS just before it.
- **Linux CI:** job `sftp-scale` in `.github/workflows/ci.yml`: GitHub `ubuntu-24.04` runner (4 vCPU), OpenSSH
  9.6 sshd started as the runner user on 127.0.0.1, `fast` profile; loopback first, then `tc qdisc … netem delay
  25ms` on `lo` (50 ms RTT for SSH, a real channel window, unlike the macOS relay). Its table is in each run's job
  summary; the run below is PR #55, run 46450581602.

Owner rule from 2026-11-30 on: large-data runs (GiB files, thousands of files, a local sshd) only in Linux CI, not on
the development Mac. The 1 GiB / 5,000-file `local` row below was measured before that rule; it will not be repeated
locally.

## Before (main at 5ca9af5)

### local, 1 GiB and 5,000 × 4 KiB (0 RTT)

| what | time | rate | peak RSS growth |
|---|---|---|---|
| upload 1 GiB, SHA-256 verify | 5.59 s | 183.2 MiB/s | 0.8 MiB |
| download 1 GiB, SHA-256 verify | 8.72 s | 117.4 MiB/s | 8.0 MiB |
| upload 1 GiB, size verify | 2.17 s | 472.0 MiB/s | 0.5 MiB |
| download 1 GiB, size verify | 1.57 s | 651.4 MiB/s | 7.9 MiB |
| baseline `sftp put` 1 GiB | 4.03 s | 254.1 MiB/s | |
| baseline `sftp get` 1 GiB | 7.08 s | 144.6 MiB/s | |
| upload tree 5,000 files, SHA-256 | 40.64 s | 123 files/s | |
| download tree 5,000 files, SHA-256 | 93.94 s | 53 files/s | |
| upload tree 5,000 files, size | 5.80 s | 862 files/s | |
| download tree 5,000 files, size | 56.26 s | 89 files/s | |
| upload 500 queued single files, SHA-256 | 3.84 s | 130 files/s | |
| baseline `sftp put -r` 5,000 files | 1.31 s | 3,804 files/s | |
| baseline `sftp get -r` 5,000 files | 0.88 s | 5,698 files/s | |

Memory stays flat for 1 GiB (≤ 8 MiB growth): the engine streams. Cancel and a killed server mid-file left the old
file byte-identical and no local temp file; a server killed mid-upload leaves its random-named remote temp file (the
connection is gone, it can't be removed). 1,300 queued transfers: 1,001 done, 299 refused with a message, none
dropped silently.

### ssh (loopback sshd), 32 MiB and 200 × 4 KiB

| what | time | rate |
|---|---|---|
| upload 32 MiB, SHA-256 | 0.18 s | 175.8 MiB/s |
| download 32 MiB, SHA-256 | 0.26 s | 124.2 MiB/s |
| upload 32 MiB, size | 0.06 s | 505.0 MiB/s |
| download 32 MiB, size | 0.05 s | 679.4 MiB/s |
| baseline `sftp put` / `get` | 0.23 / 0.20 s | 136.6 / 163.7 MiB/s |
| baseline `scp` up / down | 0.14 / 0.15 s | 232.9 / 218.3 MiB/s |
| upload tree 200, SHA-256 / size | 4.09 / 0.43 s | 49 / 463 files/s |
| download tree 200, SHA-256 / size | 5.17 / 2.39 s | 39 / 84 files/s |
| upload 200 queued singles, SHA-256 | 3.48 s | 57 files/s |

A 1 GiB run against the loopback sshd stopped with a test-side event timeout in the large-file step and was not
repeated (see the owner rule above); 1 GiB over SSH is measured in Linux CI instead.

### local, 50 ms RTT (relay), 128 MiB and 100 × 4 KiB

| what | before | after (this change) | OpenSSH `sftp` (no window, upper bound) |
|---|---|---|---|
| upload 128 MiB, SHA-256 | 6.4 MiB/s (20.05 s) | **22.3 MiB/s** (5.74 s) | put 124.9–126.9 MiB/s |
| upload 128 MiB, size | 6.6 MiB/s | **23.1 MiB/s** | |
| download 128 MiB, SHA-256 | 42.2 MiB/s | 43.6 MiB/s | get 89.4–90.6 MiB/s |
| download 128 MiB, size | 51.7 MiB/s | 50.7 MiB/s | |
| upload tree 100, SHA-256 / size | 98.7 / 97.2 s | 98.3 / 96.1 s | `put -r` 27.0 s |
| download tree 100, SHA-256 / size | 56.8 / 55.2 s | 56.5 / 54.5 s | `get -r` 40.6 s |
| 100 queued single uploads | 91.1 s | 89.9 s | |

## Linux CI (after this change), run 46450581602

### Loopback (0 RTT): 256 MiB and 500 × 4 KiB

| target | what | MyXterm | OpenSSH |
|---|---|---|---|
| local | upload 256 MiB, SHA-256 / size | 245.4 / 444.0 MiB/s | `sftp -D` put 1,395 MiB/s |
| local | download 256 MiB, SHA-256 / size | 271.5 / 397.0 MiB/s | `sftp -D` get 1,872 MiB/s |
| local | tree 500 up / down, SHA-256 | 359 / 369 files/s | `put -r` 9,433, `get -r` 7,968 files/s |
| local | tree 500 up / down, size | 1,000 / 1,053 files/s | |
| ssh | upload 256 MiB, SHA-256 / size | 168.5 / 254.0 MiB/s | `sftp` 439.8, `scp` 384.1 MiB/s |
| ssh | download 256 MiB, SHA-256 / size | 189.0 / 254.6 MiB/s | `sftp` 460.7, `scp` 504.9 MiB/s |
| ssh | tree 500 up / down, SHA-256 | 109 / 118 files/s | `sftp -r` 2,398 / 1,779, `scp -r` 1,934 / 1,703 files/s |
| ssh | tree 500 up / down, size | 469 / 649 files/s | |

Peak RSS growth ≤ 1.1 MiB for 256 MiB. Kill, cancel, queue cap and stall checks passed (same assertions as above).

### netem 50 ms RTT, real sshd: 128 MiB and 30 × 4 KiB

| what | MyXterm | OpenSSH `sftp` | ratio | budget |
|---|---|---|---|---|
| upload 128 MiB, size verify | 29.6 MiB/s | put 33.1 MiB/s (`scp` 33.2) | 0.89× | pass ≥ 1.0×, fail < 0.85×: **between** |
| upload 128 MiB, SHA-256 verify | 25.7 MiB/s | | 0.78× | below (verify time included) |
| download 128 MiB, size verify | 34.6 MiB/s | get 31.9 MiB/s (`scp` 32.7) | **1.08×** | pass |
| download 128 MiB, SHA-256 verify | 31.6 MiB/s | | 0.99× | |
| tree 30 upload, size / SHA-256 | 24.8 / 29.5 s | `put -r` 8.5 s (`scp -r` 10.0) | 0.34× / 0.29× | fail (budget 10×) |
| tree 30 download, size / SHA-256 | 18.3 / 23.1 s | `get -r` 13.6 s (`scp -r` 13.5) | 0.74× / 0.59× | fail |

The budget names 1 GB; 128 MiB was used to keep the job short (both tools reach steady state well within it).
At 0 RTT on Linux the engine is CPU-bound below OpenSSH (about 0.55–0.6× over SSH): not profiled yet.

## Findings

1. **Upload pipelining window (fixed).** russh-sftp's default is 16 writes × 32 KiB = 512 KiB in flight: 6.4 MiB/s at
   50 ms. Now 64 × 32 KiB = 2 MiB (OpenSSH's session window, every server accepts 32 KiB writes): 22–23 MiB/s, 3.5×.
   On a real SSH link (CI, netem 50 ms) uploads reach 0.89× OpenSSH `sftp` and downloads 1.08×. Larger writes need the server's `limits@openssh.com` answer,
   which russh-sftp doesn't expose (own pipelined engine, SFTP-001).
2. **Slow links failed with "Timeout" (fixed, regression test).** russh-sftp times each request from the moment it
   is written into the stream; with 16 reads of 255 KiB in flight, a 1 MiB download at 24 KiB/s failed after 30 s
   with "Timeout" while data was flowing (`a_slow_link_never_fails_a_moving_transfer`, failed on the old code; with
   the fix both directions take 43 s and verify). Now the request limit is 600 s while a transfer's data moves and
   each read/write is watched: nothing moved for 120 s fails with the side named. Supported floor: about 7 KB/s.
3. **Cancel on a stalled link waited for the timeout (fixed, regression tests).** The old code only checked cancel
   between chunks; on a frozen link the cancel turned into a `TransferFailed "Timeout"` after 30 s. Now the cancel is
   seen while a read/write or the final write confirmation waits (`cancel_on_a_stalled_link_is_prompt`: < 5 s;
   `cancel_while_an_upload_drains_on_a_dead_link_is_bounded`: 20 s = 10 s abort + 10 s cleanup on a link that never
   comes back). `a_stalled_link_fails_the_transfer_and_cleans_up` covers the stall watch both ways.
4. **Download verification was serial (improved).** The local re-read and the server's `sha256sum` now overlap; when
   the server can't hash, the local file isn't read again.
5. **Small files are far behind `sftp -r` (not fixed, the main open item).** Per file the engine waits on about 19
   sequential round trips for an upload (lstat target; lstat, exclusive open and lstat of the temp; writes; flush and
   fsync; fstat; fsetstat; fsync; close; lstat temp; checksum helper; lstat target; hardlink; remove temp) and ~11
   for a download, against ~5/~8 for `sftp -r`; at 50 ms that is 3.6× / 1.4× slower than `sftp -r`, far from the
   budget's 10× faster. The budget needs concurrent transfers and cross-file pipelining (XFER-001), not tuning.
6. **Checksum helper per file (not fixed).** With SHA-256 on, each file starts a new helper process/channel
   (`ssh -T … sh -c …` through the master): ~18 ms on loopback, about 85 % of small-file time there. A long-lived
   helper per session would remove most of it.
7. **macOS durability cost (kept on purpose).** Each downloaded file gets `F_FULLFSYNC` on the file and on its folder
   (Rust `sync_all` on macOS): measured 5.5 ms per call on this SSD, ~11 ms per small file, which is why downloads of
   small files are slower than uploads locally. It is the integrity guarantee (data durable before the rename);
   a group commit per folder is the way to keep it and go faster.
8. **Memory.** Peak RSS growth ≤ 8 MiB for 1 GiB both ways; bounded by design (2 MiB of writes, ≤ 4 MiB of reads in
   flight). Queue: hard cap 1,000, excess refused with a message.

## Not verified

- Windows; Linux only through CI (numbers in the job summary); the built-in russh engine transport (system OpenSSH
  transport and the local seam only); the owner's lab host (not run); real WAN links (only relay and netem).
- 4 GiB+1 and 10 GB files (XFER-001 acc 3, XFER-002 acc 1); resume (the engine has no offset resume: an interrupted
  transfer restarts from zero); kill of the app itself mid-transfer.

## 2026-12-25: files at once (TRANSFER_QUEUE_R1 S9)

`cargo nextest run -p myxterm-files --test scale -E 'test(transfers_at_scale)'`, MacBook Pro M1 Pro, macOS, debug
build, `sftp-server` on the same machine over a pipe (no network, no latency), 200 files of 4 KiB, one run each while
other builds ran: read the ratios, not the numbers.

| | 1 file | 2 files | 4 files |
|---|---|---|---|
| upload tree, SHA-256 | 135 files/s | 235 | 272 |
| download tree, SHA-256 | 59 files/s | 103 | 140 |
| upload tree, size only | 859 files/s | 1126 | 1265 |
| download tree, size only | 70 files/s | 119 | 120 |

Two is the limit: four adds little, and every checksum needs a channel of its own on the server (`MaxSessions`). Not
measured: a real network and big files side by side (they share one window, so no gain is expected).
