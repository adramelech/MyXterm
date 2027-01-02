# rlogin and rsh, for old systems only

Some old Unix systems, console servers and terminal servers offer nothing but rlogin (a terminal) or rsh (one command and
its output). MyXterm can speak both. **If the device has SSH, use SSH.**

**Nothing is encrypted and nothing proves the server.** Everybody on the way can read and change the names, everything you
type, passwords included, the command and everything shown. And the server doesn't ask who you are: it believes the address
and the user name it is told. A connection from your computer, or from one that pretends to be it, may sign in without a
password as any user the server trusts from there.

## Turn it on

Both are off until you turn on Settings > Hosts > **Allow rlogin and rsh**. That is about this computer only: no import,
team folder, synced folder or restored backup turns it on, and an administrator can keep it off. Telnet is not affected.

## Make a session

1. New session > **Telnet**, then at **Protocol** choose **rlogin** or **rsh**.
2. Fill in the host and the user name on the server. For rsh also the one command to run.
3. **User name on this computer, as the server is told** can stay empty: it is then the same as the user name. Servers that
   trust you by name compare this one too.
4. **Connect**: type part of an SSH session's name to go through that server, see below.

A session of a **production** host, or one that goes through a production host, opens only after you turn on **Allow for
this production host** in the session editor. This too is remembered on this computer only, and it turns itself off when the
host, the port, a name, the command, or the SSH server on the way changes.

rlogin and rsh sessions open one at a time from the session list. They aren't opened again by themselves with the last
window, and they aren't part of **Run on several** or of typing into several tabs. No password is saved for them.

A synced folder carries such a session without its command and without the user name on this computer. On the other computer
an rsh session is an rlogin session until you type the command there.

## The server refuses

Most servers accept rlogin and rsh only from a port below 1024 of your computer.

- **macOS and Windows** let every program use one. MyXterm tries that first. So a server that trusts your computer trusts
  everybody who has an account on it.
- **Linux** normally keeps them for root. An administrator can allow them with
  `sysctl net.ipv4.ip_unprivileged_port_start=512` (for all programs) or
  `setcap cap_net_bind_service=+ep /path/to/myxterm` (for MyXterm; again after each update). Don't run MyXterm as root for
  this.
- The versions from the Mac App Store, Flatpak and Snap: not tried yet whether their sandbox allows it.

If the port was low enough and the server still refuses, it doesn't trust this computer or this name. The trust is set up on
the server, in `/etc/hosts.equiv` or a `.rhosts` file. MyXterm doesn't set it up for you: such a file opens the account to
anybody who can use that address.

## Through an SSH server

Then only the way from the SSH server to the device is readable. But the connection comes from an ordinary port there, which
strict servers refuse, and from that server's address: the device trusts everybody on it as it trusts you. How this way signs
in: [Telnet through an SSH server](TELNET_THROUGH_SSH.md).

## What is different from other terminals

- **rsh** gets no input, and Ctrl+C doesn't reach the command. After you close the tab it may still be running on the server.
  rsh doesn't tell whether the command worked. **Run the command again** in the line below an ended tab does exactly that.
- **Send the window size** (rlogin): normally MyXterm waits until the server asks, as the protocol says (on Windows
  it sends it at the start, until somebody has tried it there). If the window is
  wrong with an old server, try **At the start**; if odd characters appear at the prompt, try **Never**.
- rlogin has a flaw: two bytes FF followed by "ss" mean a window size. If you type or paste exactly that, MyXterm leaves out
  one "s" and says so.
- Files can't be sent in the terminal (ZMODEM), and there is no Files panel.
- MyXterm has no keep-alive for them: a firewall may end a session that is quiet for long.

Tried with the rlogin and rsh servers of Ubuntu 20.04. Other systems: not tried yet.

A MyXterm version that doesn't know rlogin sessions opens your list of sessions read-only as soon as one is in it.
