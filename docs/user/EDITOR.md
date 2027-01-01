# Edit a file in a tab

For a quick change to a configuration file or a script on a server, without another program.

1. Select the file in **Files** of an SSH tab, or on either side of the Commander.
2. Press **F4**. (Or right-click the file in Files and choose **Edit in a tab**.)
3. Change the text.
4. Press ⌘S (macOS) or Ctrl+S (Windows, Linux), or the **Save** button.

The strip above the text always names the host and the file.

**F3** shows the file without changing it: text in the same view, read-only; pictures, tables, JSON and Markdown in a view of their own.

A Markdown file (`.md`) is shown as formatted text: headings, lists, tables, code. **As it is** shows the file itself. The file may come from
somebody else, so nothing in it is loaded or opened: a link has its address in brackets behind it, a picture is its description and its
address, HTML is shown as it is written. A click selects a part, Copy copies it. Files over 1 MiB are shown as they are.

## Your own editor instead

Settings > Files > **F4 opens files in** has **A tab** and **My editor**. With **My editor**, F4 opens a private copy in the program under
**Edit with**, and MyXterm offers to upload it when you save it. In the Commander the offer is in Files of the SSH tab that the
Commander belongs to. A Commander without an SSH tab (**Files only**) always uses MyXterm's editor, **Files as root** always yours.
A file of this computer opens in your editor directly, without a copy.

## What happens when you save

- MyXterm writes a new file beside the old one, checks it, and puts it in place in one step.
- The new file gets the old one's rights, and its access list (ACL), extended attributes and SELinux label where the server lets
  MyXterm copy them. What can't be kept is named before anything is written, also when the file has other names (hard links), which
  would keep the old text.
- Where that matters, where the folder takes no new file, and where the server can't replace a file in one step, there is also
  **Write into the same file**. It keeps everything the file has. If it is interrupted, the file is part old, part new.
- If somebody changed, removed or replaced the file since you opened it, MyXterm asks before it writes. Esc keeps your text and
  writes nothing. What is written after your answer is the text as it was when you saved.
- On a PROD host, and when the file would become empty, saving only asks: the **Save** button in that question saves (Tab, then
  Enter, on the keyboard). The save key a second time doesn't.
- If saving fails, the tab says why and your text stays. When the connection has ended, reconnect the SSH tab and save again. MyXterm
  uses the new connection by itself only if it has the same address, the same host key and the same way there (jump host, proxy).
  Otherwise it asks and names both.
- If the connection ended in the middle of a save, MyXterm says what may be on the server and looks at the file as soon as it is
  connected again. If the old file was left under another name, it offers to put it back.

A dot before the file's name in the tab, and **not saved** above the text, mean that your changes aren't in the file yet.

## Where your text is

- The text of a file on a server is only in the memory of MyXterm. No copy of it is written to this computer's disk, unless you turn on
  drafts (below).
- So **a crash or a power cut loses what you didn't save**. Closing the tab, the window or MyXterm with unsaved changes asks
  first, and so does restarting it, also for an update. Logging out of macOS or Windows waits for that answer, on Linux it doesn't.
- The file keeps its encoding and its line ends, also when they are mixed. Every byte you don't touch stays as it was.
- If a file is in an old encoding, choose the right one with the button that names the encoding (**UTF-8**, **windows-1252** …). If you
  type a character that the encoding doesn't have, MyXterm says so and offers UTF-8. If the encoding was only a guess, choose it first.
- A UTF-8 file with a few wrong bytes opens read-only and says where the first one is. You can edit it as it is, and those bytes stay,
  or read it in another encoding.

## Drafts of unsaved text

Off at first. **Settings > Files > Keep drafts of unsaved text** has **Never**, **Not from PROD** and **Always**.

- With drafts on, MyXterm keeps what you typed and didn't save on this computer, a few seconds after you type. After a crash or a power
  cut a bar says so at the next start. Open the same file again and choose **Put the text in**: the text is in the tab then, and in the
  file only when you save. If the file has changed since, the card says that.
- Drafts are encrypted. The key is in the system's keychain; without a keychain, and in portable mode, there are no drafts. Only
  your account on this computer can open their folder (on Windows, administrators too).
- They stay on this computer: the folder doesn't roam with a Windows profile and isn't part of sync, teams or MyXterm's backups. The
  choice counts for one computer. If your settings come along to another one, there are no drafts there until you choose it there.
- A draft is deleted when you save the file, undo your changes, close the tab or quit MyXterm, and after 7 days in any case.
- **Deleted means removed, not erased.** The disk may keep the encrypted blocks for a while, and a backup of the whole computer (Time
  Machine, File History) may have a copy. Whoever has such a copy and can also open your keychain can read it until the key is gone.
- **Never** deletes the drafts and the key. While texts from last time are listed it refuses: copy or delete them, or press **Delete all
  and switch off** twice. If another MyXterm is running with drafts of its own, those and the key stay until it ends.
- Files opened as root get none. **Not from PROD** keeps drafts of this computer's files and of servers that have an environment which
  isn't production; a server without an environment may be one, so it needs **Always**. A file that looks like a secret (a key,
  `.env`, `shadow`, a password's hash or a token in the text) gets none. **no draft** above the text says why; for a secret, press it
  if you want one for this tab.
- A password inside an ordinary configuration file isn't recognised. Its draft is encrypted like the others.
- A draft is only offered for the same path on the same server: same account and address, same jump hosts, same host keys on the way. The
  card says where it was typed. Settings lists all that are left, with **Copy** and **Delete**, also for servers you can't reach any
  more. **Copy** asks first for a text of a production server, of one without an environment, or with a secret in it; such a text leaves
  the clipboard after a minute.
- **"… can't be read on this computer"** in Settings: the key isn't in the keychain any more, or a draft is damaged. No new drafts are
  kept while the key is missing; **Delete** ends that.

## Big files

Files over 5 MiB or 500,000 lines, and files with a line over 20,000 bytes, are shown read-only, a part at a time. The arrows above the
text lead to the start, the part before, the next part and the end. Find goes on through the parts; Esc stops it.

## Keys

| | macOS | Windows, Linux |
|---|---|---|
| Show the selected file, edit it (in the file lists) | F3, F4 | F3, F4 |
| Save | ⌘S | Ctrl+S |
| Undo, redo | ⌘Z, ⇧⌘Z | Ctrl+Z, Ctrl+Y |
| Find and replace | ⌘F | Ctrl+F |
| Next, previous match | ⌘G, ⇧⌘G | F3, Shift+F3 |
| Move the selected lines right, left | Tab, ⇧Tab | Tab, Shift+Tab |
| To the buttons of a question | F6 | F6 |

In the search field, Enter goes to the next match and Shift+Enter to the previous one; in **Replace with**, Enter replaces the marked
match and goes to the next. **Replace all** is one step for Undo.

## Limits

- Files on servers need SFTP. Over SCP, FTP and S3 a file can't be replaced safely, and files opened as root go to your own editor.
- Colours are simple: comments, texts, numbers and common words of the usual languages and configuration files.
- Long lines aren't wrapped.
