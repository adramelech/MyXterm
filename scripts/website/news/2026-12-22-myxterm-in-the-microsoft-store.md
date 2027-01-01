---
title: MyXterm is in the Microsoft Store
slug: myxterm-in-the-microsoft-store
publish: 2026-12-22
kind: announcement
summary: MyXterm is now in the Microsoft Store, free. It has 0.1.2 today; 0.1.5 is in certification and will arrive as an update.
---

**Update, 1 January 2027:** the Store now has version 1.0.0.

MyXterm is now in the Microsoft Store: [get MyXterm from the Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P). It is free, like every other way of getting it, and it is published by Pavel Stegnii. If you prefer to install your tools from the Store on Windows, you can do that from today. The Store version needs Windows 11; on Windows 10 use the .zip or .msi.

## Which version you get today

The Store currently has **0.1.2**. That is the package from our first submission, which waited in certification since 12 December because it declares restricted capabilities. It is not the newest version.

We submitted **0.1.5** on 22 December, and it is in certification now. When Microsoft approves it, the Store updates the app by itself, and you do not have to do anything. That usually takes a few days, but we cannot promise a date. If you want 0.1.5 right away, use one of the other packages below.

## What is different with the Store

- **No SmartScreen warning.** The Store version is signed by Microsoft, so Windows does not show the "Unknown publisher" warning that our unsigned .zip and .msi files bring up.
- **Updates come from the Store.** The built-in updater does not apply to the Store version; the Store keeps it up to date.
- **Same app, same price.** It is the same free MyXterm. There is no paid edition and no license key.

## The other ways to install stay

Nothing is taken away. You can still use:

- the portable .zip, which keeps its data next to the program and works from a USB stick;
- the .msi installer;
- Scoop;
- Chocolatey, with `choco install myxterm`.

The steps for each are on the [Windows download page](/download-windows). A winget package is planned, but it is not available yet. The Windows files you download from us directly are still not code-signed, so SmartScreen warns for those. Check the SHA-256 of a download before you run it.

## Tell us

If you install MyXterm from the Store, we would like to hear how it goes, especially if something behaves differently from the .zip or .msi you used before. Start a [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) or [open an issue](https://github.com/adramelech/MyXterm/issues). Fixes usually land within hours to days.
