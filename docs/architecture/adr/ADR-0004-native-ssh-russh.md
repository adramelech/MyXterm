# ADR-0004: Native SSH engine on `russh` (`crates/ssh`), system OpenSSH kept as fallback

Status: **Accepted** (2026-11-27, M06 start) · evidence: `docs/architecture/SSH_STACK_EVAL.md` (T2.4 spike), `crates/ssh` tests ·
Design review R1: SSH_ENGINE_R1; our response and what changed are in the CHANGELOG (SSH engine, design review R1 fixes).

## Context
v0.1–v0.3 run the system `/usr/bin/ssh` as a ControlMaster (`apps/desktop/src/connect.rs`) and put SFTP on that master
(`crates/files`). That cannot do what M06 needs:
- **Auth broker** (SSH-013, VAULT_SESSION_EDITOR_R1): with a child `ssh` we cannot see which hop a prompt is for, cannot
  limit how often a secret is sent, and prompt text is the only signal (B2: not a security boundary).
- **Host keys** (SSH-008): with a child `ssh` we never see the presented key, so per-host pinning and an honest first-use
  card are impossible.
- **Windows**: there is no ControlMaster on Windows OpenSSH, so "one sign-in for terminal + Files + tunnels" does not exist
  there without our own transport.
- **Forwards** (TUN-001) want typed handles and lifecycle, not `-L` arguments on a child.

## Decision
1. New crate `crates/ssh` (`myxterm-ssh`) on **russh 0.67.1** (0.65.4 until 1.0.1; + russh-sftp 4.0.0, already in the
   workspace), with its features listed one by one: `aws-lc-rs` crypto, RSA, zlib (compiled in, but compression is not advertised). Apache-2.0; `cargo deny`
   licenses/advisories/bans/sources are clean for it on all six release targets (a dependency check, not a build: the
   Windows and ARM64 builds of `aws-lc-sys` are verified only by CI). No crypto of our own: hashed known_hosts use RustCrypto `hmac`/`sha1` (the versions russh
   already pulls in), fingerprints come from `ssh-key`.
2. **Why russh** (spike numbers in SSH_STACK_EVAL): pure Rust, every auth path the fixtures cover works (password,
   ed25519, keyboard-interactive TOTP, user certificates, jump via `direct-tcpip`), legacy algorithms are off by default with
   per-host opt-in possible, flow control keeps RSS flat under a 256 MiB flood, LAN SFTP is 1.9× OpenSSH. Alternatives:
   libssh2 (C + OpenSSL, slow-moving, no clear wins), libssh (LGPL static linking; banned in `deny.toml`), only the system
   ssh (see Context). Risks: one lead maintainer, frequent breaking releases, 2026 advisories. Mitigation: russh types stay
   inside the crate (public API is ours: `HostKey`, `Prompt`, `ChannelEvent`, `ChannelStream`, `Error` (russh errors as
   text); the one exception is the re-exported `russh_sftp::client::SftpSession`, until our own SFTP engine lands), `cargo deny` is a CI gate, and the system-ssh path stays.
3. **Policy in the engine, not in callers**: known_hosts is checked for every hop before any credential is sent; Changed,
   `@revoked` hosts, hosts whose `@cert-authority` certificate has a wrong signature (SSH-006), and hosts pinned by an entry we can't read (`Unverifiable`) are refused;
   Unknown goes to the broker and is never persisted implicitly. `KnownHosts::add` is a separate call that appends one
   line like OpenSSH (follows symlinks, file lock + in-process mutex) and refuses unless the host is currently Unknown. Each prompt kind is asked at most once per hop unless the broker opts in
   (hard cap 3); wrong passwords are never re-sent; Cancel aborts with nothing sent. SHA-1 `ssh-rsa` host keys are not
   offered. Host-key algorithms already recorded for a host are preferred, so a genuine server presents a key we can
   compare, and any recorded key that differs, of any type, is a Changed hard stop.
