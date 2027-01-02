# Pinned tabs, tab groups and tabs at the side

Everything here is in a tab's right-click menu under **Pin, group or move tab ›** and in the command box (⌘K, on Windows and
Linux Ctrl+Shift+K). None of the commands has a shortcut at first; give them one in Settings > Keyboard.

## Pinned tabs

**Pin tab** puts a tab at the front, behind Hosts. It has a pin instead of the close button, and a click with the middle button
doesn't close it. **Close other tabs** and **Close tabs to the right** leave it open. A click on the pin, or **Unpin tab**, lets
it go.

Pinned tabs come back when MyXterm starts, also with **Restore last session** off. As with every restored tab, nothing
connects unless your settings say so.

## Groups

**New group from this tab** makes a group and lets you type its name. A group has a label with its name in the tab bar, and its
tabs have a line in its colour. There are five colours; red and yellow aren't among them, because they mean PROD and warnings.

- Drag a tab onto the label or between the group's tabs to add it, or use **Add to a group ›**. **Take out of the group** or
  dragging it away takes it out.
- A click on the label folds the group: only the label stays, with the number of tabs. The tab in front is always shown, also
  when its group is folded.
- **A folded group doesn't hide a warning**: its label has the PROD and REC plates, the multi-input sign, the key of a waiting
  sign-in and the dot for new output of the tabs you don't see.
- The label's right-click menu renames the group, changes its colour, moves it, takes the group apart or closes its tabs.
  Closing asks the same questions as closing the tabs one by one. With the keyboard: Tab to the label, then Enter folds, F2
  renames, and the Menu key or Shift+F10 opens the menu; or **Tab group actions…** in the command box.

Each window has its own groups. A tab that you move to another window leaves its group. A window that closes gives its tabs
and their groups back to the main window.

Saved [workspaces](WORKSPACES.md), templates and the last session keep pins and groups. A workspace that uses them can't be
opened by a MyXterm older than this one.

## Tabs at the side

Settings > Workspaces > **Tabs as a list at the side** shows the tabs of every window in a list beside the terminal instead of in
the bar above it. More tabs fit, their names are longer, and the list scrolls. Drag its edge for the width; dragged shut, the
tabs go back into the bar.
