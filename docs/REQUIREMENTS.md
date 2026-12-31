# MyXterm requirements (T1.5 freeze)

Status: **FROZEN 2026-11-27** after design review ARCH-001; all its recommendations adopted (§6).
Machine-readable truth: `docs/features.toml` (200 features, each P0 row with acceptance criteria and a delivery wave) and `docs/bugs.toml` (59 regression requirements, 140 MobaXterm defects).
Counts and progress: `docs/PROJECT_STATUS.md` (generated). This document explains scope and decisions; it doesn't duplicate the rows.

## 1. Product scope
A free, Apache-2.0, local-first workstation for people who manage infrastructure, native on macOS, Windows and Linux (x64 + ARM64),
that replaces MobaXterm Professional for everyday work and beats it on speed, safety and cross-platform reach.
Not in scope: a bundled X server, a Cygwin-style Unix userland (a native Windows shell with its commands is in: TOOL-105, ADR-0023), games, cloud sync, accounts, telemetry, paid tiers.

## 2. Tiers
| Tier | Meaning | Features |
|---|---|---|
| **P0** | v1.0: required to replace MobaXterm for terminal, SSH, files, tunnels, serial, telnet and sessions | 90 (wave 1: 32 · wave 2: 53 · wave 3: 5) |
| **P1** | v1.x: power features and protocols right after 1.0 (first: snippets, Run-on-N, embedded RDP) | 60 |
| **P2** | later: servers, monitoring, enterprise, AI | 30 |

**Waves** (ARCH-001 §1.6): wave 1 = the first vertical slice that answers pain points 1–10 (terminal core, SSH transport + auth broker, identity strip,
Files on the shared transport, transfer integrity, paste guard, production policy, host keys, reconnect); wave 2 = the rest; wave 3 = the agreed drop order
if the schedule slips. Wave 1 must be verified on all three platforms before wave 3 work starts.

### v1.0 by area (IDs in `docs/features.toml`)
- **App shell**: native windows/menus/DPI (APP-001), themes (APP-002), densities and chrome levels (APP-003), command box (APP-004), status/notifications (APP-005), first run (APP-006), searchable settings with policy-lock state (APP-007), About (APP-008), keyboard model (APP-009), presets (APP-010), offline mode and data page (APP-011), native installers (APP-102), automatic config backups (APP-104).
- **Updates and release**: checker (UPD-001), installer and rollback (UPD-002), reproducible builds/SBOM/provenance (REL-001).
- **Terminal**: PTY and shells (TERM-001, TERM-111), GPU renderer + software fallback (TERM-002), tabs, splits, scrollback, search, selection, links, paste guard, marks, OSC 7, IME, screen reader on macOS, logging, highlighting, special keys, identity strip, hardening, fonts (TERM-003…019), xterm baseline (TERM-102), zoom (TERM-103), paste pacing (TERM-104), close guards (TERM-105), auto-detected links/paths/IPs (TERM-107), bell (TERM-109), synchronized output (TERM-114), keyboard copy mode and hints (TERM-117).
- **SSH**: state machine, diagnostics, all auth methods incl. FIDO and certificates, host keys, jump hosts, proxies, config import, reconnect, auth broker, key manager UI, legacy opt-in, OpenSSH fallback, agent forwarding (SSH-001…017), startup command / exec mode (SSH-101), algorithm preferences incl. post-quantum hybrids (SSH-106).
- **Vault**: OS keychain (VAULT-001), opt-in encrypted fallback (VAULT-002), locking (VAULT-003), named reusable credentials (VAULT-101).
- **Files**: SFTP engine, SCP fallback, identity-bound Files panel, file operations, dual pane, external-editor safe save (SFTP-001…006), transfer queue and integrity (XFER-001/002), conflict policy (XFER-102).
- **Tunnels, serial**: TUN-001, SER-001.
- **Sessions and workspaces**: store, folders, linked TOML folders, paste-to-connect, MobaXterm/PuTTY/CSV/JSON import (SESS-001…007), open-state in the tree (SESS-104), duplicate/clone (SESS-106), workspaces (WS-001).
- **Safety**: production policy (SAFE-001), input lock (SAFE-002), paste-risk analysis (SAFE-101).

## 3. Non-functional requirements
| Area | Requirement | Source |
|---|---|---|
| Speed | Every row of PERFORMANCE_BUDGET (approved); perf CI gates | `docs/performance/PERFORMANCE_BUDGET.md` |
| Security | ENGINEERING_RULES §5 rules; threat model (T13.1); REG-014/022/025/026–057 security requirements; no plaintext secrets ever | ENGINEERING_RULES, bugs.toml |
| Safety | UI_SPEC §5 production policy, release-gating test suite; step-count floors (UI_SPEC §11) | UI_SPEC |
| Accessibility | WCAG 2.2 AA by analogy; UI_SPEC §12 pass/fail flows; v1.0 macOS VoiceOver; Windows/Linux in v1.x | UI_SPEC, maintainer decision log |
| Privacy | zero network calls a user didn't ask for (fresh install, undecided update consent, offline mode) | UPDATE_SYSTEM.md |
| Platforms | tier-1: macOS arm64, Windows x64, Linux x64 (Wayland + X11); tier-2 build+functional: macOS x64, Windows arm64, Linux arm64 | PERFORMANCE_BUDGET |
| No caps | no limits on sessions, tunnels, macros or anything else (MobaXterm Home caps at 12/2/4) | MOBAXTERM_FEATURE_MATRIX |
| Licensing | Apache-2.0; `deny.toml` allow-list; no GPL/LGPL linked into the binary | DEPENDENCY_EVALUATION |

