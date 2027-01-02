# First steps

These pages are inside MyXterm and need no network. Type into the box above the list to search all of them.

## Connect to a host

- **Once:** press **Connect** at the top, or type `user@host` into the search box (⌘K / Ctrl+Shift+K) and press Enter.
- **Again and again:** press **New session**, fill in the host and save. The session is then in the list on the left;
  a double-click opens it in a tab of its own.
- **You come from another program:** Hosts > **Import** reads the sessions of MobaXterm, PuTTY and others. See
  [Importing sessions](IMPORT.md).

The first time you meet a server, MyXterm shows its key and asks. If that key is a different one later, it stops and
tells you: [SSH host keys](HOST_KEYS.md).

## Work in a tab

- PowerShell on Windows computers: [PowerShell on another Windows computer](WINDOWS_POWERSHELL.md).
- Equipment that speaks only Telnet behind a jump server: [Telnet through an SSH server](TELNET_THROUGH_SSH.md).
- Windows computers and VNC desktops behind an SSH server: [RDP and VNC through an SSH server](DESKTOP_THROUGH_SSH.md).
- Old Unix systems that offer nothing but [rlogin or rsh](RLOGIN_RSH.md).
- The search box (⌘K / Ctrl+Shift+K) finds every command, open tab and saved session. You don't need to know where a
  command is in the menus.
- Right-click a terminal for copy, paste, splitting and more. The [keyboard shortcuts](KEYBOARD_SHORTCUTS.md) can all
  be changed.
- Pasted something a moment ago and need it again: **Paste history…** in the search box. It keeps the last 50 texts
  until you quit, never on disk. What you paste at a password prompt is not kept, nor anything the terminal didn't show.
  In a local shell on Windows, Ctrl+V is the shell's own paste and isn't in the list; Ctrl+Shift+V is.
- Several commands at once: [write them first, then send them](SEVERAL_LINES.md).
- Drag a tab out of the window and it gets a window of its own; drag it back when you like. Nothing reconnects. In a
  maximized window drop it on **New window** at the right end of the tabs.
- Several tabs at once: [tiles](TILES.md) put them side by side, and make tabs of them again.
- Links such as `ssh://web.example` in a browser [can open MyXterm](OPEN_LINKS.md).
- Files of an SSH host: the Files panel at the right side of its tab. Drag files in, or
  [paste them into the terminal](PASTE_FILES.md).
- A coloured strip above a terminal says which host it is. Mark a session as PROD when you edit it, and MyXterm asks
  before risky steps there.

## Where things are kept

Everything stays on this computer: [where MyXterm keeps your files](DATA_LOCATIONS.md) and [backups](BACKUP.md).
Passwords are only saved if you say so, in your system's keychain. They are never in MyXterm's own files.

## Something doesn't work

[Connection details](CONNECTION_DETAILS.md) show at which step a connection failed. If that doesn't help, please write to
us: [report a problem](https://github.com/adramelech/MyXterm/issues) or
[ask a question](https://github.com/adramelech/MyXterm/discussions).
