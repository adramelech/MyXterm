---
title: "Moving from MobaXterm: your sessions in a minute"
slug: moving-from-mobaxterm
publish: 2026-12-16
kind: announcement
summary: Export your MobaXterm sessions, import them into MyXterm and find your way around: what comes over, what never does, and what 0.1.2 adds.
---

Coming from MobaXterm? You don't have to type your hosts in again. The full guide, with sources, is [How to move your MobaXterm sessions to a Mac or Linux](/articles/move-mobaxterm-sessions-to-mac-linux).

## 1. Get the sessions out of MobaXterm

MyXterm reads either of two files:

- **An export.** In MobaXterm's sidebar, right-click a sessions folder and choose "Export sessions from this folder" (the top folder takes everything) to get a `.mxtsessions` file.
- **MobaXterm.ini itself.** Mobatek's documentation puts it in the MobaXterm folder inside Documents (installed edition) or next to the program (portable). Close MobaXterm before you copy it.

`.mobaconf` files and registry exports are not read. The file lists your hosts and user names, so move it over a channel you trust.

## 2. Import

Install MyXterm from the [download page](/download), choose **Session › Import from MobaXterm…** (or **Import** on the Hosts page) and pick the file. A summary shows what will be saved, what is skipped and why, and which settings are not applied. Nothing is saved until you press Import, and importing the same file again creates no duplicates.

**What comes over in 0.1.1:** SSH sessions with their name, folders, host, port and user name; SSH gateways as a jump-host chain in the same order; comments as session notes.

**What does not:**

- **Passwords, never.** MyXterm reads only the session sections and decrypts nothing. Type each password once; "Remember this password" keeps it in your system's keychain.
- **Private key paths, a command at login, gateway keys and proxy settings.** Counted as not applied; choose your key again.
- **Other session types:** Telnet, serial, SFTP, FTP, shells and, in 0.1.1, RDP and VNC are skipped and counted by type.

## Coming in 0.1.2

As of 11 December, 0.1.2 is in review with the [fixes users asked for](/news/first-week-user-requests), not released. Two import changes:

- **RDP and VNC sessions** come over with host, port, user name (RDP), folder and comment. Sessions behind an SSH gateway or RD Gateway are skipped with the reason instead of connecting by another path.
- **Sessions with a MobaXterm stored credential**, whose user reads `[admin]`, get the user name `admin`. 0.1.1 keeps the brackets, so fix the user name by hand until then.

## The layout you know

- **Sessions sidebar** on the left with your folders; double-click a session to open it.
- **Files panel** beside the terminal, on the same SSH connection as its tab. MobaXterm's "Follow SSH path" is "Follow terminal folder" here: in 0.1.1 it needs the shell to report its folder (OSC 7); from 0.1.2 it works on Linux servers without setup.
- **Tabs and split panes**, up to nine panes per tab. MultiExec is **Multi-input**, with PROD panes left out by default.

What is different:

- No built-in X server: X11 goes to the one on your system, such as XQuartz, Xorg or VcXsrv. No bundled Unix tools on Windows: local tabs run your own shells.
- Mark production hosts as PROD and every pane says so on its identity strip, with extra confirmations.
- Macros, a built-in VNC tab and plugins are planned, not built. Remote Desktop in a tab works but is still experimental.

## Tell us

Did the summary skip a session it should have read? [Open an issue](https://github.com/adramelech/MyXterm/issues) with the skipped line, hosts and names removed, or start a [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions). Fixes usually land within hours to days.
