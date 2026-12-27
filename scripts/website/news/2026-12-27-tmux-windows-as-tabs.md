---
title: tmux windows as tabs in MyXterm 1.0
slug: tmux-windows-as-tabs
publish: 2026-12-27
kind: announcement
summary: MyXterm 1.0 opens every window of a tmux session in a tab of its own, with native scrolling and no prefix key, on macOS, Windows and Linux.
---

tmux keeps your programs running on a server when the connection drops. In [MyXterm 1.0.0](/docs/changelog#v1.0.0) every window of a tmux session can open as **a tab of its own**, and its panes are the split of that tab. You scroll, search and copy as in any other tab, without the prefix key. It works on macOS, Windows and Linux, and it is free, like everything in MyXterm.

![The windows of one tmux session in MyXterm tabs, the panes of the front one as a split.](/assets/shots1120/v1-tmux-tabs-dark.png)

## Open a session

With an SSH tab in front, type “tmux” in the search box and choose **tmux sessions of this host…**. Each session is in the list twice:

- Its **name** opens one tab with tmux as you know it, with its status line and its own keys.
- **Every window a tab** opens a tab for each window.

The last rows start a new session. Everything goes over the connection you already have.

![The tmux sessions of a host in MyXterm: each one opens in one tab, or with every window as a tab.](/assets/shots1120/v1-tmux-list-dark.png)

## Changes go both ways

- Split a tab, and tmux splits the pane. Duplicate a tab, and tmux opens a window. Rename a tab, and the window has the new name.
- Drag the line between two panes, or double-click it for equal sizes. **Change split layout** and zoom work too.
- A window that a colleague or a program opens becomes a tab behind the others. It never takes the keyboard from you.
- Every pane has a bar with the name of the host. On a host marked PROD, every pane is PROD.

## Nothing ends by accident

Closing a tab only puts it away: the window and its programs go on, on the server. MyXterm asks before it ends a pane or a window. When the connection drops, press **Reconnect** in one tab, and all tabs of the session come back, with what happened meanwhile.

## The part of tmux behind it

tmux has a control mode, `tmux -CC`, for programs that show its windows in their own way. iTerm2 uses it on macOS. MyXterm uses it on macOS, Windows and Linux, and starts it for you.

## What it needs, and its limits

- tmux 3.2 or newer on the host, and MyXterm's own SSH engine. macOS and Linux start with the system's OpenSSH: change it under Edit session, Advanced SSH.
- The keys of tmux itself do nothing in these tabs, and there is no status line. Open the session by its name if you want them.
- At most 40 windows open as tabs, with at most 32 panes each. MyXterm doesn't reconnect these tabs by itself.
- We tried it by hand from macOS and Windows 11 with tmux 3.2a, and from Linux with 3.2a and 3.8, not over a slow line.

[Step by step, with a table of what does what in tmux](/articles/tmux-windows-as-tabs).

MyXterm 1.0.0 is on the [download page](/download). Your tmux behaves differently? Write in [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) or [open an issue](https://github.com/adramelech/MyXterm/issues) with the version of tmux. We usually fix in hours to days.
