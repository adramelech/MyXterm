# Telnet server: work on this computer from an old device

**Whoever signs in can do everything on this computer that you can do. Telnet has no encryption: others in the network can read the
password and what is typed.** If the device can do SSH, use the shell of the [SSH server](SSH_SERVER.md). It is off until you press
**Start**, and after a restart of MyXterm nothing listens.

For now it listens on **this computer only**: programs here can use it, and other computers can reach it only through a tunnel that you
make. The choice of a network address comes later, together with that of the SSH server's shell.

1. Network tools > **Servers** > **Telnet (a shell)**.
2. **Password**: a new one at each start, or your own with 12 characters or more. The user name is `myxterm`; the passwords of your
   system are not used and don't work. With "Use it anyway" a shorter one of your own is taken: whoever guesses it gets your account on
   this computer.
3. Press **Start** and connect: `telnet 127.0.0.1`. The port is 23. If the system keeps it, the page offers 2323.

While it runs, every window of MyXterm shows **SHELL OPEN**, in red with the number of guests while somebody is signed in. The first
sign-in from an address is also among the notifications. The page lists the guests: **Disconnect** ends one, **Stop** ends all.

## What to keep in mind

- The guest gets the shell of a new local tab, in your home folder.
- MyXterm must not run as administrator or root: then Start is refused, because every guest would be one, too.
- The password belongs to the first computer that signs in with it. Three wrong ones end the connection, five in a minute stop that
  address for ten minutes, and twenty from all together stop new sign-ins for a minute.
- Two shells at once, one for each address. A guest who presses no key for 15 minutes is sent away (5, 15 or 60 to choose).
- When the connection ends, and when you quit MyXterm, the programs started in it are ended. On macOS and Linux a program that leaves
  its session on purpose stays: `setsid`, `tmux`, `screen`, and what was handed to `launchd`, `systemd-run` or `cron`. On Windows that
  is a scheduled task or a program started through WMI.
- If MyXterm crashes or is killed, programs that a guest started can go on running on macOS and Linux. Windows ends them with MyXterm.
- The App Store edition doesn't have this server.
