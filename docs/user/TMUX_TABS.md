# tmux sessions, and their windows as tabs

With an SSH tab in front, open the command palette and choose **tmux sessions of this host…**. MyXterm asks the host over the
tab's own connection and lists its tmux sessions. Each one is there twice:

| Row | What opens |
|---|---|
| the session's name | One tab that shows tmux as any terminal does, with its status line and its own keys. |
| **name**: every window a tab | A tab for each window of the session. The panes of a window are the split of its tab. |

The second row needs **tmux 3.2 or newer** on the host and MyXterm's own SSH engine. The rest of this page is about it.

## In such a tab

Everything goes over one connection. Scrolling, selecting, searching and copying are MyXterm's own, for each pane by
itself, with up to 5000 lines of what was there before.

| What you do in MyXterm | What tmux does |
|---|---|
| Split right, split down | Splits the pane |
| Duplicate tab | Opens a new window behind this one |
| Rename tab | Renames the window |
| Drag the line between two panes; double-click it | Resizes the panes; makes them the same size |
| Next layout | Goes to its next arrangement |
| **tmux: zoom pane on or off** (command palette) | Zooms the pane |

It works the other way round too: what somebody else, or a program, changes in this tmux session changes your tabs. A new
window opens a tab behind the others; the keyboard stays where you are. A split or new window you asked for gets the keyboard,
unless you typed or clicked elsewhere before it was there: on a slow line it then opens behind.

If somebody (you, or a colleague in another terminal) is scrolling back in a pane with tmux's own copy mode, the first key you
type or text you paste into that pane here ends it for them too: otherwise your keys would be commands of the copy mode.

Every pane has the bar with the host's name, and a PROD host is PROD in all of them.

## Closing a tab ends nothing

- **Closing a tab** puts it away. The window and its programs go on, on the host. **tmux sessions of this host… > every window a
  tab** opens it again. When the last tab closes, MyXterm leaves the session.
- **Closing one pane** of a split ends it, with its program, on the host. MyXterm always asks first.
- **tmux: end this window…** (command palette) ends the window in front, after a question.
- If a window ends on the host, its tab goes. The tab in front of you stays and says so, so that you never go on typing
  into another one.

## When the connection drops

tmux and the programs in it go on. Press **Reconnect** in one tab: all tabs of the session come back, with what
happened meanwhile. If tmux was started anew on the host, the tabs follow the new windows of the session with that name.

If your session ended meanwhile and another one with its name is there, the tabs show that one.

If tmux gives you a session with another name, the tabs stop and say so: your session ended and tmux went over to another one, or
tmux was started anew and gives your session's number to another. The other session's screen may show for a moment before that; nothing you type
gets there. Choose a session again in **tmux sessions of this host…**.

**Disconnect** in one of the tabs disconnects all tabs of that session. The session goes on.

It doesn't reconnect by itself.

## GNU Screen

**GNU Screen sessions…** (command palette) does the same for Screen: it lists the sessions with their numbers, as
`screen -ls` does, and opens the one you choose, or a new one, in a tab. After **Reconnect** the tab is in the same session
again.

- Screen can't hand its windows to another program, so they stay inside one tab, with Screen's own keys (`Ctrl+A`).
- A session that is open elsewhere stays open there: both terminals show it.
- If the session ended meanwhile, Reconnect says that there is no such screen; it never opens another one in its place. Only a
  session you started from the list is started anew.
- Dead sessions, and those of other users, aren't in the list.
- The first screen of a new session may be Screen's own greeting; Space or Enter goes on.

## Good to know

- If somebody else has the same session open in a smaller terminal, tmux may make the windows as small as that one. The
  tab then has a free margin.
- While somebody has the session open in an ordinary terminal, tmux goes by the size of who typed last there, and typing in
  these tabs doesn't count for it: the windows may then keep the size they have when you resize MyXterm.
- When the pane you are typing in goes away on the host, the next one gets the keyboard, but not the rest of your line: keys
  are dropped until you stop typing for half a second or click a pane.
- tmux 3.2 doesn't say that two panes were swapped on the host (`swap-pane`): until something else changes in that window, the
  panes are shown in their old places. What you type goes to the right pane.
- tmux's own keys (Ctrl+B …) do nothing here, and there is no status line.
- A program that prints more than a slow connection can carry is held back: tmux leaves out what nobody could have read,
  and MyXterm fetches the current screen. When that happens again and again, only the screen is fetched: the scrollback then
  has a gap. tmux on the host has it all.
- Panes can't be moved to other tabs.
- With many panes open each keeps less scrollback: about 2000 lines each with 100 panes 200 characters wide.
- A saved workspace doesn't keep the tmux session. It keeps one ordinary tab of the host for it; open the session as tabs again
  from there. A host that isn't a saved session and needs a jump host or a key file isn't kept.
- A session log of such a pane holds screens more than once: MyXterm gets the whole screen again after a new size or a pause.
- At most 40 windows open as tabs, and a window with more than 32 panes can't be shown: a tab that has 32 keeps them, further
  ones stay hidden.
- What you type before tmux has answered, and MyXterm has seen that it is the session you chose, is dropped, not kept for
  later; the bar says "connecting" until then. The rest of a line that began before that is dropped too, until you stop
  typing for half a second or click: otherwise "echo rm x" could run as "rm x". A host that asks something first (a second sign-in in a start script) can't
  be answered there: open the session in one terminal.
- ZMODEM transfers don't work inside tmux.

Tried by hand from Windows with tmux 3.2a and from Linux with 3.2a and 3.8.
