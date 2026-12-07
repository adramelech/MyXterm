---
title: "MobaXterm for Linux? MyXterm 0.1.0 on Linux"
slug: linux-what-works
publish: 2026-12-09
kind: announcement
summary: MobaXterm is Windows-only. MyXterm 0.1.0 is a free SSH client with SFTP for Linux: .deb, .rpm or AppImage, Wayland and X11, keyring, serial ports.
image: assets/os/linux-hosts-dark.png
image_alt: The Hosts page on Linux with saved sessions tagged PROD, STG and LAB, dark theme.
image_caption: Linux, 6 December 2026. Demo hosts on documentation addresses.
---

MobaXterm is a Windows program, so there is no MobaXterm for Linux. MyXterm is a free, open-source alternative: an SSH client with an SFTP browser, and 0.1.0 runs on x64 Linux desktops under Wayland or X11 with a Vulkan driver. Here is what works, how to install it and what is not tested yet. The details, from window rules to the `dialout` group, are in the new guide [MyXterm on Linux](/articles/myxterm-on-linux).

## Install

- **Debian, Ubuntu, Mint, Pop!_OS:** `sudo apt install ./myxterm_<ver>_amd64.deb`. Keep the `./`, so apt uses the local file.
- **Fedora, RHEL and compatible, openSUSE:** `sudo dnf install ./myxterm-<ver>-1.x86_64.rpm`, or `sudo zypper install` with the same file.
- **Anywhere else:** the AppImage (it needs FUSE, or `--appimage-extract-and-run`) or the portable `.tar.gz`, which keeps its data in a folder next to the program.

The packages are not GPG-signed yet; check them with `sha256sum -c SHA256SUMS --ignore-missing`. All files are on the [download page](/download-linux).

Every night CI installs, starts, upgrades and removes the packages in fresh containers: the `.deb` on Ubuntu 22.04, 24.04 and 26.04 and Debian 12, the `.rpm` on Rocky Linux 9, AlmaLinux 9 and Fedora, and the AppImage on Ubuntu 24.04. By hand, MyXterm ran on an Ubuntu 26.04 GNOME desktop under Wayland and X11.

## What works

- **SSH** through your system OpenSSH by default, so `~/.ssh/config`, your agent and your keys work as in a terminal. The hosts in `~/.ssh/config` are listed in the sidebar. The built-in engine can be chosen per session.
- **Files and Commander:** SFTP on the same connection, and a two-panel copy between your computer and the server.
- **Passwords** in the Secret Service: GNOME Keyring, KWallet or KeePassXC. Without one, MyXterm says so and never falls back to a file.
- **Serial consoles:** add yourself to the `dialout` group (`uucp` on Arch) once and log in again.
- **Remote Desktop** in a tab (still experimental), with xrdp and Windows servers; Remmina or FreeRDP if you prefer. VNC opens in vncviewer or Remmina; a built-in VNC tab is on the [roadmap](/roadmap).
- **Shortcuts** with Ctrl+Shift, as in GNOME Terminal.

These screenshots are from a Linux desktop on 6 December, with SSH to the same computer:

![A tab split into two terminal panes](/assets/os/linux-terminal-split-dark.png)
![New host key card with the SHA256 fingerprint](/assets/os/linux-hostkey-dark.png)
![An SSH terminal with the Files panel (SFTP) beside it](/assets/os/linux-files-dark.png)
![Commander: this computer and the server side by side, with a verified copy](/assets/os/linux-commander-dark.png)
![An SSH session marked PROD on the identity strip, the tab and the status bar](/assets/os/linux-prod-strip-dark.png)

## Known limitations

- x64 only, no GPG signatures and no apt or dnf repository yet.
- Wayland is checked less than X11, and desktops other than GNOME not by hand.
- The Remote Desktop tab can't connect to GNOME Remote Desktop yet; X11 forwarding is partial.
- Serial with a real adapter, and input methods such as IBus and fcitx5, are not tested on Linux.

## Tell us

Running another distribution or desktop? Tell us how it went. Start a [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) or open an [issue](https://github.com/adramelech/MyXterm/issues); most fixes ship within hours to days.
