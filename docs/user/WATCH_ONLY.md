# Watch only

A pane that is **watch only** shows everything its program writes, and takes nothing from you: for a log, a long job, or a
production host you only want to look at.

- **Cmd+Option+L** on macOS, **Ctrl+Shift+R** on Windows and Linux, or **Watch only (lock input)** in the command box locks
  the pane that has the keyboard. The strip above the terminal and the tab then say **LOCKED**.
- Nothing reaches the program: keys, pastes, dropped files, mouse clicks, snippets, commands from the history, input shared
  from other panes, a saved password, BREAK, the start of a file transfer. If you type, the strip says why nothing happened.
- Selecting, copying, searching and scrolling work as always.
- The same key, or a click on **LOCKED**, unlocks. In a PROD or ADMIN session the first press asks and a second one, after half
  a second, unlocks.
- The lock stays when the pane reconnects or moves to another window. It is not kept after MyXterm is closed.

What still leaves the pane: the terminal's own answers to the program (where the cursor is, for example), without which
full-screen programs hang, and the rest of a file transfer that was already running. The lock is for this pane only: the
Files panel, tunnels and other tabs of the same host work as before.
