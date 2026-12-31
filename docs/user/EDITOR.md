# Edit a file in a tab

For a quick change to a configuration file or a script on a server, without another program.

1. Open **Files** in an SSH tab and right-click the file.
2. Choose **Edit in a tab**. (Or select the file and run *Edit selected file in a tab* from the command box.)
3. Change the text.
4. Press ⌘S (macOS) or Ctrl+S (Windows, Linux), or the **Save** button.

The strip above the text always names the host and the file.

## What happens when you save

- MyXterm writes a new file beside the old one, checks it, and puts it in place in one step. The file's rights stay as they are.
- If somebody changed, removed or replaced the file since you opened it, MyXterm asks before it writes. Esc keeps your text and
  writes nothing.
- On a PROD host, and when the file would become empty, saving takes a second press.
- If saving fails, the tab says why and your text stays. When the connection has ended, reconnect the SSH tab and save again: MyXterm
  uses the new connection if it leads to the same server.

A dot before the file's name in the tab, and *not saved* above the text, mean that your changes aren't in the file yet.

## Where your text is

- The text of a file on a server is only in the memory of MyXterm. No copy of it is written to this computer's disk.
- So **a crash or a power cut loses what you didn't save**. Closing the tab or MyXterm with unsaved changes asks first.
- The file keeps its encoding and its line ends, also when they are mixed. Every byte you don't touch stays as it was.
- If a file is in an old encoding, choose the right one with the button that names the encoding (*UTF-8*, *windows-1252* …). If you
  type a character that the encoding doesn't have, MyXterm says so and offers UTF-8.

## Big files

Files over 5 MiB or 500,000 lines, and files with a line over 20,000 bytes, are shown read-only, a part at a time. The arrows above the
text lead to the start, the part before, the next part and the end. Find goes on through the parts; Esc stops it.

## Keys

| | macOS | Windows, Linux |
|---|---|---|
| Save | ⌘S | Ctrl+S |
| Undo, redo | ⌘Z, ⇧⌘Z | Ctrl+Z, Ctrl+Y |
| Find and replace | ⌘F | Ctrl+F |
| Next, previous match | ⌘G, ⇧⌘G | F3, Shift+F3 |
| Move the selected lines right, left | Tab, ⇧Tab | Tab, Shift+Tab |
| To the buttons of a question | F6 | F6 |

In the search field, Enter goes to the next match and Shift+Enter to the previous one; in *Replace with*, Enter replaces the marked
match and goes to the next. *Replace all* is one step for Undo.

## Limits

- Files on servers need SFTP. Over SCP, FTP and S3 a file can't be replaced safely, and files opened *as root* go to your own editor.
- Colours are simple: comments, texts, numbers and common words of the usual languages and configuration files.
- Long lines aren't wrapped.
