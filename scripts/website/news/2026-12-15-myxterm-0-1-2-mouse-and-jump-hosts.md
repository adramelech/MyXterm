---
title: MyXterm 0.1.2: the mouse in mc and vim, jump hosts kept
slug: myxterm-0-1-2-mouse-and-jump-hosts
publish: 2026-12-15
kind: announcement
summary: MyXterm 0.1.2 brings the mouse to mc, htop, vim and tmux, keeps the jump hosts of ~/.ssh/config and fixes what users reported after 0.1.0.
---

[MyXterm v0.1.2](https://github.com/adramelech/MyXterm/releases/tag/v0.1.2) is published on GitHub. It fixes what users reported after [0.1.1](/news/myxterm-0-1-1-terminal-scrollbar). Thank you to everyone who wrote, and to the user who sent a fix for [#196](https://github.com/adramelech/MyXterm/issues/196) with its tests.

## Added

- **The mouse in terminal programs.** Midnight Commander, htop, vim with `mouse=a` and tmux now get clicks, drags and the wheel when they ask for the mouse ([#220](https://github.com/adramelech/MyXterm/issues/220)). Hold **Shift** to select text or scroll back as before.
- **The window remembers its size and place**, and comes back maximized or full screen if it was ([#212](https://github.com/adramelech/MyXterm/issues/212)).
- **RDP and VNC sessions in the MobaXterm import**, with host, port, user name (RDP), folder and comment. Sessions behind an SSH gateway or an RD Gateway are skipped with the reason. Passwords are still never imported.

## Fixed

- Hosts from `~/.ssh/config` went around their jump host when it was set with `ProxyCommand`, in a wildcard block such as `Host *.lab` or in a `Match` block ([#205](https://github.com/adramelech/MyXterm/issues/205)). Each host is now resolved the way `ssh` resolves it. A host whose route MyXterm can't be sure of is not imported, and a notice names it.
- The Files panel didn't follow the terminal folder when the shell doesn't report it with OSC 7, as with stock bash ([#207](https://github.com/adramelech/MyXterm/issues/207)). On Linux servers it now asks the server on its own channel when you press Enter; nothing is typed into your terminal.
- MobaXterm sessions with a stored credential were imported with the user name `[admin]`; it is now `admin`.
- A refused sign-in now names the methods the server offered ([#208](https://github.com/adramelech/MyXterm/issues/208)); the failure reported there is still being looked into.
- Settings and the other tool pages scroll when they are taller than the window ([#175](https://github.com/adramelech/MyXterm/issues/175), [#203](https://github.com/adramelech/MyXterm/issues/203)).
- On small or scaled screens the first window's title bar sat above the screen ([#221](https://github.com/adramelech/MyXterm/issues/221)). The window now fits.
- Some Tunnels page text was black in the Dark and High contrast themes ([#219](https://github.com/adramelech/MyXterm/issues/219)).
- An SSH tab on the system OpenSSH could exit with "too long for Unix domain socket" ([#196](https://github.com/adramelech/MyXterm/issues/196)).
- RDP to a Windows Server with Remote Desktop licensing failed with "invalid securityHeaderFlags" ([#199](https://github.com/adramelech/MyXterm/pull/199)).
- The Microsoft Store package now follows the Store's virtualization policy ([#209](https://github.com/adramelech/MyXterm/pull/209)), so it needs Windows 11. On Windows 10, use the .msi, zip or winget package.

<!-- TODO-217: keep only if fix/serial-windows-overlapped is merged before the tag; then replace this comment with a Fixed line from its CHANGELOG entry, otherwise delete it. -->

The [release notes](/docs/changelog#v0.1.2) have every entry, including a security update of the P-521 signing code.

## Not tested yet

- The mouse in terminal programs, the MobaXterm import, the `~/.ssh/config` rules, the socket fix, the small-screen fit and the Settings scroll on Windows: automated tests only.
- The window's size and place: checked by hand on macOS with one display only.
- Follow terminal folder: checked by hand against a Linux server, not on Check Point or from Windows.
- The Tunnels colours: checked by hand on macOS, not on Linux.
- RDP with Remote Desktop licensing: not yet tried against such a server; "Open in system client" is the workaround.
- The Store package: not yet installed from the Store.

<!-- QA: fill from Dot B27 results -->

## Update

Take 0.1.2 from the [download page](/download). Check each download against `SHA256SUMS` ([how](/articles/is-myxterm-safe-to-install)).

Something still wrong or missing? Start a discussion in [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) or [open an issue](https://github.com/adramelech/MyXterm/issues). We usually answer within hours, at most a few days.
