# Roadmap

Tiers come from `docs/design/UI_SPEC.md` §8. 0.1.0 is the first stable release; 1.0 is a later milestone (below). Dates are
targets, not promises. Every tier is free.

## Where we are (2026-12-05)
The public version of this summary is [myxterm.org/roadmap](https://myxterm.org/roadmap); statuses come from
`docs/features.toml` (nothing is `verified` yet; most shipped items are `partial`).

**v0.1.0, the first stable release** (release date 2026-12-06; tagged after QA): the release candidates rc.1 to rc.5 plus
everything merged after RC5, listed in `CHANGELOG.md` under `[0.1.0]` with its known limitations (Windows and Linux
packages not code-signed, the Intel Mac package (APP-112, added to v0.1.0 later) only started in CI, no external security audit, X11 forwarding partial, no RDP graphics pipeline
for GNOME Remote Desktop, IME composition planned (and not supported in password fields), a prompt wider than its pane
redrawn badly by bash and zsh after a resize, Shift+punctuation shortcuts that follow the US layout (BUG-047),
in-app update untested on installed copies). Release
candidates update to it by themselves; Homebrew `myxterm` (official since 30 December 2026) and Scoop `myxterm/myxterm` are the stable install
paths, `myxterm@rc` and `myxterm-rc` stay for testers of later release candidates.

**Done (in 0.1.0 and the preview builds):** local shells, tabs and splits, scrollback search, paste
guard; SSH via system OpenSSH or the built-in engine (password, MFA, keys, agent, ProxyJump, changed host key = hard
stop); SFTP Files panel bound to the tab's connection, two-panel Commander, SHA-256-verified transfers; 10k-session
store; imports from MobaXterm (SSH), PuTTY, SecureCRT, OpenSSH config; secrets in the OS keychain or
1Password/Bitwarden/KeePassXC; tunnels, serial, Telnet, mosh; RDP in a built-in tab by default (the system client as an
option), VNC in a built-in tab by default (system client as an option); themes incl. high contrast, command
palette, network toolbox, consented update checks, portable mode. Landed 2026-11-29: ML-KEM key exchange first
(SSH-106), guarded OSC 52 clipboard, Cmd/Ctrl-click on web addresses, `rdp://` in Connect; SOCKS5/HTTP
CONNECT/ProxyCommand proxies (SSH-010, #38); Run on N hosts with preview, canary, PROD ticks, audit record and TSV/JSON
export (AUTO-002, #40); SCP fallback for devices without SFTP (SFTP-002, #41). Builds (2026-11-30): an unsigned preview
pre-release after every merge to `main`, all-or-nothing (#56); Windows release builds link the C runtime statically
again (#48); the macOS bundle is ad-hoc signed as a whole (#54); Microsoft Store MSIX built, identity reserved, not
submitted yet (APP-102, #44, #45). Landed 2026-11-30 (partial): X11 forwarding in both
engines, untrusted by default, and X server detection (SSH-018, PROTO-005, #50); SSH keys tab with key list,
generation, agent, known-hosts removal and deploy public key (SSH-014, SSH-111, #51, #52); SFTP slow-link timeouts,
prompt cancel and 64-deep upload pipelining, with an SFTP scale harness and CI job (SFTP-001, XFER-002, #55). Landed
2026-12-01 (partial): tab menu with Duplicate, Rename, Disconnect that keeps the tab, close other/left/right tabs, and
tab reordering by drag and keys (TERM-003, #57); per-session logging settings and Save output to file / as HTML
(TERM-014, #58); OSC 8 links with the real target shown and a scheme policy, OSC 133 prompt jumps, failed-command marker
and copy last output (TERM-008, TERM-010, #53); ZMODEM sz/rz in the terminal (XFER-101, #60); remembered passwords,
now also with system OpenSSH on macOS and Linux (VAULT-101, #25); X11 with a running XQuartz without a log-out and the
pane note bar (SSH-018, PROTO-005, #62); known_hosts writers lock a sidecar file and replace atomically, unreadable
known_hosts fails closed (BUG-001, #67). Landed 2026-12-02 (partial): RDP tab with TLS without NLA, the graphics
pipeline and GNOME servers (PROTO-003, #28) and copy and paste of text and files (#74), the built-in tab as the default RDP client (#93); workspaces with cold tabs
(WS-001, #70); durable atomic stores (#73); local crash reports (#83); view-offset and find fixes (BUG-003, BUG-004,
#81); fuzz targets for the OSC filter and ZMODEM (#85) and parser fuzzing on every CI run (#91); consumer-driven SSH
flow control (BUG-010, #80); the owner's update signing public keys, so builds from rc.1 on can receive signed update
notices (UPD-001, #94); application-wide threat model (#92); release checks (#84). Landed 2026-12-03: copy on select (TERM-124,
#95); OS secret-store calls off the UI thread (BUG-019, #99); PROD dialogs by keyboard (BUG-022, #104); Linux
portable packages start again (BUG-018, #107); new app icon (#96, #108); Developer ID signing and notarization (#98), checked on build 0bbbf8d
(spctl: Notarized Developer ID, ticket stapled to app and .dmg). **v0.1.0-rc.1 published 2026-12-03** (tag 98805c1; Mac
signed and notarized, Windows/Linux unsigned, signed latest.json, Homebrew cask adramelech/tap/myxterm@rc). Landed after
RC1 on 2026-12-03 (in RC2): custom environment labels with a production-like flag
(#105); change/forget stored passwords and Remember after a mistyped password (BUG-020, #101 via #116); PROD paste
guard on any line break (BUG-021, #102); RDP redraw after a resize (BUG-014, #97), large RDP clipboard files (BUG-016,
#103), RDP user names with spaces (BUG-028, #117); Shift+F10, Option as Meta, one-host palette Enter, Window-menu tab
moves, plain-link card, idle-shell close (BUG-023, #106); Trail icon in About (#110). **v0.1.0-rc.2 and v0.1.0-rc.3
published 2026-12-04** (tags e694199 and c2e5344). In RC3: on PROD, Reconnect needs a second press and a cold PROD tab
reaches Connect with Tab (BUG-039, BUG-040, #124); files conflict card names the host and answers Esc, removing PROD
shows Confirm save (BUG-043, BUG-044, #127); session editor Tab order (BUG-042, #128); RC1 re-test UI batch: high
contrast, Reopen closed tab, import summary, idle-shell regression (BUG-030..038, #122). Landed after RC3 on 2026-12-04
(in RC4, published 2026-12-04, tag 92d5acf): open-file limit raised at start, one descriptor fewer per PTY tab (BUG-045, #129); Open
all holds four slots until each sign-in ends and pauses when attempts run out (BUG-046, #130; first part BUG-041 in #124).
Landed after RC4 on 2026-12-04 (in RC5, published 2026-12-04, tag eb682bd): Shift+punctuation shortcuts on Windows and
Linux (Ctrl+Shift+, Settings, Alt+Shift+=/- split; BUG-047, #133); plain logs keep wrapped command lines whole and have
header and footer lines by default (BUG-049, BUG-050, #135); RC installs follow pre-releases by default, the highest signed
release wins, tarball vs .deb detection on Linux (BUG-051, BUG-052, #136). Landed after RC5 (in 0.1.0): resizable splits
with pane buttons (TERM-004, #159); Scoop bucket (UPD-002); typed keys never answer a host-key card (BUG-066); passwords only
in wiped secret fields (BUG-074); RDP pin file, clipboard size and Disconnect fixes (BUG-068..070); no queue of wake-ups
for fast output (TERM-002, part); Hosts page and palette with 10,000 sessions; Open all, PROD, Files dock and update-check
fixes (BUG-053..065, BUG-071..081); no shortcut needs Alt and Shift together on Windows and Linux (BUG-048, #164).

**In review:** damage-tracked rendering (TERM-002, #160, #162).

**From user feedback (Discussions #86-#90, #66; state on 2026-12-03):** fixed: copy on select (#90, PR #95); saved RDP sessions open in the
built-in RDP tab by default, so Microsoft's app is not needed on a Mac (Discussion #89, PR #93). Fixed: Dock icon on the newest macOS (#88, PRs #96, #108). Fixed in
RC2: change or forget a stored password (#87, PR #101); custom environment labels with a production-like flag (#86, PR #105). Git
integration (#66) comes with the plugin system (PLUG-001); Git works in a terminal tab today.

**What users asked for after 0.1.0 (GitHub issues and comments on the launch posts; state on 2026-12-14):** fixed in
0.1.1: a terminal scrollbar and Shift+PgUp / Shift+PgDn scrollback (#175). Fixed in 0.1.2: Settings and the other
tool pages scroll when they are taller than the window (#175, #203, PR #200); RDP to servers with RDS licensing and
RDP/VNC sessions in the MobaXterm import (PR #199). Fixed in 0.1.3: Ctrl+PgUp / Ctrl+PgDn reaching programs such as vim
instead of switching tabs (#201, BUG-135). Planned: rebinding shortcuts in Settings (APP-009); a command history panel with a filter and
double-click to paste (#202, TERM-125); a shared sessions folder or file that a team loads its connections from
(TEAM-001, SESS-108); XMODEM/YMODEM for serial console gear, next to today's ZMODEM (XFER-101); snippets and macros
(AUTO-001).

**Reported 2026-12-09 to 12-11 (state on 2026-12-12), fixed in 0.1.2 (released 2026-12-12):** mouse in mc, htop, vim and tmux over SSH
(xterm mouse reporting, #220, TERM-102); the window remembers its size, position and maximized state, and the first window fits small screens (#212, #221); Tunnels page
text colours in Dark and High Contrast (#219); the Files panel follows `cd` on Linux servers without shell setup (#207);
sessions imported from MobaXterm that use a stored credential (#208, PR #211); a jump host set by ProxyCommand in
~/.ssh/config (#205); the Microsoft Store package (PR #209); typing on a Windows COM port no longer waits for the port's
pending read (#217, BUG-106; not yet tried with a real COM port). **Fixed in 0.1.3 (released 2026-12-14; mostly automated tests only, see the release notes):** the terminal font and font size (font picker, #212, #225, #311); a per-session terminal type such as `vt100` (#220); the clipboard text shown in the multi-line paste confirmation (#226); an option to close active sessions without asking,
except PROD (#227); dragging saved sessions into a custom order (#228); the Hosts view, a closed Files panel and a hidden sidebar remembered (#212); the Windows 10 1809 window, movable again (#287, #221). Planned: the interface font (#212); moving tabs by drag and drop and with the keyboard
(#213). WinGet (#215): in Microsoft's catalogue since 2027-01-02 (microsoft/winget-pkgs#518869).
**From user feedback (Pikabu post, 2026-12-08/09):** fixed in 0.1.2 (#199): RDP to Windows Server with RDS licensing
failed during the licensing exchange ("invalid securityHeaderFlags", BUG-096; upstream IronRDP fix backported; checked by
hand against an RDS-licensed server); MobaXterm import brings RDP and VNC sessions, not only SSH (BUG-097); Settings that
don't scroll on a small window (BUG-098).
myxterm.org is behind Cloudflare, which is throttled or blocked in Russia: GitHub Releases is the mirror for downloads today;
a GitHub Pages mirror of the site is planned (no date). Asked for, planned: XMODEM / 1K-XMODEM chosen on the fly in the
same session (XFER-101), quick buttons and macros (AUTO-001), scripts that generate device configs (AUTO-101), a Russian UI
(APP-111). Asked for, new: SSH key generation in the key manager, a terminal type per session (xterm / vt100 / linux, the
TERM sent to the host), local echo per session, function keys F1-F12 sent per terminal type (for mc), a size limit for
session logs. Already there: light theme and separate terminal color schemes; host-key trust on first use with a hard stop
on a changed key, and the known_hosts list with removal in the key manager.

**Found in independent manual testing of the build before RC1:** fixed in RC1: a credential-save freeze on macOS
(#99); portable Linux packages crashing on start (#107); PROD dialogs by keyboard (#104). Fixed in RC2:
Remember password (#101); a PROD paste-guard gap (#102); RDP redraw after a resize (#97). **Found in testing of
RC1 to RC3:** fixed in RC3: one-press PROD reconnect (#124), New session Tab order (#128); fixed in RC4: Open
all starting every connection at once (#124, #130), "Too many open files" after 47 tabs (#129). **Found in testing of RC4
(Linux):** fixed in RC5: Shift+punctuation shortcuts (#133), garbled wrapped lines in plain logs (#135), an RC not told
about the next RC with default settings (#136); fixed in 0.1.0: Alt+Shift chords where Alt+Shift switches the layout
(BUG-048, #164).

**Planned (rough dates; dates may move):** done 2026-12-03: RC1; done 2026-12-04: RC2, RC3, RC4 and RC5; done 2026-12-06: 0.1.0, the
first stable release; done 2026-12-07: 0.1.1 (a scrollbar and Shift+PgUp / Shift+PgDn scrollback in the terminal, #175); done
2026-12-12: 0.1.2 (mouse in terminal programs, ~/.ssh/config jump hosts, follow terminal folder, MobaXterm RDP/VNC import, window
size and place, RDS licensing); done 2026-12-14: 0.1.3 (Windows 10 1809 window, font picker, custom colours, opt-in Ctrl+C / Ctrl+V,
remembered layout, manual session order, become root after sign-in, RDP keep-alive, VNC in a tab). December 2026: a test of signed in-app updates on installed copies (keys built in since RC1 by #94);
the Microsoft Store listing (live since 2026-12-22); Homebrew casks `myxterm` (stable) and `myxterm@rc`; no
Mac App Store (the sandbox blocks shells, ssh-agent, serial ports and ~/.ssh). Done in December 2026: a separate Intel (x86_64)
macOS package, added to v0.1.0. Done in 0.1.3: a built-in VNC client in a tab (PROTO-004), the default; the VNC clipboard, file transfer and a remembered
VNC password are not there yet. 2027: the plugin system (PLUG-001) with Git, an encrypted vault UI. Dates are targets, not promises.

**Planned for 1.0.0, called 0.1.6 until 2026-12-26 (state on 2026-12-23; nothing here is done unless it says so):** the full list is on
[myxterm.org/roadmap](https://myxterm.org/roadmap#planned-0-1-6). Added from user requests: RDP accounts without a password
(#471); Windows key combinations and Ctrl+Alt+Del in RDP (#462); PuTTY keys with a passphrase (.ppk); asking for the user
name and password when only a host is given (#465); one click in the sidebar goes to the open tab (#466); opt-in right-click
paste in PROD tabs (#467); sessions and workspaces from the command line, workspaces on the home page (Discussion #464); a
commands panel under the Sessions tree (#202); fixes for two or more jump hosts with system OpenSSH (#460), Alt+Shift keys
in nano on Windows (#463) and the close button in splits with five or more panes (#457).

**Toward 1.0 (after 0.1.0; no date yet):** 0.1.x and 0.2 releases fix what users report. 1.0 needs: code-signed Windows
packages (Authenticode; the Store version is signed by Microsoft) and signed Linux packages or repositories; an external
security review of the SSH engine, the update system and secret handling (M13); performance and soak results that meet
`docs/performance/PERFORMANCE_BUDGET.md` (BENCH-001, REG-037 long-uptime soak, TERM-002 damage-tracked rendering); an
in-app update tested end to end on every OS; and about four weeks of public use of a stable release without an open
critical or high bug.

**Next (P0, not started):** FIDO2, certificates, smart cards (SSH-007, SSH-006, SSH-105); bulk
edit, CSV import/export, backups (SESS-007, APP-104); full MobaXterm import incl. passwords with consent (VAULT-103);
screen-reader support (TERM-013); reproducible performance numbers (BENCH-001).

**What rivals have and MyXterm doesn't yet (owner 2026-12-28; work starts Friday 2027-01-01, after the fixes of 1.0.2):**
first everything a Windows user misses beside MobaXterm: Unix tools (TOOL-105) and Mosh (PROTO-112) that come with the
program. Then RDP and VNC tabs through SSH (PROTO-113), F3/F4 and two servers side by side in Commander (SFTP-111,
SFTP-112), tab groups and pinned tabs (APP-126). Then the small ones: SESS-138, TERM-148, TERM-149, TERM-150, SSH-113.
From the comparison with NyaTerm, the closest rival: a monitoring board for many hosts (MON-002), processes and graphics
cards of a host (MON-003, MON-004), Docker images, volumes, networks and Compose (CONT-002), sync through WebDAV or S3
(SYNC-002), preview of PDF and Markdown (SFTP-113), VNC clipboard and zoom (PROTO-114), Eternal Terminal (PROTO-115), QR
and counter codes (OTP-002), addresses in the text as sessions (TERM-151). Already on the list: recording (REC-001), app
lock (APP-110), tray (APP-107), notes (AUTO-106), pause and resume of transfers (XFER-001).
Not planned, because they open the user's own computer to others: a Telnet, VNC or NFS server.

**Extensions (plan, 2026-12-05; no plugin code runs inside MyXterm before 1.0):** first, extension points that are
settings, not code: keyword highlighting rules (TERM-015, HL-001), login scripts (AUTO-107, SSH-101), external tools
with structured arguments (SESS-115), dynamic inventory folders from NetBox, Ansible or a command (SESS-110), themes and
snippets. Then an automation CLI and local API (API-101), opt-in and loopback only, for scripts that run outside the app.
Then, in 2027, the plugin system (PLUG-001): isolated, capability-based plugins that get no network, files, terminals
or secrets unless the user grants them, off by default and lockable by policy; first candidates Git (#66),
Kubernetes/Docker exec, network-device config backup and syntax, a ticket-system link. Language, signing and
distribution are decided in its ADR, with a design review, before any code.

**Later (no dates).** All of this is planned, with no date and no promise; it is built gradually, in the order users ask for it.
Every item stays free, with no account, no mandatory cloud and no telemetry; anything that uses a network is off until the user
turns it on. Public version: [myxterm.org/roadmap](https://myxterm.org/roadmap#later).
- Remote desktop: built-in VNC tab (PROTO-004, in 0.1.3, still in progress); Apple Remote Desktop (PROTO-109).
- More protocols and file transfer: SCP as a regular choice (SFTP-002, fallback today); FTP/FTPS in the Files panel (PROTO-006,
  backend exists); WebDAV (PROTO-110); S3-compatible storage (PROTO-007); WinRM (PROTO-111).
- Containers and virtualisation: Docker and Kubernetes exec (PROTO-104), logs, inventory and port forwarding (CONT-001);
  Proxmox, Hyper-V and VMware inventory and consoles (VIRT-001).
- Databases: a client for PostgreSQL, MySQL/MariaDB, SQL Server, Oracle, ClickHouse and MongoDB through SSH tunnels (DB-001).
- Server insight and tools: resource monitor for a connected server (MON-001); MTR, TLS inspection, subnet calculator and DNS
  records on top of today's ping, traceroute, DNS lookup, port check and Wake-on-LAN (TOOL-001); network and port scanner
  (TOOL-101); TFTP server (SRV-001); editor and diff (EDIT-001, EDIT-002).
- Extensibility: plugins, sandboxed and capability-based (PLUG-001; WebAssembly is the leading candidate); CLI launcher, output
  triggers, scripting (API-101, AUTO-101); REST/HTTP client (HTTP-001); IDE plugins (IDE-001).
- Devices and teams: mobile apps for iOS and Android (MOB-001); optional end-to-end encrypted sync on storage the user chooses,
  never an account of ours (SYNC-001, SESS-003, SESS-108); direct device-to-device transfer (XFER-104); team connection sharing
  without sharing secrets (TEAM-001); SSO with SAML/OIDC against the organisation's own provider (ENT-103); session recording and
  audit for privileged access (REC-001, ENT-104). Enterprise features stay free.
- App UI languages (APP-111).

**Won't do:** accounts, a cloud sync service of ours, paid editions, telemetry.

**Platforms (owner 2026-12-16):** Linux ARM64 (aarch64) packages — Raspberry Pi 4/5 and other ARM64 Linux — deb, rpm,
AppImage, tar.gz, built and smoke-tested on GitHub ARM runners (`ubuntu-24.04-arm`) every release; then Windows on ARM
(`windows-11-arm`). Status: the release workflow builds and starts the Linux ARM64 packages; 0.1.5 is the first release to ship them. A run on a real Raspberry Pi is not verified yet. Windows on ARM is not started.

## Milestones
| Milestone | Content | Tier |
|---|---|---|
| M00 Bootstrap | environment, repo, legal, state tracking, review protocol | — |
| M01 Research | MobaXterm feature inventory, bug database, competitors, dependency and license audit, requirements freeze | — |
| M02 Bake-off | benchmark harness; native vs webview prototypes; SSH stack spike; stack decision (ADRs) | — |
| M03 Design | design research, three concept configurations, tokens, component gallery, visual regression, usability gate | — |
| M04 Foundation | workspace, CI on 3 OSes, app shell, settings, About screen, update checker · UI localisation (P2) | P0 (localisation P2) |
| M05 Terminal | PTY, GPU renderer, tabs/splits, terminal features, identity strip, logging, highlighting | P0 |
| M06 SSH | transport state machine, auth, host keys, vault, jump hosts, reconnect · jump-host failover (P2) | P0 (failover P2) |
| M07 Sessions | 10k-session store, linked TOML folders, importers (MobaXterm hero flow), workspaces · templates + bulk add, custom fields, connect with options, recently deleted, external tools (P1) · RDCMan/iTerm2/.rdp imports (P2) | P0 (extras P1/P2) |
| M08 Files | SFTP engine, transfer engine, Files panel, external-editor safe save | P0 (built-in editor P1) |
| M09 Tunnels/Serial | tunnel manager, serial console → **v1.0 release candidate** | P0 (snippets, Run-on-N, broadcast, login scripts P1) |
| M10 Protocols | Telnet, mosh (P1) · Mosh that comes with MyXterm, on Windows without WSL (P1, PROTO-112) · RDP and VNC tabs through a saved SSH session (P1, PROTO-113) · RDP/VNC, X11, FTP/FTPS/S3 (P2) · an X server that comes with MyXterm on Windows (P2, 0.1.7 to 0.1.8: first an optional one, off by default; then one that draws into MyXterm's own tabs) | P1/P2 |
| M11 Toolbox/Ops | Unix tools on Windows in a local shell: grep, sed, awk, ssh-keygen and more (P1, TOOL-105) · network toolbox, log viewer, unified search, appliance profiles (P1) · monitoring, servers, incident workspace, mDNS service browser (P2) | P1/P2 |
| M12 Enterprise | policy file, automation CLI, plugins | P1/P2 |
| M13 Hardening/Release | security audit, perf/soak, packaging, update installer, design audit, public release | each tier |
| M14 Maintenance | triage, dependency hygiene, release train | ongoing |

## v1.0 (P0) in one line
Fast GPU terminal · local shells · SSH with jump hosts/agent/MFA · host-identity safety · SFTP with verified transfers · tunnels · serial ·
10k sessions + import from MobaXterm/PuTTY/OpenSSH · workspaces · logging · highlighting · command palette · signed update checks · macOS, Windows, Linux.