## 4. What the research changed
**From the MobaXterm inventory (T1.1, MobaXterm 26.6):** 252 features found, 95.2 % mapped; 57 new features. MobaXterm Home already has paste-risk
analysis, so ours (SAFE-101) is P0. X11 forwarding moves P2 → **P1** (headline MobaXterm feature; system X server only). RDP stays P2 but is
flagged as a likely migration blocker for mixed Windows/Linux admins: revisit after the bake-off.
**From the defect database (T1.2):** the top three pain points (SFTP freezes the terminal, duplicate MFA prompts, file browser on the wrong host)
share one root cause: the file browser runs on a separate SSH connection. Our architecture answers it with one authenticated transport per
connection (SSH-013) and an identity-bound browser (SFTP-003); REG-026…057 lock that in.
**From competitors (T1.3):** 19 proposals accepted (VAULT-102, SESS-110, AUTO-101/102, API-102, SFTP-102/103/104, TERM-113…117, SSH-108/109,
SAFE-102, REL-001, BENCH-001, PROTO-104); duplicates merged into existing rows (credential profiles = VAULT-101, ZMODEM = XFER-101,
quick terminal = TERM-101, raised to P1). Rejected: shared team vault files (violates UI_SPEC §7: no secrets in files); a permanent button bar
(no toolbar row: becomes the Snippets view). Constraints carried: the compose box is an explicitly opened tool, never in the keystroke path;
output triggers that send text obey the PROD defaults.
**From the dependency audit (T1.4)**, which corrects three claims in PERF-001:
- GPUI **has** AccessKit screen-reader support on all three OSes (since 2026-05) and a wgpu path on Linux that can run on software GPUs.
  This lowers the accessibility risk of the native stack; the M02 gate still has to measure it.
- russh **has** GSSAPI, X11 forwarding and FIDO keys (via agent). The OpenSSH fallback (SSH-016) stays for methods it still lacks and for interop, but carries less weight.
- GPUI on crates.io is stale (0.2.2): pin a Zed git revision. libghostty-vt 1.0.0 exists, but needs Zig 0.17, is GNU-ABI-only on Windows, and its types aren't `Send`.
- Licence red flags: Slint (rejected), Qt (LGPL-3.0, ADR needed if considered), `libssh-rs-sys` (statically links LGPL libssh: banned by name in `deny.toml`).
  Never copy or bundle: Zed's terminal crates (GPL), cosmic-term, mosh, VcXsrv.
**From design research (T3.0):** the spec holds. 11 questions go to design review (below).

## 5. Open questions for the review gate (ARCH-001)
1. Is the P0 list (91) achievable at the UI_SPEC quality bar, or which P0 rows should drop to P1?
2. Are any P1/P2 rows actually migration blockers (RDP, monitoring, X11)?
3. Do the PERF-001 corrections change the bake-off design or ranking?
4. The T3.0 design items: default theme follows the OS; 11 px vs Windows' 12 px minimum; row heights must grow with OS text scaling up to 225 %;
   Windows/Linux menu access (Alt keys, F10, optional menubar); GNOME Wayland title bars and Windows snap layouts; macOS 26 glass menus vs "no translucency";
   grouping/auto-resolving repeated error toasts; `Cmd+K` "clear" expectation in macOS terminals and a per-result action panel; static orientation cues;
   Compact-default risk; Windows 11 window restore vs ours.

## 6. Changes from the ARCH-001 review (adopted)
- **Demoted to P1:** UPD-002 (self-update installer: v1.0 notifies; Homebrew/WinGet install), SSH-016 (OpenSSH fallback: can't keep one-prompt on Windows), VAULT-002/003, APP-010 (presets), SFTP-005 (dual pane).
- **Narrowed in place:** APP-003, APP-102, REL-001, TERM-003, TERM-005, TERM-010, TERM-117, SSH-007, SSH-106, SESS-003, SSH-011, WS-001, SAFE-101 (each row's `notes` says what stays and what moves).
- **Promoted to P0:** PROTO-001 telnet, SESS-102 open a folder of sessions, APP-105 single instance (minimal), SSH-107 gateway logins (minimal).
- **New:** SESS-111 (P0) open imported RDP/VNC sessions in the system client; SSH-110 (P1) Kerberos/GSSAPI; PROTO-003 embedded RDP raised to P1.
- **Bake-off redesigned** as ordered kill gates on the native stack (M02 card).

## 7. Accepted v1.0 losses (said plainly, in docs and release notes)
Embedded RDP/VNC (system client instead) · X11 (needs a separately installed X server; Windows has no system X server, so that segment doesn't migrate yet) ·
Kerberos/GSSAPI · macros and MultiExec (P1, first deliveries) · self-update (notify only) · a Unix userland on Windows (use WSL/Git Bash; none on locked-down PCs; since TOOL-105 a built-in Unix shell, as a beta) · monitoring (imported settings say "not yet available").

## 8. Open blockers outside the feature list
- **Unsigned binaries** (owner decision, costs money): on managed Windows and current macOS, unsigned apps are blocked or need an admin. v1.0 is not "enterprise-ready" without signing.
- **MobaXterm saved-password import** (VAULT-103): verified against files of MobaXterm 26.7 for named credentials with a master password; passwords saved for one session are not imported yet.
- **Shared-transport tail latency** (T2.4 spike): p99 echo roughly doubles at 50 ms RTT during bulk transfer; mitigations and REG-058 in `docs/architecture/SSH_STACK_EVAL.md`.
