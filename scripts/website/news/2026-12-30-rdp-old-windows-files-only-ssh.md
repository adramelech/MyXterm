---
title: Next in MyXterm: RDP to Windows Server 2012 R2, files-only SSH sessions
slug: rdp-old-windows-files-only-ssh
publish: 2026-12-30
kind: announcement
summary: Merged after MyXterm 1.0.1: Remote Desktop to old Windows servers, SSH sessions that open files only, and replacing a changed certificate.
---

Three days after [MyXterm 1.0.1](/news/myxterm-1-0-1), the list for the next version has grown. Much of it was written by @bolausson. None of it is in a release yet: 1.0.1 is still the newest one, and the last preview build, from 28 December, is older than these changes.

## Added

- **SSH sessions that open files only** ([#516](https://github.com/adramelech/MyXterm/pull/516)). Some accounts may transfer files but get no terminal. MyXterm asked for a terminal first, and the session ended with an error. Now “Open as: Files only” in the session editor opens the two file panels directly. When a server closes the terminal at once, the tab offers “Open files”.
- **Replace a changed certificate** ([#530](https://github.com/adramelech/MyXterm/pull/530)). Windows renews its Remote Desktop certificate about every six months. MyXterm then stops, as it should, but you had to edit a file to go on. The card now has “Replace certificate…”: it shows both fingerprints and asks once more. For a PROD host you type the end of the new fingerprint. It works for RDP, RD Gateway, FTPS and S3.
- **More room in the window**, by @bolausson. The session list and the Files panel have a handle to hide them or change their width ([#522](https://github.com/adramelech/MyXterm/pull/522)), the transfer list has a height of its own ([#531](https://github.com/adramelech/MyXterm/pull/531)), and a compact session list shows more rows ([#533](https://github.com/adramelech/MyXterm/pull/533)).
- **Less searching**, by @bolausson. Folder and saved login of a session come from a searchable list ([#518](https://github.com/adramelech/MyXterm/pull/518)), and one side menu holds every import ([#519](https://github.com/adramelech/MyXterm/pull/519)).
- **Copy the text of messages**, by @bolausson: an error or a fingerprint, straight from the card ([#532](https://github.com/adramelech/MyXterm/pull/532)).

## Fixed

- **Remote Desktop to Windows Server 2012 R2 and 2008 R2** ([#534](https://github.com/adramelech/MyXterm/pull/534)). With the certificate Windows makes itself, these servers offer only older ciphers, and the connection ended during the TLS handshake. MyXterm now offers one of them as its last choice, so newer servers keep the better ones. The tab then says “Old cipher”. Windows Server 2008 R2 also needs Microsoft's update KB3080079.
- **Closing a tab could cut off a copy** ([#527](https://github.com/adramelech/MyXterm/pull/527)), by @bolausson. If the shell had ended while files were still copying, the tab closed without a question. Now it asks.
- **Readable colours** ([#530](https://github.com/adramelech/MyXterm/pull/530)). Text on coloured backgrounds, as in Midnight Commander or htop, is readable in every colour scheme.

## Not tested yet

- The RDP fix was tried with Windows Server 2022 limited to the ciphers of 2012 R2, not with a real 2012 R2 or 2008 R2.
- Replacing a certificate was tried by hand with FTPS and Remote Desktop, not with RD Gateway or S3.
- The transfer height, the compact list, copying from messages and the question before closing were tried by hand on Windows 11 only.

## Until the next version

If an old Windows server closes the connection today, press “Open in system client” in the Remote Desktop tab: your system's own program then connects. If a certificate has changed, compare the fingerprint first. The card names the line to remove from `cert_pins.txt`.

New to Remote Desktop in MyXterm? Read about [RDP on a Mac](/articles/free-rdp-client-mac) or [through an RD Gateway](/articles/rd-gateway-client-mac-windows-linux). For files, see [SFTP next to the terminal](/articles/sftp-side-panel-ssh-terminal).

Do you still run a real Windows Server 2012 R2? Tell us how it goes in [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions), or [open an issue](https://github.com/adramelech/MyXterm/issues). We usually fix in hours to days.
