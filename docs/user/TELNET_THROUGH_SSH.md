# Telnet through an SSH server

Old switches and console servers often speak Telnet only and stand behind a jump server. MyXterm can go through that
server for you: no tunnel to set up first, and no port opened on your computer.

1. Save the jump server as an SSH session, open it once and check its host key.
2. Edit the Telnet session. At **Connect**, type part of the SSH session's name and pick **via …**; **Direct** goes back.
3. Open the Telnet session. The strip above the terminal says **via** and the name of the SSH session.

The address of the device is looked up and reached from the SSH server, so use the name or address that works there.

## What is protected

The way to the SSH server is encrypted. From there to the device it is still Telnet: everybody on that part of the network
can read it, passwords included. The strip goes on saying **TELNET**.

## Sign-in

This way signs in to the SSH server with a key only: from the SSH agent, or the key file of that session. It never asks for
a password. It uses the system's OpenSSH client.

It never connects around the SSH server. If that session is deleted, uses a proxy, or asks each time who signs in, the
Telnet session says so and stays closed. On Windows and in a portable install, an SSH session that itself uses a jump host
can't be picked yet.

If either of the two sessions is PROD, the tab is PROD. MyXterm 0.1.5 and older don't know this way: with the same session
they connect directly.
