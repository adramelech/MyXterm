# Tailscale devices

If this computer is in a Tailscale network, open the command palette and choose **Tailscale devices…**. MyXterm lists the
devices as this computer's own Tailscale sees them: name, address, system, online or offline, owner or tags.

- **Connect with SSH** opens a tab. Nothing is saved.
- **Save as a session…** opens the session editor with the name and address filled in; for a Windows computer as Remote
  Desktop.
- **Open the session** appears for a device that you have saved as an SSH session already. It opens that session, with its user,
  key and environment.

MyXterm runs `tailscale status --json` when you open the list or press Refresh. It talks to no Tailscale service itself, needs
no key and changes nothing in your network. Tailscale must be installed, on and signed in.

The host key is checked as for every other SSH session. Tried on macOS; not verified on Windows and Linux.
