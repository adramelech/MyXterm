---
title: One box for hosts and commands
slug: command-palette
publish: 2027-01-04
summary: The command palette on Cmd+K / Ctrl+Shift+K: open tabs, recent hosts, every command, and user@host to connect, without ever preselecting production.
image: assets/crops/palette-detail.png
image_alt: Command palette with web-eu search results and the Connect to PROD hint.
image_full: assets/shots1120/palette-dark.png
image_caption: The command palette with a search for "web-eu". Synthetic demo data.
---

If you only learn one shortcut in MyXterm, make it ⌘K on macOS or Ctrl+Shift+K on Windows and Linux. It opens one box that finds hosts and commands and can connect to a destination you type.

## How it got here

The palette landed on 27 November 2026 as a fuzzy list over every command and every saved or `~/.ssh/config` host ([3a08ab2](https://github.com/adramelech/MyXterm/commit/3a08ab2)). From the start, the main menu and the palette are built from one command list, and a unit test checks that command ids are unique and that no ⌘ shortcut leaks onto Windows or Linux.

On 28 November it became the single box for connecting as well ([e1a3236](https://github.com/adramelech/MyXterm/commit/e1a3236)). The separate quick-connect field was removed, and a test checks that the palette connects everything the old field did: `user@host`, `ssh -p 2222 user@host`, `ssh://` URLs and `ssh host`. ⌘Enter on a typed destination saves it as a session first. A destination that doesn't parse says why in the list. ⌘O and ⌘⇧P still open the same box.

## What an empty box shows

An empty query doesn't dump the whole inventory ([326babf](https://github.com/adramelech/MyXterm/commit/326babf)). It shows, in this order:

1. open tabs, most recent first (up to five, not the current one);
2. recent hosts (up to five, or your favourites when there is no history yet);
3. six common commands.

An open host's row says "open" and switches to its tab instead of opening a second connection.

## Production rules

Nothing is selected when the box opens, if the first row would be a saved host. Enter right after ⌘K can never connect you anywhere ([b5bf93a](https://github.com/adramelech/MyXterm/commit/b5bf93a)). A tab, a command or a typed `user@host` in first place can be preselected, because none of them opens a saved production session by surprise. When the highlighted row is a production host, the footer says **↩ Connect to PROD** in red.

Commands that can't act in the current context are hidden instead of failing. "Reconnect this tab", for example, is hidden where there is nothing to reconnect. Shortcuts are shown as keycaps, and the footer counts the matches ("N of M").

One bug was fixed along the way: the palette could stay on screen without keyboard focus after a tab opened behind it. It now closes properly.

## Status

As of 28 November 2026, the full command box in [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) (APP-004) is still marked planned; its acceptance list goes further than what is described here. What this post describes is in the app today.
