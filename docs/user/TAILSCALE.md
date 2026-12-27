# Tailscale devices

If this computer is in a Tailscale network, open the command palette and choose **Tailscale devices…**. MyXterm lists the
devices as this computer's own Tailscale sees them: name, the name or address a session will use, system, online or
offline, owner or tags. The tooltip of a row also has the device's Tailscale address.

A device that another person shares with you has its whole name in the list and says **shared by another person**, with its
owner.

- **Connect with SSH** opens a tab. No session is saved.
- **Save as a session…** opens the session editor with the name and address filled in; for a Windows computer as Remote
  Desktop.
- **Open the session** appears for a device that you have saved as an SSH session already. It opens that session, with its user,
  key and environment. The row shows the environment also when only a session of another kind (Remote Desktop, for example)
  is saved; a session marked as production comes before the others.

MyXterm runs `tailscale status --json` when you open the list or press Refresh. It talks to no Tailscale service itself, needs
no key and changes nothing in your network. Tailscale must be installed, on and signed in.

The host key is checked as for every other SSH session. The page was tried by hand on Linux with
the saved answer of a Mac's Tailscale. Not yet tried by hand on macOS and Windows, nor connecting by a `.ts.net` name.
