---
title: MyXterm 0.1.1: a scrollbar for the terminal
slug: myxterm-0-1-1-terminal-scrollbar
publish: 2026-12-07
kind: announcement
summary: MyXterm 0.1.1 gives the terminal a scrollbar and Shift+PgUp / Shift+PgDn scrollback, after a user reported that long output had no scrollbar.
---

[MyXterm v0.1.1](https://github.com/adramelech/MyXterm/releases/tag/v0.1.1) is published on GitHub. It is a small update to [0.1.0](/news/myxterm-0-1-0): the terminal now has a scrollbar, a new tab on Windows no longer starts with a blank history, and the scrollbar thumb follows a held drag. Thank you to the user who [reported the missing scrollbar in issue #175](https://github.com/adramelech/MyXterm/issues/175): when output ran past one screen, there was nothing to show where you were or to drag.

## Added

- **A scrollbar on the right edge of the terminal.** It is a thin overlay drawn over the output, so the terminal keeps its size and its columns. It appears while you scroll, while the view is scrolled back and while you point at it, and hides again after about a second.
- **Drag the scrollbar** to move through the scrollback, or **click its track** to move one page.
- **Shift+PgUp and Shift+PgDn** move one page through the scrollback on every OS. In full-screen programs such as vim, less and htop the keys go to the program and no scrollbar is drawn. Shift+Home and Shift+End are deliberately not bound, because PowerShell's line editor uses them.
- **The Intel Mac package** now comes from the release workflow itself, next to the Apple silicon one. The 0.1.0 release already had it, added after its tag from the same sources.

## Fixed

- Output longer than one screen had no scrollbar and no keyboard way to scroll back ([#175](https://github.com/adramelech/MyXterm/issues/175)).
- A new local tab on Windows showed a full-height scrollbar before anything ran, because the terminal kept a blank row in its history when the console cleared its empty screen at start. A history of only blank rows that no program wrote is now dropped, so a fresh tab has no history on every OS (BUG-093).
- Dragging the scrollbar thumb did nothing when the pointer moves were reported without the button held (input from remote desktop sessions and automation tools), because the first such move ended the drag. The thumb now follows the pointer until the button is released (BUG-094).

Nothing else changed for users: the other commits since 0.1.0 are tests, CI and the website. The [release notes](/docs/changelog#v0.1.1) have the entry, and the [known limitations of 0.1.0](/docs/changelog#v0.1.0-limitations) still apply.

## Not tested yet

- The scrollbar and Shift+PgUp / Shift+PgDn on every OS by hand. Only automated tests cover them so far.
- The thumb drag on any OS by hand. It is covered by automated tests.
- The new-tab fix by hand on Windows. It is covered by automated tests, including a real Windows console in CI.
- The Intel Mac package on an Intel Mac. It has only been started in CI.

## Update

Take 0.1.1 from the [download page](/download). It is free and open source, with no account and no telemetry. Check each download against `SHA256SUMS` ([how](/articles/is-myxterm-safe-to-install)).

Something still missing in the terminal? Start a discussion in [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) or [open an issue](https://github.com/adramelech/MyXterm/issues). We usually answer within hours, at most a few days, and a fix like this one can land the same day. What comes next is on the [roadmap](/roadmap): a built-in VNC tab is planned for the next release.
