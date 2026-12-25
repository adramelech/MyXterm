# Long lines without wrapping

A wide table (`docker ps`, `ps auxww`, `kubectl get pods -o wide`) or a log is hard to read when every long line wraps. A
pane can show each line as one line instead, and you move sideways to see the rest.

## Turn it on

- For one pane: **Do not wrap long lines** in its right-click menu or in the command box (⌘K, Ctrl+Shift+K). The same
  command turns it off. The switch stays with the pane when you split the tab, move it to another window or reconnect; it
  isn't saved with the session.
- For every pane without a switch of its own: Settings > Terminal > **Do not wrap long lines**. Off at first.

Lines that wrapped before you turned it on are joined too. If a program has the mouse, a right click goes to that program:
use the command box there.

## Move sideways

- the trackpad, or **Shift and the wheel**
- the bar at the bottom of the pane; it is there only while a line is longer than the pane
- **⌘⌥← / ⌘⌥→** on macOS, **Ctrl+Shift+Home / Ctrl+Shift+End** on Windows and Linux: half a pane at a time. These keys go to
  the program as before while lines wrap. You can change them in Settings > Keyboard.
- drag a selection past the left or right edge

Typing brings the cursor back into sight, also in a command that is longer than the pane. Enter returns to the first column.

## What stays the same

- **The program isn't told.** It sees the same number of columns as before, nothing is sent to the server, and turning this
  on or off never changes the output. A program that cuts its lines to the width itself (`ps aux` without `ww`, `top`,
  `systemctl`) still cuts them: MyXterm can't show what was never sent.
- **Full-screen programs** (vim, less, htop, tmux) and programs that use the mouse get the normal screen. The joined view
  comes back when they end.
- **Copying** gives one line for a long line, as always. A block selection (Alt-drag) takes the columns you see, which makes
  it easy to copy one column out of a wide table.
- Search, links, prompt jumps and line times work in both views. A match that is out of sight sideways is brought into view.

## Limits

- One line of more than 256 rows of the terminal (about 20,000 characters at 80 columns) is shown in pieces. Copying it with
  a triple click still gives the whole line.

Not tried by hand yet on Windows and Linux.
