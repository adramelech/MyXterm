---
title: Release packages for every OS, and which ones are signed
slug: release-packages-and-signing
publish: 2027-03-29
summary: One release run builds packages for macOS, Windows and Linux. The Mac app is signed and notarized; Windows and Linux are not yet. What that means, and the plan.
---

Since 28 November 2026 MyXterm's release workflow produces real installable packages, not just zip files ([503740a](https://github.com/adramelech/MyXterm/commit/503740a)). The first release candidate, [v0.1.0-rc.1](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.1), came out of it on 3 December 2026. This post describes the state on that day.

## What gets built

From one run of `release-build.yml`, using the `release` profile with full link-time optimisation:

| OS | Files |
|---|---|
| Linux x86_64 | `.tar.gz`, `.deb`, `.rpm`, AppImage |
| macOS Apple silicon | `.zip` and `.dmg` (MyXterm.app with an Applications link) |
| Windows x86_64 | `.zip`, `.msi` (per-machine install with a Start menu entry), and an `.msix` for the Microsoft Store |

One `SHA256SUMS` file covers all of them. On Linux there is a desktop entry and AppStream metadata, and the window reports the id `org.myxterm.MyXterm` so docks group it with its launcher ([d2ab4b7](https://github.com/adramelech/MyXterm/commit/d2ab4b7)). The packaging tools are pinned to exact versions, and the AppImage tool and its runtime are checked against recorded SHA-256 sums before use.

The workflow tests what it builds: package metadata, the AppImage, the mounted `.dmg`, and an install, start and uninstall of the MSI. Since 3 December every Linux package is also started once, after the portable packages crashed on start in release-candidate testing ([#107](https://github.com/adramelech/MyXterm/pull/107)).

Pushing a `v*` tag ends in a **draft** pre-release that stays private until it is reviewed and published by hand. Every merge to the main branch also produces a preview build, marked as a test build.

## What is signed

- **macOS: signed and notarized.** Since build 0bbbf8d on 3 December 2026, the app and the `.dmg` are signed with the project's Developer ID and notarized by Apple, with the ticket stapled ([#98](https://github.com/adramelech/MyXterm/pull/98), [news](/news/mac-signed-and-notarized)). A double-click opens the app.
- **Windows: not yet.** SignPath Foundation, which signs open-source projects for free, declined the application of 28 November 2026: the project did not have enough public visibility yet. We will apply again. Meanwhile SmartScreen says "Unknown publisher". MyXterm is in the [Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P): Microsoft signs what the Store delivers, so a Store install has no warning.
- **Linux: not yet.** Packages are not GPG-signed. Signed apt and dnf repositories and Flathub are possible later.
- **Update notices: signed.** The file the app reads to learn about new versions, `latest.json`, is signed with the project's release key, and the app checks that signature ([#94](https://github.com/adramelech/MyXterm/pull/94)). RC1 is the first release with it.

The plan and its status are in [SIGNING.md](https://github.com/adramelech/MyXterm/blob/main/docs/release/SIGNING.md).

## Until then

Check every download against `SHA256SUMS`. On Windows, "More info > Run anyway" is fine for a file whose checksum you verified. Don't turn SmartScreen or Gatekeeper off to run MyXterm.
