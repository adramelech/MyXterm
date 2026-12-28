# Keyboard shortcuts

**Help > Keyboard shortcuts** lists every command that has keys. **Settings > Keyboard** lists all commands and lets you
change their keys; "Change shortcuts…" in the Help list or in the search box (⌘K / Ctrl+Shift+K) goes there.

## Change a shortcut

1. Find the command: type its name, its menu or its keys (`ctrl shift k`) into the filter.
2. **Add**, then press the keys. Nothing else in MyXterm reacts to them, and nothing is sent to a terminal. Esc, a click
   elsewhere or another window in front ends it.
3. If another command has these keys, MyXterm says which one and asks before it takes them.

The × beside a shortcut removes it, **Reset** gives a command its usual ones back, **Reset all** does that for every
command and asks first. A command can have up to four shortcuts; menus and tooltips show the first. A change works at
once in every window.

"Stop all AI agents" has no shortcut of its own at first. When agents are switched on, or you took its shortcut away, the
page reminds you.

## Keys that can't be used

| Keys | Why |
|---|---|
| A letter, digit or sign alone or with Shift; ⌥ with one on macOS | They type something. |
| Ctrl + a letter, Alt + a key, Esc, Tab, arrows, F1 to F12 alone (F11 is free on Windows and Linux) | The shell, vim, tmux, nano or a network device needs them. |
| Ctrl+Alt + a key, on Windows and Linux | On many keyboards this is AltGr, which types characters. |
| Alt+Shift, Alt+Tab, Alt+F4, Ctrl+Shift+U, Ctrl+Shift+Esc and the Windows key; on macOS ⌘Tab, ⌘Space, ⌘H, ⌘M, ⌘` and the screenshot keys | The system uses them; they may never reach MyXterm. ⌘H hides MyXterm, ⌥⌘H hides the other apps and ⌘M minimizes the window, as in every Mac app. |
| Some keys of MyXterm's own forms and file lists, for example Ctrl+Enter, or ⌘A and ⌘R | They would stop working there. |

So on Windows and Linux use Ctrl+Shift + a key or Ctrl + a function key; on macOS use ⌘, with ⇧, ⌥ or ⌃ if you like. Some
commands come with keys from this table (⇧F10 for a session's menu, Ctrl+Alt+K to clear the scrollback). Those can be
removed and given back with Reset.

Fixed keys are not in the list: Tab and Shift+Tab between controls, the keys inside text fields, and the keys a tab,
list or dialog names beside itself.

## The file

Only what differs from the usual shortcuts is saved, in `keys.toml` in the
[settings folder](DATA_LOCATIONS.md):

```toml
[keys]
split-right = ["ctrl-shift-y"]          # instead of its usual shortcut
multi-input = []                        # no shortcut
```

Delete the file while MyXterm is closed to go back to the usual shortcuts. A line that can't be used is reported at the
start, and that command keeps its usual keys. If the whole file can't be read, MyXterm leaves it as it is and uses the
usual shortcuts until you correct or delete it.
