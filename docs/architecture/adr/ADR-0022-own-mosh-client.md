# ADR-0022: Mosh with a client of our own, inside the program

- Status: **accepted** (2026-12-31). Two independent security reviews, by the reviewer of record: the design (MOSH_CLIENT_R1, "go with changes") and the code (MOSH_CODE_R1, "merge after changes"). The changes of both are in; a second look at the code's
  changes comes before the merge. The wire format was measured on mosh-server 1.4.0 and 1.3.2.
- Measured cost: `benchmarks/results/2026-12-31-mosh`. Limits: `docs/performance/PERFORMANCE_BUDGET.md`, "Mosh tabs"
- Feature: PROTO-112. Replaces, step by step, the way of PROTO-002 (start the system's `mosh`).
- Observed wire format, and how it was observed: `docs/design/MOSH_WIRE_OBSERVED.md`

## Context
A Mosh session survives a change of network and sleep. Today MyXterm starts the `mosh` program of the computer. There is none for Windows, the App Store edition may not start one,
and a phone can't. On macOS and Linux it has to be installed first, signs in with an `ssh` of its own, and MyXterm can only repeat what it was told about the host.
The original is GPL-3.0. MyXterm is Apache-2.0. The protocol has no specification; its authors' papers describe the design, not every byte.

## Options
| Option | For | Against |
|---|---|---|
| **A. Own client in Rust, in-process** | works everywhere, also on a phone; our host-key check and sign-in card; one program | the most work; every byte of the format has to be measured |
| B. The original as a separate program | complete, with local echo | no Windows version from the project; GPL program and sources to ship; impossible in the App Store edition and on a phone |
| C. MoshCatty as a separate program | Rust, three systems | GPL; the same limits as B |
| D. `unixshells/mosh-go` (MIT), as a program or as a model for ours | small, client and server | its history doesn't say where the message layout came from; nobody has reviewed it; as a program the same limits as B |
| E. Another protocol (Eternal Terminal, moshpit) | permissive code exists for some | needs another server; people have mosh-server |

## Decision
1. **Option A.** `crates/mosh` holds the protocol: no sockets, clock, threads or UI types, no `unsafe`. `crates/moshterm` joins it to our SSH engine, a UDP socket and a terminal session.
2. **Clean sources.** Nothing from GPL code, message definition files included, and nothing from mosh-go. Allowed: the papers, manuals, RFC 7253, descriptions in prose, and what we measure on a real mosh-server. Each fact of the wire format has its source written
   down; what has none, or a weak one, is measured before code depends on it.
3. **Start over our SSH engine.** The key arrives over the checked connection. UDP goes to the address SSH reached, not to a second name lookup. Jump hosts and proxies are refused in the first version. SSH stays open until the first UDP answer, at most 60 s.
4. **Encryption:** AES-128-OCB from the crates `ocb3` and `aes` (RustCrypto, Apache-2.0/MIT), never our own. `aes` was audited, `ocb3` wasn't, and it leaves unauthenticated text in the buffer after a wrong tag (their issue 888, open on 2026-12-31). A wrapper wipes that, hands out each
   sequence number once and can't be copied. The RFC's vectors and an independent implementation check it.
5. **Screen states** live in a small screen model of our own in `crates/mosh`, which knows only the closed list of sequences mosh-server was seen to send. The terminal shows its picture and never gets the network's bytes. Eight older states are kept, at most 16 MiB, so that a diff against an older state can be applied.
6. **The server decides the size of the grid**, as tmux does for its panes; at most 500 x 200.
7. **What the first version doesn't have, and says:** scrollback, session log, local echo prediction. Prediction follows as its own step with its own review.
8. **No resume after MyXterm is restarted.** A stored sequence number that is one packet too old would repeat a nonce, and OCB doesn't survive that.
9. **Silence isn't an end.** The pane says how long ago the server was heard. When input isn't confirmed for about a second, no more keys are taken, in PROD or not, and a running paste waits. After 6.5 s without a confirmation or without any packet, two beats of the server, the link counts as lost: what no packet carried, the rest of a paste above all, is wiped, and nothing is ever sent later by itself. A server left behind is reported, never ended by a remembered process number. Every way a session can end tells the server, three times where nobody waits for the answer. A host that stays silent is asked less and less often, down to once a minute. Input that stayed unconfirmed for more than 30 s isn't sent again by itself: empty packets first ask the host what it has. What is missing there waits for a yes in PROD and in a locked pane; elsewhere it is sent and reported.
10. **The first version is a preview**, mainly for Windows. The system's Mosh stays the default where it is installed, until ours has prediction and two releases without a serious bug. Computers without `mosh` get ours; the App Store edition follows later.
11. **Name:** "Mosh-compatible" for our client, because the Mosh project calls the name its registered trademark and asked another product for exactly this wording. Needs the owner's word.

## Reasons, where another way was close
- *In-process and not a sandboxed helper* (as for RDP and VNC): little code, no `unsafe`, no picture decoders, and a phone allows nothing else. The reviewer is asked.
- *A model of our own and not the terminal's engine:* the engine places wide characters in the last column differently from mosh-server, which shifts a whole repaint by a row, and hides parts of its state. A vendored change would touch every terminal for one protocol. The model was tried first in Python: 336 of 336 random sessions, with loss up to 50 % each way, ended with the server's picture. The one in Rust then replayed 240 recorded sessions (15,941 steps, 6,002 from an older screen): all 240 ended with it.
- *Older states and not only the newest:* the simple way was measured by others: with 200 ms round trip about half of the server's updates were lost and the screen changed every 1.3 s.
- *`ocb3` and not OpenSSL:* one mode doesn't justify a second large C library in every package. `aws-lc-rs`, which SSH uses, has no OCB. The reviewer is asked.
- *No scrollback instead of pieces of it:* lines that arrive depend on speed and loss; a history with unmarked holes misleads.

## Consequences
- Mosh works on Windows with nothing installed, and in the App Store edition. The strip can say "host key verified" for it.
- New dependencies: `ocb3`, `dbl`. Not wiped today: traces of the key in `ocb3` and in the SSH library's buffers.
- The protocol has no forward secrecy and never changes its key. That is Mosh, not ours to repair; the user page says it.
- A copied virtual machine with a running session repeats nonces. No remedy known; goes into the threat model.
- An idle Mosh tab exchanges one packet each way every 3 s: one turn of its loop, 0.33 a second, so 33 a second for 100 tabs where the budget allows 10. The server's beat can't be switched off, so Mosh tabs are a named exception in the performance budget.
- What a host may cost us is bounded in size (about 70 MB a tab at worst) and in work: cells written for one screen are counted, and a screen that needs too many is refused as a whole.
- A long paste goes out as one instruction of up to 8 KB, and the next waits for its confirmation, because a newer instruction ends an unfinished older one. So a paste runs at 8 KB for each round trip at best.
- `crates/terminal` gets two small additions: show a finished picture, pass on the wished size.
- There is a second, small VT engine to keep right. Its test compares it with the server's own repaint.
- PROTO-112, acceptance point 4 (SHA-256 of the started program) no longer applies.
- PROTO-115 (Eternal Terminal) can reuse the split into a protocol crate and a joining crate, nothing else.

## When to look again
The Rust model differs from the server's repaint without a known reason (then: a vendored change of the engine) · an advisory for `ocb3` or `aes` · mosh-server changes its protocol version · the phone version starts (resume with reserved sequence numbers needs its own ADR).
