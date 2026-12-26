# Copy mode: mark and copy with the keyboard

**Ctrl+Shift+Space**, or **Copy mode** in the command box, puts a second cursor into the terminal. It walks over the screen
and the scrollback, marks text and copies it. A line at the bottom of the pane says that the mode is on. Until it ends,
no key, paste or click of this pane reaches the program; output goes on as usual.

| Key | What it does |
|---|---|
| Arrows, or H J K L | one step |
| W, E, B | next word, end of the word, word before; with Shift only spaces separate words |
| 0, ^, $ (Home, End) | start of the line, its first text, its end |
| Shift+H, Shift+M, Shift+L | top, middle and bottom of the screen |
| PgUp, PgDn, Ctrl+U, Ctrl+D | a page, half a page |
| G, Shift+G | the oldest line, the newest |
| { and }, % | paragraph up and down, the matching bracket |
| V or Space, Shift+V, Ctrl+V | marks characters, whole lines, a block; the same key again ends marking |
| Y or Enter | copies what is marked and ends the mode; Shift+Y copies the whole line |
| / | opens the search; when you close it, the cursor stands on the match |
| F | labels, see below |
| Esc | takes the mark away, then ends the mode; Q ends it at once |

A number before a step repeats it: `12J` goes twelve lines down. The letters work by their place on the keyboard with a
Russian or Ukrainian layout too.

## Pick a piece of text by its label

**Pick text on the screen** in the command box, or **F** in copy mode, puts a letter or two on every IP and MAC address, link,
hash and path in view. Type the letters and that text is copied, whole, also when it wraps over several rows.
Nothing is opened or run. The key for it is free to choose under Settings > Keyboard.

## Good to know

- It also works in a pane that is [watch only](WATCH_ONLY.md) or whose connection has ended.
- If long lines are shown without wrapping, they wrap while the mode is on.
- In a multi-input group the mode is for this pane alone: what you type in another pane still goes to this one.
