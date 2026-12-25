# Sync: the same sessions on all your computers

**Settings › Sync** keeps saved sessions, folders, environment labels and snippets the same on your computers. It goes
through a folder that you choose and something else carries: iCloud Drive, OneDrive, Dropbox, Syncthing, a network share,
even a USB stick. There is no account and no server of ours, and it is off until you turn it on.

Not tried yet with the real cloud apps, only with ordinary folders. Not available in portable mode, and on Linux only with a
keychain (Secret Service).

## Connect

**First computer.** Press **Choose folder…** and pick a folder that your cloud app keeps. MyXterm makes a folder `MyXterm Sync`
in it. It shows a passphrase it has made for you. Save it in a password manager, then press **I have saved it. Connect**.

**Every other computer.** Choose the same folder and type the passphrase. A preview says how many items come, how many go, and
how many differ. Nothing has been written until you press **Connect**, and a backup of your settings is made first
([Backups](BACKUP.md)).

- What only one side has goes to the other side.
- What both have in two versions stays as it is and waits for you.
- If you made the same sessions on both computers by hand, **Take them as one** joins those with the same type, host, port and
  user.

MyXterm looks at the folder after its start, a few seconds after you saved something, when you come back to its window, and when
you press **Sync now**. In between it does nothing.

## What is synced, and what never is

| Synced | Stays on each computer |
|---|---|
| Sessions: name, folder, host, port, user, jump hosts, proxy address, environment, notes, look, and most options | Saved passwords, private keys, one-time codes, and which of them a session uses |
| Folders with their icon and heading | Known hosts, certificates and everything you trusted |
| Environment labels | Port forwards, start commands, proxy commands, environment variables, key files, shared RDP folders, session logs |
| Snippets | Local shells and serial sessions; settings, workspaces and tunnels |
| | What AI agents may do, and notes for them |

So a session that arrives asks for the password once, or you pick a saved one in the session editor.

## Changes that wait for you

Most changes are taken over quietly. These wait, and the status bar says **Sync: 3 to review**:

- the session would connect to another place (host, port, user, jump hosts, proxy, tunnel, address);
- it would be guarded less: it would no longer count as PROD, weak algorithms or agent forwarding would go on, encryption off;
- its name is easily taken for that of another session;
- the text of a snippet has changed;
- it was changed here and on another computer;
- very many changes came at once.

Until you decide, the session works as before, and says so in one line when you connect to it. Each row shows the old and the
new value and what this computer adds to the session, such as a saved password or port forwards. **Take theirs** takes it,
**Keep mine** keeps yours, also for the other computers. **Take 5 changes** takes the simple ones together; PROD sessions
and everything that weakens a guard always have a decision of their own.

A saved password that may go to any host is taken off a session when you accept another host for it. Pick it again in the session
editor. A tab that is open keeps the host it was opened with, also when it reconnects.

New sessions and snippets come without a question. They are marked **New** (the tooltip names the computer) until you open them once.

**Take back…** undoes the last changes that came in. Sessions that sync deleted are also under Settings › Backups › Recently
deleted.

## When you delete or change a lot

If five or more items are gone here, or many were changed, MyXterm sends nothing and asks. This also catches a sessions file that
was lost or restored from an old backup. **Bring back the last sync…** puts everything back as it was.

## The passphrase

- MyXterm always makes it: 120 random bits. It is kept in the keychain of each computer. **Show passphrase** shows it again.
- **New passphrase…** makes another one. The other computers stop syncing until you type it there.
- **Remove…** beside a computer removes its file. Without a new passphrase it writes a new one the next time, so making one is
  the first choice. What the computer already has stays on it.
- If you lose the passphrase and all your computers, nobody can open the files.

## What the folder can and can't do to you

The files are encrypted and can't be changed unnoticed. Whoever can see the folder learns that you use MyXterm, how many
computers you have, roughly how much you have saved and when you save it.

Whoever has the passphrase **and** the folder can read everything that is synced and can write a file under any computer's name.
That is why "from the file of Laptop" is what the file says and no proof, and why changes that matter wait for you. For a computer
that is lost or stolen: **Remove…** with a new passphrase, and change what was reachable from it.

Somebody who can write to the folder can put an old file back. MyXterm ignores a file that is older than one it has seen and says
so. A new computer can't know that; it shows the dates of the files instead.

## If something is wrong

| It says | What to do |
|---|---|
| The sync folder isn't here now | Connect the drive or start the cloud app. If the folder has moved, **Choose folder…** |
| The sync folder is empty, and it had files before | If you emptied it yourself: **Write my data again**. Nothing is deleted here in any case |
| Still on the old passphrase | Type the new one on that computer |
| Under another passphrase | Type the new passphrase if you changed it elsewhere. Otherwise the file isn't yours |
| Files aren't on this computer yet | The cloud app hasn't brought them. MyXterm tries again when you come back |

**Stop syncing…** ends it on this computer. Your sessions stay.
