# MyXterm's icon in the menu bar or beside the clock

Off at first. **Settings > Workspaces** turns it on: **Icon in the menu bar** on macOS, **Icon in the notification area** on
Windows, **Icon in the panel** on Linux. It works at once.

Its menu has **Show MyXterm**, **Hide MyXterm**, **Lock MyXterm** and **Quit MyXterm**. Quitting asks about live
sessions as always.

| | A click on the icon | Hidden means |
|---|---|---|
| macOS | opens the menu | the program is hidden, as with ⌘H; it stays in the Dock |
| Windows | hides the windows when MyXterm is in front, else brings them forward; a right click opens the menu | the windows are gone from the screen and the taskbar |
| Linux | as on Windows, where the desktop tells a click from the menu | the windows are minimized; they stay in the taskbar |

What runs in the tabs goes on while MyXterm is hidden: connections, transfers, recordings, forwarded ports. Alerts from
tabs come as system notifications if you switched them on; a click on one brings MyXterm back.

**Hide MyXterm** in the command box does the same from the keyboard, and **Settings > Keyboard** can give it a shortcut. The
drop-down terminal has [its own key](DROP_DOWN_TERMINAL.md), which works while the other windows are hidden.

## Never without its icon

MyXterm can only be hidden while the system shows the icon. When the icon goes, because you turned the setting off or the
desktop's panel ended, the windows are back at once.

- **Windows** may put the icon behind the arrow beside the clock. Drag it out to keep it in sight.
- **Linux**: KDE, Xfce, Cinnamon and most others show such icons. GNOME needs an extension ("AppIndicator and KStatusNotifierItem
  Support"; Ubuntu has it already). If the desktop doesn't show the icon, the setting says so.

MyXterm never hides itself, and closing the window still quits it.
