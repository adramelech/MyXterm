# russh 0.67.1: keep our flow-control patch, on top of upstream's mechanism

2026-12-28 · for ADR-0004 point 5 · code: `third_party/russh`, `crates/ssh`

russh 0.67.1 (22 December 2026) fixes security advisories; our policy gives 14 days. Since 0.66 russh also has a
flow control of its own: a channel's window comes back as its messages are *read*, not as they arrive. So the question was
whether our patch can go.

## Decision

**The patch stays, but smaller in what it does: it uses upstream's accounting and only decides *when* data counts as
read.** With `client::Config::consumer_window_adjust` on, taking a message out of the channel returns nothing;
`WindowCredit::consumed(bytes)` does, over the same queue to the session that upstream uses. With it off, russh behaves as
published. The engine is unchanged in this: its pump always drains russh's queue, and window is returned when the
consumer takes the data.

### Why upstream's mechanism alone is not enough

Without the patch the engine would have to stop reading a channel whose consumer is behind (reading is what returns the
window). Against the gate tests of ADR-0004 point 5:

| Requirement | Upstream alone |
|---|---|
| One stalled channel never stalls another, keepalive or disconnect | **No.** russh's queue bounds *messages*. Data joins the data before it, but every other message takes a slot, and so does the data after it. With no slot left, the session waits for the reader (`client/encrypted.rs`, `chan.send(..).await`), and with it every channel. An honest server gets there: a WINDOW_ADJUST per few packets of an upload, with output between that nobody reads. Tried with russh's defaults against the test server (its receive window set to 8 KiB): the upload stopped after 233 KiB and another channel's echo didn't come back within 5 s |
| A paused consumer holds one window | **No**, up to two: a pump that has taken a run of data (up to one window) has already returned that window |
| A peer beyond its window is told apart and closed | **No.** The data is dropped without a word: a hole in the stream |
| No idle WINDOW_ADJUST; rekey mid-flood; reader dropped with a full queue; X11 limit before its cookie | Yes |

