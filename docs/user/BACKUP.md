# Backups, and sessions as a table

MyXterm keeps copies of your settings on your own computer, so that a wrong import, a deleted folder or a damaged file
can be undone. Nothing is sent anywhere. The list is in **Settings › Backups**.

## What is in a backup

| In it | Never in it |
|---|---|
| Saved sessions and folders, tunnels, snippets, [runbooks](RUNBOOKS.md), workspaces and templates, environment labels, changed shortcuts, settings | Passwords, passphrases, private keys, one-time code keys (they are in your system's keychain) |
| | The list of saved credentials, known host keys, certificate pins, and what AI agents may do |
| | The pictures of your own icons (the folder `icons` beside your settings: copy it yourself) |

Known host keys and agent permissions are left out on purpose: an old copy could undo a decision about security. For the
same reason a restore never turns AI agents on or off, and leaves out the [root password](BECOME_ROOT.md) chosen in a session:
choose it again after the restore.

## When a backup is made

- Shortly after MyXterm starts, and after changes at most every 30 minutes.
- Before an import of sessions or environment labels, before a restore, and once a day before [sync](SYNC.md) changes something.
- When you press **Back up now**.

If nothing has changed since the newest backup, no new one is made. The newest 20 stay, and one a day for 30 more days;
this counts for all of them, also for those you made yourself. **Export backup…** makes a file that stays until you
delete it.

The files are in the folder `history` beside your settings ([where that is](DATA_LOCATIONS.md)). Each is checked when it
is written, and has a checksum. A damaged one is counted under the list and can't be restored.

Demo mode and a portable copy on a write-protected stick keep no backups.

## Restore

1. Press **Restore…** on a backup. A card says what is in it and asks. Cancel changes nothing.
2. The restore waits until MyXterm starts next. **Restart now** does that at once; if sessions are connected, it asks first,
   as Quit does. **Cancel restore** takes it back.
3. At the start, before any settings are read, the files in the backup replace yours. What the backup doesn't have stays.
   The state before the restore is in the list as "Before a restore". If a file was damaged, its copy is in
   `history/before-restore-…` instead.

A restore needs to be the only MyXterm that runs. If another one is open, nothing is replaced, a message says so, and the
restore still waits. MyXterm 0.1.5 and older can't be noticed this way: close them yourself.

**When the saved sessions can't be read or their file is gone**, a bar at the top offers the newest backup that has
sessions.

## Export and restore from a file

**Export backup…** writes the present state to one `.json` file, for example to move to another computer. It has no
passwords in it, but anyone who has the file can read host names, user names, notes and snippets. **Restore from a file…**
works like a restore from the list, except that it forgets which sessions may use the [login of their folder](FOLDER_SIGN_IN.md):
MyXterm asks again. Do it only with a file you trust: a backup can hold commands and programs that MyXterm
runs, for example an editor or a snippet.

Backups with passwords and encrypted backups are not available yet. To keep several computers the same, use
[sync](SYNC.md).

## Sessions as a table (CSV)

**Hosts › Import › CSV table…** (or **Import from a CSV table…** in the command box) reads a list from a spreadsheet or a
script. **Save a template…** on its first card gives you a file with one example line.

The first line names the columns, in any order. Only `host` is needed.

| Column | What it is |
|---|---|
| `name` | The session's name. Empty: the host. |
| `folder` | `DC-East/Firewalls` is the folder Firewalls inside DC-East. |
| `type` | `ssh`, `mosh`, `telnet`, `rdp` or `vnc`. Empty: ssh. |
| `host` | Host name or IP address. |
| `port` | Empty: the usual one of the type. |
| `user` | The user who signs in. |
| `jump` | Jump host, `user@host:port`; several with commas between them. ssh only. |
| `key` | Path of the private key file. |
| `environment` | `prod`, `staging`, `lab`, or another word of at most 5 characters. |
| `notes` | Free text. |

- Comma, semicolon or tab between the columns; Excel's own CSV works.
- Before anything is saved, a card says how many sessions are new, how many you have already, and which lines were left
  out and why.
- A password column is not read. Add passwords as credentials.

**Export sessions as CSV…** (same menu, and the command box) writes your sessions with these columns. There are no
passwords in it. Local shells, serial ports, web pages, FTP and S3 don't fit in a
table and are left out; the message says how many.
A table holds less than MyXterm does (no colours, logs or tunnels): to keep everything, use a backup.

## Recently deleted sessions

Right after a deletion, **Undo** brings everything back. Later, open **Settings > Backups > Recently deleted**, or type
"deleted" in the command box. Each deletion of the last 30 days is one row; **Restore** brings its sessions back with their
folders, order, icons and favourites. A session you have now is never replaced.

- The list holds up to 100 deletions and 2,000 sessions; the newest deletion always stays.
- It has no passwords or keys. Those stay in the keychain when a session is deleted, so a restored session finds its
  password again.
- **Forget all…** empties the list. Backups that hold the sessions stay.
- Tunnels, snippets, workspaces and empty folders are not listed; a backup has them.
