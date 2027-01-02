# Where MyXterm keeps your files

MyXterm never writes a password to a file. Everything else lives in one folder per user, or, in portable mode, in a
`data` folder next to the program (on macOS: a `MyXterm Data` folder next to `MyXterm.app`). The About page and Settings › Security show which applies and the exact path;
`myxterm --paths` prints it.

**Help > Where is my data?** lists every file and folder with its real place on this computer, its size, and a button that
shows it in the file manager. The page reads names and sizes only and connects to nothing.

## Installed (the .msi, Microsoft Store, .deb, .rpm, AppImage, .dmg, and the macOS .zip)

| What | macOS | Windows | Linux |
|---|---|---|---|
| Settings, changed keyboard shortcuts, saved sessions, tunnels, credential list, workspaces, window size and position (`settings.toml`, `keys.toml`, `sessions.toml`, `removed-sessions.toml` with the sessions deleted in the last 30 days, `tunnels.toml`, `credentials.toml`, `workspaces.toml`, `window.toml`, `last-connections.toml` with when each saved session was last used and how it went (no addresses, no user names), `snippets.toml`, `runbooks.toml`, `environments.toml`, `one-time-codes.toml` with names only, `virtual-hosts.toml` with the Proxmox servers you added (addresses and token IDs, no secret) and `virtual-host-tokens.toml` with their names only, `app-lock.txt` with whether MyXterm is locked, `last-session.toml` only while "Restore last session on start" is on, and `ftp-plain-consent.toml` once you agreed to an unencrypted FTP or S3 (http) connection) | `~/Library/Application Support/MyXterm` | `%APPDATA%\MyXterm` | `$XDG_CONFIG_HOME/myxterm` (`~/.config/myxterm`) |
| Folders you agreed to share with a remote desktop (`rdp_folders.txt`) | `~/Library/Application Support/MyXterm` | `%APPDATA%\MyXterm` | `$XDG_CONFIG_HOME/myxterm` (`~/.config/myxterm`) |
| Who saw this screen while you [shared](SCREEN_SHARING.md) it, and when (`screen-sharing.txt`; in no backup and no report) | `~/Library/Application Support/MyXterm` | `%APPDATA%\MyXterm` | `$XDG_CONFIG_HOME/myxterm` (`~/.config/myxterm`) |
| The commands typed in the [Unix shell](UNIX_SHELL.md), except lines that begin with a space (`unix-shell-history`) | not there | `%APPDATA%\MyXterm` | not there |
| The pictures of your own icons (folder `icons`; the × in the list of icons removes one) | in the folder above | in the folder above | in the folder above |
| [Backups](BACKUP.md) of the settings files (never passwords) | `history` in the folder above | `history` in the folder above | `history` in the folder above |
| What this computer knows about its [sync](SYNC.md) folder, only while sync is on: host names, user names and snippets as last seen, never the passphrase or the key (`sync-state.json`, `sync.lock`) | `~/Library/Application Support/MyXterm` | `%APPDATA%\MyXterm` | `$XDG_CONFIG_HOME/myxterm` (`~/.config/myxterm`) |
| What this computer knows about its [teams](TEAM_FOLDERS.md), only while you are in one: hosts and names of people as last seen, never a key (`teams.json`, `teams.lock`) | `~/Library/Application Support/MyXterm` | `%APPDATA%\MyXterm` | `$XDG_CONFIG_HOME/myxterm` (`~/.config/myxterm`) |
| Session logs (default folder) | `…/MyXterm/logs` | `%APPDATA%\MyXterm\logs` | `~/.config/myxterm/logs` |
| [Recordings](RECORDINGS.md) of terminals, only those you made or imported; not encrypted | `…/MyXterm/logs/recordings` | `%APPDATA%\MyXterm\logs\recordings` | `~/.config/myxterm/logs/recordings` |
| Temporary files (RDP launch files; files copied in an RDP tab, in `rdp-clipboard`; in the Microsoft Store version a copy of the X server's program, in `xserver-program`) | `~/Library/Caches/MyXterm` | `%LOCALAPPDATA%\MyXterm` | `$XDG_CACHE_HOME/myxterm` (`~/.cache/myxterm`) |
| Known SSH hosts | `~/.ssh/known_hosts` | `%USERPROFILE%\.ssh\known_hosts` | `~/.ssh/known_hosts` |
| Saved passwords | macOS Keychain | Windows Credential Manager | Secret Service (GNOME Keyring, KWallet, KeePassXC) |

Beside some of these files there is one ending in `.bak`, the version before the last change, and one ending in `.lock`, which
is empty and keeps two windows of MyXterm from writing at once.

Files you copy in an RDP tab and paste on this computer are first downloaded into `rdp-clipboard` in the
temporary folder. They stay there while MyXterm runs (so a paste in Finder or Explorer can still find them) and
are deleted when MyXterm quits, or at its next start if it did not quit cleanly. Paste them somewhere else to keep them.

Uninstalling never removes these. To remove your settings as well, delete the first and third folders and the
`org.myxterm.MyXterm` entries in your keychain after uninstalling.

## Microsoft Store (Windows)

The Store version uses exactly the Windows folders in the table above: the real `%APPDATA%\MyXterm` and
`%LOCALAPPDATA%\MyXterm`, the same ones as the .msi and an unpacked zip without the portable marker. So:

- Switching between the Store version and the .msi keeps your sessions and settings; both see the same files.
- **Uninstalling the Store version keeps your data**, like the .msi. Remove it by hand as described above if you want to.
- Store apps normally write into a private copy (`%LOCALAPPDATA%\Packages\<package>\LocalCache\Roaming\…`) that
  Windows deletes on uninstall. MyXterm's package excludes exactly its two folders, `%APPDATA%\MyXterm` and
  `%LOCALAPPDATA%\MyXterm`, from that redirection (ADR-0012), so nothing of MyXterm's is kept there. This uses a
  Windows 11 feature, so the Store version needs Windows 11; on Windows 10 use the .msi or zip. The release workflow checks this on every build: a test file written by the installed
  package appears in the real folders, not in `LocalCache`, and stays after uninstall.
- Saved passwords: Windows Credential Manager, as for every Windows build (`org.myxterm.MyXterm/…` entries).
  Uninstalling keeps them too.
- What you do in a MyXterm terminal (files in your profile, `HKCU` registry settings, tools you install) goes to the
  real places, as in any other terminal. The release workflow checks this too: a file in `%APPDATA%` and an `HKCU` key
  written by a program the installed package starts are in the real folder and registry, and stay after uninstall.
- Portable mode does not exist in the Store version: a `MyXterm.portable` file is ignored.
- `myxterm --paths` in a terminal prints the folders and `package: <the Store package name>`.

## Offline mode

**Settings > Security > Offline mode** is for computers without internet, or where nothing may leave by itself. While it is
on, the status bar says **OFFLINE** and MyXterm connects to nothing you didn't open:

- no update check or download, by timer or with **Check now**;
- its own web links (help, About, release notes) copy the address instead of starting the browser.

Sessions, tunnels, web sessions and file transfers you open work as always, and so do links you click in a terminal. When
you connect to a server with a certificate, Windows and macOS may ask the certificate's issuer whether it is still valid;
that is the system's own check, and offline mode doesn't change it.

## Portable (the Windows .zip and the Linux .tar.gz)

These archives contain a file named `MyXterm.portable` next to the program. While it is there, MyXterm keeps
everything in `data` beside it and writes nothing to the computer's user profile:

```
MyXterm\
  myxterm.exe            (myxterm on Linux)
  MyXterm.portable       the switch; its contents don't matter
  data\
    config\              settings.toml, sessions.toml, tunnels.toml, credentials.toml, workspaces.toml, window.toml
    config\history\      backups of these files
    logs\                session logs (default folder)
    cache\               temporary RDP launch files
    ssh\known_hosts      hosts trusted by MyXterm's own SSH engine
```

- Copy the whole folder to a USB stick or another PC and your sessions, settings, logs and trusted hosts come along.
- **Saved passwords stay on the PC they were saved on**: they are in that PC's keychain, never in `data`. On another PC
  the sessions are there and ask for their password (or use a password manager source such as KeePassXC). The opt-in
  encrypted vault file, planned, will make passwords portable.
- A portable copy trusts only its own `data\ssh\known_hosts`, never the PC's `~/.ssh/known_hosts`. Sessions that use the
  system OpenSSH client still use OpenSSH's own files.
- If `data` can't be written (a write-protected stick, a read-only folder), MyXterm says so in a banner and the status
  bar shows **PORTABLE · READ-ONLY**: it shows what is in `data` but saves nothing, and never falls back to the profile.
- To switch a portable copy to the normal per-user folder, delete `MyXterm.portable`. To move your data between the
  two, copy the contents of `data\config` to or from the installed settings folder above.
- A log folder you type yourself in Settings › Logging is used as typed, even in portable mode.
- Windows may still note that a program ran (Explorer's recent-programs lists, Prefetch); no program can prevent that.
  MyXterm itself writes nothing to the registry. (That is why system notifications are off in portable mode, see
  [Alerts](ALERTS.md).)

### Installed with Scoop (Windows)

`scoop install myxterm/myxterm-rc` (bucket: <https://github.com/adramelech/scoop-bucket>) unpacks the same portable
.zip, marker included, so it is a portable copy and everything above applies. Scoop keeps the program and the data
apart:

```
%USERPROFILE%\scoop\
  apps\myxterm-rc\
    0.1.0-rc.5\           the program (one folder per installed version)
      myxterm.exe
      MyXterm.portable
      data\               a link to persist\myxterm-rc\data
    current\              a link to the version in use
  persist\myxterm-rc\
    data\                 config\, logs\, cache\, ssh\known_hosts: your data, kept across updates
```

- Back up or copy `%USERPROFILE%\scoop\persist\myxterm-rc\data`. With a custom Scoop folder (`%SCOOP%`) or a global
  install (`scoop install -g`, `%ProgramData%\scoop`) it is under that folder instead.
- `scoop update myxterm-rc` installs a new version and links the same `data` into it. A Scoop copy never replaces its
  own files: its update check only says that a new version is out and shows this command (see
  `docs/architecture/UPDATE_SYSTEM.md`).
- `scoop uninstall myxterm-rc` removes the program and keeps `persist\myxterm-rc\data`;
  `scoop uninstall --purge myxterm-rc` removes the data too. Saved passwords are in Windows Credential Manager either
  way (entries starting with `org.myxterm.MyXterm/`).
- Release candidates are not code-signed yet; Scoop checks the download against the SHA-256 published with the
  release.

## Portable on macOS

No macOS download ships the switch, so you make it yourself. On a Mac the program is inside `MyXterm.app`, and a
signed app must not be changed: a file added inside it breaks its signature and macOS may refuse to open it. So the
switch and the data are **next to** the app, never inside it:

```
MyXterm Portable/            any folder of your own, on the Mac or on a stick
  MyXterm.app
  MyXterm.portable           the switch: an empty file with exactly this name
  MyXterm Data/              made by MyXterm at first start
    config/  logs/  cache/  ssh/known_hosts
```

1. Make a folder of your own (not Applications and not Downloads themselves; a folder inside them is fine).
2. In Finder, drag `MyXterm.app` into it. Dragging the app itself matters, see "temporary place" below.
3. Create the switch in that folder: in Terminal, `touch "/path/to/MyXterm Portable/MyXterm.portable"`.
4. Open MyXterm. The status bar shows **PORTABLE**, and About, Settings › Security and
   `MyXterm.app/Contents/MacOS/MyXterm --paths` show the `MyXterm Data` folder.

Everything in the Windows and Linux section above applies (saved passwords stay in this Mac's Keychain; a portable
copy trusts only its own `MyXterm Data/ssh/known_hosts`; a folder that can't be written gives **PORTABLE · READ-ONLY**;
delete `MyXterm.portable` to go back to `~/Library/Application Support/MyXterm`). What is different on a Mac:

- **A `MyXterm.portable` file inside the app is ignored** (`MyXterm.app/Contents/MacOS/`, where versions up to
  0.1.0-rc.5 looked for it). MyXterm says so in a banner and uses the normal per-user folders. Delete that file: it
  is what breaks the app's signature.
- **Applications and Downloads are never portable.** A copy directly in `/Applications`, `~/Applications` or
  `~/Downloads` ignores a `MyXterm.portable` file beside it and says so. Applications is where the `.dmg` and the
  Homebrew cask install, and other programs put files into these folders (a browser can save a file with that name
  into Downloads); a file there must not switch an installed copy over to data someone else prepared.
- **Opened from a temporary place (App Translocation).** macOS runs a freshly downloaded app from a hidden read-only
  copy until you move the app itself with Finder. From there MyXterm can't see what is next to the real app, so
  portable mode can't work: it uses the normal per-user folders and About, Settings › Security and `--paths` say why.
  Quit, drag `MyXterm.app` to another folder in Finder, and open it from there.
- **Still inside the `.dmg`, or on a write-protected stick**, with the switch beside the app: portable and read-only,
  with the banner, as on the other systems.
- An update replaces `MyXterm.app` only; `MyXterm.portable` and `MyXterm Data` stay.

The signed and notarized `MyXterm.app` of 0.1.5 was started in portable mode on a real Mac. Not checked yet: on a USB stick,
and from the mounted `.dmg`. The rules above are covered by unit tests.