The alternatives not taken: **drop the patch** (the table), and **port the old patch as it was** (a counter per channel, a
second wake-up and a sweep over all channels: about the same size, and a second set of books beside upstream's).

### What can be stated exactly now

- A paused consumer: the server sends one window (2 MiB) and stops. The engine queue holds that window plus bookkeeping. A
  consumer that takes one piece and stops then holds that piece too, and russh can join a piece of up to a window: at
  most two windows for a channel.
- Between two runs of the pump, russh's own queue holds at most what the window allows, plus one packet. The packet beyond
  the window ends the channel's data for good: russh marks the channel, drops everything after that packet, grants
  no window whatever is credited, and tells the engine, which closes the channel with the reason. So the data can stop
  early, but never go on with a hole.
- Returning window allocates nothing per byte. A credit is one entry in a queue that is allocated in blocks of 32 entries
  and reused; the engine returns a quarter window at a time.
- russh joins data that arrives while the pump is behind into one buffer, so it copies and may allocate there. That is
  upstream's code, per run of data, not per byte.

## Advisories

| Advisory | Does it reach MyXterm 1.0.1? | Why |
|---|---|---|
| GHSA-2g9f-8rqf-xc75, the host key is not checked again at a rekey (low) | **Yes** | russh asked `check_server_key` (`crates/ssh/src/client.rs:574`) at the first key exchange only; our comment there assumed otherwise. Whoever could use it already holds the session's keys, so it doesn't open a connection to an attacker. Now the key must stay the same for the whole connection (`check_server_key_rekey`) |
| GHSA-m368-c43x-645j, GSSAPI replies queue without limit (medium) | No | needs a client in the middle of `authenticate_gssapi_with_mic`; the engine has no GSSAPI |
| GHSA-m769-ww2m-fh88, server-opened channels are accepted by default (medium) | No | every kind is overridden and refused (`client.rs:384` to `505`), except X11 while a shell asked for it (at most 32) and connections of a remote forward the user set up (its own limit) |
| GHSA-x27v-4rm5-89m6, host and user certificates are taken for each other (high) | No | the engine checks the type itself: `crates/ssh/src/certs.rs:340` (host), `:501` (user) |
| Server side: GHSA-3fp6-2rcf-ph5j, -p6g7-g6hw-gpm6, -h769-3ghw-f874, -c6fw-gjqj-hgrh, -hh72-x7wx-rm77; agent server: -x28r-6p66-v6mv; crate `russh-config`: -q782-5534-g9rm | No | MyXterm runs no SSH or agent server on russh (only the test fixture does) and doesn't use `russh-config` |

## What else changed, and what we did

- **Algorithms: what is offered is exactly that of 1.0.1**, held by a test; the order of the key exchanges is new (below). russh no longer offers Diffie-Hellman groups 15 to 18
  by default, because they cost a *server* up to 0.7 s per exchange; we name them ourselves. The cost is on our side too,
  see "Key exchange order". russh's features are listed one by one, so ML-DSA host keys and ML-KEM with
  the NIST curves don't come in unasked. 3DES, DSA and sntrup were not in our build before either.
- **Key exchange order**: OpenSSH's. Post-quantum and Curve25519 first as before, then the NIST curves, group exchange,
  groups 16, 15, 17, 18 and 14 (OpenSSH has no 15 and 17). In 1.0.1 a server without Curve25519 got group exchange or group
  18 even if it had a NIST curve. A server can still insist on the dear groups (group exchange also asks for up to 8192
  bits), and the work runs on the two threads all connections share.
- **Host key at a rekey**: only the key the connection was accepted with. A renewed certificate for the same key is fine;
  another key ends the connection with both fingerprints in the message, also if that key is in known_hosts.
  (OpenSSH would accept another recorded key here; which key may follow which is better asked at a new connection.) A new
  certificate counts by its key alone: its dates, names and authority are not checked again, which OpenSSH does.
- **A user's certificate presented by a host** is now refused by russh before we see it. It was a warned question ("it
  isn't a host certificate"); now it is a refusal in words, without a question (`HostCertificateWrongType`).
- **Cipher and MAC per direction**: `Negotiated` has both; an old algorithm is reported if either direction uses it.
- **Channel kinds nobody knows** are refused once instead of twice (upstream issue #892).
- **At most 1024 open channels** per connection when the server opens one (new in russh). Ours count too. X11 stops at
  32 per shell and a forward at 64 (tunnels: 256), so it takes several full tunnels on one connection to get there.
- Not used by us, so nothing to do: the new signature of `authenticate_openssh_cert`. Tokio's multi-thread runtime is asked
  for by the crates that build one.

The update also brought a bug of ours to light, in 1.0.1 too: small pieces of output that wait for a slow reader could be
joined in the wrong order (BUG-320). russh 0.67 joins packets itself, so their sizes vary, and a gate test met it. Fixed in
its own commit.

Still open upstream, unchanged by this update: #887 and #888 (a channel we close first keeps a small handle until the
connection ends, BUG-012) and #826 (a write that waits for window when the channel closes).

## Speed

`crates/ssh/tests/flow_bench.rs`, 28 December 2026, M1 Pro, debug test build, loopback, 2 runs each with 64 MiB per transfer:

| | exec MiB/s | SFTP MiB/s | echo during a flood, p50 / p99 | paused flood |
|---|---|---|---|---|
| 1.0.1 code (russh 0.65.4) | 87, 89 | 190, 189 | 3.63 / 4.32, 3.70 / 4.95 ms | open, server sent 2048 KiB |
| this change (russh 0.67.1) | 91, 91 | 189, 183 | 3.72 / 4.52, 3.89 / 10.18 ms | open, server sent 2048 KiB |

No clear difference. Three more pairs with 16 MiB: exec 87 to 90 against 69 to 88, SFTP 175 to 179 against 170 to 188, p99 4.4 to
5.5 against 4.3 to 4.7 ms. The one p99 of 10 ms didn't come again; a small loss for SFTP can't be ruled out.

**Release build**, this change only, one run, the same test: exec 392 MiB/s, SFTP 541 MiB/s, echo during a flood 0.11 / 3.62
ms, paused flood open at 2048 KiB. In the same run with upstream's old rule (window back on arrival): 418, 572, 0.09 / 3.73
ms, and the paused flood is cut at 16 MiB. The 1.0.1 code was not measured in release.

Connect and sign in by key exchange, release build, median of 7 (`finite_field_sign_in_times`). Client and test server share
the process, so the time has both halves of the exchange:

| Curve25519 | group 14 | group 16 | group 18 |
|---|---|---|---|
| 4 ms | 7 ms | 18 ms | 62 ms |

So one group 18 exchange holds one of the two shared threads for clearly less than 100 ms. It stays there; a server that
forces one after another can still slow the other tabs down (not measured).

## Limits of this check

Real servers were tried on 2 January 2027, among them OpenSSH 10.0 and 7.4, Dropbear 2025.89 and 2016.74 and a jump host, with new
keys every megabyte: `docs/testing/RELEASE_1_0_2_HAND_TESTS.md`, with what is still open. The Windows build was tested in CI only.
