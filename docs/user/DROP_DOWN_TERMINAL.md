# Drop-down terminal

A key that works in every program shows a terminal at the top of the screen; the same key hides it. It is off until you
turn it on: **Settings > Terminal > Drop-down terminal**. MyXterm has to be running.

- The first press opens it with a shell. Hiding it closes nothing: programs in it go on, and the next press shows them as
  they are now. Close its last tab and the next press starts with a new shell.
- It opens on the screen with the pointer. Width and height are shares of that screen, chosen in the same place.
- Its key hides it, Esc doesn't: Esc belongs to the program in the terminal.
- It is a MyXterm window like the others: tabs, splits, the command box (its list opens there, too), and for a session on a
  production host the same warnings and questions. Quit asks about what runs in it, also while it is hidden.
- "Show drop-down terminal" in the command box does the same as the key.
- "Reopen the last session" doesn't bring back the shells it opened itself. Saved sessions you opened in it come back, in
  the main window.
- Turn the setting off and its tabs move to the main window.

## The key

It is Ctrl+` at first. **Change key…** takes the next key you press. As long as the setting is on, no other program gets
that key, so MyXterm refuses keys that type something or that most programs use (Ctrl+C, Command+S), and its own
shortcuts. Ctrl+` also opens the terminal of some editors, Visual Studio Code for one: choose another key if you use that.

The row says why a key does nothing: another program has it, it is one of the system's shortcuts, or the keyboard has no
such key. MyXterm holds the key only while the setting is on and gives it back when it quits.

## By system

| System | Key | Hidden window |
|---|---|---|
| macOS | Works, needs no permission. | The window is hidden and keeps its content. The program you were in stays in front and gets the keyboard back. |
| Windows | Tried on Windows 11 with one screen. | As on macOS. |
| Linux, X11 | Built, not verified by hand. | The window is closed and opened again, its tabs run on in between. The window manager decides whether it stays above others; if it is behind another window, the key brings it forward. |
| Linux, Wayland | Not possible for a program. See below. Not verified by hand. | As with X11, and the desktop decides where the window opens. |

macOS lets programs share a key and doesn't tell who else has it. If another program shares Ctrl+`, MyXterm gets it and
that program doesn't, as long as the setting is on. MyXterm is only told, and says so, when the other one asked for the key
alone.

### Wayland

There no program can take a key for itself, only the desktop's own settings can. Turn the setting on, then add a
shortcut in the desktop's keyboard settings that runs

```
myxterm --drop-terminal
```

The row in Settings shows the command with the path of your copy. It talks to the MyXterm that is running and ends. The
command works on the other systems, too.

For administrators: a policy that locks `drop_terminal` keeps it off.
