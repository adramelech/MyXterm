# Importing sessions

Hosts > Import. MobaXterm, PuTTY, SecureCRT, Xshell, WindTerm and CSV tables have their own entries. For every other
program choose **Other programs…** and pick its file or folder: MyXterm tells by the content which program wrote it.

Nothing is saved before you have seen the summary and pressed Import. Importing the same file again adds nothing twice.
Passwords and private keys are never read from these files; the summary says how many passwords were there. Xshell's keys
and passwords have steps of their own, see below. Programs,
start commands, proxies and port forwardings of a file are not taken over; the summary names them. One exception: local and
SOCKS port forwardings of Xshell come along. They start with their session and listen on this computer only, whatever the
file says, and the summary names every one of them, session by session, before you press Import. One import brings at most
500: the sessions above that come without theirs, and the summary says how many. To have them all, cancel, copy the Sessions
folder a few times, leave some of the sub-folders in each copy, and import the copies one by one. The sub-folders on their own
would lose their names, and a session that is saved already isn't changed by a second import.

| Program | Where the file is | What comes over | What doesn't |
|---|---|---|---|
| mRemoteNG | `%APPDATA%\mRemoteNG\confCons.xml`, or File > Export to File (XML) | Folders, inherited settings; SSH (version 2), Telnet, RDP, VNC, HTTP and HTTPS; host, port, user (with domain for RDP), description; the RD gateway of an RDP entry | Rlogin, RAW and other kinds, SSH version 1, PuTTY session settings, SSH tunnels, external tools |
| Remmina | Linux: `~/.local/share/remmina` (the whole folder, or one `.remmina` file) | Groups; SSH, SFTP (as SSH), RDP, VNC; server, port, user, domain, key path; the RD gateway of an RDP entry | SSH tunnels (a tunnel on the server itself: the whole entry), shared folders, commands |
| Tabby | `config.yaml` in `%APPDATA%\tabby`, `~/.config/tabby` or `~/Library/Application Support/tabby` | SSH and Telnet profiles, groups, jump hosts, key file, agent and X11 forwarding | Serial and local profiles, defaults of groups and profiles, proxies, scripts, forwardings. With "Encrypt config file" on, nothing: turn it off in Settings > Vault |
| electerm | The JSON file made by exporting the bookmarks | Groups; SSH (with jump hosts), Telnet, RDP, VNC, serial, web | FTP, SPICE and local bookmarks, keys kept inside the file, proxies, tunnels, commands |
| Remote Desktop | A `.rdp` file, or a folder of them | Name of the file, computer, port, user and domain, full screen, RD gateway | Start programs, shared drives |
| Remote Desktop Connection Manager (RDCMan) | The `.rdg` file you open in it | The file and its groups as folders; name, computer, port, user and domain, also when a group sets them; comment; RD gateway | Start programs, shared drives, Hyper-V consoles, smart groups, logins kept in RDCMan's own settings |
| KiTTY | A registry export of `HKCU\Software\9bis.com\KiTTY`, or the portable `Sessions` folder | As PuTTY, plus KiTTY's folder | The automatic command, the password |
| SuperPuTTY | `Sessions.XML` in SuperPuTTY's settings folder | Folders; SSH, Telnet, RDP, VNC; host, port, user | Settings of the PuTTY session it names, extra arguments |
| Termius and other lists | A CSV table (see Hosts > Import > CSV table) | Columns such as `Groups`, `Label`, `Hostname/IP`, `Protocol`, `Port`, `Username` | Tags, keys kept in the table, passwords |

Not imported: Remote Desktop Manager (its export format is not published) and Royal TS (its documents are not a
published format; its JSON format is for importing into Royal TS only).

The importers were written from each program's published source code or documentation and tried with files made for
the tests, **not with files written by the programs themselves**, except
one from Remote Desktop Connection Manager 3.23 and sessions of Xshell 7 and 8. Termius publishes no list of its CSV columns.

## SSH keys from Xshell

A session of Xshell names a key in Xshell's own key folder (`SECSH\UserKeys` in its data folder), in a format that no other
program reads. After the sessions are saved, a card lists the keys they use: the name in Xshell, the name of the copy, type,
size, fingerprint, and whether the key has a passphrase. They are copied to `~/.ssh` as OpenSSH keys if you press the button:

