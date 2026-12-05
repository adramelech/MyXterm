---
title: The Hosts page and the sessions tree
slug: hosts-page-and-sessions-tree
publish: 2026-11-30
summary: Where you land in MyXterm: a Hosts page with cards and a list view, and a sessions tree with folders, kind icons, drag and drop and undo.
image: assets/shots1120/hosts-dark.png
image_alt: Dark Hosts window with Sessions sidebar and cards tagged PROD, STG and LAB.
image_caption: The Hosts page and the Sessions sidebar in the dark theme. Synthetic demo data.
---

> Update, 5 December 2026: MyXterm is no longer pre-alpha. It is now release candidate 0.1.0-rc.5, with no stable release yet. See the [release notes](/docs/changelog).

MyXterm is a free, open-source (Apache-2.0) workstation for people who spend the day in terminals: local shells, SSH, file transfer, tunnels and serial consoles in one window, for macOS, Windows and Linux. It is written in Rust on the GPUI toolkit, and it is pre-alpha. It is developed and run on macOS, the Windows and Linux builds come out of CI, and there is no signed release yet. These weekly posts go through one part of the app at a time, with links to the commits behind it.

The first one is about the place you land: the list of machines you connect to.

## The Hosts page

The Hosts tab is pinned as the first tab. It landed on 27 November 2026 ([a18d5de](https://github.com/adramelech/MyXterm/commit/a18d5de)) and was redrawn on 28 November ([8b14f13](https://github.com/adramelech/MyXterm/commit/8b14f13)). Each saved session is a compact card with its name, the address and the hop chain (`bastion01 › ops@192.0.2.30`), and one environment mark. Cards are grouped by folder, and each group header sums up what is inside, production first.

One rule matters more than it looks: a single click only selects a card, and double-click or Enter connects. A stray click can't open a production session. With more than 200 hosts the page switches to a virtualized list view by default, with a Cards / List switch ([17d62a0](https://github.com/adramelech/MyXterm/commit/17d62a0)).

## The sessions tree

The sidebar shows the same inventory as a tree. On 28 November it moved onto a cached index ([4b07f1b](https://github.com/adramelech/MyXterm/commit/4b07f1b)). The index is rebuilt only when the store, the filter or the set of collapsed folders changes, and the tree is drawn as a virtualized list of 28 px rows. On a synthetic inventory of 10,000 sessions in 867 folders, building the index took about 5 ms and a filter keystroke about 0.09 ms at the median on the development Mac ([benchmark notes](https://github.com/adramelech/MyXterm/blob/main/benchmarks/results/2026-11-28-session-tree-index/README.md)). The frame time in the running app has not been measured yet, so that part is still a target.

The same day brought the folder work:

- **Real folders.** Empty folders exist on their own. Every create, rename, move, ungroup or delete is one write to the session file, with an Undo toast ([bb29d69](https://github.com/adramelech/MyXterm/commit/bb29d69), [9453a82](https://github.com/adramelech/MyXterm/commit/9453a82)).
- **A careful delete.** Deleting a folder opens a sheet that counts its sessions, sub-folders, PROD sessions and open tabs. It says that credentials are not deleted, and Cancel is the default.
- **Drag and drop** for a session, a folder or a multi-selection (Cmd/Ctrl-click, Shift-click), plus "Move to…", cut and paste, auto-expand on hover and Escape to cancel ([573219b](https://github.com/adramelech/MyXterm/commit/573219b)). Dropping a folder into itself is refused. "Lock the session tree" in Settings stops all moves.
- **One icon per connection type.** SSH, mosh, Telnet, local shell, serial, RDP, VNC, SFTP and FTP each have their own glyph, and the tooltip says "Telnet · not encrypted" in words ([964923b](https://github.com/adramelech/MyXterm/commit/964923b)).

The tree works fully from the keyboard. The arrow keys move, Left and Right collapse and expand, Enter opens, Shift+F10 opens the row's menu, and typing goes back to the filter.

## Not done yet

As of 28 November 2026, folders don't pass default settings down to their sessions. The icon set has also not had its rendered check at every size and theme. Both are tracked in [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) (SESS-002).
