---
title: MyXterm 1.0 is now in the Microsoft Store
slug: myxterm-1-0-in-the-microsoft-store
publish: 2027-01-01
kind: announcement
summary: Microsoft approved MyXterm 1.0.0. Windows 11 users get the stable release from the Microsoft Store: free, signed by Microsoft, with no SmartScreen warning.
---

Microsoft has approved **MyXterm 1.0.0**, and the Microsoft Store has offered it since 1 January 2027: [get MyXterm from the Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P). It is the stable release, free like every other way of getting it. Microsoft signs this version, so SmartScreen does not warn when you install it. It needs Windows 11.

![MyXterm: the session tree on the left, an SSH terminal in the middle and the Files panel (SFTP) on the right.](/assets/shots1120/v1-workstation-dark.png)

## If you already have MyXterm from the Store

Until now the Store had 0.1.5. It brings the new version by itself, and you do not have to do anything. If you don't want to wait, look for updates in the Store app. Your sessions, settings and saved passwords stay where they are.

## What is new compared with 0.1.5

- **Remote Desktop** through a [Remote Desktop Gateway](/articles/rd-gateway-client-mac-windows-linux) and on [several monitors](/articles/rdp-multiple-monitors-mac-windows), with sound and shared folders if you allow them.
- **FTP, FTPS and S3 storage** in the two-panel Commander, next to SFTP.
- **Host monitor**: load, memory, disk and network of a Linux server while you work, with nothing installed on the server.
- **Administrator shells**: Command Prompt and PowerShell in their own window, now in the Store version too.
- **X server for Windows**, experimental and off until you switch it on for a session.

The [news post about 1.0](/news/myxterm-1-0-0) shows the rest with pictures, and the [release notes](/docs/changelog#v1.0.0) list every change.

## The Store or a download?

- **Microsoft Store**: Windows 11, signed by Microsoft, updated by the Store. It has no portable mode and no entry in Explorer's menu for folders.
- **.zip, .msi, Scoop and Chocolatey**: Windows 10 and 11. These files are not code-signed yet, so SmartScreen warns before the first start. The steps are on the [Windows download page](/download-windows).

The downloads are at 1.0.1 already. That version mainly repairs the updater of the portable .zip, which the Store version does not use. Microsoft checks every version before it appears, so the Store can be some days behind.

## Tell us

Does something in the Store version behave differently from what you expect? Start a [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) or [open an issue](https://github.com/adramelech/MyXterm/issues). We usually fix in hours to days.
