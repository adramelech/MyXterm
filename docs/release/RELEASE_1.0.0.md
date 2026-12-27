# Releasing v1.0.0

The release that was called 0.1.6 while it was made. It carries what users asked for and reported since 0.1.5. Release
date 2026-12-27. Follow `docs/release/RELEASE_0.1.0.md` sections 2 to 6 with these differences.

Highlights, most visible first (the full list is in `CHANGELOG.md`, section `## [1.0.0] - 2026-12-27`):

- Host monitor in the sidebar and the status bar, containers and tmux sessions of a host (MON-001, CONT-001, SSH-108).
- Kubernetes pods (shell, logs, restart) through a host or this computer's kubectl, packet capture on a host, network
  scan, a file server for TFTP and HTTP, the devices of a Tailscale network (PROTO-104, TOOL-102, TOOL-101, SRV-001, SESS-110).
- Proxmox VE: virtual machines and containers in a list, start and stop after a question, a session to one, and the screen of
  a virtual machine in a tab (VIRT-001).
- tmux windows as MyXterm tabs with their panes as splits, and team folders: saved sessions shared through an ordinary
  folder, signed, without a server (TERM-113, TEAM-001).
- FTP, FTPS and S3 in the Commander; transfers that pause, resume and retry; many small files in one stream; compare two
  folders; files as root (PROTO-006, PROTO-007, XFER-001, XFER-106, SFTP-101, SFTP-103, #474).
- Remote Desktop: through a Remote Desktop Gateway, on several monitors (macOS, Windows), with sound and shared folders
  (PROTO-105, PROTO-106, PROTO-107, #354, #462, #471, #475).
- Snippets, the commands panel, one-time codes, SSH certificates, replacing a changed host key from the card
  (AUTO-001, #202, OTP-001, SSH-004, SSH-006).
- Imports from Xshell, WindTerm, mRemoteNG, Remmina, Tabby, electerm, KiTTY, SuperPuTTY, Remote Desktop Connection
  Manager and CSV, and of MobaXterm passwords into the keychain (SESS-007, SESS-120, SESS-135, VAULT-103).
- X server for Windows, experimental and off by default (SSH-018).
- Background images, your own shortcuts, highlighting, copy mode, command suggestions, a drop-down terminal
  (APP-123, APP-009, HL-001, TERM-117, TERM-147, TERM-101, #201).
- Backups, recently deleted sessions, sync through a folder, offline mode, help inside the program
  (APP-104, SYNC-001, APP-011, APP-108).

## Release steps

- The release pull request (`release/1.0.0`) holds the `CHANGELOG.md` section with Known limitations and this file. The
  tag build takes the GitHub release body and `latest.json` from that section. The version comes from the tag.
- Tag: `git tag -a v1.0.0 origin/main -m "MyXterm 1.0.0"`, push it, watch `release-build.yml`. It ends in a draft.
  The `store-submit` job hands the `.msix` (1.0.99.0) to the Microsoft Store, unless the package lost its X server.
- Sign: `zsh ~/myxterm-keys/sign-updates.sh v1.0.0`, then publish with `--draft=false --prerelease=false --latest`.
- Updates: 0.1.x and the 1.0.0 candidates are offered 1.0.0. Try one real update per system on the day.
- After publishing: Chocolatey, Homebrew, Scoop and the WinGet pull request follow as for 0.1.5.
- Pages pull request: `RELEASE = "v1.0.0"` in `scripts/website/release.py`, the release-day texts, the news posts and the
  roadmap in all ten languages. Merge it only after the GitHub release is published.

## How it was tested

- Automated: CI on macOS, Windows and Linux (build, unit and integration tests, clippy, fmt, deny, audit). The final
  state for the release commit is recorded by the release pull request, not here.
- By hand on candidates, with real windows, mouse and keyboard: rc.1 to rc.22, 26 and 27 December 2026. Windows 11: most of what is
  new. macOS (Apple silicon) and Linux (x86-64): local terminals, SSH, Files, FTP, Remote Desktop, snippets, interface in
  Russian; VNC on macOS; X11, backups, offline mode and the .deb and .rpm packages on Linux. Update from 0.1.5 with the
  .msi on Windows 10 (1809): sessions, folders, theme, trusted keys and tunnels are kept.
- The features of the last night, 27 December 2026: Kubernetes with k3s through an SSH host and packet capture on a Linux
  host, rc.14 and rc.15, from Linux and Windows 11; the network scan on macOS, Windows 11 and Linux, the
  file server on all three.
  tmux windows as tabs with tmux 3.2a (Windows 11, Linux) and 3.8 (Linux), rc.16 to rc.20. Team folders with two copies of the
  program on one computer, Windows 11 and Linux, rc.17; on Linux with a packet watcher: a session nobody has confirmed
  contacts nothing. Proxmox with one Proxmox VE 9.3 server and an API token, rc.20, from macOS.
- Remote Desktop Gateway and several monitors against a real Windows Server 2022: rc.7. Sign-in through the gateway,
  refusals of the gateway and wrong passwords on Windows 11; sign-in, mouse and typing also on Linux. Two monitors on
  Windows 11: input and dragging on both, back to one window, a monitor unplugged while connected.

## Not verified

See Known limitations in `CHANGELOG.md`. Beyond them:

- Drag-out of tabs and files on Wayland and across several monitors; desktop shortcuts on GNOME and KDE.
- Certificates held by an SSH agent, environment variables with a server that accepts them, and Run on hosts from a
  snippet to its end.
- Several monitors on a Mac with two real monitors.
- A saved password after the update from 0.1.5 (automated test only).
- The strip over a remote desktop at 200 % in a small window: its last buttons don't fit.
