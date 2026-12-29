---
title: After MyXterm 1.0.1: RSA keys on very old servers, a shorter session list
slug: after-1-0-1-old-servers-session-list
publish: 2026-12-28
summary: Merged for the version after MyXterm 1.0.1: RSA keys work on SSH servers older than OpenSSH 7.2, groups of the session list fold, and five fixes.
---

One day after [MyXterm 1.0.1](/news/myxterm-1-0-1), the first changes for the next version are merged. Most of them come from people who wrote to us. They are not in a release yet: 1.0.1 is still the newest one.

## Added

**Fold the groups of the session list.** Click Local, Favorites or `~/.ssh/config` in the sidebar, and the group folds away. With a long `~/.ssh/config`, your own folders are in view again. The number of sessions stays visible, a filter still finds what is folded away, and the next start remembers it. The command box has the same as “Fold or unfold…”. A session you can't see is no longer selected, so Delete can't hit it by accident. Written by @bolausson ([#508](https://github.com/adramelech/MyXterm/pull/508)).

## Fixed

- **RSA keys on very old SSH servers** ([#501](https://github.com/adramelech/MyXterm/issues/501)). Servers before OpenSSH 7.2 don't say which signatures they accept. MyXterm's own SSH engine then signed with SHA-256, even with “SHA-1 signatures with my RSA key (ssh-rsa)” switched on, and the old server refused the key. Now the switch works there too. It is off by default and set per session, because SHA-1 is weak. When a key is refused, the message names the switch.
- **An update button that did nothing** ([#502](https://github.com/adramelech/MyXterm/issues/502)). On Windows, MyXterm doesn't install updates while it runs as administrator, and with User Account Control off it always does. The Updates page now says so and offers the download in the browser.
- **Three keyboard faults**, found and repaired by @bolausson ([#489](https://github.com/adramelech/MyXterm/discussions/489)). After you close the notifications list, typing goes to the terminal again. “Watch only” keeps what you had written in the “Compose text…” box, and the same key unlocks the pane. Esc held too long at the end of copy mode no longer reaches the program.

## Improved

**Network scan** asks silent devices with ping when it can't read the ARP table, the computer's list of devices in the local network. Before, it left them out.

## Not tested yet

- Folding was tried by hand on Windows 11 only. On Linux there are automated tests; macOS was not tried.
- The RSA fix was tried with a real OpenSSH 6.8, not with old switches or routers.
- For the update page, the network scan and the keyboard we have no trial by hand to report yet.

## Until the next version

Does an old server refuse your RSA key today? Edit the session and switch off the built-in SSH engine under Advanced SSH: the OpenSSH of your system then makes the connection. The error is about the host key instead? Our article on [“no matching host key type found”](/articles/ssh-no-matching-host-key-type-ssh-rsa) has the lines you need.

If the update button does nothing, take 1.0.1 from the [download page](/download). Preview builds of the newest code are on [GitHub Releases](https://github.com/adramelech/MyXterm/releases). They are for trying out, not for production hosts.

Do you have an old device that MyXterm can't reach? [Open an issue](https://github.com/adramelech/MyXterm/issues) or write in [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions). We usually fix in hours to days.
