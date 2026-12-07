---
title: "MobaXterm for Mac? MyXterm 0.1.0 on macOS"
slug: macos-what-works
publish: 2026-12-11
kind: announcement
summary: MobaXterm is Windows-only. MyXterm 0.1.0 is a free SSH client with SFTP for Mac: notarized .dmg or Homebrew, ~/.ssh/config, Keychain, RDP in a tab.
image: assets/shots1120/hosts-dark.png
image_alt: The Hosts page on a Mac with saved sessions tagged PROD, STG and LAB, dark theme.
image_caption: macOS, 6 December 2026. Demo hosts on documentation addresses.
---

MobaXterm is a Windows program, so there is no MobaXterm for Mac. MyXterm is a free, open-source alternative: an SSH client with an SFTP browser, developed on a Mac. 0.1.0 runs on Macs with Apple silicon and, with a separate package, on Intel Macs. Here is what works, how to install it and what is not tested yet. The details, from Gatekeeper to serial device names, are in the new guide [MyXterm on macOS](/articles/myxterm-on-macos).

## Install

- **Homebrew:** `brew install --cask adramelech/tap/myxterm`, and `brew upgrade --cask myxterm` to update.
- **Disk image:** the `.dmg` from the [download page](/download-macos); drag MyXterm to Applications. A `.zip` with the same app is there too.

The app is signed with a Developer ID and notarized by Apple, so macOS only asks once whether to open an app downloaded from the internet. You can still check the file with `shasum -a 256` against `SHA256SUMS`.

## What works

- **SSH** through your system OpenSSH by default, so `~/.ssh/config`, your agent and your keys work as in Terminal. The hosts in `~/.ssh/config` are listed in the sidebar. The built-in engine can be chosen per session.
- **Files and Commander:** SFTP beside the terminal on the same connection, and a two-panel copy between your Mac and the server.
- **Passwords** in your login keychain, not synced to iCloud and never in a file. Secure Keyboard Entry is on while a password field has the keyboard.
- **Shortcuts** with ⌘, a native menu bar, and Option as Meta when you want it.
- **Remote Desktop** in a tab (still experimental), so a Windows server's desktop sits next to your SSH sessions. VNC opens in Screen Sharing; a built-in VNC tab is on the [roadmap](/roadmap).
- **Serial consoles** on `/dev/cu.*` devices, and X11 forwarding with XQuartz.

These screenshots are from macOS on 6 December, connected to the project's lab machines:

![An SSH session split into two panes, with the Files panel open at /etc on the server](/assets/remote/ssh-files.png)
![New host key card with the SHA256 fingerprint](/assets/shots1120/hostkey-dark.png)
![Commander: this Mac's Applications folder and the server's /var/log side by side](/assets/remote/ssh-commander.png)
![An SSH session marked PROD on the identity strip, the tab and the status bar](/assets/shots1120/prod-strip-dark.png)
![A Windows 11 desktop over Remote Desktop in a MyXterm tab](/assets/remote/rdp-windows.png)

## Known limitations

- The Intel package has only been started in CI, not tried by hand, and nothing is tested on macOS before 26.
- X11 forwarding is partial, and the Remote Desktop tab can't connect to GNOME Remote Desktop yet.
- Terminal zoom is not remembered after a restart.
- Serial was tested on a virtual port pair, not with a real USB adapter.

## Tell us

Something odd on your Mac? Start a [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) or open an [issue](https://github.com/adramelech/MyXterm/issues). Most fixes ship within hours to days.
