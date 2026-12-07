---
title: Two SSH engines and the host-key card
slug: two-ssh-engines
publish: 2026-12-14
summary: MyXterm can run your system OpenSSH or its own built-in engine. How to choose, what the built-in engine checks, and how sign-in works inside the pane.
image: assets/crops/editor-detail.png
image_alt: Session editor with PROD selected, SSH fields and command preview.
image_full: assets/shots1120/editor-dark.png
image_caption: The session editor. Synthetic demo data.
---

MyXterm has two ways to make an SSH connection, and you choose one per session. Both landed on 27 November 2026.

## System OpenSSH

By default on macOS and Linux, an SSH tab runs your own `ssh`. Your `~/.ssh/config`, agent and known_hosts work exactly as they do in any other terminal. MyXterm starts it with a control socket, so split panes, duplicated tabs and the Files panel use the same connection and you sign in once.

## The built-in engine

The second engine is MyXterm's own, built on the Rust library russh ([0201703](https://github.com/adramelech/MyXterm/commit/0201703)). The reasons for that choice are in [ADR-0004](https://github.com/adramelech/MyXterm/blob/main/docs/architecture/adr/ADR-0004-native-ssh-russh.md). You turn it on with the "Built-in SSH engine" checkbox under Advanced SSH in the session editor ([c206ae0](https://github.com/adramelech/MyXterm/commit/c206ae0)). It is the default on Windows, where the bundled OpenSSH can't share one connection between panes.

What it does:

- **known_hosts checks on every hop** of a jump chain: plain and hashed entries, `[host]:port`, wildcards and `@revoked`. A changed, revoked or unreadable key is a hard stop. Both fingerprints are shown, the only button is Disconnect, and nothing is sent to that server.
- **An auth broker** that tries the agent, then key files, then a password, then keyboard-interactive, using only the methods the server offers. Each prompt is asked once per hop, and a wrong password is never sent again by itself.
- **Jump hosts** (ProxyJump chains), a PTY shell with resize, exec, SFTP and local forwards.

Options it doesn't support yet (X11, agent forwarding and a remote command) are refused in the editor instead of being silently ignored.

## Sign-in inside the pane

With the built-in engine, every question appears as a card inside the pane that asked it, never as a separate window ([fef3cb5](https://github.com/adramelech/MyXterm/commit/fef3cb5), [c767083](https://github.com/adramelech/MyXterm/commit/c767083)). The pane shows its progress: connecting, verifying host key, signing in, opening shell.

The host-key card shows the fingerprint and the hop it belongs to, with Trust and save, Trust once and Cancel. On a production session it has no Enter default. Password and passphrase cards use a masked field that is wiped after use. Keyboard-interactive text is framed as "from the server, not verified".

A card in a background tab waits there and puts a badge on the tab. It never takes focus from the tab you are typing in. Anything typed into the terminal before the shell opens is dropped, not sent later.

## Tests

The engine came with 22 unit tests, 17 tests against an in-process SSH server and 9 tests against Docker test servers. Those include known_hosts files read and written by OpenSSH in both directions. Results against public servers get their own post later.

As of 28 November 2026 the built-in engine is marked partial in [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) (SSH-001, SSH-013). Automatic reconnect and certificate-based host keys are not there yet.
