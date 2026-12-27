---
title: What is coming in MyXterm 0.1.6
slug: what-is-coming-in-myxterm-0-1-6
publish: 2026-12-21
kind: announcement
summary: The plan for MyXterm 0.1.6: MobaXterm import with passwords, a server monitor, one-time codes, a transfer queue, file preview and more. All of it is planned.
---

*This release was published on 27 December 2026 as [MyXterm 1.0.0](/docs/changelog#v1.0.0). The plan below is kept as it was written.*

This is the plan for MyXterm 0.1.6, the release after 0.1.5. **Everything below is planned, not done.** The order may change, and smaller items may slip to 0.1.7.

## Already merged for 0.1.6

- Windows portable copies can update themselves again ([#435](https://github.com/adramelech/MyXterm/issues/435)). The in-app updater is fixed.
- The website now serves a signed copy of the update metadata, so update checks still work when GitHub is slow or blocked.

## Planned for 0.1.6

1. **MobaXterm import with saved passwords and key paths.** It is opt-in. You type your MobaXterm master password, the passwords go straight into the OS keychain, and nothing decrypted is written to disk.
2. **Server monitor** for an SSH session: CPU, memory, disk, network and top processes. It is read-only and only polls while the panel is open.
3. **One-time codes (TOTP and HOTP)** stored in the OS keychain, with QR import. A code is filled in only for the host it is bound to.
4. **Transfer queue** with pause, resume and retry.
5. **Preview remote files** without downloading them: text, JSON, CSV and images.
6. **Timestamps** next to terminal lines, and a click on an IP address or host:port opens a session.
7. **Background image and translucency** for the terminal. Off by default. The host identity strip and the PROD marks always stay opaque.
8. **Import from Xshell and WindTerm.**
9. **Encrypted export of all settings** to one file. Passwords are left out unless you tick "include secrets"; with the tick, they are inside the encrypted file.
10. **Session sidebar:** drag to resize (the width is remembered), manual folder order, and your own section headings ([#448](https://github.com/adramelech/MyXterm/issues/448)).
11. **Windows on ARM64 builds**, and a Linux build for older systems (glibc 2.31, Ubuntu 20.04).
12. VNC fixes for TurboVNC ([#445](https://github.com/adramelech/MyXterm/issues/445), [#422](https://github.com/adramelech/MyXterm/issues/422)) and smaller fixes reported on GitHub.

## Later, in 0.1.7

Docker panel, encrypted sync to your own WebDAV or S3, app lock, tray icon and per-session notes.

The [roadmap](/roadmap#planned-0-1-6) has the same list. Missing something, or found a bug? Start a discussion in [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) or [open an issue](https://github.com/adramelech/MyXterm/issues). We usually fix in hours, at most a few days.
