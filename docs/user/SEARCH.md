# Find anything

## The command box

⌘K on macOS, Ctrl+Shift+K on Windows and Linux. What you type is looked for in

- open tabs and saved sessions: name, address, folder, environment, and the session's **notes** (words of three characters
  or more; the row then shows the line of the notes)
- commands and settings, in your language and in English
- snippets, workspaces and saved tunnels. A tunnel's row opens the Tunnels page and starts nothing.

The last row, **Search terminals, logs and recordings for “…”**, looks for the same text in what terminals showed.

## Search terminals, logs and recordings

Also as **Search terminals, logs and recordings…** in the command box. It finds a text anywhere in a line, first in the
terminals that are open now, in every tab and window, then in the [session logs](SESSION_LOGS.md) in the log folder and the
[recordings](RECORDINGS.md) of this computer, the newest file first. Capital and small letters are the same; there are no
patterns.

- **Enter** on a line of an open terminal goes there and shows it with the find bar.
- **Enter** on a line of a log shows the lines around it. Esc goes back to the list.
- **Enter** on a line of a recording plays it from two seconds before.
- **Copy the line** and **Show in the file manager** are below the list; Tab goes there.

An open terminal is searched as far back as its scrollback goes. After a tab is closed only what was logged or recorded can
be found: turn on **Log sessions** in Settings > Logging to have it for every session.
Nothing is sent anywhere and no index is written; the files are read while the window is open. At most 1,000 lines are listed,
100 of one file or terminal. A log compressed with gzip isn't read.
