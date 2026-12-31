# russh 0.65.4, vendored and patched by MyXterm

This directory is **russh 0.65.4** (Apache-2.0, <https://github.com/Eugeny/russh>, published from upstream commit
`4977b1afba8802137ac93f3e2c8bf916c35f437c`) with one MyXterm patch. It is used through `[patch.crates-io]` in the root
`Cargo.toml`. Decision and exit plan: `docs/architecture/adr/ADR-0004-native-ssh-russh.md` point 5.

## What is here, and how to check it

| file | origin |
|---|---|
| everything except the three below | `russh-0.65.4.crate` from crates.io, unmodified, then `myxterm.patch` applied |
| `LICENSE.txt` | upstream `LICENSE.txt` at the commit above (the crate tarball ships none; Apache-2.0 section 4(a)) |
| `myxterm.patch` | the complete MyXterm change, as a unified diff against the published crate |
| `MYXTERM_PATCH.md` | this file |

`scripts/vendor/russh.sh check` downloads the crate, verifies its SHA-256 (`scripts/vendor/russh.env`, equal to the
checksum Cargo.lock had for the registry crate), applies `myxterm.patch` and compares the result with this directory,
file by file. CI runs it on every push (`security.yml`, job `vendored-russh`), together with russh's own unit and
integration tests against this copy (doctests excluded: one reads `../files/`, which the published crate lacks). Upstream has no NOTICE file at that commit. Every file the patch touches starts with a
"Modified by the MyXterm project" line (Apache-2.0 section 4(b)); all upstream copyright lines are kept.

## The patch: consumer-driven window adjustment (client only, off by default)

Problem (MyXterm F-COR-1, upstream issue <https://github.com/Eugeny/russh/issues/829> describes the same mechanism on
the server side): russh re-opens a channel's receive window as soon as data **arrives**, then hands the data to a
bounded per-channel queue. An application that reads slower than the peer sends must either let that queue fill (and
then the session loop waits in `send().await`, freezing every channel, keepalives and disconnect) or buffer without
bound. MyXterm used to buffer up to a cap and close the channel, which cut an honest fast server (a shell at 16 MiB,
X11 at 4 MiB).

Change: with the new `client::Config::consumer_window_adjust = true`:

- On `CHANNEL_DATA` / `CHANNEL_EXTENDED_DATA` the window is only debited (`Encrypted::consume_window`); no
  `WINDOW_ADJUST` is sent on receipt.
- The application returns window with `WindowCredit::consumed(bytes)` (handle from `Channel::window_credit()` or
  `ChannelWriteHalf::window_credit()`): synchronous, never blocks, never allocates. It adds to a per-channel atomic
  counter and wakes one session-level `Notify`.
- The client session loop has one extra `select!` arm on that `Notify`. It sweeps all channels' counters and writes one
  `WINDOW_ADJUST` per channel with credit (`Encrypted::credit_window`), clamped so the window never exceeds
  `Config::window_size`. The arm is not gated on key exchange or pending data: the message goes into `enc.write`,
  which `Encrypted::flush` already holds back during a key exchange.
- A credit for an unknown or unconfirmed channel, or of zero bytes, is a no-op, never an error. Each channel
  has its own counter, so a stale handle of a closed channel cannot credit a later channel that reuses its id.
- A clamp that cuts a credit (only possible with wrong accounting in the application) is logged and counted in
  `russh::window_credit_clamped_bytes()`; MyXterm's tests assert it stays zero.
- With the flag off (the default) nothing changes. Server channels get a credit handle that nobody sweeps (no effect).

Known limits, documented on the flag: russh's own readers (`make_reader`, `into_stream`, a bare `wait()` loop) do not
credit, so with the flag on they stall after one window; the application must credit every `Data`/`ExtendedData`
byte it receives, including ones it discards. Pre-existing upstream behaviour left as is: `Error::Pending` during a
client-initiated rekey counts in-flight packet bytes against `2 x window_size` (FLOW_CONTROL_R1 S8).

Files: `src/channels/mod.rs` (`WindowCredit`, carried in `WindowSizeRef`), `src/channels/channel_ref.rs`,
`src/client/mod.rs` (flag, `Session::credit_wake`, `Handle`, sweep arm), `src/client/encrypted.rs` (debit on data;
credit wake for server-opened channels), `src/session.rs` (`consume_window`, `credit_window`, unit tests),
`src/lib_inner.rs` (export, clamp counter), `src/server/encrypted.rs` (one argument). About 340 changed lines including
tests and comments.

Upstream: related proposals exist but none is merged as of 2026-12-02: <https://github.com/Eugeny/russh/pull/831>
(server-side opt-in "grant on consume", open), <https://github.com/Eugeny/russh/pull/730> (gate WINDOW_ADJUST on
consumption, closed unmerged), issue #829 (open). Nothing was filed from this project; proposing this patch upstream
(and a public fork, if wanted) is the owner's decision.

## Second, small change: `Handle::server_sig_algs()`

`best_supported_rsa_hash()` answers "none" both for a server that sent no `server-sig-algs` and for one whose list holds
no RSA. MyXterm must tell them apart before it signs with SHA-1 (BUG-310), so the list itself can be asked for; the old
method now uses it and behaves as before. File: `src/client/mod.rs`.

## Third, small change: the `break` channel request (RFC 4335)

Console servers pass a BREAK on to the device behind them, and russh had no call for it. New: `ChannelMsg::Break`,
`send_break(want_reply, length)` on `Channel`, `ChannelWriteHalf` and the client's `Session`, written like
`window_change`; and `server::Handler::break_request`, whose default answers "failure" as before, so that a test can see
the request arrive. Files: `src/channels/mod.rs`, `src/client/mod.rs`, `src/client/session.rs`, `src/server/mod.rs`,
`src/server/encrypted.rs`.

## Re-vendoring (new upstream version)

1. `scripts/vendor/russh.sh update <version> <sha256-of-the-.crate>` (the SHA-256 from crates.io or from a
   `cargo update -p russh` on a scratch branch without the `[patch]`). It downloads and verifies the crate, re-applies
   `myxterm.patch` and **stops without touching anything** if the patch does not apply cleanly. Then resolve by hand:
   apply what applies, edit the copy, and regenerate the patch with `scripts/vendor/russh.sh diff`.
2. `cargo update -p russh` at the root (the version in `Cargo.lock` must equal the copy's, or the `[patch]` is unused).
3. `scripts/vendor/russh.sh check`, the russh test suite (`cargo test --manifest-path third_party/russh/Cargo.toml`
   from a checkout whose parent folders hold no other Cargo workspace), and `cargo nextest run -p myxterm-ssh`.

Policy (ADR-0004): re-vendor within 14 days of any upstream security release (an advisory against the vendored version
fails the `security` workflow, also weekly, through `scripts/vendor/russh-advisories.sh`); drop the copy when upstream
ships an equivalent client-side mechanism.
