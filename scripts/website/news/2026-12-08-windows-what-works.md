---
title: "Free SSH client for Windows: MyXterm 0.1.0"
slug: windows-what-works
publish: 2026-12-08
kind: announcement
summary: MyXterm 0.1.0, a free SSH client with SFTP for Windows 10 and 11: MSI, zip or Scoop, PowerShell and WSL tabs, RDP, and what is not tested yet.
image: assets/os/windows-hosts-dark.png
image_alt: The Hosts page on Windows 11 with saved sessions tagged PROD, STG and LAB, dark theme.
image_caption: Windows 11, 6 December 2026. Demo hosts on documentation addresses.
---

MyXterm 0.1.0 is a free, open-source SSH client with an SFTP browser for Windows 10 and 11 on x64 PCs. This post is the short version: what works, how to install it and what we have not tested yet. Everything in detail, from WSL tabs to COM ports, is in the new guide [MyXterm on Windows](/articles/myxterm-on-windows).

## Install

- **Installer:** the `.msi` installs for all users into `C:\Program Files\MyXterm` and upgrades in place. For a silent install: `msiexec /i <file>.msi /qn`.
- **Portable:** the `.zip` needs no installer and no administrator rights. Sessions, settings and trusted hosts stay in a `data` folder next to `myxterm.exe`, so it also runs from a USB stick.
- **Scoop:** `scoop bucket add myxterm https://github.com/adramelech/scoop-bucket`, then `scoop install myxterm/myxterm`.
- **Microsoft Store:** submitted on 4 December and still in certification.

The Windows files are not code-signed yet, so SmartScreen shows "Windows protected your PC". Check the file against `SHA256SUMS`, then choose **More info** and **Run anyway**. All files are on the [download page](/download-windows).

## What works

- **Local tabs:** PowerShell 7 or Windows PowerShell by default; cmd, Git Bash, MSYS2, Cygwin and every WSL distribution in the shell picker.
- **SSH:** the built-in engine by default, because the OpenSSH client in Windows can't share one connection between panes; the system OpenSSH can be chosen per session. Host keys are checked on first connect and kept in the same `known_hosts` file as OpenSSH.
- **Files and Commander:** SFTP beside the terminal on the same connection, and a two-panel copy between the PC and the server.
- **Remote Desktop** in a tab (still experimental), or in Remote Desktop Connection if you prefer. VNC opens in your VNC viewer; a built-in VNC tab is on the [roadmap](/roadmap). Serial consoles on COM ports.
- **Passwords** in Windows Credential Manager, never in a file.
- **Shortcuts** with Ctrl+Shift, as in Windows Terminal. AltGr characters such as @ and { work in terminals.

Every release since 0.1.0-rc.1 was tested by hand on Windows 11 and Windows Server 2022 before it was published, including SSH, SFTP and Remote Desktop. For release candidate 5 that covered the installer, PowerShell and cmd tabs, splits, SSH with a key, SFTP, a port forward and a SOCKS proxy. These screenshots are from Windows 11 on 6 December, with SSH to the same PC:

![Two PowerShell panes in one tab, each marked LOCAL](/assets/os/windows-terminal-split-dark.png)
![New host key card with the SHA256 fingerprint and the buttons Trust and save, Trust once and Cancel](/assets/os/windows-hostkey-dark.png)
![An SSH terminal with the Files panel (SFTP) beside it](/assets/os/windows-files-dark.png)
![Commander: this PC and the server side by side, with a verified copy](/assets/os/windows-commander-dark.png)
![Closing a PROD tab asks first](/assets/os/windows-prod-strip-dark.png)

## Known limitations

- No code signing yet, and no ARM64 build.
- Not tested by hand on Windows yet: serial with a real adapter, X11 forwarding, 125 % and 150 % display scaling, and updating from inside the app.
- Shortcuts with Shift and a punctuation key follow the US layout: on a German layout, Ctrl+Shift+, does not open Settings.

## Tell us

Found a problem, or something that works differently on your PC? Start a [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) or open an [issue](https://github.com/adramelech/MyXterm/issues). Most fixes ship within hours to days.
