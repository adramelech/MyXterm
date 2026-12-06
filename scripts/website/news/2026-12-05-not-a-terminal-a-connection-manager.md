---
title: MyXterm is not a terminal emulator: it is a connection manager
slug: not-a-terminal-a-connection-manager
publish: 2026-12-05
kind: announcement
summary: Ghostty, iTerm2 and tmux make the shell on your own computer better. MyXterm, like MobaXterm, manages your connections to many other computers.
---

People who hear about MyXterm for the first time often ask how it compares with Ghostty, iTerm2, WezTerm, Windows Terminal or tmux. The short answer: those are good tools, but they solve a different problem. MyXterm belongs to another category, the one of MobaXterm, SecureCRT and Royal TS.

## A terminal emulator

A terminal emulator draws a shell on your own computer. Ghostty, iTerm2, Alacritty, WezTerm and Windows Terminal compete on speed, fonts, colours and keyboard handling. If you want to reach a server, you type `ssh user@host` in it, like any other command. The terminal does not know that the server exists, what it is called, which key it needs, or that it runs production.

## A multiplexer

tmux and GNU Screen split one terminal into windows and panes and keep the shell running after you disconnect. They usually run on the server itself. They work well inside MyXterm too: open an SSH tab and start tmux, as you would anywhere else.

## A connection manager

A connection manager starts from the other end: the list of machines you look after. That is what MobaXterm, SecureCRT and Royal TS are, and that is what MyXterm is. In MyXterm:

- **Saved sessions.** Hosts live in a tree with folders and a Hosts page you can search, from ten to ten thousand of them. Each one keeps its protocol, port, user, key and options.
- **Many protocols in one window.** SSH, Telnet and serial terminals, RDP and VNC desktops, all in tabs.
- **Files beside the shell.** An SFTP panel opens next to the SSH terminal, bound to the same host and user.
- **Tunnels and jump hosts.** Port forwarding and proxies are set once per session.
- **Credentials kept safely.** Saved passwords stay in the system keychain (Keychain, Credential Manager or the Secret Service), never in a plain text file.
- **The right host, always visible.** Every remote tab carries a strip with the host's name that cannot be hidden. A session can be marked PROD: its tabs are marked too, and risky actions such as mouse paste are off or ask first.

A terminal emulator makes your local shell better. A connection manager helps you work on many other computers without mixing them up. Network, security and operations engineers spend most of their day in the second kind of tool.

MyXterm is free and open source for macOS, Windows and Linux, with no paid edition. If you came from MobaXterm, the [comparison page](/mobaxterm-alternative) shows what is the same and what is still missing. Builds are on the [download page](/download).

## Added

Nothing in this post: it explains what MyXterm is.

## Fixed

Nothing in this post.

## Not tested

Nothing new in the app comes with this post.

Questions or ideas? Please start a discussion in [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) or report a bug in [GitHub Issues](https://github.com/adramelech/MyXterm/issues): you can expect an answer and a fix within a few hours or days.
