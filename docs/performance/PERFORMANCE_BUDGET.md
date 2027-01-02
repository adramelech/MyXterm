# MyXterm Performance Budget

Status: **APPROVED 2026-11-27** (maintainer decision). Changing a target requires an ADR with measurements.
Source: design review PERF-001 (§3 has full methodology per row)
+ the assessment below. Nothing here is measured yet. Measured baselines replace "target" columns after M02.

"Target" = goal. "Fail" = blocks a release. Relative targets are measured on the same machine, same day.

## Reference conditions
- **Tier-1 perf platforms** (gated): macOS ARM64, Windows 11 x64, Linux x64 (Wayland + X11).
- **Tier-2** (build + functional only until hardware exists): macOS x64, Windows ARM64, Linux ARM64.
- REF-MAC: Apple Silicon laptop, 60 Hz + one 120 Hz panel. MIN machine: 2018 4-core i5/8 GB (times may be 2×).
- NOGPU: VM without GPU passthrough on each OS (WARP / llvmpipe). Separate budget below. **In scope for v1.0.**
- 100-tab mix: 70 SSH, 20 local, 5 SFTP browsers, 5 other; one window, ≤ 4 panes visible; default scrollback 10k lines hot.

## Headline budget (what users feel, in priority order)

| Metric | Target | Fail |
|---|---|---|
| Input-to-present (app-side trace), idle tab | p50 ≤ 4 ms · p99 ≤ 10 ms | p99 > 16 ms |
| Input-to-present while another tab floods `yes` | p99 ≤ 16 ms | > 33 ms |
| Keystroke-to-photon (hardware rig), vs fastest reference terminal on same machine | within +2 ms p50 / +4 ms p99 | > +6 ms p50 |
| Cold start → first frame (session list interactive) | ≤ 250 ms p50 | > 400 ms |
| Cold start → first PTY byte rendered | ≤ 300 ms p50 | > 500 ms |
| Warm start → first frame | ≤ 120 ms | > 200 ms |
| Tab switch → presented frame | ≤ 1 refresh | > 2 refreshes |
| Ctrl-C under flood → output stops | ≤ 50 ms local · ≤ 100 ms + RTT SSH | > 250 ms |
| Main-thread longest task | ≤ 8 ms p99.9, never > 50 ms | any > 50 ms |
| Idle, 1 tab, blink off | ≤ 0.1 % core · **0 frames** · ≤ 2 wakeups/s | > 0.5 % or any periodic frame |
| Idle, 100 tabs | ≤ 0.5 % core · ≤ 10 wakeups/s | > 2 % |
| RSS 1 / 25 / 100 tabs | ≤ 100 / 220 / 550 MB | > 150 / 320 / 800 MB |
| Marginal memory per idle tab (excl. child shell) | ≤ 3 MB local · ≤ 4 MB SSH | > 8 MB |
| Scrollback per 100k lines | ≤ 25 MB (stretch ≤ 10 MB compressed cold tier) | > 60 MB |
| Editor: a key in a file of 5 MiB (500,000 lines, and one in an open comment with lines of 20 kB), Find open: the text, and each piece of colours and hits behind it (`benchmarks/editor-text`) | p99 ≤ 4 ms each | p99 > 8 ms |
| Session filter per keystroke, 10k sessions | p50 ≤ 3 ms · p99 ≤ 10 ms, same frame | p99 > 16 ms |
| Session tree load 10k (off main thread) | ≤ 30 ms | > 100 ms |
| Move of one session, 10k sessions that use their folder's login, incl. the save (dev host 2026-12-31, two runs: median 46 and 48 ms, max 48 and 55 ms; the look through the 10k agreements 9 ms; test `move_cost_at_10k_agreed_sessions`) | ≤ 50 ms | > 150 ms on the CI runner |
| Vault unlock: one Argon2id derivation, worker thread (proposed; `VAULT_KDF.md`) | ≥ 500 ms by design, ≤ 1.5 s on the dev host | any time on the UI thread |
| Vault payload decrypt per credential release, 1 MiB vault (proposed) | ≤ 2 ms, off the UI thread | > 10 ms |
| Frame build+submit under streaming | p50 ≤ 3 ms · p99 ≤ 8.3 ms · ≤ 0.5 % frames > 16.7 ms | p99 > 16.7 ms |
| Throughput local `cat` 1 GB | ≥ 0.8× Alacritty (floors: Linux 100, macOS 60, Win 20 MB/s) | < 0.5× |
| Parser-only | ≥ 400 MB/s ASCII · 120 MB/s SGR-dense · 100 MB/s CJK | −30 % |
| SFTP 1 GB @ 50 ms RTT | ≥ 1.0× OpenSSH `sftp` (stretch 1.3× download) | < 0.85× |
| SFTP 10k × 4 KiB @ 50 ms RTT | ≥ 10× OpenSSH `sftp -r` | < 3× |
| Remote listing 100k entries | first 1k rows ≤ 200 ms + 3 RTT | > 1 s on LAN |
| 10 GB log → first line | ≤ 100 ms; index ≥ 1 GB/s, ≤ 64 MB | > 500 ms |
| Binary (stripped) / installer | no fixed limit; watched per PR | an unexplained jump |
| Heap allocations per steady-state frame and per parsed byte | **0** | any |

