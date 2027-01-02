# MyXterm application threat model

Date: 2026-12-02 · Tree: `main` at `0a60895` · Scope: the whole application, its update and release path, and the
website. The opt-in vault file has its own, deeper model: [`VAULT_THREAT_MODEL.md`](VAULT_THREAT_MODEL.md). This
document does not repeat it; it only places the vault among the other assets.

## 0. How to read this document

**Method.** Assets → trust boundaries → attacker models → threats per attacker (STRIDE letters: **S**poofing,
**T**ampering, **R**epudiation, **I**nformation disclosure, **D**enial of service, **E**levation of privilege) →
what holds the line today → what is left.

**Status words.** They are used strictly:

| Word | Meaning |
|---|---|
| **tested** | A named automated test exists in the tree and runs in CI (`ci.yml`, `ci-desktop.yml`, `security.yml`). The test is named. |
| **code** | The rule is in the code and its module documentation; I read it. No test is named here, or the test covers only part of it. |
| **lab** | Checked by hand once, on the systems named in `docs/testing/`. |
| **not verified** | Nobody has checked it. This includes every statement about Windows and Linux that no CI job covers. |
| **none** | No mitigation exists. Stated so nobody assumes one. |

**Limits of this document.** It was written from the code, the ADRs, `docs/bugs.toml`, `docs/features.toml` and the
earlier design reviews (kept outside the repository; cited by name, for example `SSH_ENGINE_R1`). Nothing was
built or run for it. Test names were taken from the source files; their results were not re-run. A threat model is
a list of claims: every row marked **code** is a claim that still needs a test, and section 8 says which.

**What this document is for.** Release criteria name a threat model as a gate. From now on "threat-model coverage"
means: every threat row below has either a named test, a recorded acceptance of the residual risk, or an open item
in section 7.

## 1. Scope

In scope:

- the desktop app (`apps/desktop`) and every crate under `crates/`;
- the RDP helper process (`engines/rdp-engine`) and the helper that shares this computer's screen
  (`engines/screen-engine`, section 5.12);
- child processes MyXterm starts: system `ssh`, password-manager CLIs, system remote-desktop viewers, network tools;
- files MyXterm reads and writes on the user's machine;
- the update channel (`crates/update`, `docs/architecture/UPDATE_SYSTEM.md`) and the release pipeline
  (`.github/workflows/release-build.yml`, `update-sign.yml`);
- the website `myxterm.org` (`website/`) as the place users get the download from.

Out of scope (stated, not ignored):

- **An attacker with root or administrator rights on the user's machine, or a kernel compromise.** Nothing a
  user-space terminal does survives that.
- **Malware running as the user while MyXterm runs.** It can read process memory, the keychain items the OS gives
  to any process of that user (Windows and Linux), key files and the screen. Section 5.8 says what little is done
  and what is not claimed.
- Vulnerabilities in the remote systems themselves. MyXterm is a client.
- Physical attacks on an unlocked machine; shoulder surfing beyond masked input fields.
- The security of third-party tools the user chooses to point MyXterm at (a password-manager CLI, a VNC viewer).

## 2. Assets

| # | Asset | Where it lives | Why it matters |
|---|---|---|---|
| A1 | Stored passwords and passphrases | OS store only: macOS Keychain, Windows Credential Manager, Linux Secret Service (`crates/vault`, ADR-0003). One item per credential, holding the secret **and its scope** (user, allowed hosts). | Direct access to the user's servers. |
| A2 | Credential index | `credentials.toml`: id, label, kind, flags. No secret; never trusted for the scope. | Reveals which accounts exist. |
| A3 | Vault file (opt-in) | Format crate only (`crates/vault-format`); **not linked into the app yet**, no unlock prompt ships. | See `VAULT_THREAT_MODEL.md`. |
| A4 | Private SSH keys | The user's key files (`~/.ssh`, or wherever a session points); the SSH agent. Decrypted keys are in memory during sign-in. | Same as A1, usually for more hosts. |
| A5 | Host trust | `~/.ssh/known_hosts` (shared with OpenSSH), TLS certificate pins for FTPS and RDP (`crates/tlstrust`), per-host RDP security record (`crates/rdp` `host_security`), agreements to share folders with a remote desktop (`rdp_folders.txt`). | Whoever can write these chooses who the user talks to. |
| A6 | Session inventory | `sessions.toml`, `tunnels.toml`, `workspaces.toml`, `last-session.toml`, `settings.toml` in the data folder (`crates/paths`, ADR-0010). Host names, users, jump chains, proxy settings, start-up commands, notes, environment tags. No secret. | A map of the infrastructure; a start-up command or a proxy setting is also a control point. |
| A7 | Terminal content | Grid and scrollback in memory; exports the user saves. | Whatever was on screen: configuration, tokens, customer data. |
| A8 | Session logs | Files the user turned on (`crates/sessionlog`); received output only, never typed input. | As A7, but on disk and long-lived. Also evidence, where policy requires logging. |
| A9 | Clipboard | The OS clipboard, shared with every other application. | Carries passwords and commands in both directions. |
| A10 | The user's machine | Through local shell tabs, child processes, files written by transfers, links opened, listeners bound. | Code execution as the user. |
| A11 | Remote hosts the user can change, **PROD above all** | Not ours, but reachable through the user's sessions. | The largest damage MyXterm can take part in is a correct command on the wrong host. |
| A12 | Update trust anchors | Two compiled-in minisign public keys (`crates/update/keys/`), the persisted key-rotation state, the allowed update hosts. **Placeholders today: no build trusts any update.** | Whoever controls these runs code on every installed copy. |
| A13 | Release artifacts and their checksums | GitHub Releases, `SHA256SUMS`, build provenance attestations. Unsigned today. | The first install has no earlier trust to lean on. |
| A14 | Audit records | Run-on-N audit file (`crates/runon` `audit`), session logs (A8), local crash reports (`crates/paths` `crash`). | Who did what where; must not contain secrets. |

## 3. Trust boundaries and data flows

### 3.1 Boundaries

| # | Boundary | Trusted side | Untrusted side | What crosses |
|---|---|---|---|---|
| TB1 | Remote endpoint | MyXterm | Every SSH, telnet, serial, RDP, VNC, FTP server and device, **after** authentication as well as before | Terminal bytes, file names and contents, protocol replies, banners, prompts, certificates, host keys |
| TB2 | Network path | Both endpoints | Everything between them, proxies and jump hosts included | Everything in TB1, plus the chance to replace the endpoint |
| TB3 | Local OS, same user | MyXterm's process | Other processes of the same user | Files in the data folder, sockets, environment of child processes, the clipboard, the OS secret store |
| TB4 | Local OS, other users | The user | Other accounts on a shared machine (jump box, terminal server) | Shared temp folders, loopback listeners, file permissions, process lists |
| TB5 | Child process | MyXterm | Programs MyXterm starts: `ssh`, `op`/`bw`/`keepassxc-cli`, viewers, `ping`/`traceroute`; and the RDP helper, which handles a hostile server | Argument vectors, environment, pipes |
| TB6 | Imported files | MyXterm | Files from other tools or other people: MobaXterm, PuTTY, SecureCRT exports, `~/.ssh/config`, a settings or session file somebody sent | Host names, users, commands, key paths, proxy settings |
| TB7 | Update and release infrastructure | The offline root key; the reviewed source | GitHub Actions runners, GitHub Releases, the mirror, `myxterm.org`, crates.io, the pinned GPUI repository | Source, dependencies, binaries, `latest.json` and its signature |
| TB8 | Website | The user's browser | The site's host (Cloudflare Pages), its third-party scripts, the GitHub API it calls | Download links, checksums shown, instructions |
| TB9 | The user | Intent | Habit, haste, the wrong tab | Keystrokes, pastes, confirmations |

TB9 is listed on purpose. For this product the mistaken user on PROD is a threat actor of the same rank as the
hostile server (section 5.9).

### 3.2 Overview

```text
                                   TB7 update / release                    TB8 website
            crates.io ─┐   GitHub Actions ──▶ GitHub Releases ◀── links ── myxterm.org ◀── browser
            GPUI git ──┴─▶ (build, attest)     SHA256SUMS, latest.json (+ .minisig: not produced yet)
                                                     │ HTTPS, signature checked before any field is used
┌────────────────────────────────────────────────────▼─────────────────────────────────────────────────────┐
│ MyXterm process (one per window)                                                                         │
│                                                                                                          │
│  UI thread ◀─ notices ─ terminal engine ◀─ OSC filter ◀─ bytes ─┬─ built-in SSH (russh) ───────────────┐ │
│   │  identity strip, cards        (grid, scrollback, links)     ├─ telnet / serial                     │ │
│   │                                                             └─ PTY tap ◀─ local shell / system ssh │ │
│   ├─ auth broker ◀── prompts (hop-labelled) ── SSH engine                                              │ │
│   │     └─ credential store ── scope check ──▶ OS secret store (TB3)                                   │ │
│   ├─ Files engine (own thread) ── SFTP / SCP / FTP(S) ─────────────────────────────────────────────────┤ │
│   ├─ stores: sessions, tunnels, settings, workspaces (atomic, 0600, lock, merge) ──▶ data folder (TB3) │ │
│   └─ session log writer (own thread) ──▶ log files (TB3)                                               │ │
└──────┬───────────────────────────┬──────────────────────────────┬──────────────────────────────────────┼─┘
       │ TB5 argv + env + pipes    │ TB5 length-capped pipe       │ TB3/TB4                              │
   system ssh, askpass helper,   myxterm-rdp-engine            loopback listeners (tunnels,           TB2 network
   password-manager CLI,         (one per RDP tab; talks       X11), control and askpass                 │
   viewers, network tools        to the RDP server)            sockets in a private 0700 folder          ▼
                                       │ TB2                                                    TB1 remote endpoints
                                       ▼                                                        (servers, devices,
                                 RDP server (TB1)                                               proxies, jump hosts)
```

### 3.3 Terminal output path (TB1 → A7, A9, A10)

```text
remote bytes ─▶ [transport: russh channel pump · telnet engine · serial reader · PTY tap]
             ─▶ ZMODEM detector (may take the wire after consent)
             ─▶ OSC filter: OSC 8 validated and replaced by a handle · OSC 133 consumed · other OSC capped
             ─▶ vte parser ─▶ alacritty grid (bounded scrollback)
             ├─▶ session log tap (bounded queue, own thread) ─▶ file 0600
             ├─▶ replies to the remote (device status, cursor position): dropped while input is locked
             ├─▶ OSC 52 write request ─▶ UI gate: arrived ≤ 3 s after typing in this pane and ≤ 1 MB ─▶ OS clipboard
             ├─▶ title ─▶ tab label (the identity strip never comes from here)
             └─▶ link click ─▶ policy re-checked at click time ─▶ confirm / refuse ─▶ OS opener
Windows local shells (ConPTY): the filter, the log tap and ZMODEM are NOT in this path (gap G1).
```

