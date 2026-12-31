# Tiles: several tabs at once

The command box has four commands:

| Command | What it does |
|---|---|
| **Tiles: two tabs side by side** | the active tab and the next one |
| **Tiles: four tabs as a grid** | the active tab and three more |
| **Tiles: all tabs of this window as a grid** | up to 16 terminals; the tabs that don't fit stay tabs |
| **Tiles: back to tabs** | each tile is a tab again, where it was |

The active tab is always one of them, then come the tabs after it, then those before it. Give the commands shortcuts in
**Settings > Keyboard** if you use them often.

**Nothing disconnects**, in either direction. A tile is the same terminal with its scrollback, and the strip above each one says
which host it is, with PROD and the other marks. When the tiles become tabs again, names, pins, groups and splits are as they
were. A tile you closed stays closed. A pane you split off meanwhile stays in the tab.

What tiles can't be: tabs that aren't connected yet, remote desktops, file tabs, and tabs that show a tmux window.

## Typing into all of them

Typing goes to the tile with the keyboard. To type into several, turn on **multi-input** (⌘⌥I on macOS, Ctrl+Shift+I on Windows
and Linux). PROD and administrator tiles stay out of it until you include them.

## Sizes

Drag a divider to give a tile more room; a double click makes all alike. Programs see the new size, so full-screen programs
redraw. A tile never gets smaller than 160 × 112 pixels.

If MyXterm ends while tiles are shown, the next start brings them back as one tab with several terminals.
