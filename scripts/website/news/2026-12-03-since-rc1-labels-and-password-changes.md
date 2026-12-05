---
title: Since RC1: your own environment labels, password changes and more fixes
slug: since-rc1-labels-and-password-changes
publish: 2026-12-03
kind: announcement
summary: Custom environment labels, Change and Forget for stored passwords, a stricter PROD paste guard and RDP fixes. In preview builds now, in RC2 next.
---

Everything below was merged into the main branch on 3 December 2026, after [RC1](/news/release-candidate-1) was built. It is in the newest preview build, [preview-1843de1](https://github.com/adramelech/MyXterm/releases/tag/preview-1843de1), and will be in RC2. RC2 is being prepared and is not released yet. Two items were requested in [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions); thank you.

## Added

- **Your own environment labels** ([#105](https://github.com/adramelech/MyXterm/pull/105), requested in [#86](https://github.com/adramelech/MyXterm/discussions/86)). **Settings → Hosts → Environment labels** adds labels such as DEV, QA or a customer name, each with a colour and a **production-like** switch. A production-like label gets every PROD safeguard: the paste guard, no automatic reconnect, the PROD strip. PROD itself stays built in. If the labels file can't be read, every custom label counts as production-like until it can, and a notice says so.
- **Change and forget a stored password** ([#101](https://github.com/adramelech/MyXterm/pull/101), requested in [#87](https://github.com/adramelech/MyXterm/discussions/87)). In the session editor, under **Sign in with**: **Change password…** opens two masked fields, and **Forget password** needs two presses and deletes the password from the OS keychain. The Credentials window names its buttons the same way.
- **Option as Meta** on macOS (left, right or both Option keys) and **Alt as Meta** on Windows and Linux, off by default ([#106](https://github.com/adramelech/MyXterm/pull/106)).
- **Move Tab Left** and **Move Tab Right** in the macOS Window menu ([#106](https://github.com/adramelech/MyXterm/pull/106)).

## Fixed

- **Remember this password after a typo.** If you ticked it, typed a wrong password and then the right one, nothing was saved. The tick now stays on the second try ([#101](https://github.com/adramelech/MyXterm/pull/101)).
- **PROD paste guard.** A single command ending in a line break went straight to a PROD session and ran there. Now PROD asks before any paste with a line break, whatever kind of line break it is ([#102](https://github.com/adramelech/MyXterm/pull/102)).
- **RDP after a resize.** An xrdp desktop could stay black after the tab was resized ([#97](https://github.com/adramelech/MyXterm/pull/97)).
- **Large files over the RDP clipboard.** A 16 MB file never arrived, and no error appeared. Large files now arrive, the tab shows progress, and a failure names the file and the reason ([#103](https://github.com/adramelech/MyXterm/pull/103)).
- **RDP user names with spaces** or non-Latin letters, such as a Windows account "John Smith", were refused ([#117](https://github.com/adramelech/MyXterm/pull/117)).
- **Shift+F10** now reaches the terminal program; **Cmd-click** on a plain web address asks before opening; a filter down to one saved host opens it with **Enter**, unless it is PROD; closing an idle local shell no longer asks for confirmation ([#106](https://github.com/adramelech/MyXterm/pull/106)).
- The About window shows the new Trail icon ([#110](https://github.com/adramelech/MyXterm/pull/110)).

## Not tested yet

These were checked by automated tests only, not in the running app:

- the label settings page on screen, in dark, light and high-contrast;
- Change and Forget, and the Remember sequence after a typo, on either SSH engine;
- the paste guard in a real PROD session, and on Windows and Linux;
- the large-file copy against a Windows server (the xrdp resize fix was tested against real xrdp in CI);
- Option as Meta on a real keyboard, and RDP user names with spaces in Windows' own client and in Remmina.

Tried the preview? Tell us what works and what doesn't in [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions).