NOGPU: starts on all 3 OSes · typing frames ≤ 16 ms p99 (fail > 33 ms) · idle ≤ 0.2 %.
Secondary rows (new tab ≤ 30 ms, SSH connect overhead ≤ 30 ms CPU, resize with 100k scrollback ≤ 16 ms, RDP 1080p ≥ 30 fps ≤ 25 % core): see PERF-001 §3.3.

**RDP shared folders (PROTO-107), proposed.** From a key press to its bytes on the line, p99, while the remote computer reads
a large file over 2 Mbit/s: ≤ 50 ms. Measured on the socket code alone (`engines/rdp-engine/src/socket.rs`, test
`key_latency`, 200 keys, loopback with a reader that takes 2 Mbit/s, 2026-12-25, M1 Pro, release build): p50 33.0 ms, p99 34.5 ms; without
the bound p99 2421 ms; without folder data p99 1.6 ms. Not measured: a real
session with TLS on a real line. **Windows misses the target** (2026-12-26, the same measurement on two virtual machines, Windows 11
and Windows 10 1809, debug build, 6 runs of 40 keys each): p50 0.39 s, slowest 0.53 s; without the bound p50 0.65 s, slowest 0.79 s.
Windows keeps between one and two send buffers (64 KiB each) unsent; a smaller buffer would slow down copying on long lines.

**RDP through a Remote Desktop Gateway (PROTO-106), proposed.** The tunnel (`benchmarks/rdp-gateway/run.sh`, release build, M1 Pro,
2026-12-26, three rounds, a busy machine) carries at least 1.2 GiB/s to the server and 13 GiB/s to here in memory, TLS left out; a key press
goes through it in 2.5 µs p99. During a folder copy at 2 Mbit/s a key waits 18.5 ms p50 and 20.7 ms p99 (without folder data 0.3 ms
p99); the direct line in the same run: 33.1 and 33.7 ms. Not measured: a real session on a slow line.

**Sharing this screen on X11 (SRV-102), proposed, not gated.** One guest on the same computer who asks for the next picture at
once; `engines/screen-engine/tests/cost.rs`, release build, 2027-01-02, Linux container on a Ryzen AI Max+ 395 that other builds
used too, `Xvfb` 3840x2160, one run of 10 s for each line, percent of one core. "X server" in brackets: the same without a guest.

| What happens on the screen | Helper | X server | Pictures/s |
|---|---|---|---|
| nothing | 0.0 to 0.2 % | 0.0 to 0.2 % (0.0) | 0 |
| typing, 10 strokes a second | 0.4 to 1.1 % | 0.2 to 0.3 % (0.0) | 10 |
| a window of another program (1200x800) is dragged, 60 steps a second | 6.9 to 8.5 % | 8.2 to 9.1 % (6.9) | 30 |
| a window of MyXterm is dragged like that | 5.5 to 6.1 % | 5.6 to 6.9 % (not measured) | 28 |
| noise of 1920x1080, 30 times a second | 97 to 98 % | 8.4 to 9.0 % (3.7) | 27 to 29 |

The range is without and with the name of a compositor taken. Helper's memory at most 162 MiB. Noise is the worst case for the
compression; a film was not measured. Before places were asked for only once, dragging a window of MyXterm took 88 to 90 %
of the X server and gave 2.5 to 2.9 pictures a second. **Not measured**: real graphics, where the X server reads the picture back from the card, a real
compositor, several guests, a slow line.

**Web tabs (PROTO-008), proposed, not gated.** Hidden web pages add ≤ 0.1 % core to idle and make no periodic frame of
ours; ≤ 80 MB RSS of engine processes per live page; at most 8 live pages (the cap is code). Cold start unchanged (WebKit
is loaded on the first Load page, never at start). Hand numbers, 2026-12-19, M1 Pro, debug build, method
`MYXTERM_WEB_MEASURE=1` on `crates/webview/tests/engine.rs` (pages polling a loopback server every second, in no window,
30 s after 10 s to settle, `ps` CPU time and RSS of the WebKit processes started for the test): 1 page: engine 0.00 %
of a core, 63 MiB; 8 pages: engine 0.03 %, 268 MiB (33 MiB per page); the pages' timers didn't run at all (0 of 30 /
240 polls). **Not measured**: a page GPUI hides inside a shown window (WebKit may treat it differently from a page in
no window), idle wakeups, the app's own idle with web tabs, and terminal frame time beside a live page under a flood.
These are a **gate for the 0.1.5 release candidate** (release build): app idle CPU and wakeups with 1 and 8 hidden pages
in a shown window, whether a polling page's timer runs in a hidden tab, and terminal frame time with a flood beside a
live page. If a hidden page keeps running, the tab detaches it from the window or sets the engine's inactive policy.

