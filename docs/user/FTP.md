# FTP and FTPS

MyXterm opens an FTP or FTPS server in a tab of its own: your computer on the left, the server on the right, the same
two panels, keys and transfer list as the Commander has over SFTP. There is no terminal and no SSH in it. If the
server offers SFTP, use an SSH session instead: it checks and replaces files more safely.

## Create a session

New session > **FTP**: host, user name, port (21 if left empty) and, if you like, the folder to start in.

- **FTPS (encrypted)** is the default: explicit TLS on the usual FTP port. If the server doesn't offer it, MyXterm stops.
  It never goes on without encryption by itself.
- **FTP (unencrypted)** sends the login name, the password and every file in clear text. You have to choose it for the
  session. MyXterm asks before the first connection of that session on this computer, and before every connection to a
  PROD host. The header, the row in the session tree and every question name it as unencrypted.
- **Anonymous** signs in without an account.

## Signing in

The tab asks for the password on the server's side. It is sent only after the certificate was checked. **Remember**
puts it into your system's keychain after a successful sign-in; for plain FTP you also have to tick that it may be sent
unencrypted. No password is ever written to the sessions file. A saved password with "Confirm before use", or an imported
one that no server has accepted yet, is sent only after you agree on a card, at every connection.

**Untrusted certificate**: the card shows whose it is, how long it is valid and its SHA-256. Compare that with what the
server's administrator sees before you trust it. It is remembered for exactly this host and port. If the server later
presents another one, MyXterm stops and shows both. **Replace certificate…** on that card trusts the new one after a
second step (for PROD it asks for the end of the new fingerprint). Compare the SHA-256 with the server's administrator
first: it can be a renewed certificate, or someone between you and the server. If it happens in the middle of a
connection, the connection ends: connect again to see the card with the button.

## SSH accounts for files only

Some SSH servers have accounts that may only transfer files: they answer a terminal with a line like "This service allows
sftp connections only." and hang up. Make a normal **SSH** session for them and set **Open as** to **Files only** in the
session editor. Opening it shows the same two panels, over SFTP (single files over SCP where the server has no SFTP), and the
server is never asked for a terminal.

- In a terminal tab of such an account MyXterm's own SSH engine says that it seems to have no terminal and shows **Open files**.
  The button signs in once more and opens the files; nothing opens by itself. The system's OpenSSH shows no such line.
- For once, without changing the session: right-click it > **Open files only**, or the command of that name in the command
  palette. This signs in on a connection of its own, also when the session's terminal is open.
- The host's key, the password, one-time codes, jump hosts and the proxy are asked for and checked as for a terminal, in the
  right-hand panel. On PROD, Reconnect and closing the tab ask as they do there.
- Nothing but the file transfer runs on the server, so a copy over SFTP is checked by its size, not by a checksum (the transfer
  list says so), and a download that was cut off starts again from the beginning.
- If you edit the session so that it leads to another host, a tab that is still open stays at the old one. Opening the session
  makes a new tab.
- The session's startup command, forwarded ports, agent and X11 forwarding aren't used in such a tab.
- With the system's OpenSSH on Windows this isn't possible; use the built-in engine there (it is the default).

## What is different from SFTP

- **One connection.** While a transfer runs, opening a folder waits for it; the panel says so.
- **Uploads** go to a temporary name first, are checked, and are then renamed. How safe that last step is depends on
  the server. Most servers offer no checksum, so only the size is compared; the transfer list says what was checked.
- **Servers without rename** (some network devices): MyXterm asks before it writes a file directly under its real name,
  because an interrupted upload then leaves a damaged file. Such a transfer is marked "written in place, not atomic".
- **Newer only** is off when the server gives no exact file times.
- **A lost connection** fails the running transfers. MyXterm signs in once more by itself for your next action, but
  never on a PROD host and never with a password that asks before each use: there you press Reconnect.
- **Links to folders.** Many FTP servers report a link to a folder as a folder, and FTP has no way to ask. If you delete
  a folder that contains such a link, the files behind the link are deleted too; moving the folder moves them. The card
  says so before you agree. When in doubt, delete over SSH.
- **Entries that can't be shown** (names that aren't UTF-8, lines MyXterm can't read, more than 100,000 in a folder) are
  counted below the list and in the result of a folder copy. If a listing isn't complete, MyXterm asks the server about
  the file itself before an upload, and stops if it can't tell whether the name is taken.
- **On PROD** a folder is deleted alone, not together with other marked items.
- Closing the tab ends its transfers, so it asks first when there are any, and always while a PROD host is connected.

## Not in this version

Implicit FTPS (port 990), active mode, resuming a broken transfer, client certificates, `ftp://` addresses in the
connection box, FTP sites from other programs, and editing or previewing a server's file directly. International host
names are typed in their `xn--` form.

## What was tested

The part that copies, replaces, renames and deletes was run on 2026-12-25 against vsftpd 3.0.5 and ProFTPD 1.3.8c (FTPS) and
vsftpd without encryption: `docs/testing/FTP_WRITE_LAB_2026-12-25.md`. The app itself was tried with both servers on
Windows 11: upload, download, and the answers for a file that exists; with vsftpd also rename, move and delete. Not verified
yet: other servers (IIS, FileZilla Server, network equipment). Keep a copy of anything you replace.

If the connection is lost during an upload, a file named `.name.myxterm-….part` can stay on the server; the message names
it. Some servers (vsftpd, unless it is set up otherwise)
don't list names that start with a dot: such files are not shown, a folder that looks empty may not be, and copying a
folder leaves them behind. The summary of a copied folder says when that may have happened.
