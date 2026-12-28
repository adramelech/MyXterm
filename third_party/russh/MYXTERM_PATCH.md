# russh 0.67.1, vendored and patched by MyXterm

This directory is **russh 0.67.1** (Apache-2.0, <https://github.com/Eugeny/russh>, published from upstream commit
`44cdd087752f990b02e32ed6558c39050d3bc715`) with one MyXterm patch. It is used through `[patch.crates-io]` in the root
`Cargo.toml`. Decision and exit plan: `docs/architecture/adr/ADR-0004-native-ssh-russh.md` point 5.

## What is here, and how to check it

| file | origin |
|---|---|
| everything except the three below | `russh-0.67.1.crate` from crates.io, unmodified, then `myxterm.patch` applied |
| `LICENSE.txt` | upstream `LICENSE.txt` at the commit above (the crate tarball ships none; Apache-2.0 section 4(a)) |
| `myxterm.patch` | the complete MyXterm change, as a unified diff against the published crate |
| `MYXTERM_PATCH.md` | this file |

`scripts/vendor/russh.sh check` downloads the crate, verifies its SHA-256 (`scripts/vendor/russh.env`, equal to the
checksum Cargo.lock had for the registry crate), applies `myxterm.patch` and compares the result with this directory,
file by file. CI runs it on every push (`security.yml`, job `vendored-russh`), together with russh's own unit and
integration tests against this copy (doctests excluded: one reads `../files/`, which the published crate lacks). Upstream has no NOTICE file at that commit. Every file the patch touches starts with a
"Modified by the MyXterm project" line (Apache-2.0 section 4(b)); all upstream copyright lines are kept.

## The patch: consumer-driven window adjustment (client only, off by default)

Since 0.66 russh returns a channel's receive window as its messages are taken out of the `Channel`
(`src/channels/queue.rs`, `Encrypted::data_received` / `data_read`). That bounds the memory of a channel nobody reads, but
its queue has a fixed number of slots for messages, and the session waits when one is needed and none is free: control
messages between the data (WINDOW_ADJUST, EOF, exit status) then let one unread channel hold up all the others. An
application that always drains the channel to avoid that has "read" everything and so returned all the window. Reasons and
alternatives: `docs/design/RUSSH_0_67.md`.

With the new `client::Config::consumer_window_adjust = true`, reading and returning window are two things:

- Taking a message out of a `Channel`, or dropping it, returns nothing (`ChannelReadHalf::consumer_window`).
- `WindowCredit::consumed(bytes)` does (handle from `Channel::window_credit()`): synchronous, never waits. It uses
  russh's own queue of read reports, and the session's own `select!` arm for it, which then calls
  `Encrypted::credit_window`: one `WINDOW_ADJUST` per credit, so that window plus outstanding data is always exactly
  `Config::window_size`. As upstream, credits wait while a key exchange runs.
- `CHANNEL_DATA` / `CHANNEL_EXTENDED_DATA` go through `Encrypted::consume_window`: the window is debited and nothing is
  sent. The packet with which a peer goes beyond its window is delivered and marks the channel for good:
  `ChannelReadHalf::window_overrun()` is true, everything after that packet is dropped and no credit grants window, so the
  data can't go on with a hole. (Upstream drops such a packet and goes on, silently.)
- A credit for an unknown or unconfirmed channel, or of zero bytes, is a no-op, never an error. Channel numbers are given
  out in turn from 32 bits, so a late credit can't meet a new channel under its old number in practice.
- A credit for more than is outstanding (only possible with wrong accounting in the application) is cut, logged and
  counted in `russh::window_credit_clamped_bytes()`; MyXterm's tests assert it stays zero.
- With the flag off (the default) nothing changes. Server channels never have it.

Known limits, documented on the flag: russh's own readers (`make_reader`, `into_stream`, a bare `wait()` loop) do not
credit, so with the flag on they stall after one window; the application must credit every `Data`/`ExtendedData`
byte it receives, including ones it discards.

Files: `src/channels/mod.rs` (`WindowCredit`, the flag on the read half), `src/channels/queue.rs` (the overrun mark), `src/client/mod.rs` (config flag, `Handle`,
the `select!` arm), `src/client/encrypted.rs` (debit on data), `src/session.rs` (`consume_window`, `credit_window`, unit
tests), `src/lib_inner.rs` (export, counter), `src/server/encrypted.rs` and `src/server/session.rs` (one argument each).

Upstream: issue <https://github.com/Eugeny/russh/issues/829> (the server side of the same problem). Nothing was filed from
this project; proposing this patch upstream is the owner's decision.

## Second, small change: `Handle::server_sig_algs()`

`best_supported_rsa_hash()` answers "none" both for a server that sent no `server-sig-algs` and for one whose list holds
no RSA. MyXterm must tell them apart before it signs with SHA-1 (BUG-310), so the list itself can be asked for; the old
method now uses it and behaves as before. File: `src/client/mod.rs`.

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
can drain a channel without returning its window (0.67's own mechanism can't, see above).
