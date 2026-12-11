---
title: What users asked for in the first week
slug: first-week-user-requests
publish: 2026-12-12
kind: announcement
summary: Mouse in mc and vim, jump hosts from ~/.ssh/config, a window that remembers its place: what users reported after 0.1.0 and where each item stands.
---

In the week after [0.1.0](/news/myxterm-0-1-0) and [0.1.1](/news/myxterm-0-1-1-terminal-scrollbar), people opened issues on GitHub and left comments under the launch posts. Thank you to everyone who wrote, especially those who added steps, screenshots or, in one case, a fix with tests. This is the state on 11 December 2026.

## Fixed, coming in 0.1.2

These fixes are written and in review for the next release, 0.1.2, in [one pull request](https://github.com/adramelech/MyXterm/pull/232). **0.1.2 is not out yet.** Most fixes are checked by automated tests so far, not yet by hand on every OS; hand testing on Windows, Linux and macOS comes before the release.

| Report | What changes in 0.1.2 |
|---|---|
| The mouse does nothing in Midnight Commander, htop, vim or tmux over SSH ([#220](https://github.com/adramelech/MyXterm/issues/220)) | Clicks, drags and the wheel reach programs that ask for the mouse. Hold Shift to select text as before. |
| A host with `ProxyCommand` in `~/.ssh/config` was reached directly, around its jump host ([#205](https://github.com/adramelech/MyXterm/issues/205)) | Hosts are resolved as `ssh` resolves them; a host with an unclear route is left out and named, never imported without its jump host. |
| The Files panel didn't follow `cd` ([#207](https://github.com/adramelech/MyXterm/issues/207)) | On Linux servers it follows the terminal folder without any shell setup. |
| Sessions imported from MobaXterm failed to sign in ([#208](https://github.com/adramelech/MyXterm/issues/208)) | A stored-credential user such as `[admin]` imports as `admin`. Another sign-in failure on one server is still being looked into. |
| Settings and other tool pages didn't scroll ([#175](https://github.com/adramelech/MyXterm/issues/175), [#203](https://github.com/adramelech/MyXterm/issues/203)) | They scroll when they are taller than the window. |
| The window forgot its size and place ([#212](https://github.com/adramelech/MyXterm/issues/212)); on small or scaled screens its title bar was out of reach ([#221](https://github.com/adramelech/MyXterm/issues/221)) | Size, position and maximized state are remembered, and the first window fits the screen. |
| Unreadable text on the Tunnels page in Dark and High Contrast ([#219](https://github.com/adramelech/MyXterm/issues/219)) | The text follows the theme. |
| An SSH tab exits with "too long for Unix domain socket" ([#196](https://github.com/adramelech/MyXterm/issues/196)) | Fixed with the reporter's own patch and tests, already merged. |
| RDP to a Windows server with Remote Desktop licensing fails | The RDP tab answers the server's requests during licensing ([#199](https://github.com/adramelech/MyXterm/pull/199)). Not yet tried against such a server. |

The MobaXterm import also brings RDP and VNC sessions in 0.1.2.

## Waiting for details

Serial consoles freeze at 115200 and 1.5 Mbaud on Windows ([#217](https://github.com/adramelech/MyXterm/issues/217)). We asked for the USB-serial chip, the Windows version and what exactly stops.

## Planned

On the [roadmap](/roadmap#feedback), with no dates yet:

- Rebinding shortcuts in Settings, and Ctrl+PgUp / Ctrl+PgDn reaching vim instead of switching tabs ([#201](https://github.com/adramelech/MyXterm/issues/201)).
- A command history panel with a filter, where a double-click pastes the command ([#202](https://github.com/adramelech/MyXterm/issues/202)).
- Choosing the terminal and interface fonts ([#212](https://github.com/adramelech/MyXterm/issues/212)), and a default terminal font size ([#225](https://github.com/adramelech/MyXterm/issues/225)).
- Moving tabs by drag and drop and with the keyboard ([#213](https://github.com/adramelech/MyXterm/issues/213)).
- A terminal type per session, such as `vt100` for old network gear ([#220](https://github.com/adramelech/MyXterm/issues/220)).
- The clipboard text shown in the multi-line paste confirmation ([#226](https://github.com/adramelech/MyXterm/issues/226)).
- Closing active sessions without a question, except PROD ones ([#227](https://github.com/adramelech/MyXterm/issues/227)).
- Dragging saved sessions into your own order ([#228](https://github.com/adramelech/MyXterm/issues/228)).
- From comments: a shared sessions folder or file for a team, XMODEM and YMODEM for serial consoles next to today's ZMODEM, and snippets and macros.

WinGet ([#215](https://github.com/adramelech/MyXterm/issues/215)) is in progress: the package is submitted and waits for a WinGet moderator.

## Tell us

Something else? [Open an issue](https://github.com/adramelech/MyXterm/issues) or start a [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions). Fixes usually land within hours to days.
