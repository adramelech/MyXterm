# Drag files out of MyXterm

Drag files and folders from the Files panel, or from a server's half of the Commander, to a folder window or the desktop of your
computer. They are downloaded into that folder.

A row that is selected takes the whole selection with it. When a drag can't be taken, nothing is saved, and the panel says why and has
a **Download to…** button for exactly the files you dragged.

## What each system does

| System | Drop on | Who writes the files |
|---|---|---|
| macOS | Finder, the desktop, programs that take files | MyXterm, after you let go |
| Windows | Explorer, the desktop, programs that take files from Outlook or a ZIP folder | Explorer, from files MyXterm has downloaded |
| Linux, X11 | file managers that know "direct save" (XDS), such as Nautilus, Nemo, Thunar and PCManFM | MyXterm, after you let go |
| Linux, Wayland | programs that take files | that program, from files MyXterm has downloaded |

- **macOS and X11**: every file goes through MyXterm's normal download, with its check and its question about a file that exists
  already. Progress is in the list of transfers.
- **Windows**: a folder is listed when the drag begins. When you let go, MyXterm downloads the files into a private folder of your
  user account and Explorer copies them from there. The folder is removed afterwards. Explorer asks about files that exist already.
- **Wayland**: a program doesn't learn there where you let go, so the files have to be on this computer first. MyXterm downloads up to
  100 MiB when the drag begins; keep the pointer in the window until that is done. For more, use **Download to…**.

## PROD servers

On Windows and Wayland another program writes the files, and its question about an existing file can't say which server they come
from. Files of a PROD server aren't handed over there: use **Download to…**. On macOS and X11 MyXterm asks itself and names the server.

## Limits

- On Windows and Wayland at most 10,000 files and folders at once. On Windows let go only when the pointer shows a copy: a big
  folder on a slow server takes a moment to be listed.
- Windows doesn't let a program that runs as administrator hand files to Explorer. Start MyXterm without administrator rights.
- Names that your system can't have are left out or, inside a folder on Windows, stop the drag.
- Files of this computer, in the left half of the Commander, can't be dragged to other programs.
- Folders of **Files as root** can't be dragged to Explorer or, on Wayland, to another program: use **Download to…**.
- Files dragged out of MyXterm can't be dropped back on it.
