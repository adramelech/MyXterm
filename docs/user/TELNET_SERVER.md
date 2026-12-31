# Telnet server: work on this computer from an old device

**Whoever signs in can do everything on this computer that you can do. Telnet has no encryption: others in the network can read the
password and what is typed.** If the device can do SSH, use the shell of the [SSH server](SSH_SERVER.md). Use this one for a short time, in a network that you trust, for a device that has nothing better. It is off
until you press **Start**, and after a restart of MyXterm nothing listens.

1. Network tools > **Servers** > **Telnet (a shell)**.
2. Choose the **address**. "This computer only" is chosen at first. Any other address asks before every start.
3. **Password**: a new one at each start, or your own with 12 characters or more. The user name is `myxterm`; the passwords of your
   system are not used and don't work.
4. **Allowed clients**: write the address of the one device that needs it.
5. Press **Start** and connect: `telnet 192.0.2.17`. The port is 23. If the system keeps it, the page offers 2323.

While it runs, every window of MyXterm shows **SHELL OPEN**, in red with the number of guests while somebody is signed in. The first
sign-in from an address is also among the notifications. The page lists the guests: **Disconnect** ends one, **Stop** ends all.

## What to keep in mind

- The guest gets the shell of a new local tab, in your home folder.
- MyXterm must not run as administrator or root: then Start is refused, because every guest would be one, too.
- The password belongs to the first computer that signs in with it. Three wrong ones end the connection, five in a minute stop that
  address for ten minutes, and twenty from all together stop new sign-ins for a minute.
- Two shells at once, one for each address. A guest who presses no key for 15 minutes is sent away (5, 15 or 60 to choose).
- When the connection ends, the programs started in it are ended. On macOS and Linux a program that leaves its session on purpose
  (`setsid`) can stay.
- The App Store edition doesn't have this server.
