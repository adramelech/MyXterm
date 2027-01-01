# Recordings

MyXterm can record what a terminal shows, with the times, and play it again in a tab. A recording is a file in the open
**asciicast** format (version 2) that asciinema and other players read, too. There is no export to video.

## Recording

**Start or stop recording** is in the terminal's right-click menu and in the command box. It is off until you start it.

- While it runs, the tab and the line above the terminal say **REC**. That can't be hidden, on production hosts as on
  others.
- The recording begins with the screen as it is and has everything programs show from then on, and each change of the
  window's size. After a reconnect it goes on in the same file.
- **Your keys are never recorded.** But what a program shows is, and that includes a password if a program prints it, and
  what you type where the host shows it.
- To record a saved session each time: Edit session > Logging > **Record every connection**. A file you import can't turn
  that on, and the choice stays on this computer.
- A recording ends by itself at 256 MB, or when the disk is full; a message says so. What was recorded before can be
  played, also after a crash or a power cut: at most the last line is lost.
- Local shells on Windows can't be recorded yet.

The files are in the `recordings` folder in MyXterm's log folder. MyXterm makes them readable for your account only, where
the disk supports that: a memory stick with FAT or exFAT has no such rights, and on Windows the files have the rights of the
folder they are in. They are **not encrypted**: treat them as you treat the screen they show. Nothing deletes them by
itself. Before you give one to somebody: it begins with the session's name, the user, the host and the port.

## Playing

**Recordings** in the command box lists them: play, show in the folder, delete (after a question). **Import…** copies a
recording made elsewhere into the folder; asciinema's versions 2 and 3 work, version 1 (before 2018) doesn't.

| Key | |
|---|---|
| Space | Play, pause |
| ← → | 5 seconds back, forward |
| Home, End | To the start, to the end |
| ↑ ↓ | Faster, slower (0.5× to 8×) |
| PgUp, PgDn | Scroll |

You can also drag on the bar, and select text and copy it. **Skip pauses** makes no pause longer than 2 seconds. A
recording that is wider than the window is drawn smaller.

A recording is only a picture of a session: nothing you type there goes anywhere. A file from somebody else can draw and
nothing more: it can't answer to a host, open a link, change the clipboard or the title of anything, or ring a bell, and
its tab always says that it is a recording. Text you copy from it can hold characters you don't see, as from any
terminal; MyXterm's question before pasting shows them.

Not verified: files larger than a few MB from other programs; Windows and Linux by hand.
