# Files as root

For a server where you sign in with your own account and have to edit a file in `/etc`. **Files as root** opens and saves
files with sudo's rights, over the connection your terminal already has.

## How to

1. In an SSH tab, open the Files panel and press the lock button, or choose **Files as root (sudo)** in the command palette.
2. A card says which host this is about. Press **Open files as root**. On a PROD host it takes two presses.
3. If sudo asks for a password, a card in the terminal pane asks you for it. Type it there. From the button until Files as root is
   on (or has given up), nothing you type goes to the terminal itself, so a password can't end up in the shell. If you are still typing
   when sudo gives up, the rest is dropped too, until you have paused for a second.
4. The panel now shows the server's files as root sees them. Enter, a double click or F4 opens a file in your editor.
5. Save in the editor. MyXterm shows what changed and asks before it uploads. On PROD, every save takes two presses.
6. Press **End** when you are done.

While it is on, the panel has a red frame and the mark **ADMIN · root files**, and the tab has a **ROOT** plate. The terminal
itself is not root.

If you go to another tab, Files as root stays on in its own tab: the ROOT plate there says so. In a split tab the panel stays with
the pane that has Files as root, also while you type in another pane, until you press **End** or hide the panel.

## What it does and what it doesn't

It lists folders and opens and saves **single files that exist**. It doesn't create, delete, rename, upload, download or preview
anything, and it doesn't change permissions. Use `sudo` in the terminal for that.

It ends by itself after 10 minutes without use, when the connection ends or reconnects, when your computer goes to sleep, and when
you hide the Files panel, also when you hide it in another tab. It never comes back by itself: not after a reconnect, not after a restart, not in a duplicate of the tab.
MyXterm does not notice when you lock your screen; the 10 minutes still count then. The server has no time limit of its own: if
your computer loses the network, sudo there runs until the server notices that the connection is gone.

## The password

- It goes to sudo on the server and nowhere else. It is not saved, not in a log, and not typed into the terminal.
- MyXterm never fills in a saved password here, even if it is the same one: the question comes from the server.
- Some servers ask in words of their own (a one-time code, or a sudo that words its question differently). MyXterm shows those words as the
  server's, and your answer goes to whatever asked.
- The card says whose password sudo wants, if sudo says so. Read it: some servers want the password of root or of another account.
- **What the mark can't tell you.** Somebody who can change your account's start files on the server (`.bashrc`, `.zshenv`) can show a
  false question and read the password. That is also true for `sudo` typed in a terminal. An AI agent that has a shell as your
  account is one of those. Don't use Files as root on an account you don't trust.

AI agents have no access to Files as root and can't start it. But a program that runs under your own login **on your computer**, also a
local agent, can read the copies you have open (see below).

## What is kept when you save

The new version is written beside the file under another name and takes its place in one step, so there is never half a file. If the
file on the server changed since you opened it, MyXterm asks first.

Owner, group and permissions stay. If one of them can't be set, nothing is saved. ACLs, extended attributes and the SELinux label
are copied too where the server has GNU `cp` (most Linux servers). If something would be lost, or the server can't say, a card tells
you **before** anything is replaced. A file with several names (hard links) is named there as well: the other names keep the old content.

Some files are refused: anything in a folder that somebody other than root can change, links, devices, and `/proc`, `/sys` and `/dev`.
This is on purpose: in such a folder another account could swap the file while root writes it.

**`/etc/sudoers`**: a mistake there can take sudo away from everybody. Keep a root shell open, and check with `visudo -c`.

If the connection breaks in the middle of a save, a hidden file `.name.myxterm-….part` can stay in the folder. It belongs to root and may hold
the new content; delete it in the terminal. The file itself is then the old one, whole.

If the server only says **Failure** while saving, its disk is often full. The old file is still there, whole.

## Copies on your computer

Your editor works on a copy on this computer, in a folder only your account can read. An unchanged copy is deleted when Files as root
ends. A changed one that isn't uploaded yet waits in the panel: **Files as root again…** lets you save it to the same account on the
same server, **Stop tracking** deletes it. If you close the tab or quit, MyXterm asks first: a copy of a file opened as root is never kept for
later, only ordinary edited copies are. After a crash the next start deletes what is left.

On Windows, a file that is open in an editor may not be deletable. MyXterm then names it, tries again, and asks you to close the
editor; if the tab is closed meanwhile, a message names the file and the next start of MyXterm deletes it. Your editor's own backup and swap files are not MyXterm's; look at its settings before you open something like
`/etc/shadow`.

## When it doesn't work

- **needs the built-in SSH engine**: tick **Built-in SSH engine** in the session's advanced SSH settings and connect again.
- **No sudo that can be trusted**: sudo isn't installed, or somebody other than root can change it or its folder. `doas` and `su` aren't
  supported.
- **doesn't let this account run what Files as root needs**: your sudo rule must allow `/bin/sh` as root. A rule for single commands
  isn't enough.
- **reconnected by itself**: press Enter in the terminal first, so that MyXterm knows somebody is there.
- **only works in a terminal (requiretty)**: an administrator can lift that for your account with `Defaults:name !requiretty`.
- **no sftp-server program**: the server only has the SFTP service built into sshd. Install the `openssh-sftp-server` package or its
  equivalent.
- Servers that allow only one channel per connection (`MaxSessions 1`), restricted shells, Windows servers, containers, FTP, SCP
  and S3 have no Files as root.

If the administrator turned on sudo's input and output logging, the content of the files you open and save is in that log.

Tried with a real sudo on 25 December 2026: sudo 1.9 on Debian 13, Ubuntu 24.04 and 26.04, sudo-rs 0.2.13 and 0.2.14 on Ubuntu 26.04 and 26.10
(all five in containers), and Rocky Linux 9 with SELinux enforcing, where the account needed no password. Second factors, other systems (BSD, macOS,
Alpine) and servers that record sudo sessions are not verified.