- Xshell's own files stay as they are, and nothing in `~/.ssh` is overwritten. A key that is there already is used as it is.
- A key with a passphrase needs it once and keeps it. A key without one has none in `~/.ssh` either, and anyone who gets the
  file can sign in with it, unless you type a new passphrase for the copies (at least 5 characters). The card asks before it
  stores a key without one. Passphrases are not stored. Xshell's master password does not protect its key files.
- Opening a key with a passphrase can take a second. **Stop** (or Esc) ends the copying after the key at work: what is copied by then
  stays and its sessions use it, each copy exactly as the list showed it. The other keys are not touched and stay on the list.
- A copy gets another name if its own is taken, has letters like ü or a space (`Work key` becomes `Work-key`), or starts with
  `id`, which SSH tools use for every server (`id_rsa` becomes `xshell-id_rsa`).
- MyXterm finds the key folder beside the sessions, but only where it is yours: not in the root of a drive, nor in or above a
  folder that belongs to someone else or that others can write to, nor on a drive that keeps no owners (FAT, exFAT). The card
  says where it stopped; choose the folder yourself then. On a second Windows drive that is the rule, because every user of the
  computer can write there by default. The card warns if others may be able to change the folder you chose or a key in it.
- Import one data folder of Xshell at a time. With several at once (versions 7 and 8) no key is offered, because each has its
  own keys under the same names. If the sessions are saved already, delete them first, or they are there twice.
- Only sessions without a sign-in of their own or of their folder get a key, also those that an earlier import saved. PROD
  sessions are left as they are. Importing the same file or folder again brings the card back.
- [Sync](SYNC.md) carries neither the keys nor which key file a session uses: on another computer, choose a key file in the
  session.
- A passphrase that Xshell saved with the session isn't read, nor is a sign-in by an authentication profile of Xshell. The card
  and the summary say so.
- Ed25519 and RSA keys work. RSA keys below 2048 bits are copied with a warning. The format was worked out from made-up keys
  beside Xshell's own OpenSSH exports of them.

## Passwords from Xshell

After the sessions (and keys), MyXterm asks for Xshell's master password. Skip it, and no password is read.

- Each password goes only to the session whose file holds it, for that server and user, into your system's password store.
  Each server gets a login of its own, and MyXterm asks before it sends one there for the first time. PROD sessions, and
  others that lead to the machine of one, get theirs only after a tick.
- Not imported: passwords that Xshell saved without a master password (set one in Xshell first), those of Telnet sessions, of
  sessions with a proxy or jump host, of sessions that don't sign in with a password or use an authentication profile of
  Xshell, and those without a user name. The summary or the card names the sessions.
- Only sessions without a login of their own (a key or a certificate is one, too) or a sign-in of their folder get a password,
  also those that an earlier import saved. The card names both: the earlier ones, and those that get none.
- The card doesn't come up behind another one or a question; MyXterm says so then. Importing the same file or folder again
  brings it back.
- The card warns if others may be able to change the session files: they could put another server beside a password.
- The master password is not stored. Xshell's session files keep their copies of the passwords, weakly protected: delete the
  files when you don't need them any more.

## A plain list of hosts

**Add many sessions…** (in the command box) and **Add many sessions here…** (right-click a folder) make sessions from a list you
type or paste. The parts are separated by spaces, line breaks, commas or semicolons:

| Written | Makes |
|---|---|
| `core1` | one session |
| `admin@core2:2222` | a session with that user and port |
| `10.0.0.1-20`, `10.0.0.250-10.0.1.5` | one session for each address |
| `10.0.0.0/28` | the 14 addresses hosts can have there |
| `sw-[01-24].example.org`, `r[1,3,7-9]` | numbered names; a leading zero stays |
| `edge-[1-3]=192.0.2.[1-3]` | the name before the `=`, the address after it |

Every session is shown before you press **Add**, and parts that can't be read are named. A session that is saved already (same
type, host, user and port) isn't made twice. One list makes at most 500 sessions.

With a session selected in the tree, **Settings and sign-in of “…”** gives the new ones its settings, its saved sign-in, its
jump host and its environment. Its notes, port forwards and shared folders stay with it. A user written in the list never signs
in with that session's saved password.
