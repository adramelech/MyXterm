# SSH stack evaluation (T2.4 spike)

Date 2026-11-27 · host MacBook Pro M1 Pro, macOS 26.6.2 · fixtures `test-infrastructure/ssh` (Debian trixie, OpenSSH 10.0p2) on colima ·
client libraries russh 0.65.4 + russh-sftp 4.0.0 (prototype `prototypes/ssh-spike`, throwaway, in the git history at commit 02c8a4741) vs system OpenSSH_10.3p1 (LibreSSL).
Raw results: `benchmarks/results/2026-11-27-ssh-spike/` (two full runs). Two runs only, so the numbers are indicative, not budget-grade statistics.
Network emulation: netem 50 ms delay on the fixture's egress (≈ 50 ms RTT), no loss yet.

## Functional matrix (russh 0.65.4)
| Case | Result |
|---|---|
| Password auth + exec | ✅ |
| ed25519 public key | ✅ |
| Legacy-only server (DH-group1/14-SHA1, ssh-rsa, CBC, HMAC-SHA1) with **default** preferences | ✅ refused, as required (SSH-015: legacy never on by default) |
| Same server with explicit per-host opt-in | ✅ |
| Keyboard-interactive TOTP + password (PAM) | ✅ (prompts "Verification code:" then "Password:", both echo=false) |
| OpenSSH user certificate on a cert-only server | ✅ |
| Jump host: bastion → direct-tcpip → internal target (nested `connect_stream`) | ✅ |
| Server without SFTP subsystem | ✅ shell works; **SFTP init hangs until our 5 s timeout** (russh-sftp waits for a reply that never comes) |
| Not tested yet | agent (incl. `sk-` / PIV via agent), GSSAPI, X11, Dropbear, post-quantum KEX interop, 1 % packet loss |

## Performance
| Measurement | russh | OpenSSH 10.3 | Budget |
|---|---|---|---|
| SFTP download 64 MiB, LAN | **272 MB/s** (0.25 s) | 146 MB/s (0.46 s) | ≥ 0.9× OpenSSH: ✅ 1.9× |
| SFTP download 64 MiB, +50 ms | 14.3–15.1 MB/s (≈ 4.5 s) | 20.4 MB/s (3.28 s) | ≥ 1.0× OpenSSH: ❌ **0.70–0.74×** |
| 256 MiB `head -c` flood, one exec channel | 282–291 MB/s, **client RSS 10–11 → 11–12 MiB** | — | flat RSS under flood: ✅ (risk R7 retired for this case) |
| Echo latency, idle, LAN (p50 / p99) | 2.3–2.5 / 6–12 ms | — | — |
| Echo latency during SFTP bulk on the **same** connection, LAN | 1.8–2.3 / 9–10 ms (bulk ≈ 290–300 MB/s) | — | no degradation ✅ |
| Echo latency, idle, +50 ms | 54 / 109–118 ms | — | — |
| Echo latency during SFTP bulk on the same connection, +50 ms | 54–56 / **168–210 ms** | — | **p99 roughly doubles** ❌ |

## Conclusions
1. **russh is the core transport.** Every auth path the fixtures cover works, legacy algorithms are off by default with clean per-host opt-in,
   and channel flow control keeps memory flat under a flood. Keep it behind our own `Transport` trait (ARCH-001 §5.7: one lead maintainer,
   frequent breaking releases, seven advisories in 2026); `cargo deny` advisories are a hard CI gate.
2. **We write our own SFTP engine** on russh channels rather than relying on russh-sftp's sequential `read`: deep adaptive pipelining
   (PERFORMANCE_BUDGET rule 6) is what closes the 0.7× gap at 50 ms RTT. Keep russh-sftp's packet codec if it fits; otherwise write ours.
3. **SFTP init must have its own timeout and state** (REG-001/017): the spike shows a missing subsystem hangs indefinitely without one.
4. **The shared transport works for the median but costs tail latency on slow links** (ARCH-001 §5.1 was right to ask). Required mitigations, in order,
   to be built and measured in M06/M08: (a) the transfer engine caps in-flight bulk data and yields to interactive channels (send scheduling by channel class);
   (b) smaller windows on bulk channels when an interactive channel is active; (c) if p99 still exceeds idle p99 by > 20 ms at 50 ms RTT, a separate transfer
   connection, opened **only** when it needs no new prompt (key/agent auth), with the Files header saying so. A new regression requirement guards it (REG-058).
5. **The OpenSSH-process fallback (SSH-016) is P1** (ARCH-001): no case so far needs it.

## Still to run (gate 5 / 6 completion)
1 % loss + 50 ms; `yes` flood on one channel while typing on another; a server allowing one session per connection; a gateway refusing file channels;
agent and `sk-`/PIV keys through the system agent; GSSAPI; Dropbear and old OpenSSH images; post-quantum KEX (`mlkem768x25519-sha256` is in russh's default list).
