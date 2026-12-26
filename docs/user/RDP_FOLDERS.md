# Folders of this computer in RDP tabs

An RDP session can show folders of your computer as drives inside the remote desktop, to copy files both ways. Nothing is
shared until you add a folder to a session.

Tried with one real server so far: Windows 10 (1809), from macOS and from Windows 11. Other Windows versions, xrdp, and Linux as
your computer are not tested. If something doesn't work, please open an issue and name the server (Windows version, xrdp, GNOME
Remote Desktop).

## Share a folder

1. Right-click the session > **Edit session**.
2. Under **Shared folders**, press **Add folder…** and choose one. Up to eight folders per session.
3. The remote computer can only read it. Tick **Allow changes** if it should also create, change and delete files there.
4. Save, and open the session anew: a tab that is already open keeps the folders it was opened with.

It works in MyXterm's own RDP tab, not in the system app (Windows App, mstsc, Remmina, FreeRDP).

## The question before it connects

The first time a session shares folders with a computer, the tab asks **Share folders with …?** and lists them. **Connect
without sharing** connects as always; nothing is shared in that tab then. Folders that can be changed are at the top of the
list. MyXterm remembers a yes for this session, this
computer, its trusted certificate and these folders, on this computer only (`rdp_folders.txt` beside your sessions). It
asks again when one of them changes, and also when a session came to you in a file. An import never brings shared folders.

When you take a folder out of the session, untick **Allow changes** or delete the session, the remembered yes shrinks at
once. Putting it back, also by restoring a backup or by undoing the deletion, is a new question.

It asks in every tab, each time, for:

- production sessions,
- a whole disk or your whole home folder,
- folders where programs keep keys, passwords or settings (`.ssh`, for example), and folders of the operating system.

Those last two kinds can only be read, never changed. MyXterm's own data folder can't be shared at all.

On Windows, opening a folder on another computer (`\\server\share`) can sign in there with your account. So MyXterm doesn't
open such a folder before you have agreed; the question names it by the path you gave.

## In the remote desktop

On Windows the folders are under **This PC**, named like "Work on MYXTERM". On Linux servers it depends on the desktop.

- Links, special files such as sockets, other disks mounted inside the folder and names that Windows can't have aren't
  shown. The remote computer gets nothing outside the folder you chose. If something seems to be missing, look here first.
  Folders on merged disks (mergerfs, overlay) and files that Windows Server has deduplicated may be missing too.
- On a Windows computer the remote side can't write shortcuts (`.lnk`, `.url` and similar) or files such as `desktop.ini`
  and `autorun.inf`: Windows acts on them as soon as you look at the folder.
- A file that is only in the cloud (OneDrive, iCloud and others) is downloaded when the remote computer opens it. That needs
  its size plus 1 GB of free space; the tooltip in the strip counts these downloads.
- On macOS, renaming doesn't work in a folder on an exFAT disk: the disk can't promise that nothing is replaced. Explorer's
  **New folder** makes a folder that keeps its first name there, and programs that save by renaming fail.
- Changes made here while a remote window shows the folder appear there after a refresh (F5).
- Deleting there is final: there is no recycle bin.
- If the connection or the sharing ends while the remote computer writes a file here, that file stays, incomplete. It can
  already have its full size, because Windows sets the size first. The copy there ends with an error.
- Files the remote computer writes here are marked as downloaded on macOS and Windows, so the system warns before a program
  among them starts. Linux has no such mark.

## Stop sharing

While folders are shared, the strip above the desktop says so: **Shares 2 folders · 1 can be changed · Stop**. The tooltip
lists the folders and what was changed so far. Until the remote computer has taken them the strip says **Offers 2 folders**;
if it stays like that, reconnect. A click ends the sharing for this tab at once, without disconnecting; the
tab's menu has **Stop sharing folders** too. If the remote computer is writing a file at that moment, MyXterm asks for a
second press, because that file stays incomplete.

To share again, open the session in a new tab.

## If a folder is missing

- **Folder not found**, **No access to …**: MyXterm connects without that folder. On macOS, allow it in System Settings >
  Privacy & Security > Files and Folders.
- **… didn't answer in time**: a folder on a network drive that can't be reached. MyXterm waits 15 seconds, then connects
  without it. If a folder stops answering later, the remote computer gets an error after 30 seconds; the desktop goes on.
- **Folders not accepted**: the remote computer doesn't take drives. Its administrator may have switched drive
  redirection off.
- The strip says **Shares …** but there is no drive: the strip says what MyXterm offers. The remote computer may not have
  taken it. Disconnect, open the session again, and tell us if it stays that way.
- **Sharing stopped**: the remote computer sent something that can't be read. Reconnect to try again.

## Sound

Windows shows shared folders only to a program that also opens the sound channel. In a session without **Play sound from
the remote computer** MyXterm opens it, takes no sound, and touches no sound output here.