### 3.4 Sign-in path (A1, A4, A5)

```text
connect ─▶ TCP (direct, SOCKS5, HTTP CONNECT, ProxyCommand as argv, or a channel through the previous hop)
        ─▶ key exchange ─▶ host key ─▶ known_hosts:  Known → go on
                                                     Unknown → card, no default button on PROD; connect once
                                                     Changed / @revoked / CA-only / unreadable → refused
        ─▶ only now: auth.  agent → key files → keyboard-interactive → password (#359: kbd first, as OpenSSH)
             each prompt: labelled with hop, host, port, user and the verified key
             stored secret: released only inside its scope, never to a jump hop, once; rejected → marked, not re-sent
System OpenSSH engine: ssh itself checks the host key (the user's ~/.ssh/config applies);
   a stored password goes through the askpass socket only to the exact password prompt of the target,
   only to a direct child of the pane's ssh, only when no host-key question was asked in that run.
```

### 3.5 File transfer path (TB1 → A10, and the user → A11)

```text
remote name ─▶ local_name(): one plain name, never a path, Windows device names and characters handled
remote bytes ─▶ hidden temporary file, created exclusively ─▶ SHA-256 check ─▶ no-replace commit
local file  ─▶ remote temporary name (SFTP: CREATE|EXCL) ─▶ verify ─▶ hardlink / posix-rename commit
                SCP devices: written in place (the protocol has no temporary name); the UI asks first
remote helper commands are constants; paths travel on stdin, never in a command line (ADR-0006)
```

### 3.6 Update path (TB7 → A10)

```text
consent ─▶ schedule permit ─▶ HTTPS GET latest.json + .minisig (allow-listed hosts, ≤ 3 redirects, ≤ 64 KB)
        ─▶ signature over the exact bytes, by the newest accepted release key
             key rotation only by a statement signed with the offline root key
        ─▶ freshness (expiry, clock) ─▶ version (never a downgrade) ─▶ target and install method
        ─▶ download ─▶ SHA-256 from the signed metadata ─▶ journaled swap ─▶ two failed starts → rollback
Today: the two public keys are placeholders, so the chain stops at "updates are not configured".
```

## 4. Attacker models