## The rules that get us there (summary; details PERF-001 §4)
1. **Event-driven, vsync-paced frames** — first damage after quiet draws immediately; ≤ 1 frame/refresh; background tabs parse but never shape/render; occluded windows present nothing.
2. **Per-row damage + cached shaped rows**; ASCII bypasses the shaper; procedural box-drawing; glyph atlas prewarmed for ASCII.
3. **Parser fast path**: SIMD scan for control bytes, bulk-insert ASCII runs, `simdutf8`; reader and parser are the same task, reusable 1 MiB buffer; parser yields every 64 KiB / 2 ms when the renderer waits.
4. **Scrollback**: small hot ring + LZ4/zstd-1 compressed cold blocks of logical lines; never store trailing blanks; disk spill off by default and encrypted.
5. **Flow control tied to consumption**: SSH window adjust only after parse; shell channels 256 KiB–1 MiB windows; byte-bounded queues everywhere.
6. **SFTP**: adaptive pipelining (64→256 requests / 32 MiB in flight), server max chunk via `limits@openssh.com`, parallel channels for uploads, cross-file pipelining for small files, concurrent READDIR streaming, AES-GCM/ChaCha via `aws-lc-rs`, compression off.
7. **Threads**: UI thread never blocks (lint-banned fs/net/block_on in UI crates; watchdog at 16 ms); separate Tokio runtimes for terminals (2 workers) and network; blocking pools capped (SSH runtime: 32 threads, because it also carries unbounded waits such as DNS and keychain dialogs; CPU-heavy work such as the key-passphrase KDF has its own limit of 4, FLOW_CONTROL_R2 M1); single DB writer.
8. **Startup**: at `main`, in parallel spawn the shell PTY, open SQLite, create the window/GPU device. Defer keychain, agent, known_hosts/ssh_config, font discovery, network runtime, indexes, update check.
9. **Session filter = in-memory fuzzy index**; SQLite FTS5 only for notes/history/logs.
10. **Build**: `lto=fat`, `codegen-units=1`, `opt-level=3`, line-table debuginfo split, **`panic=unwind`** (one bad task costs one tab, not 100), x86-64-v2 baseline + runtime SIMD dispatch, mimalloc (measured), PGO before releases, BOLT on Linux if it pays.

## CI gates (PERF-001 §5.2)
Hard per-PR (deterministic): iai-callgrind instruction counts (> 3 % fail), allocation counters (any increase on zero-alloc paths), binary size (> +1 % / +300 KiB), headless peak RSS (> 8 %), idle frames/wakeups (any frame), VT conformance.
Soft per-PR: same-job interleaved A/B criterion runs, fail at median ratio > 1.15 with p < 0.01.
Not on hosted runners: real latency, frame times, cold start, power → local Mac trace + Typometer now; perf lab later (**owner gate — costs money**).

## Assessment of PERF-001
| Review point | Assessment | Action |
|---|---|---|
| Rank B (GPUI native) > D (Qt) > A (Tauri) > C | **Agree**, conditional on the bake-off. C struck. | M02 cards updated to P0–P5 + the review's decision gates. |
| Approve numbers first | Agree | Owner question below. |
| Throughput least important | Agree; parity with Alacritty is enough | Weighted in table order. |
| russh + per-session OpenSSH fallback, no ControlMaster | Agree (matches T2.4 intent) | T2.4/T6.1 wording updated. |
| FTS5 wrong for session filter | Agree | T7.1 updated. |
| `panic=unwind` | Agree — the engineering rules said abort | Engineering rules fixed. |
| portable-pty thread-per-PTY | Agree; reactor on Unix, bundled ConPTY/OpenConsole on Windows | T5.1 updated. |
| License decides deps | Apache-2.0 recommended: enterprise-friendly, all planned core deps (alacritty_terminal, GPUI crate, russh, IronRDP) are compatible; we don't need GPL Zed app crates | Owner decision. |
| Six targets ≠ six perf tiers | Agree: 3 tier-1, 3 tier-2 | Reflected above. |
| Bundled X server / mosh = hidden scope | Agree: no bundled X server in v1 (use XQuartz/WSLg/VcXsrv), mosh via external binary, both P1+ | T10.2 already external; noted. |
| A11y could flip ranking | Agree it's a real risk; recommend: basic screen-reader support is a v1.0 requirement on macOS, Win/Linux in v1.x; P4e spike in week 1 decides | Owner decision. |

## Open owner decisions
1. Approve / amend this budget.
2. License: Apache-2.0 (recommended) or other.
3. Screen-reader support: v1.0 requirement or later?
4. Perf lab hardware (≈ 3 small machines) — later, optional; costs money.
