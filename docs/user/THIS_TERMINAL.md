# Change one running terminal

Right-click a terminal and choose **This terminal's settings…**, or find it in the command box (⌘K,
Ctrl+Shift+K). A card opens over the terminal. What you choose shows behind it at once; nothing reconnects, and the
terminal keeps its lines.

| | |
|---|---|
| Font size | Larger and smaller, for this pane only; the same as zooming it |
| Font | Any fixed-width font of this computer |
| Colour scheme | One of MyXterm's schemes for this pane. Not when your administrator sets the scheme |
| Highlighting | Off, Standard or Rich, whatever Settings say |
| Character set | How the text is read from now on. What is on the screen already isn't read again |
| Watch only | Nothing you type reaches the program, see [Watch only](WATCH_ONLY.md) |

**As in Settings** takes a choice back.

- The choices stay when the session reconnects, when you split the tab and when you move it to another window. They end
  with the tab, and change neither the saved session nor Settings.
- **Keep for the session** writes them into the saved session, which opens like this from then on; its other open terminals
  change, too. Watch only isn't kept. To take something back, choose **As in Settings** and keep it again. The font stays on
  this computer; the rest goes along when you sync.
- For every terminal: Settings > Terminal.
- A production session keeps its plate, and its tint if Settings give it one, in every scheme.
- Programs on this computer, tmux and mosh always use UTF-8, so there is no other character set for them. On Windows a
  session that runs through the system's `ssh` can't have one either, see [Old devices](OLD_DEVICES.md).

Tab and the arrow keys go through the card, Enter opens a list, Esc closes the card.