4. **No `~/.ssh/config` in the native engine.** Callers resolve sessions (our store, or the v0.2 import) into an explicit
   `ConnectConfig`. Reading OpenSSH config semantics into the native path would make "where do the bytes go" depend on a
   file we do not control (VAULT_SESSION_EDITOR_R1 B2.4).

5. **Flow control (R1 B1; F-COR-1, implemented 2026-12-02, on upstream's own mechanism since 2026-12-28).** russh up to 0.65 re-opened a channel's window when data
   *arrived* and then waited on a bounded per-channel queue, so one unread channel used to freeze the whole transport;
   the interim engine pump avoided that by draining into a byte-capped queue and closing a channel that fell 16 MiB
   (X11: 4 MiB) behind, which also cut honest fast servers (BUG-010). Now:
   - **russh is carried as a vendored, verifiable copy** (`third_party/russh`, selected with `[patch.crates-io]`): the
     crates.io 0.67.1 tarball, unmodified, plus one patch file (`third_party/russh/myxterm.patch`, described in
     `MYXTERM_PATCH.md`), upstream `LICENSE.txt`, a notice line in every modified file, attribution in `NOTICE`,
     a row in THIRD_PARTY_LICENSES and the About line. `scripts/vendor/russh.sh check` (CI job `vendored-russh`)
     rebuilds the copy from the checksummed tarball plus the patch and fails on any drift; the same job runs russh's
     own test suite against the copy (the flag is off by default: "flag off behaves as upstream"). A public fork and
     an upstream proposal are the owner's decision (related upstream: issue #829); nothing has been filed.
   - **Patch** (client only, opt-in per connection, fixed at session start): `client::Config::consumer_window_adjust`.
     russh 0.67 returns window as messages are read from the channel, but its queue counts messages, so a channel whose
     reader stopped can still hold up the session, and a reader that never stops returns all the window
     (`docs/design/RUSSH_0_67.md`: why this doesn't meet the gate tests below). With the flag, reading returns nothing;
     `WindowCredit::consumed(bytes)` (per channel, from `Channel::window_credit()`) does, through russh's own queue of
     read reports. The session writes one `WINDOW_ADJUST` per credit; window plus outstanding data is always exactly the
     configured window (a credit for more is cut, logged and counted; tests assert zero). Credits wait only while a key
     exchange runs. The packet that goes beyond the window is delivered and ends the channel's data for good (2026-12-28). Credit for an unknown or
     unconfirmed channel is a no-op, never an error. russh's own readers do not credit (documented on the flag); the
     engine never uses them.
   - **Host key at a rekey** (0.67, GHSA-2g9f-8rqf-xc75): the key must stay the one the connection was accepted with; a
     renewed certificate for that key is fine. Anything else ends the connection with the reason, without a question and
     without a look at known_hosts.
   - **Engine** (`crates/ssh/src/channel.rs`): every channel kind keeps its pump task (the transport never waits on a
     consumer). Window `WINDOW` = 2 MiB. Credit is returned when the consumer *takes* data, when the pump drops data
     (stderr types we don't deliver, a reader that is gone), for data dropped before the pump starts (`wait_reply`),
     and for everything still queued when a reader is dropped; batched at a quarter window, synchronous, never awaited
     by the pump, no timer; taking queued data and crediting it allocates nothing (counting-allocator test; coalescing
     small data does allocate, once per chunk). Small data events (< 4 KiB) are coalesced into
     chunks of up to 64 KiB (also across one chunk of the other stream: stdout/stderr order is only kept per stream).
     Three close reasons: `WindowViolation` (payload received minus credited exceeds the window: the peer broke RFC
     4254 section 5.2; no more credit after it), `Overflow` (memory backstop `channel_byte_cap`, payload + 64 B per
     event, validated >= 2 windows, unreachable for an honest peer), `X11PreAuthLimit` (64 KiB before the X11 cookie
     is checked). X11 after authentication: a stalled local X server stalls the X client (backstop 4 MiB; real bound
     about 32 x 2 MiB per shell). Forwards and jump hops get the same window, so the "forwards must not use the
     engine" restriction of the interim is lifted for flow control (TUN-001 still has its own open items).
   - **Supply chain**: cargo-deny and cargo-audit match RustSec advisories only for registry packages, so the path
     copy is invisible to them (verified 2026-12-02 with a fake advisory: reported for the registry lockfile, silent
     for the patched one). Compensating control: `scripts/vendor/russh-advisories.sh` audits a copy of `Cargo.lock`
     in which russh has its crates.io source back (the real dependency set, nothing frozen), with cargo-audit, on every
     push and weekly; a vulnerability advisory fails CI. The weekly run also fails when crates.io has a newer russh
     (a notice on pushes). **Exit plan**: re-vendor (`russh.sh update`) within 14 days of any upstream security
     release; drop the copy when upstream can drain a
     channel without returning its window (a git fork would have the same
     advisory gap, so it is not an exit). Owner decision pending: a public fork and an upstream proposal.
   - **Gate tests** (the binding list is FLOW_CONTROL_R1 "Gate tests"; status): wire-level proof (the test server's
     window-aware writer stops at exactly one window while the consumer is paused) ✓; paused flood keeps the channel,
     stays within one window, arrives byte-exact (16 MiB locally, 128 MiB with a 5 s pause in CI) ✓; every channel
     kind (shell, exec, exec stream, SFTP, direct-tcpip, X11, jump hop) moves more than three windows ✓; X11 to a
     stalled X server stalls the client ✓; forward with a stalled local peer stalls ✓; reader dropped with a full
     queue, credit after close ✓; rekey every 1 MiB mid-flood ✓; 1- and 32-byte packet floods ✓; violation path via
     a fixture-only assumed window, memory cap as a separate backstop ✓; russh unit tests for debit, clamp, no-op
     credit, no zero adjust, random interleavings ✓; flag off = upstream (russh's unit and
     integration tests in CI; doctests excluded, one needs files outside the published crate) ✓; no idle
     `WINDOW_ADJUST` ✓; no allocation on the take-and-credit path ✓. Hundreds of control messages to a
     paused consumer don't stall the session ✓ (2026-12-28). Credit starvation by a blocked writer: not
     reproducible with russh's client (its writers reserve window before sending, so no pending data forms) and
     structurally excluded (the credit arm doesn't wait for pending data); no dedicated test. Benchmarks before/after:
     `benchmarks/results/2026-12-02-ssh-flow-control` (throughput and echo unchanged; paused flood open at 2 MiB
     instead of closed at 16 MiB). Not verified: Windows/Linux by hand (CI only); real OpenSSH at full volume (Docker
     fixture test, manual); release build numbers; WAN latency.
6. **Cleanup without an ambient runtime (R1 B4).** `connect` captures the tokio runtime handle; `Connection`, channel
   writers, streams and forwards use it in `Drop`, so a tab closed on the UI thread still sends DISCONNECT/CLOSE (with
   timeouts). Dropping the `connect()` future cancels a pending host-key prompt inside russh's session task.
7. **Broker interface (R1 M2).** `Prompt` carries the hop's verified host key and status; `Broker::outcome` reports
   Accepted/PartialSuccess/Rejected for every used answer; `Broker::notice` delivers the banner (also on failure) and the
   agent "signing / touch your key" state; `Answer::SkipKey` skips an encrypted key. `Prompt::may_release_stored_secret`
   is the engine half of the stored-secret rule (target hop, password kind, attempt 1, host key Known).

## What stays on the system-ssh path (SSH-016, P1) vs native
| Capability | Native (`crates/ssh`) | System OpenSSH |
|---|---|---|
| Broker prompts per hop, stored-secret release policy | yes | askpass adapter only (B2–B4 limits) |
| Host-key store we can see and pin | yes | OpenSSH's own, opaque to us |
| One transport for shell + exec + SFTP + forwards | yes, all OSes | ControlMaster: macOS/Linux only |
| ProxyJump | yes (`direct-tcpip` chain, per-hop verification) | yes |
| `~/.ssh/config` full semantics (`Match exec`, `ProxyCommand`, `CanonicalizeHostname`, …) | no (explicit config only) | yes |
| GSSAPI/Kerberos | no (russh has the hook; no adapter yet) | yes |
| FIDO/`sk-` keys | only through an agent (untested) | yes, direct |
| PKCS#11 / smart cards | only through an agent | yes |
| `@cert-authority` host certificates | yes, since 2026-12-25 (SSH-006) | yes |
| Legacy algorithms | off; first per-hop switch (`rsa_sha1_user_sig`) exists, the rest of SSH-015 not yet | per `~/.ssh/config` |
| ProxyCommand / SOCKS / HTTP proxies | not yet (SSH-010) | yes |
| X11 forwarding | yes (SSH-018: untrusted by default via `xauth`, trusted from Xauthority; fake cookie checked before anything reaches the X server; ends with its shell) | yes (`ForwardX11Trusted` set explicitly) |
| Agent forwarding, remote/dynamic forwards | not yet | yes |

## Migration plan
1. **Now (this ADR):** the engine crate with tests; nothing in the app uses it yet. `connect.rs` and `crates/files` are unchanged.
2. **Native first where the app needs the broker or forwards:** new sessions that use stored credentials, sessions on
   Windows, the Files panel and tunnels go native. `crates/files` keeps its API and swaps the `ssh -s sftp` child for
   `Connection::open_sftp_stream()` on the pane's own connection (so still no second sign-in).
3. **System ssh as fallback**, per session and automatic only with a visible reason: sessions imported with directives the
   native engine does not support (GSSAPI, `ProxyCommand`, `Match exec`, PKCS#11, `sk-` keys without an agent, host
   certificates) are marked "OpenSSH transport" in the identity strip, and the user can switch a session either way.
4. Before step 2 ships: the R1 "safe to wire" checklist (SSH_ENGINE_R1 §3; status in the response file), the in-pane
   broker cards (UI_SPEC §3/§11), a 3-hop fixture, IPv6 and dead-peer keepalive fixtures, and Windows verification of
   agent pipe/Pageant. The consumer-driven window fix (point 5) is in since 2026-12-02.

## Consequences
- The crate is runtime-neutral beyond tokio: callers own the runtime (the Files engine already runs its own); `connect`
  must be called inside it, and cleanup then works from any thread.
- `Connection::closed()` resolves with a reason when any hop's transport ends; forwards stop with it (no polling).
- Known limitations, recorded in features.toml: no publickey "query" before asking a passphrase (russh lacks it), TCP
  connect is sequential over resolved addresses (no happy eyeballs), OpenSSH itself does not take our file lock, the
  in-crate timeout pauses while a broker prompt or an agent signature is pending (agent signatures have their own
  120 s cap), the known_hosts file is re-read on every connect (no cache yet; needs a benchmark first).

## Step 2, first increment: terminal tabs (2026-11-27)
- **Opt-in per session** (`Entry.ssh.engine`): System stays the default on macOS/Linux, Builtin is the default on Windows
  (no ControlMaster there). Sessions whose options the engine can't honour (agent forwarding, remote command; X11 until SSH-018) are
  refused with the reason, never silently degraded; compression is reported as unused.
- **Threads:** one process-wide tokio runtime with 2 workers (`myxterm_sshterm::runtime`) carries every built-in
  connection; each tab's connect runs on its terminal session's reader thread (`Session::spawn_stream`), which then
  reads the shell with `block_on`; its writer thread writes and resizes the same way. No thread per tab beyond the two
  the stream session already has; idle workers park (0 % CPU).
- **Broker:** `crates/sshterm::UiBroker`, a bounded queue (16) of requests to the pane and a oneshot per card. A closed
  pane drops the queue, which cancels pending cards and the connect itself.
- **Not yet:** splits, duplicates, Files and tunnels reuse the pane's `Connection` (each built-in pane signs in on its
  own today); Files over `open_sftp_stream()` needs `crates/files` to accept a stream instead of spawning `ssh -s sftp`.