| # | Attacker | Capabilities assumed | Goal |
|---|---|---|---|
| AT1 | **Malicious or compromised server** (SSH, telnet, serial device, RDP, FTP) | Full control of every byte it sends, before and after authentication; may be a real server that was compromised, a honeypot, or one hop of a jump chain | Reach the user's machine (A10), other hosts (A1, A4, A11), or the clipboard (A9) |
| AT2 | **Network attacker**, proxy included | Read, drop, change or inject traffic; answer in place of the endpoint; run the SOCKS/HTTP proxy the session uses; poison DNS | Impersonate a host, capture credentials, downgrade security |
| AT3 | **Hostile file names and contents** over SFTP, SCP, FTP, ZMODEM, the RDP clipboard | Chooses names, sizes, modes, link targets, listings and file bytes | Write outside the chosen folder, replace files, run code locally or on the remote (through the user's own session) |
| AT4 | **Hostile terminal output** | Anything that can print to a terminal the user watches: a server, a file the user `cat`s, a log line, a commit message, a web page fetched with `curl` | Inject input, steal or replace the clipboard, spoof what the user sees, exhaust memory or CPU |
| AT5 | **Malicious import or configuration file** | The user opens or imports a file the attacker wrote | Plant sessions that run commands, point at attacker hosts, crash or stall the app |
| AT6 | **Local unprivileged user** on a shared machine | Another account: can create files in shared temp folders, connect to loopback ports, read world-readable files, list processes | Read the inventory or secrets, hijack sockets and tunnels |
| AT7 | **Same-user process** (malware, a hostile package's install script) | Runs as the user | Everything. Largely out of scope; listed to state what is and is not claimed |
| AT8 | **Supply chain** | A malicious or compromised crate, the pinned GPUI revision, a GitHub Action, a CI runner, the release account, the website host | Ship hostile code to every user |
| AT9 | **A mistaken user on PROD** | Legitimate access, wrong tab, wrong paste, wrong selection, a restored workspace | None; the damage is accidental |

## 5. Threats, mitigations, residual risk

Each row: threat id · STRIDE letters · what could happen · what holds today (with status) · what is left.
Gap ids (G…) point to section 7.

### 5.1 AT1: malicious or compromised server

| # | STRIDE | Threat | Mitigation today | Residual |
|---|---|---|---|---|
| S1 | S | The server is not the one the user means (first connection). | Unknown key → the broker asks; "connect once" does not persist; PROD cards have no default button. **tested**: `crates/ssh/tests/in_process.rs` `unknown_host_key_is_asked_first_and_not_persisted`, `rejecting_unknown_host_key_sends_nothing`. | Trust on first use is a human decision made from a fingerprint. No out-of-band source (DNS SSHFP, a CA) is consulted. Accepted. |
| S2 | S | The server's key changed (interception or reinstall). | Refused before any credential is sent; there is no "accept anyway" in the connect path. **tested**: `changed_host_key_is_refused_before_any_prompt_or_auth`, `known_hosts::tests::plain_entry_known_unknown_changed`, `changed_regardless_of_algorithm`, `crates/ssh/tests/review_r1.rs` `b3_add_cannot_turn_changed_into_known`. | The user removes the old line in the key manager and reconnects: a deliberate two-step. System-OpenSSH tabs follow the user's `ssh_config` (S9). |
| S3 | S | An unreadable or half-written `known_hosts` is treated as "no hosts known", turning every host into first use. | Any read error refuses the connection; an entry whose key cannot be parsed still pins its host; `@revoked` wins; a host covered by `@cert-authority` is trusted only through a good certificate of that authority, else its plain key is asked about on a card with the reason and no default (SSH-006). **tested**: `unreadable_known_hosts_refuses_instead_of_first_use`, `a_revoked_host_key_is_refused`, `known_hosts::tests::broken_revoked_line_fails_closed`, `any_flipped_bit_loses_the_trust`, `a_covered_host_without_a_good_certificate_is_a_warned_question`, `a_host_without_its_certificate_has_no_default`, REG-063. | `/etc/ssh/ssh_known_hosts` and key revocation lists are not read. A plain key saved or pinned for a certified host outlives its certificate. No switch refuses every host without a certificate. |
| S4 | I, E | A jump host (or the target) receives a secret meant for another host. | Every prompt names its hop and carries that hop's verified key; a stored secret is released only inside its scope and never to a jump hop; one attempt per kind per hop; a rejected password is never re-sent. **tested**: `review_r1.rs` `f23_jump_secrets_stay_on_their_hop`, `in_process.rs` `wrong_password_is_never_retried_by_default`, `cancel_at_password_aborts_with_nothing_sent`, `jump_chain_verifies_and_labels_every_hop`. | A password the user **types** into a card goes where the card says; the user must read the hop label. |
| S5 | S, I | Server-chosen text (banner, keyboard-interactive prompts) imitates a MyXterm prompt to collect another secret. | Server text arrives sanitised, capped and marked unverified; the number of rounds and prompts is capped. **tested**: `review_r1.rs` `m4_kbd_prompt_cap_and_sanitising`, `in_process.rs` `keyboard_interactive_rounds_are_unverified_and_one_attempt`. | A server the user chose to sign in to can ask for anything in its own prompt. The card labels it as the server's text; whether users notice is **not verified** (no usability test). |
| S6 | E | Agent forwarding: a compromised server uses the user's agent to sign in elsewhere. | Per session; sent only when the session sets it (`apps/desktop/src/connect.rs`: `ForwardAgent` only when `agent_forwarding`). **code**. | When on, this is inherent to the feature. There is no per-use confirmation and no PROD rule, and a PuTTY import can turn it on (I3). REG-030 (agent and key-source consent) is `not_implemented`. Gap G9. |
| S7 | E, I | X11 forwarding: the server opens connections to the user's X display and reads keystrokes or screens. | Default deny for every server-opened channel on every hop; only `x11`, only on the target, only while the shell that asked lives; untrusted mode by default with a 20-minute grant; fake cookie per grant; real cookie in wiped memory. **tested**: REG-061 (`crates/ssh/tests/x11.rs` `unrequested_channels_are_refused`, `grant_ends_with_its_shell_and_cuts_live_x_connections`); Linux end to end in CI on Xvfb. | Trusted mode gives the server the display, by definition. Windows: **not verified**. |
| S8 | D | A server floods a channel, or stalls one, to freeze the app or other tabs. | Every channel has a pump into a byte-capped queue; an overflow closes that channel only; one session's panic ends one session. **tested**: `review_r1.rs` `b1_stalled_consumer_does_not_stall_the_transport`, REG-015 (`crates/terminal/tests/panic_isolation.rs`). | **BUG-010 (high, open)**: the same cap closes the channel of an *honest* fast server when the consumer is slow (16 MiB shell, 4 MiB X11). Availability and data loss for the user, not a breach. Output, title and bell floods no longer queue: one notice per kind until the UI takes it, one byte of state on the UI side (**tested** at the session level: `crates/terminal/tests/notice_flood.rs`; wake-ups in the running app not measured). Gap G6. |
| S9 | S, T | System-OpenSSH engine: MyXterm does not see the host key at all. | `ssh` verifies; MyXterm passes structured arguments with `--` before the destination and never adds `StrictHostKeyChecking=no`. A stored password is released only when ssh asked no host-key question in that run and its checking mode is yes or ask (`crates/sshterm/src/system.rs`). **code**; the askpass rules are **tested** (`crates/vault/src/askpass.rs` tests `right_token_and_prompt_get_the_secret_exactly_once`, `wrong_token_is_declined`, `a_peer_that_is_not_a_child_of_the_expected_ssh_gets_nothing`). | The user's own `~/.ssh/config` decides: a `StrictHostKeyChecking no` or `UserKnownHostsFile /dev/null` there applies to the tab, and the identity strip can only say "system OpenSSH (reported)". System OpenSSH is the default engine on macOS and Linux. Gap G10. |
| S10 | S, I | RDP: the server is not the intended one, or forces weak security to capture the password. | Standard RDP Security is never offered; NLA, or NLA-or-TLS with the fall to TLS recorded per host and never silent; OS trust store plus per-host pin; a changed certificate is a hard stop even when CA-valid; the password is requested only after the certificate is verified. **code** + `crates/tlstrust` test `pin_decides_alone`; interop against xrdp in CI (`rdp-interop`). | NTLM inside CredSSP is what the protocol offers without Kerberos; an NLA sign-in to a hostile server exposes an NTLM exchange that can be attacked offline. Inherent; say so in the user documentation. Gap G14. |
| S11 | E, D | RDP: a hostile server exploits the protocol engine (IronRDP) or exhausts memory. | The engine runs in a separate helper process per tab with a hard allocation ceiling; the app treats every helper message as server bytes and checks their order (`crates/rdp` `Sequence`; length caps in the shared pipe framing, `crates/remote-display`); no printer, smart-card or microphone is offered, and drives only for shared folders (S17); sound (playback) and the device channel, which without shared folders announces an empty device list, are registered only in a session with sound or shared folders, and a fault in the sound channel, a panic included, switches off the sound only. **code**; engine tests in CI. | The helper runs as the user with no OS sandbox: a code-execution bug in it is code execution as the user. The pipe protocol and the helper are not fuzzed. Gap G3, G12. |
| S12 | I, T | RDP clipboard: the server reads the local clipboard or plants content. | Off / Text / Text-and-files per session; the channel is not registered when Off; the helper only announces "text available" and the app releases content on request; 1 MiB cap; file offers only by an explicit user act; saved files go through exclusive temporary files and no-replace commit and are marked as downloaded (`apps/desktop/src/rdp_files.rs`, `engines/rdp-engine/src/clipboard.rs`). **code**; live check once (`docs/testing/RDP_CLIPBOARD_LIVE_2026-11-29.md`). | With Text on, a server the user is signed in to can request the clipboard whenever it likes while the session lives: that is how RDP clipboards work. The default mode per environment (PROD in particular) is **not verified** here. Gap G5. |
| S13 | I | Telnet and plain FTP send everything in clear. | Telnet tabs carry a permanent cleartext label; plain FTP exists only as an explicit choice; a stored password over an unencrypted channel needs a per-credential "may be sent unencrypted" and is never offered for PROD (`crates/vault/src/remember.rs`, `crates/ftp`). **code**. | Inherent to the protocols. |
| S14 | T, S | FTP: the server redirects the data connection to another host, or strips TLS. | EPSV first; PASV uses the control peer's address; no active mode; with explicit TLS a refused `AUTH TLS`/`PROT P` fails; `CCC` never sent; data connections must present the same certificate (`crates/ftp`, ADR-0007). **code** with unit tests in the crate; interop log `docs/testing/FTP_INTEROP_2026-11-28.md`. | Listing parser is not fuzzed (G3). |
| S15 | S | VNC through the system viewer: no MyXterm control over what the viewer verifies. | MyXterm passes only a structured URL or argument; no password is handed over. **code** (`apps/desktop/src/remote_desktop.rs`). | Whatever the viewer does. Stated in the UI as an external viewer: **not verified**. |
| S16 | I | RDP on Windows: the keyboard hook that takes the Windows key (issue #462) reads what the user types elsewhere. | `crates/win-key`: the hook exists only while a connected desktop has the keyboard, looks only while that window is in front, reports only the Windows key and what is pressed while it is held, keeps at most 16 scancodes of keys held now, logs nothing; a setting turns it off. | Passwords typed into MyXterm's own fields are never in view (no field has the keyboard then). Antivirus heuristics: to be scanned before release. |
| S17 | I, T, E, D | RDP shared folders (PROTO-107): the server reads or changes files outside the chosen folder, changes a read-only one, plants a program that starts here, or exhausts the app. | Off by default, read-only by default; a question in the tab before the first sharing with a computer and certificate, kept on this computer outside the sessions file, and in every tab for PROD, a whole disk, the home folder or a folder with keys (`apps/desktop/src/rdp_shares.rs`, `crates/rdp-folders/src/approvals.rs`); that agreement shrinks whenever the saved session asks for less, so an edited or restored sessions file is asked about again; on Windows a network path is not opened (that signs in there) before the answer; wide folders are never writable and MyXterm's own are never shared. Every path is taken apart and checked (`names.rs`), then opened step by step from the folder's own handle without following links (`fs`, `crates/dir-handle` on Windows); renames and deletes act on open handles. Queues, open files, bytes and time are bounded, one worker per folder, in the app; the helper has no file access of its own to offer. Stop works at once. **code**, with a hostile-path table, a swap test at every step with a deliberately wrong resolver as its control, and a read-only matrix with a writable control, on macOS. | A writable folder is writable: a server can encrypt, replace or fill it (1 GiB of the disk stays free); files it writes carry the download mark on macOS and Windows, best effort, and on Windows shortcuts and `desktop.ini` can't be written. Someone who can write both files of this computer's MyXterm can give the agreement too. Windows and Linux file code and every real server: **not verified**. |
| S18 | S, I, E, D | Remote Desktop Gateway (PROTO-106): the gateway is not the intended one, gets a password meant for the computer or the other way round, answers for another computer, or attacks the client's own WebSocket, HTTP and MS-TSGU parsers (new code reading hostile bytes). | Its certificate goes through the same verifier as the computer's, pinned under a scope of its own; a changed one is a hard stop. The password is asked from the app only after that, bound to the TLS channel (NTLM only, never Basic), and is a separate message on the pipe. A saved one is released only if its credential names the gateway. RDP's own TLS and sign-in run end to end inside the tunnel, so the gateway can't read or change the desktop; pins, the NLA record and folder agreements for the computer are kept per gateway; a redirect stays inside the gateway. Every length is bounded and checked, the consent text is shown without control characters. **tested**: `engines/rdp-engine/src/gateway/tests.rs` (in-process gateway with real TLS and NTLM, truncated, oversized and random input), `apps/desktop/src/rdp_view/gateway/tests.rs`. | Whoever passes the certificate check, a first-use "Trust" on an unknown certificate included, gets an NTLMv2 answer: enough to guess the password offline, and to use that one sign-in at a service that doesn't check channel bindings. With "same user" that is the computer's password; the card says where it goes, and the gateway's first-use card says what trusting an unknown certificate risks. The parsers have a random-input test but no continuous fuzz target (G3). Against a real gateway (Windows Server 2022, local account): sign-in, wrong password, changed certificate, policy refusals and limits **tested by hand** 2026-12-26 with `engines/rdp-engine/tests/real_gateway.rs`; that gateway enforces channel binding, and refuses a sign-in bound to another certificate. Domain accounts and other versions: **not verified**. |

### 5.2 AT2: network attacker, proxy included

| # | STRIDE | Threat | Mitigation today | Residual |
|---|---|---|---|---|
| N1 | S, I, T | Interception of SSH. | Host-key rules S1–S3; modern algorithms only (SHA-1 host keys, SHA-1 key exchange and CBC are off; SHA-1 RSA user signatures need an opt-in: **tested** `review_r1.rs` `m9_sha1_rsa_user_signature_needs_opt_in`). | First use (S1). Legacy gear that needs old algorithms pushes users to the system engine and their own `ssh_config` (S9). REG-039 `not_implemented`. |
| N2 | T, I | A hostile SOCKS or HTTP proxy sends malformed replies, or learns proxy credentials. | Replies read with exact lengths and caps under the connection timeout; names go to SOCKS5 as names (no local DNS leak); credentials never logged, buffers wiped. **tested**: `crates/ssh/tests/proxy.rs` (`socks5_user_pass_in_front_of_a_jump_chain`, `http_proxy_in_front_of_a_jump_chain`, `proxy_command_gets_literal_argv_and_dies_with_the_session`). | Proxy passwords cross in clear to the proxy (SOCKS5 user/pass, HTTP Basic): inherent. The proxy sees the destination. The SSH layer inside is still verified end to end. |
| N3 | E | A ProxyCommand becomes shell code. | Given as an argument list, never through a shell; helper sub-commands `--proxy-connect` / `--proxy-exec` take literal arguments. **tested**: `proxy.rs` `proxy_exec_argv_survives_…`, REG-033 (partly). | An imported or hand-edited ProxyCommand is still a program the user's machine runs: see I3. |
| N4 | S | Interception of FTPS or RDP TLS. | `crates/tlstrust`: platform verifier, TLS 1.2 minimum, name check against the session's host even through a tunnel, pin model for self-signed certificates, the verifier runs inside the handshake so nothing is sent on refusal. **tested** in part (`pin_decides_alone`, `describe_garbage_is_safe`, `escape_neutralises_controls_and_bidi`). | A user who clicks "trust this certificate" on first contact has made the same decision as S1. |
| N5 | S, T | Interception or replacement of update metadata or downloads. | HTTPS to allow-listed hosts, then a minisign signature over the exact bytes, freshness, no downgrade, SHA-256 of the artifact from the signed metadata; a policy mirror never falls back. **tested**: `crates/update/src/verify.rs` (`invalid_and_missing_signatures_are_rejected`, `a_rotation_signed_only_by_the_outgoing_release_key_is_rejected`, `stale_rotations_never_roll_the_key_back`, `freshness_distinguishes_expired_from_a_wrong_clock`), local fake-server tests listed under UPD-001 in `features.toml` (macOS only). | No keys exist, so no build updates itself: users update by hand from the website, which leads to U1/U2. A freeze attack is bounded by the metadata expiry (120 days in the current `latest.json`: long). |
| N6 | I | Traffic analysis: an observer learns that MyXterm is in use, or which hosts. | No telemetry; zero network traffic before update consent (**tested**: the strace job in `ci.yml`); update checks send no identifiers. | SSH itself reveals timing and volume. Not addressed. |

### 5.3 AT3: hostile file names and contents

| # | STRIDE | Threat | Mitigation today | Residual |
|---|---|---|---|---|
| F1 | T, E | A remote name writes outside the chosen local folder (`../`, absolute paths, Windows device names, trailing dots). | `crates/files/src/lib.rs` `local_name`: one plain name or nothing. **tested**: `local_names_are_safe_on_every_platform`, REG-016 (`implemented`). SCP records: names with `/`, `.`, `..` or control characters are refused (`crates/files/src/scp.rs`). FTP listings: the same, counted and shown (`crates/ftp/src/listing.rs`). ZMODEM: `crates/zmodem/src/name.rs`, **tested** and **fuzzed** (REG-075, BUG-013). RDP clipboard: `rdp_files.rs` `clean_name`. | Five separate sanitisers for one rule. They agree as far as each is tested; no single shared function and no cross-check test. Gap G8. |
| F2 | T | A download replaces an existing local file or is left half-written. | Temporary file created exclusively, SHA-256 verification, no-replace commit; cancellable; no partial file is left (`crates/files`, `crates/zmodem/src/sink.rs`). REG-003 `implemented` for SCP only; retry and interruption fixtures do not exist. | REG-003 is not complete; REG-045 (metadata fidelity) `not_implemented`. |
| F3 | T, E | A file name on the remote becomes a command there, through the user's own session. | Remote helper commands are constants and paths travel on stdin (ADR-0006); the SCP back end quotes the single path argument for a POSIX shell and refuses characters no quoting keeps literal in every common shell, and a leading `-`. **tested**: `scp_mode_names_reach_the_device_literally`. | SCP devices with unusual shells: the refusal list is the defence. **Not verified** against real network-device CLIs beyond the lab notes. |
| F4 | T | In-place writes on devices without temporary names (SCP) corrupt the only copy when interrupted. | The UI asks before replacing in place (**tested**: `scp_mode_asks_before_replacing_a_file_in_place`); a read-back SHA-256 follows. | Inherent to SCP. On a router this can be the boot image: the confirmation must say so. Wording **not verified**. |
| F5 | E | A downloaded file is executed locally. | MyXterm never opens or runs a downloaded file by itself; local `file:` links only reveal, never open (`crates/terminal/src/links.rs`); RDP-clipboard files are marked as downloaded for the OS. | ZMODEM downloads are marked too (`crates/zmodem/src/sink.rs` `mark_downloaded`). SFTP, SCP and FTP downloads are **not** (no such call in `crates/files`), so the OS gives no warning when the user opens one. Gap G7. |
| F6 | E, T | ZMODEM: a remote program starts a transfer the user did not ask for, to read or write local files. | Nothing moves without consent in the pane's card; the remote proposes names only; uploads read one regular file opened once; downloads go to hidden temporary files and a free name; extra escaping so file data cannot trigger `~` or `^]` escapes of a client in the chain (`crates/zmodem`). **code**; interop against lrzsz in CI; header and name parsers **fuzzed** (`crates/zmodem/fuzz`). | The fuzz targets exist but no CI job runs them (G2). Windows local shells: no ZMODEM (no filter). |
| F7 | D | Listings with millions of entries, endless files, or symlink loops stall the UI or fill the disk. | Files run on their own thread; listings are bounded and say when they were cut; transfers are streamed and never exceed the announced size; local listings do not follow links (`crates/files/src/local.rs`). REG-017 **passing**; SFTP scale harness in CI. | Disk-full handling during a download: **not verified**. REG-001/002 `not_implemented`. |
| F8 | S | The Files panel shows one host while the terminal is on another. | The file browser is bound to the connection it was opened on (ControlMaster socket or the built-in engine's channels), never inferred from prompt text; reconnect re-resolves the stored session id and refuses a session that now points elsewhere (`apps/desktop/src/reconnect.rs`, `file_conn.rs`). **code**. | REG-026 (file-browser identity binding) and REG-044 (remote-edit identity) are `not_implemented`: the rule has no regression test. Gap G4. |

### 5.4 AT4: hostile terminal output

| # | STRIDE | Threat | Mitigation today | Residual |
|---|---|---|---|---|
| T1 | E | Output makes the terminal type: answerback, title report, DECRQSS echo and similar "read back" sequences that place attacker text on the command line. | The engine (alacritty_terminal 0.26) does not report titles; clipboard reads (OSC 52 `?`) are never answered; replies are dropped while the pane's input is locked or a transfer owns the wire (`crates/terminal/src/lib.rs`). **code**; REG-014 lists `osc_filter::tests::*` and the differential test. | No test enumerates every query sequence and asserts the exact reply set. REG-014 is still `not_implemented` in `bugs.toml` although tests exist. Gap G4. |
| T2 | I, T | OSC 52: a remote program replaces the clipboard (the next paste runs attacker text) or reads it. | Reads never answered. Writes only when they arrive within 3 s after the user typed in that pane, and ≤ 1 MB. **tested**: `terminal_view::tests::remote_clipboard_writes_need_recent_typing_and_a_size_cap`. Multi-line and hidden-character pastes are held for confirmation (T6). | In a shell the user types almost all the time, so the window is open almost all the time. A write leaves no trace, there is no per-session switch and no PROD default (review finding F-SEC-8). A single-line replacement passes the paste guard. **Top residual risk 3.** Gap G5. |
| T3 | S, E | OSC 8: a link shows one target and opens another, or opens a dangerous scheme (`file:` on another host, script and shell handlers, SMB auto-mount). | The filter validates and replaces the target with an opaque handle; the policy is re-checked **at click time**: http/https with a visible-text mismatch check, a confirm list, a never-open list, remote sessions never open local files. **tested**: `links::tests::*` (for example `file_links_reveal_only_local_files_from_local_sessions`), `feed::tests::link_memory…`; **fuzzed** (`crates/terminal/fuzz` `osc_filter`, `feed`). | The mismatch check is a heuristic; split-text tricks get past it (review OSC8_OSC133_R2 S2). The user still decides on a confirm card. |
| T4 | S | The window or tab title imitates another host or a MyXterm message; bidirectional and control characters reorder what is shown. | The identity strip is drawn from the session's own data, never from remote text, and cannot be hidden; saved sessions are titled from the saved entry. | A remote-set title is shown as received where no saved name applies. No sanitiser for control, zero-width or bidirectional characters in titles was found: **not verified**. REG-042 `not_implemented`. Gap G11. |
| T5 | S | Output redraws the screen to look like a local prompt, a sudo prompt or a MyXterm card (the vault T11 class). | App prompts are cards outside the grid; secrets are typed into card fields, not the grid; OSC 133 marks are consumed and cannot be forged into app chrome. | A full-screen imitation of a shell or `sudo` prompt inside the grid cannot be told apart by any terminal. Inherent. |
| T6 | E | Paste injection: clipboard text with newlines, an embedded "end of paste" marker, or hidden characters runs commands. | ESC is stripped from every paste so the bracket cannot be closed early; multi-line pastes and pastes with control, zero-width or bidirectional characters wait for a deliberate Enter, on every pane (`Session::paste`, `terminal_view.rs` paste guard). **code**; REG-036 `not_implemented`. | Shells without bracketed paste run each line as it arrives once the user confirms. Homoglyph and risky-pattern analysis (SAFE-101) is partial. Right-click paste and middle-click behaviour on PROD: **not verified**. Gap G4. |
| T7 | D | Floods, huge OSC strings, a new link per cell, endless combining characters exhaust memory or CPU. | OSC capped at 4,096 stored bytes (OSC 52 at its own cap); link table capped at 4,096 entries and 1 MiB; scrollback bounded (10,000 lines); log queue bounded and failures reported. **tested** in part (`osc_filter::tests::unterminated_sequences_hold_nothing_unbounded`); fuzz targets assert bounds. | Per-cell link extras can reach about 320 MB in one pane (documented in `links.rs`); REG-062 (unbounded zero-width characters per cell) `not_implemented`; scrollback costs 24 bytes per cell (F-PERF-2); every drawn frame still rebuilds the whole screen (TERM-002). A hostile pane can degrade the whole window. Gap G6. |
| T8 | E, D | Remote output crashes the app: all tabs lost, PROD sessions cut mid-operation. | Panics on session I/O threads end one session (REG-015 **passing**); view-offset and find bounds fixed (BUG-003, BUG-004; REG-066, REG-067 **passing**); local crash reports contain no session data (`crates/paths/src/crash.rs`). | A panic on the UI thread still ends the process and every tab. The VT path is fuzzed only by targets nobody runs in CI (G2). No crash recovery of the layout (REG-024). |
| T9 | I, T | **Windows local shells bypass the whole path**: no OSC cap, no OSC 8 validation in the stream, no logging, no ZMODEM. | The link policy still holds because it is applied at click time; the OSC 52 gate is in the view and still applies. Built-in SSH on Windows (the default engine there) uses the filtered stream path. **code**. | On Windows, anything printed in a local shell tab, including the output of `ssh.exe` or `wsl` run inside it, reaches alacritty's parser unfiltered. Session logging there is refused, not silently skipped. Gap G1. |
| T10 | T | A bug in the filter panics once, and the pane continues **without** the filter for the rest of the session, with nothing shown (PTY path only; the stream path ends the session). | Panic is contained. | Silent loss of a security control (review finding F-SEC-7). A system-OpenSSH tab is a PTY session carrying remote bytes. Gap G13. |
| T11 | R, I | Escape sequences in a session log mislead whoever reads it later (`cat` of a log replays them). | "Plain" log format renders text; "raw" is byte for byte by choice; files are 0600 in a 0700 folder; names from a template are sanitised (`crates/sessionlog`). REG-070 **passing** (no lost tail). | A raw log is hostile input to the next terminal that prints it. Documented behaviour; say so in `docs/user/SESSION_LOGS.md` (**not verified** that it does). |

### 5.5 AT5: malicious import or configuration files

| # | STRIDE | Threat | Mitigation today | Residual |
|---|---|---|---|---|
| I1 | D | A crafted export crashes or stalls the importer (huge file, deep nesting, XML entity expansion). | Size, line, field, depth and count limits; the XML reader rejects DOCTYPE and expands no entities; "never panics" is the stated contract (`crates/sessions/src/{putty,securecrt,mobaxterm,ssh_config}.rs`). **code** with unit tests per importer. | REG-025 `not_implemented`; none of the four importers is fuzzed. Gap G3. |
| I2 | E | Imported host or user values are read as `ssh` options (`-oProxyCommand=…`). | Hosts and users are validated (no control characters, no leading `-`); every `ssh` invocation puts `--` before the destination (`apps/desktop/src/connect.rs` `valid_host`, `valid_user`). **code**; REG-033 partly tested. | — |
| I3 | E, T | An import plants a session that runs a start-up command, uses an attacker's proxy or jump host, forwards the agent, or names an attacker's key path. | Passwords are never imported or decrypted; proxy and jump settings are reported, not applied (PuTTY, SecureCRT, Xshell); port forwards come only from Xshell, on loopback only, and the import question names each of them (at most 500 in one import; the sessions above come without theirs, and the question says how many); sessions with a start-up command are excluded from bulk connect and restore (REG-065 **passing**: `cold::tests::…prod_startup_commands_unsaved_and_missing_never_connect…`). | The PuTTY importer **does** carry `RemoteCommand`, `AgentFwd` and `X11Forward` into the saved session (`crates/sessions/src/putty.rs`), and the MobaXterm importer carries gateway hosts as a jump chain (its "command at login" is reported, not imported). After importing somebody else's file, the first connect to such an entry can run a remote command, forward the agent or route through a host the file chose. Bulk connect skips entries with a start-up command; a single click does not. How the import summary presents these: **not verified**. Gap G15. |
| I4 | T, E | A session, settings or workspace file from somebody else (or edited by malware, AT7) changes behaviour: logging off, safety defaults off, a ProxyCommand that runs a local program. | Strict parsing; a damaged settings file is kept and reported, not replaced (REG-069 **passing**); stores are 0600 in a 0700 folder and never overwritten silently (REG-068 **passing**). | Files are not authenticated, by design: whoever can write the data folder owns the app's behaviour, including which local program a ProxyCommand runs. No "this file came from elsewhere" review step exists for a sessions file dropped into the data folder. The policy file with visible lock state is P1 (UI_SPEC §5). Accepted for AT7; for a file the user copies in, see G15. |
| I5 | S, E | `ssh://` and other URL handlers: a web page starts a connection with attacker-chosen parameters. | No URL scheme is registered in any package today (readiness review, package inspection). | When SESS-004 registers `ssh://`, this becomes a live boundary: REG-033 names it and is `not_implemented`. Must be closed **before** the scheme ships. Gap G16. |

### 5.6 AT6: local unprivileged user on a shared machine

| # | STRIDE | Threat | Mitigation today | Residual |
|---|---|---|---|---|
| L1 | I | Reads the inventory, logs or settings. | Data folder 0700 and files 0600 on Unix, enforced on every write (REG-068 **passing**); log files 0600 in a 0700 folder. | **Windows**: no explicit ACL is set; files inherit the profile folder's ACL, which is private by default. Portable mode on a shared or removable drive inherits whatever that drive allows. **Not verified** on Windows. Gap G17. |
| L2 | T, E | Plants links or files in shared temp folders to redirect writes or sockets. | The control-socket folder is created 0700, owner-checked and never chmodded through a link (REG-072 **passing**, BUG-009); store temp files are created exclusively; the askpass socket is 0600 inside that folder. | One review item is open: `O_NOFOLLOW`/`fchmod` for the private folder (FLOW_CONTROL_R2 S7). |
| L3 | S, I | Connects to the askpass socket to receive a stored password. | Peer uid must equal ours; the peer must be a direct child of the pane's `ssh`; a random 256-bit token; only the exact password prompt of the target; at most one release. **tested** (askpass tests named in S9). Unix only; on Windows stored passwords go only through the built-in engine. | The token is in the child's environment, which the same user can read; the peer checks, not the token, are the control against AT7. Against AT6 (another uid) this holds. |
| L4 | E, I | Uses the user's tunnels: any local account can connect to a loopback listener and reach the remote network as the user. | Loopback by default; a non-loopback bind needs explicit consent and shows a warning (**tested**: `crates/tunnels/src/lib.rs` `non_loopback_bind_needs_explicit_consent_and_is_a_risk`; `in_process.rs` `local_forward_is_loopback_and_stops_on_drop`). REG-034 `not_implemented` as a whole. | Loopback is shared by every local account: on a jump box a local forward or a SOCKS tunnel is open to all of them. No per-connection authorisation exists (OpenSSH has the same property; Unix-socket forwards would close it). The tunnel UI should say so on multi-user systems. Gap G18. |
| L5 | I | Reads secrets or host names from process arguments or the environment (`ps`). | Secrets never travel in argv or environment (askpass socket, stdin for the RDP helper and KeePassXC, `BW_SESSION` in a cleared environment). Destinations and users **are** in `ssh` argv. | Host and user names of system-engine tabs are visible in the process list to every local account. Inherent to running `ssh`; the built-in engine avoids it. |
| L6 | S, E | X11: another local account connects to the forwarded display path or the local X server. | Peer uid check on Unix sockets to the local X server; per-grant fake cookie (`crates/ssh/src/x11`). **code**, X11_R1. | Windows X servers (VcXsrv and others) listen on TCP loopback with access control often off: **not verified**; outside MyXterm's control but worth a warning in `docs/user/X11_FORWARDING.md`. |
| L7 | E | Windows: DLL planting beside the executable or in the search path; a writable install folder. | MSI installs per machine; the binary has ASLR, high-entropy VA and NX. | No Control Flow Guard; no explicit DLL search hardening; REG-035 `not_implemented`. Portable zip in a user-writable folder is writable by that user's other processes (AT7). **Not verified.** Gap G19. |

### 5.7 AT8: supply chain, release and website

| # | STRIDE | Threat | Mitigation today | Residual |
|---|---|---|---|---|
| U1 | T, E | The first download is replaced (website, release page, mirror). | `SHA256SUMS` beside the files; build provenance attestations for release files (`release-build.yml`, Sigstore); the site links only to GitHub Releases and sets a strict Content-Security-Policy (`website/_headers`: no inline script, no frames). | **Nothing is signed.** No Developer ID or notarization, no Authenticode, no signed `latest.json`. A checksum published next to the file protects against corruption, not against whoever can replace both. Nobody is told to run `gh attestation verify`, and no job checks that an attestation verifies. **Top residual risk 1.** Gap G20. |
| U2 | T, E | Compromise of the GitHub account or of a workflow publishes a hostile release. | Branch protection on `main` with required checks; CODEOWNERS on workflows and update keys; Actions pinned by commit SHA (all `uses:` lines checked for this document); `contents: read` by default, write only in the publishing jobs; the code-signing secrets reach only the jobs `sign-macos` and `sign-windows`, which compile nothing and start nothing they sign, never a job that runs `cargo` (since 2026-12-04, `docs/release/SIGNING.md` "What CI does"); the update signing job runs in a protected environment; the root key is designed to stay offline. | One maintainer account is the root of everything: source, releases, the website deploy hook, and (once created) the release key if it is stored as a CI secret. `UPDATE_KEYS.md` recommends keeping it offline; the decision is not made. No second reviewer exists. Accepted for now; say it in `GOVERNANCE.md`. |
| U3 | T, E | A malicious or vulnerable crate (about 835 in the app, 343 in the RDP helper). | `cargo deny` on both lockfiles (advisories, licences, bans, sources) on every push and weekly; `--locked` builds; gitleaks; Dependabot for Actions. | No SBOM (REL-001 planned); no reproducible-build check; no advisory scan of what was **released** (only of `main`); Dependabot does not cover Cargo. `ssh-key 0.7.0-rc.12`, a release candidate, sits in the SSH trust path; GPUI is a git pin to one Zed revision with no advisory coverage. REG-056 `not_implemented`. Gap G21. |
| U4 | T | Vendored russh (planned fix for BUG-010) drifts from upstream and misses a security fix. | Not merged yet. The planned shape: pristine tarball plus one patch, a rebuild-and-compare check, the registry version kept in a side lockfile so advisories still match. | Until it lands, BUG-010 stays. After it lands, a weekly "newer russh with an advisory" job is needed and an exit condition in ADR-0004. Gap G22. |
| U5 | S, T | The website is changed to point at another download, or its third-party script is. | Static site; CSP limits script sources to the site itself, Google Tag Manager and Cloudflare Insights; no inline script; releases are listed by a same-origin script that calls the GitHub API. | Google Tag Manager is a remotely configured third-party script on the pages that offer the download. The CSP blocks its custom-HTML tags and inline script; what its built-in tag types can still change on the page is **not verified**. The site host and the deploy hook are single points. Gap G23. |
| U6 | T, E | Update key compromise. | Two-key model: the root key alone can rotate the release key; a rotation signed by the outgoing release key is rejected; the root key can never act as a release key. **tested** (`verify.rs` tests named in N5, `the_root_key_can_never_become_the_release_key`). | Keys do not exist yet. A stolen release key can sign metadata until the next rotation; the signature proves who published the hashes, not that a binary is benign (`UPDATE_KEYS.md`). |
| U7 | E | The updater itself is a way to gain rights or to break the install. | Journaled swap, kill-safe at every step, rollback after two failed starts; the Flatpak build has no updater code (**tested**: symbol check in `ci.yml`); store builds update through their store. **code** + tests in `crates/update`. | Cannot run end to end without keys: **not verified** on any OS as a whole. The MSI helper path on Windows: **not verified** by hand. |

### 5.8 AT7: same-user process (what is and is not claimed)

| # | STRIDE | Threat | Position |
|---|---|---|---|
| M1 | I | Reads stored secrets. | Windows Credential Manager and Linux Secret Service give items to any process of the user: **no protection, none claimed**. macOS Keychain prompts for a foreign binary, but every ad-hoc-signed build is a new identity, so users are trained to click "Always Allow" until builds are signed (readiness review, gate 9). |
| M2 | I | Captures typed secrets. | Every secret field (sign-in cards, RDP password, Credentials, Keys, the session editor's Change password) is a wiped fixed buffer with no input method (`apps/desktop/src/secure_input.rs`), and on macOS Secure Keyboard Entry is on while one has focus in the active window (`myxterm-kbd-probe` `SecureEntry`, paired enable/disable). **tested**: REG-128 (pairing through focus, window and unwind; no masked text field left). **Not done**: "send saved password" passes through an unwiped buffer (rest of review finding F-SEC-6); no equivalent of secure keyboard entry on Windows and Linux; the macOS switch was not verified against a real event tap. Malware that reads process memory or injects into the process still sees secrets (inherent). REG-029, REG-032 `not_implemented`. Gap G24. |
| M3 | T | Edits the data folder, `known_hosts`, or the binary. | No defence; see I4. Signed builds and OS integrity features (hardened runtime, notarization) are the only partial answer and do not exist yet. |
| M4 | T, E | Runs a fake password-manager CLI. | The CLI's identity (path, owner, device, inode, size, mtime) is pinned after one user confirmation and re-checked before every run; folders above it must not be group- or world-writable; the environment is rebuilt from an allow-list (`crates/vault/src/external.rs`). **code**, Unix only. This raises the cost for AT6 and for a casual AT7; it does not stop a determined same-user process. |
| M5 | I | Reads secrets from swap, hibernation files or core dumps. | Secrets are wiped on drop where the type allows; nothing prevents paging or dumps. Crash reports are text files with scrubbed messages and no memory. |
| M6 | S, T, D | Uses the endpoint that takes names from the command line (discussion #464, `crates/open-running`), or sits on its name first. | A request is at most 64 names of saved sessions or workspaces; it can only add tabs that wait for Connect: no connection, password, forward, command or focus change follows from it, and tabs per request are capped. The answer never says whether a name exists. Another account can't reach it: a 0600 socket in a checked 0700 folder with a peer uid check, or a user-only named pipe. **tested** (`handed_child`, `crates/open-running`, `crates/local-endpoint`). An impostor of the same user that takes the name first learns the names and can answer "taken" while nothing opens; it gains no rights. |

### 5.9 AT9: a mistaken user on PROD

The specification is `docs/design/UI_SPEC.md` §5. Feature SAFE-001 ("production safety policy with its own test
suite") is **`planned`** in `features.toml`: parts exist, the suite that is meant to gate a release does not.

| # | STRIDE | Threat | Mitigation today | Residual |
|---|---|---|---|---|
| P1 | T (accident) | The command goes to the wrong host: wrong tab, look-alike names. | Non-hideable identity strip per pane from the session's data; `PROD` text plate and band in strip, tab, tree and lists; one definition of "is PROD" for the plate and for every gate (REG-064 **passing**, BUG-002). | Recognition depends on the session being tagged. An untagged production host has no protection at all, except in Run-on-N, where unset counts as PROD. Quick-connect tabs are untagged. Gap G25. |
| P2 | T | A paste runs many lines on PROD. | Multi-line and hidden-character pastes wait for Enter on every pane (T6). | Single-line pastes are immediate. REG-036 `not_implemented`. |
| P3 | T | Broadcast (multi-input) includes a PROD pane by accident. | PROD panes need a deliberate second step to join; a mirrored paste is confirmed at its source (`terminal_view.rs`, `workspace.rs`). **code**. | "Excluded unless ticked" has no named regression test. Gap G4. |
| P4 | T, D | Reconnect or restore re-runs something on PROD, or locks an account by retrying a stale password on thirty tabs. | No auto-reconnect; PROD reconnect needs a second deliberate press; restore and "connect all" skip PROD panes and sessions with start-up commands; a failed sign-in pauses the whole queue (REG-065 **passing**; `apps/desktop/src/reconnect.rs`, `cold.rs`). | — |
| P5 | T | Destructive file operations on PROD (delete, overwrite, chmod, copy onto PROD). | Destructive buttons arm first and act on the second press; no Enter default on PROD (`apps/desktop/src/close_sheet.rs`, `commander.rs`, `files_panel.rs`). **code** with unit tests of the arming rule. | Whether every confirmation names host **and** path (UI_SPEC §5) is **not verified** screen by screen. |
| P6 | T | Run-on-N runs a command on more hosts than intended. | Immutable plan; canary first; non-PROD before PROD; a tick per PROD target or the typed PROD count; unset environment counts as PROD; Enter and Space on a focused run button are inert; audit record before anything runs (`crates/runon`, unit-tested rules). | The command itself is the user's. No dry run exists for arbitrary commands. Accepted. |
| P7 | R | No record of what was done. | Run-on-N audit file; session logs when turned on; a logging failure is never silent and can lock input. | The app-wide, hash-chained audit log (SAFE-102) is P1 and `planned`. Host-key decisions, credential releases and policy changes leave no record. Input is never logged (by design, REG-029), so a log shows what the host printed, not what was typed unless echoed. |
| P8 | T | Closing a window or quitting cuts live PROD sessions. | Close confirms when a PROD pane is live and names it; updates never restart over live sessions. **code**. | — |
| P9 | T | Input lock / observe mode is not available when wanted. | The mechanism exists in the engine (`InputLock`), used by the logging-failure rule. | The user-facing observe mode (SAFE-002, P0) is `planned`. |

### 5.10 AT1, AT2 in a web tab: the system web engine (PROTO-008)

A web session shows a device's own page in a MyXterm tab through the system engine (macOS: WebKit, `WKWebView`;
`crates/webview`). The page is remote, untrusted code running inside the product's window. W1–W16 are the points of the
feature's design review, M1–M11 those of its code review. Windows and Linux have no engine in this step: the tab says
so and starts nothing (W12).

| # | STRIDE | Threat | Mitigation | Status / residual |
|---|---|---|---|---|
| W-1 | T, E | Page script reaches the app (a bridge, a file, another program). | No script message handlers (W9; engine test checks `window.webkit.messageHandlers` is empty); the page runs in WebKit's own sandboxed content process; no `file:`, custom schemes, `mailto:` or downloads (refused and named); file inputs answered by our picker titled with the host; camera and microphone denied; drags out of the app return no operation; link previews and the force-click recogniser are off; the context menu keeps copy, paste and "open link" only. | **tested** (engine test, real WebKit, loopback): handlers, schemes, mailto, download, camera, menu trimming, link preview off. File input: **not verified** (needs a user gesture; hand run). Drag-out: **code**, not verified. The engine's own vulnerabilities are Apple's to fix (system updates). |
| W-2 | S | The page impersonates the session's identity or another host. | The strip shows the engine's **committed** origin from its state (never the requested URL, never the title), "left {home} → {now}" off-host; the title is labelled as the page's and cleaned of invisible characters; a long host keeps its end. Another host is a card (Stay / Copy link / Open here); "Open here" allows that host for the life of the tab (recorded deviation from W5, the card says so). | **tested** (GPUI tests with the fake engine; engine test: script redirect and HTTP 302 to another host stopped). |
| W-3 | S, I | Network attacker presents a certificate. | System trust first; an untrusted certificate only through a first-use card for that host:port (fingerprint shown, Cancel first, no default), pinned in `cert_pins.txt` scope `web`; a changed or unreadable pin has no accept path; untrusted parts from other hosts are blocked and named. Plain HTTP to **any host the tab has seen over HTTPS** (the saved https address, every committed https page, every https address the user accepted) is a card (Stay default), whichever page asks, so an allowed second host can't be used to walk back to the device over HTTP. | **tested** (engine test with a self-signed loopback server: first use, pinned load, changed refused, cross-host part blocked, downgrade stopped; unit test: https://fw → http://sso → http://fw stopped). Expiry of a pinned certificate is not shown (S15, open). A changed certificate after a firmware update is fixed only by editing `cert_pins.txt` by hand until "Forget this certificate" (S10) exists. |
| W-4 | I | Credentials leak: HTTP sign-in to the wrong host, a proxy, or from a frame. | A sign-in card only for the top-level page's own host **and port**; frames, images and proxies are refused with a note; the session's user name is offered only to its own host:port; MyXterm never stores the password (credential "for session" in the page's non-persistent store). | **tested** (unit: the host/port/proxy rule; engine test: a cross-host frame's sign-in reaches no card; the page's own host on another port is refused with a note; 20 resources behind one sign-in ask once; another page and a new page after close are asked again, so the session credential stays in its page). Kerberos/Negotiate and client certificates are refused. |
| W-5 | I | Page data persists or crosses pages. | Every page has its own non-persistent data store (no cookie, cache or storage on disk; no sharing between tabs). | **tested** (engine test: two pages share no cookie; a canary cookie is in none of the searched folders after close). The search covers the user's WebKit, Caches, HTTPStorages, Cookies and per-user cache/temp folders for this binary, not the whole disk. |
| W-6 | D | Page floods the tab (dialogs, title changes, events). | Events are bounded (64 queued, one wake-up for state); notes per page are capped; at most 8 cards (more dialogs answered "cancel"); "Stop dialogs from this page" from the second dialog; at most 8 live pages (the oldest hidden one is unloaded). | **tested** (engine: 1,000 title changes and a navigation leave the state right; GPUI: card cap, mute). Idle cost of hidden pages: **not measured** (W15, open). |
| W-7 | E, D | A callback from the engine panics and unwinds into Objective-C (process abort: every tab lost). | Every callback runs inside `catch_unwind`, and every WebKit completion handler is held by one owner type whose drop answers "cancel" if it was never answered, so no path (panicking or not) destroys an unanswered handler; a panic marks the page crashed. | **tested**: engine test with a pin lookup that panics (load cancelled, page crashed, the process lives, the next page loads); unit tests of the trust verdict (no certificate: refused plainly and answered once; a panic: answered "cancel"; a late result: reaches nothing). |
| W-8 | I | App Transport Security relaxed. | `NSAllowsArbitraryLoadsInWebContent` only (web content; the app's own connections are Rust code that ATS never covered). Without it, plain HTTP to a device **by name** and certificates our pin accepts fail. What a page may load stays decided by the tab's policy (W-2, W-3). Exposure: every web view of the app may load plain HTTP by any name and HTTPS below ATS's floor (protocol version, forward secrecy, key size); certificate validity is still ours (system trust, else the pin). On a page reached by "Open here", plain-HTTP parts from third hosts are subject only to WebKit's mixed-content rules. `NSAllowsArbitraryLoadsForMedia` is not set: plain-HTTP media by name may still fail. | **tested**: the engine test loads a public name for 127.0.0.1 over plain HTTP with the key (and fails if it doesn't); without the key the same load fails with -1022 (hand probe on macOS 26); `plutil` reads the key from the bundle's plist. In the signed bundle: hand run owed. |
| W-9 | I | Safe Browsing lookups disclose device pages. | The engine's fraudulent-site warning is off (W10): no list lookups for device pages. Cost: a page reached through "Open here" gets no phishing warning either. Stated in the Privacy page. | **code**. The engine may still make the system's own requests (for example certificate revocation checks) that MyXterm does not control. |

### 5.11 The Mac App Store edition (MAS-001, ADR-0021)

The same program in macOS's app sandbox. What it holds (sessions, credentials) and what attacks it over the network are
the same as above; the sandbox adds a wall around it, and the folders the user picks are doors in that wall.

| # | STRIDE | Threat | Mitigation | Status / residual |
|---|---|---|---|---|
| A-1 | E | A picked folder opens the way out of the sandbox. A file in `~/Library/Application Scripts/<id>` is run by macOS outside the sandbox, one in `~/Library/LaunchAgents` at the next login. Measured on macOS 26.6: picking the home folder or `~/Library` lets the app write both, and handing the folder back (`stopAccessing…`) takes nothing away before the app quits. | A pick that is, holds or lies in the scripts folder is refused: compared by device and number, and by the container's own name for the home folder. It is not remembered and not handed to the feature that asked; the user is told to choose a folder inside it. The app looks for no scripts and starts none. Refused the same way: folders whose files the Mac runs or obeys (every hidden folder of the home folder, `~/.ssh` among them; `~/bin`; `~/Library` but for iCloud, other cloud disks and Logs; `/Applications`, `/Library`, `/usr`, `/opt`, `/etc`). A picked file is remembered for reading only. | **tested** (`mac-sandbox`, REG-302 and `a_folder_the_mac_takes_commands_from_is_refused`). Residual: after a refused pick macOS itself leaves the folder open until the app quits; the message says so and has a Quit button. **Accepted**: any other folder stays open for writing while it is remembered, also a project folder with build scripts or a git repository with hooks. Whoever takes over the app can change those; that is what "MyXterm may use this folder" means. |
| A-2 | I | A remembered folder stays open for longer than the user expects. | Only picks that a setting or session keeps are remembered, never a file that is sent once; at most 2,000, the file used longest ago goes first and is named; Settings says how many and forgets them. | **tested** (list and limit). "Forget" acts at the next start. Residual: macOS's panel gives a picked file for writing until MyXterm quits (remembered it is for reading only). So in the run in which the user picks `~/.ssh/config` for the import, whoever takes over the app can write a `ProxyCommand` into it, which the user's own `ssh` then runs. **Accepted**: one file, one run, picked by hand. |
| A-3 | E | A call to another program, forgotten in some feature, runs with what the app may do. | `spawn-lock` starts only files in the app's own `MacOS` folder and `/sbin/ping`. Every start in MyXterm goes through it, on every system (`every_start.rs` reads every source, our copies of other projects' code too, and knows each exception by name), and the self-check tries one other program and wants a refusal. The sandbox is no help here: it lets an app start `/bin/ps` or `/usr/bin/open`. `macos-mas.sh check` looks for the names of such programs in the finished one. | **tested**. The `open`, `osascript`, `trash` and `sw_vers` calls of the website edition have replacements in system calls. |
| A-4 | S, I | Another program reads this edition's saved passwords. | The data protection keychain, reachable only with this app's signature; an own service name, so the two editions never read each other's items. Which keychain it is, is decided when the app is built: a refusal is an error, never a reason to take the login keychain (ADR-0008). | **code**, the choice is **tested**; saving needs a build signed with the owner's certificate. |
| A-5 | S | A user of the website edition moves over and accepts every host key again without looking. | The edition has its own known hosts. Settings > Add SSH server keys from a file takes the keys of a known_hosts file the user picks: only new hosts are added, a host with another key stays as it is and is counted, and nothing is taken without the user. | **tested** (`ssh`, REG-303). Residual: who doesn't use it is asked at each first connection, as for a new host. |
| A-6 | S, E | A VNC or Telnet session through an SSH server is carried by another client with another list of server keys, or falls back to a direct connection. | The built-in engine carries it, with the same known hosts as the SSH tabs, unattended: keys and the agent only, no question, an unknown or changed key is refused. No listener is opened. The system's ssh is never started; there is no direct fallback. | **tested** (`sshterm/tests/inside.rs`, REG-306). |

### 5.12 AT1, AT2, AT7: this computer's screen shared over VNC (SRV-102)

The only place where MyXterm lets somebody else act on the user's computer. Windows, and Linux with an X server. **No package holds the helper
yet**, and without its file the page isn't offered. The door is on 127.0.0.1 and nowhere else; whoever comes from far away
comes through a tunnel that the user started outside of MyXterm. What is protected: the screen, the keyboard and mouse,
and everything they reach (saved passwords, open production sessions). The guest is the attacker, or whoever took a real
guest's place.

| # | STRIDE | Threat | Mitigation | Status / residual |
|---|---|---|---|---|
| V-1 | S, I | Somebody who isn't meant connects. | A made password for one guest, used up by the first right answer or by 20 wrong ones; then a question on the user's screen, answered only by the mouse in the bar, for at most 60 s. Nothing of the screen leaves before the yes. | **tested** (`wrong_passwords`, `nothing_of_the_screen_before_the_yes`, `only_the_bar_lets_somebody_in`). VNC encrypts nothing and nobody proves who he is: whoever runs the server of the tunnel can read along and take the guest's place. Said on the page, on the card and in the help. A person who was talked into it by telephone says yes; the card warns of that, nothing more can be done. |
| V-2 | E | A guest acts without leave, or after it was taken back. | Look and control are two questions. The helper decides, not the app: one gate for each event; back at "Take back", at the lock, at another session and after sleep; nothing that waited is done afterwards; everything held down is let go. Input is limited. | **tested** (`engines/screen-engine/tests/gate.rs`, `helper.rs`). |
| V-3 | E | A guest reaches MyXterm itself: saved logins, open sessions, the button that lets him in. | Every window of the process is out of the picture and switched off for input by the system before control begins; the helper drops events meant for them; tunnels of MyXterm to the door are refused; AI agents are refused while a guest has control. What can't be hidden covers the picture first. | **tested** (`share_screen_tests.rs`, `the_first_look_covers_before_it_shows`; `every_call_is_refused_while_a_guest_controls_this_computer`); on a real desktop only partly **lab**. A guest with control can do everything else on the computer, and leave something behind. Said on the card and in the help. |
| V-4 | E, D | A second MyXterm lies outside of these walls. | One named object of the Windows session while the screen is shared: no other MyXterm starts. An older version that doesn't ask is seen by its first window, which covers the picture and ends control. | **tested** (`crates/window-guard/tests/alone.rs`, real processes). A copy whose file has another name isn't recognised. **The object is also a way to keep MyXterm from starting**: any program of the same user can make one with this name, and one that hangs keeps it. Nobody gets in by that; the user sees a message of Windows that says what to do. Accepted, such a program can do worse (section 5.8). |
| V-5 | I | Guests see a monitor that wasn't given. | It is fixed at the start by the system's number, its device and its place. Any other one ends sharing. | **tested** with a made-up desktop (`the_monitor_goes_away`, `another_monitor_with_the_same_number`). While GDI copies, the device is asked for four times a second, number, place and size after each copy. Real docks: **not verified**. |
| V-6 | S | The name of the program at the door misleads. | Plain letters only, 32 at most, in quotation marks and called a hint. No name when two programs have the same end, or when the process is younger than the connection (its number was given out again). | **tested** (`who.rs`, `a_program_has_a_plain_name`). A guest from far away can't choose it, a program on this computer can: it may simply be called `ssh.exe`. For a program with higher rights Windows doesn't tell the age, and the name is shown. Accepted: it is no part of the decision who gets in. |
| V-7 | D, T | The app or the helper dies while the guest holds keys down. | The helper lets go and ends when the app's pipe ends, 4 s after the app's process in any case. If the helper dies, a second one lets go before the app's windows take input again. | **tested** (`parent_killed.rs`, `a_helper_that_only_lets_go`), **lab** for the killed app. If the second one fails, a sentence asks the user to press the keys once. |
| V-8 | E, D | Bytes of a guest attack the helper. | No unsafe code but the calls of the system; every size bounded; a memory limit and no right to start programs; it runs with the user's own rights. | **tested**; fuzz targets in `crates/rfb-server/fuzz`. The helper isn't sandboxed further: it must see the screen and press keys. |
| V-9 | I, E | X11 has no means against programs of the same session: no window can be kept out of a picture, no input is marked as made up, a lock screen is an ordinary window. | The helper asks the server which windows belong to MyXterm's processes, paints their whole frames grey, and throws a picture away when a window moved meanwhile. With a compositor, which draws later, a window's old place stays grey for 0.6 s, and the whole picture when one comes or goes, and while the desktop holds the keyboard as it does for Alt+Tab and overviews. Input is asked about before each event. Locked: logind, or a window over the whole monitor while the keyboard is held. Where the server can't tell whose windows they are (sandbox, forwarded display), or on Wayland, nothing starts. | **tested** on Xvfb (`xvfb_*`, `a_killed_myxterm_leaves_no_helper`); looked at by program on Debian 13 in a container: picom, Xfce, KDE Plasma 6 and GNOME 48 on X11, windows moved, minimized, closed, Alt+Tab, overviews: no pixel of ours. Real graphics, real lock screens: **not verified**. Residual: a guest with control can start a program that reads keys or draws over the bar, and can answer a question for administrator rights; between the look and the event another window can come up. A locker that neither tells logind nor holds the keyboard isn't known. Small copies of windows over a taskbar or dock are not covered; the page and the guide say so. |

## 6. Top residual risks

Ordered by what I would lose sleep over, not by STRIDE letter.

1. **Unsigned releases and no working update trust (U1, U2, N5).** Every install today rests on "the file on
   GitHub is the one CI built", checked by nobody, and on one account. Signing keys, notarization and the update
   keys are owner actions; until they are done this is the largest gap between the product's promises and its
   state.
2. **The system-OpenSSH engine is the default on macOS and Linux and its trust decisions are not MyXterm's (S9).**
   Host-key policy comes from the user's `ssh_config`; MyXterm cannot show the key, cannot pin, and reports the
   state second hand. The careful rules of the built-in engine cover Windows by default and Unix only by choice.
3. **OSC 52 clipboard writes are silent and almost always allowed while the user works in a shell (T2).** Combined
   with single-line pastes being immediate, a compromised host can stage a command for the user's next paste into
   another tab, PROD included.
4. **Windows local shells bypass the output filter (T9), and a filter panic turns it off silently on the PTY path
   (T10).** Two ways the same control is absent without the user being told.
5. **Remote-triggerable crash of the whole window (T8, T7).** Session threads are isolated; the UI thread is not,
   and the fuzz targets that would find the next BUG-003 are not run by CI.
6. **PROD protection depends on a tag (P1) and has no release-gating test suite (SAFE-001 planned).** An untagged
   production host is treated as a lab host everywhere except Run-on-N.
7. **BUG-010: an honest fast server gets its channel closed (S8).** Not a breach, but on PROD a cut session
   mid-operation is a safety event, and the pressure it creates ("use the system engine instead") leads to risk 2.
8. **Parsers of hostile bytes without fuzzing: SCP records, FTP listings, telnet negotiation, known_hosts, the RDP
   pipe protocol, four importers (G3).**
9. **"Send saved password" (Telnet, serial) copies the secret into a buffer that is not wiped (M2).** The other half
   of this item, secrets typed into management screens as ordinary strings and no macOS secure keyboard entry, is
   fixed (BUG-074).
10. **Loopback tunnels are open to every local account on shared machines (L4)**, and nothing in the UI says so.

## 7. Gaps and proposed work

Ids below are **proposals**. Nothing has been added to `docs/bugs.toml`; numbers are assigned when an item is
filed. "REG-TM" = a new permanent regression requirement; "BUG-TM" = a defect; "existing" = an id already in
`bugs.toml` or `features.toml` that needs work rather than a new entry.

| Gap | Threats | Proposal | Kind | Severity |
|---|---|---|---|---|
| G1 | T9 | **BUG-TM-01**: Windows local shells bypass the OSC filter, logging and ZMODEM. Fix: read ConPTY output through our own reader thread and feed the same `Feeder` (the stream path already does this), or state the limit on the pane until then. **REG-TM-01**: on every OS, every session kind passes the same filter test vector (OSC cap, OSC 8 handle, OSC 133 consumed). | bug + reg | high |
| G2 | T8, F6, T3 | **REG-TM-02**: every fuzz target in the tree runs in CI, time-boxed per push and longer on a schedule (`crates/terminal/fuzz` `osc_filter`, `feed`; `crates/zmodem/fuzz` `header`, `name`). Today only the vault targets run (`security.yml`). Closes TERM-018's "1-hour VT fuzz" gate when the scheduled run exists. | reg | high |
| G3 | S11, S14, I1, F1 | **REG-TM-03**: a fuzz target per remaining parser of untrusted bytes: `files::scp` records, `ftp::listing` and `ftp::reply`, `telnet::protocol`, `ssh::known_hosts` parse, `rdp::proto` decode, `sessions::{putty,securecrt,mobaxterm,ssh_config}`, `update::metadata`. Each asserts no panic and its documented bounds. | reg | medium |
| G4 | T1, T6, F8, P3 | **Existing rows to bring to `passing`, with the missing tests**: REG-014 (add a table test: every query sequence → exact reply set, clipboard read never answered), REG-036 (paste: ESC stripped, bracket cannot be closed, multi-line held, PROD right-click off), REG-026 and REG-044 (Files and remote-edit bound to connection identity, never to prompt text), REG-027 (host key checked on every connection, reconnect included), REG-033 (launch arguments). **REG-TM-04**: a PROD pane never receives broadcast input unless ticked for that broadcast. | existing + reg | high |
| G5 | T2, S12 | **BUG-TM-02**: OSC 52 writes leave no trace and cannot be turned off. Fix: a short notice in the pane ("Clipboard set by this session, 42 characters"), a per-session switch, **off by default on PROD**; the same default review for the RDP clipboard mode on PROD. **REG-TM-05**: a PROD pane ignores OSC 52 writes by default; an accepted write always produces a notice. | bug + reg | medium |
| G6 | S8, T7 | BUG-010 (existing, high): land consumer-driven window adjustment; its X11 stall test must pass on all three OSes. **BUG-TM-03** (fixed 2026-12-04): remote title/bell/cwd floods reached the UI thread through an unbounded queue; they are latest-only slots now and wake-ups are coalesced to one per drawn frame (review finding F-PERF-3). REG-062 (existing): cap zero-width characters per cell. **REG-TM-06**: a flooding background pane causes at most one UI wake-up per frame and bounded memory (covered at the session level by `notice_flood.rs`: one notice in all for a pane that isn't drawn, at most one per frame taken, no memory held; an in-app wake-up counter is still missing). | existing + bug + reg | high / medium |
| G7 | F5 | **BUG-TM-04**: SFTP, SCP and FTP downloads are not marked as downloaded content (macOS quarantine attribute, Windows Mark-of-the-Web), unlike ZMODEM and RDP-clipboard files, which each have their own copy of that code. Move it to one shared function and use it for every transfer kind. **REG-TM-07**: every file MyXterm writes from a remote source carries the OS download mark where the OS has one. | bug + reg | medium |
| G8 | F1 | **REG-TM-08**: one shared corpus of hostile names (`..`, absolute, device names, trailing dot or space, control and bidirectional characters, over-long, non-UTF-8) run against all five sanitisers (`files::local_name`, SCP records, FTP listings, `zmodem::name`, `rdp_files::clean_name`), asserting "one plain name or nothing" on every OS. Prefer one function in `myxterm-paths`. | reg | medium |
| G9 | S6 | REG-030 (existing): agent forwarding and key-source consent. Add: a visible mark on the identity strip while the agent is forwarded; never on by an import; a confirm on PROD. | existing | medium |
| G10 | S9 | **REG-TM-09**: a system-OpenSSH tab reports the effective host-key policy before connecting (`ssh -G` for that destination: `StrictHostKeyChecking`, `UserKnownHostsFile`, `ProxyCommand`, `ForwardAgent`), shows a warning on the identity strip when checking is off or the known-hosts file is discarded, and never releases a stored password in that state (the last part exists; test it by name). Longer term: make the built-in engine the default everywhere once BUG-010 is fixed (ADR-0004 follow-up). | reg + decision | high |
| G11 | T4 | **BUG-TM-05**: remote titles are shown without removing control, zero-width and bidirectional characters and without a visible length cap in tab labels (to be confirmed; not verified). Reuse `tlstrust`'s escape function. REG-042 (existing) is the regression row. | bug (to confirm) | low |
| G12 | S11 | **REG-TM-10**: the RDP helper runs with reduced rights: no network other than its one connection, no file-system writes (macOS sandbox profile, Windows restricted token or AppContainer, Linux seccomp/landlock where available). Proposed; needs an ADR-0009 amendment and measurement. | reg + ADR | medium |
| G13 | T10 | **BUG-TM-06**: after a filter panic on the PTY path the pane continues unfiltered and says nothing (review finding F-SEC-7). End the session as the stream path does, or show a permanent note on the strip. **REG-TM-11**: both paths behave the same after an injected filter panic. | bug + reg | medium |
| G14 | S10, S13 | Documentation: one user page "What each protocol protects" (telnet and plain FTP in clear; RDP NLA exposes an NTLM exchange to the server; VNC depends on the viewer; X11 trusted mode). No code. | docs | low |
| G15 | I3, I4 | **REG-TM-12**: an import never produces a session that, on first connect, runs a remote or local command, forwards the agent or X11, or uses a proxy or jump host, without the import summary listing exactly those sessions and the user ticking them; imported start-up commands arrive disabled. REG-025 (existing) covers the crash and limit side. | reg | medium |
| G16 | I5 | REG-033 (existing) must be `passing` **before** any package registers `ssh://`: host and user validation, no option injection, no auto-connect (a card first), no start-up command, no proxy, from a URL. | existing, gate | high when the scheme ships |
| G17 | L1 | **REG-TM-13** (Windows): the data folder, `known_hosts` sidecar files and session logs are readable only by the user and SYSTEM/Administrators, checked by a test that reads the ACL; portable mode on a shared location shows a warning. Covers the open KNOWN_HOSTS_LOCK S1 item. | reg | medium |
| G18 | L4 | **BUG-TM-07**: nothing tells the user that a loopback tunnel is usable by every local account. Add the note in the tunnel editor on multi-user systems; evaluate Unix-socket local forwards. REG-034 (existing) to `passing` with the tests that already exist plus dynamic and remote forwards. | bug + existing | low |
| G19 | L7 | REG-035 (existing): Control Flow Guard in the Windows build, `SetDefaultDllDirectories` at start, a test that the binary's import table and the installer's folder ACL are as expected. | existing | medium |
| G20 | U1, U2 | **Owner actions** (money or keys; not agent work): Developer ID + notarization, a Windows signing route, the two update keys with the root key offline. **REG-TM-14**: the release workflow fails unless every published file has an attestation that `gh attestation verify` accepts, and the download pages show that command. REG-052 (existing, update integrity) to `passing` end to end once keys exist. | owner + reg | critical for a stable release |
| G21 | U3 | REG-056 (existing) and REL-001 (existing): CycloneDX SBOM per release; a scheduled advisory scan of the lockfile of each **released** tag; Dependabot (or a weekly `cargo update --dry-run` report) for Cargo; a written note in ADR-0004 on the `ssh-key` release-candidate dependency and when it is replaced; a written update procedure for the GPUI pin. | existing | medium |
| G22 | U4 | **REG-TM-15**: once russh is vendored, CI fails when the vendored tree differs from "upstream tarball + patch" and a weekly job fails when crates.io has a newer russh with a security advisory. | reg | medium |
| G23 | U5 | **BUG-TM-08**: the download pages load Google Tag Manager. Remove third-party script from the pages that list downloads and checksums (keep analytics, if wanted, on the other pages), or drop the tag manager for a fixed first-party script. | bug | medium |
| G24 | M2 | Review finding F-SEC-6. Done (BUG-074, REG-128): the credentials editor, the key manager and the session editor use `SecureInput`; macOS secure keyboard entry while a secret field has focus. Left: **BUG-TM-09**: wipe the "send saved password" buffer. REG-029 and REG-032 (existing) are the regression rows. | bug + existing | low |
| G25 | P1–P9 | SAFE-001 (existing, P0): write the production-safety suite as one test module that walks every UI_SPEC §5 default (paste, broadcast, reconnect, restore, close, file operations, snippets, host-key card, OSC 52, RDP clipboard) for a PROD pane. **REG-TM-16**: an untagged session that matches no environment is offered a tag on first connect, and "unset counts as PROD" is applied to bulk actions outside Run-on-N as well (decision needed). | existing + reg | high |

## 8. Coverage: what is tested, what is only claimed

Counted from section 5 (73 threat rows):

- Rows whose main mitigation has a **named test in CI**: S1, S2, S3, S4, S5, S7, S8 (isolation part), N1, N2, N3,
  N5 (verification logic), F1, F3, F4, T2, T3, T8 (session part), I3 (restore part), I4 (store part), L1 (Unix),
  L2, L3, L4 (default bind), U6, P1 (plate = gates), P4.
- Rows that rest on **code only**: S6, S9 (argument construction), S10–S15, N4 (most of it), N6 (except the
  no-network-before-consent job), F2, F5–F8, T1, T4–T7, T9–T11, I1, I2, L5, L6, U1–U5, U7, M4, P2, P3, P5–P9.
- Rows with **no mitigation**: M1, M3, M5 (out of scope by section 1), the PROD-untagged case in P1, the Windows
  bypass in T9.

`docs/bugs.toml` on this tree: 17 of 73 regression rows are `passing` or `implemented`; the rest are `not_implemented`.
The security rows this model leans on and that are still `not_implemented`: REG-014, 025, 026, 027, 028, 029, 030,
032, 033, 034, 035, 036, 042, 044, 052, 056, 062. Several have tests that are not recorded (REG-014, 033 at
least); recording them is bookkeeping, finishing them is section 7.

Section 5.12 was added later and isn't in these counts; its rows name their tests.

Platform honesty: every "tested" above means "runs in CI on the OSes that job covers". Hand verification exists
only where `docs/testing/` says so. Windows 10/11 interactive use, Intel Macs and ARM Linux/Windows: **not
verified** for any row.

## 9. Keeping this document true

- A change that adds a protocol, a parser of remote or imported bytes, a listener, a child process, a URL scheme, a
  file MyXterm writes, or a new use of the clipboard updates sections 2–5 in the same pull request.
- A fixed security bug adds its regression row to `docs/bugs.toml` and its id to the matching threat row here.
- When a proposal of section 7 is filed, replace its "TM" id with the real one.
- Review the whole document before each stage of the release criteria (Beta, release candidate, stable) and after
  any security report.
- Reports: see [`SECURITY.md`](../../SECURITY.md).
