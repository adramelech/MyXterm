---
title: MyXterm is now in the Microsoft Store
slug: microsoft-store
publish: 2026-12-03
kind: announcement
summary: MyXterm is in the Microsoft Store. The Store version is signed by Microsoft, so Windows shows no SmartScreen warning, and the Store keeps it updated.
---

MyXterm passed Microsoft's review and is now in the Microsoft Store: [apps.microsoft.com/detail/9P17PJMVCL8P](https://apps.microsoft.com/detail/9P17PJMVCL8P). It is the same free app, with no account and no telemetry, and the Store charges nothing for it.

## What's new

### Install from the Store

Open the [Store page](https://apps.microsoft.com/detail/9P17PJMVCL8P) and click **Get** or **Install**. Or, in a terminal:

```
winget install --id 9P17PJMVCL8P --source msstore
```

After installing, MyXterm is in the Start menu, and the `myxterm` command works in any terminal.

### No SmartScreen warning

Until now, Windows users downloaded an unsigned .msi or .zip from GitHub, and Microsoft Defender SmartScreen often answered with "Windows protected your PC". The Store version is signed by Microsoft when it is published, so Windows installs and opens it without that warning. Our article [Is MyXterm safe to install?](/articles/is-myxterm-safe-to-install) explains why.

### Updates through the Store

The Store installs new versions by itself. For that reason, MyXterm's own update check stays off in the Store version; nothing else changes.

## What stays the same

- The .msi and .zip on the [Windows download page](/download-windows) are still there, for machines without the Store, for portable use, and for companies that deploy their own way. They are not signed yet, so SmartScreen may still warn about them; check them against `SHA256SUMS`.

## Not tested yet

- The Store version needs 64-bit Windows 10 version 2004 or later, or Windows 11. We have not tried it on every Windows edition, and not at all on Windows on Arm.
- Moving from the .msi to the Store version on the same machine has not been tested by hand yet. If anything is lost or doubled, please tell us.

Installed it? Tell us how it went in [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions).
