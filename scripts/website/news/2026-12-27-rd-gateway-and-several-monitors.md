---
title: Remote Desktop Gateway and several monitors in MyXterm 1.0
slug: rd-gateway-and-several-monitors
publish: 2026-12-27
kind: announcement
summary: MyXterm 1.0 reaches Windows desktops through a Remote Desktop Gateway and spreads one of them over all your monitors, free and open source.
---

Two functions that people who work on Windows desktops ask for first are in [MyXterm 1.0.0](/docs/changelog#v1.0.0): RDP through a **Remote Desktop Gateway**, and **one remote desktop on several monitors**. Both are free, like everything in MyXterm.

## Through a gateway, without a VPN

Many companies let you reach a computer inside their network only through a gateway on port 443. Edit the RDP session, tick **Through a Remote Desktop Gateway** and type its address. The desktop opens in a tab beside your SSH sessions, on macOS, Windows and Linux.

- One sign-in for the gateway and the computer, or one for each. A password is sent only after the certificate of the place it is for was checked.
- The strip above the desktop names the way, gateway › computer, and says what the gateway forbids.
- If something fails, you read whether it was the gateway or the computer, and why.
- Imports from `.rdp` files, Remote Desktop Connection Manager, mRemoteNG and Remmina fill in the gateway.

![A Windows Server 2022 desktop in a MyXterm tab; the strip above it reads gateway.example.net › anna@app-01.example.net and has the button Use monitors.](/assets/remote/rdp-gateway-strip-1-0.png)

[Step by step, with what to ask your administrator for and the common errors](/articles/rd-gateway-client-mac-windows-linux).

## One desktop on all your monitors

On a Mac or a Windows PC, press **Use monitors** above a connected desktop. Every monitor gets a full-screen window. The remote Windows sees real monitors, each with its own scale, so a maximized window fills one of them and not all.

![One Windows Server 2022 desktop on two monitors: Notepad on the left one, File Explorer on the right one, each under a MyXterm strip that names the gateway and the computer.](/assets/remote/rdp-two-monitors-1-0.png)

You can choose certain monitors and keep the others for your own programs. **Back to one window**, closing a window or unplugging a monitor never disconnects you.

[How to use it, with scaling and limits](/articles/rdp-multiple-monitors-mac-windows).

## Who else has both

We read the pages of 16 programs, and of smaller open-source ones, on 26 December 2026. MobaXterm has both, on Windows. Royal TS and Remote Desktop Manager have both and are not open source. Remmina has both on Linux. MyXterm is the only free, open-source program we found that does both itself, in its own windows, on macOS and on Windows, beside SSH, SFTP and VNC. [The table with a source for every line](/articles/rd-gateway-client-mac-windows-linux#compare) shows who has what. If we missed a program, tell us and we add it.

## What doesn't work yet

- The gateway has to accept a user name and a password. Microsoft Entra ID, a second factor, a smart card and Kerberos don't work there; use Microsoft's own app for those.
- We tried a real gateway, Windows Server 2022, from a Mac and from Windows 11. Accounts of a domain and other gateways are not tested.
- Several monitors work on macOS and Windows, not on Linux. We tried them on Windows 11, with two monitors through that gateway; on macOS they have automated tests only. The remote computer must be Windows 8.1, Windows Server 2012 R2 or later.

MyXterm 1.0.0 is on the [download page](/download). Your gateway behaves differently? Write in [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) or [open an issue](https://github.com/adramelech/MyXterm/issues) with the text under Details, without names and addresses. We usually fix in hours to days.
