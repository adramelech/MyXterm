# RDP and VNC through an SSH server

A Windows computer or a VNC desktop that only an SSH server can reach opens in a MyXterm tab, too: no tunnel to start
first, and no port opened on your computer.

1. Save the SSH server as an SSH session.
2. Edit the RDP or VNC session. At **Connect**, type part of the SSH session's name and pick **via …**; **Direct** goes back.
3. Open the RDP or VNC session. The strip above the desktop names both: `gate.example.com › 192.0.2.10:3389`.

The address of the desktop is looked up and reached from the SSH server, so use the name or address that works there. A
desktop on the SSH server itself is `localhost`.

## Sign-in

The tab signs in to the SSH server as a tab of that SSH session does: with its key, its saved password, the agent, a one-time
code, through its jump host or proxy. If there is something to ask, or the server's host key isn't known yet, the card is in
the desktop's tab. A host key that changed stops everything.

Which program does that follows the **SSH engine** of the SSH session:

- **Built-in**: MyXterm itself, as above. This is also what Windows and the Mac App Store edition do where nothing was chosen.
- **System OpenSSH**: `ssh -W`, with the keys, the agent and `~/.ssh/config`. It can ask nothing in the tab, can't use a proxy
  set in MyXterm and, on Windows and in a portable install, no jump host.
- Nothing chosen, on macOS and Linux: first `ssh -W`; if that can't sign in or doesn't know the host key, MyXterm itself. It
  doesn't read `~/.ssh/config`, so it first asks ssh where that leads. If the user, host, port or a jump host would be another,
  it stops and says who would connect where. Choose an engine in the SSH session then.

An SSH session that asks each time who signs in can't be used for this. One from a team folder has to be opened by hand once
first, and again when the team has moved it to another place.

## What is protected

The way to the SSH server is encrypted. From there on it is what the desktop offers: RDP is encrypted by itself, VNC often
isn't. MyXterm checks the certificate of an RDP computer against the computer's own name, not the SSH server's.

A computer behind an SSH server isn't the computer of the same name reached another way: its certificate, and which folders it
may see, are asked for once more. A saved Windows password is used there only after you tick it the first time.

If either of the two sessions, or a saved session at a jump host on the way, is PROD, the tab is PROD.

## What doesn't work

- The system's Remote Desktop or VNC app still goes through a forward on this computer, with keys or the agent only.
- Together with a Remote Desktop Gateway: choose one way.
- Servers that pass an RDP connection on to another address while signing in, such as the remote login of GNOME, are refused
  with a message.
