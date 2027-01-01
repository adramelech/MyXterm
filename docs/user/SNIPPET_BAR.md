# Buttons for your snippets

The **snippet bar** is a row above the status bar with a button for each snippet you tick. A click puts the text into the
terminal in front of that window.

- **A button for a snippet**: open the snippet (**Edit…** in the Snippets panel) and tick **Button in the snippet bar**. **+** in
  the bar writes a new snippet with a button; a right-click on a button opens its snippet.
- The bar shows with the first tick. **View > Snippet bar** hides and shows it.
- Buttons that don't fit are in the menu behind **»**.
- A button types into one terminal only, also in a multi-input group. A card in that pane says so while the line waits.

## Buttons that press Enter

A button only inserts its text; you press Enter. Tick **The button presses Enter** in the snippet to have it pressed for you. A
**↵** on the button shows it. Nothing else presses Enter: not the Snippets panel, not the command box, not a command of a
[runbook](RUNBOOKS.md).

Three things always hold: the text is one line, the session is not PROD, and the pane is not in a multi-input group. A quick
connection, or a session without the label, counts as PROD too if a saved PROD session has the same host and port, or those of a
jump host on the way. Where the system's ssh connects and you gave no port, `~/.ssh/config` may have one, so the same host is
enough; write the port (`-p 22`) to say which machine you mean. MyXterm doesn't know what `~/.ssh/config` makes of a name: give a
session that only it leads to PROD the label itself. Else the text is inserted, a note says why there was no Enter, and you press it. The same when the snippet
changed since you ticked it, by [sync](SYNC.md) or by another program: open it and tick it again. Where MyXterm asks about the
text first, for example because of hidden characters, your answer inserts it without Enter.

In a pane that is [watch only](WATCH_ONLY.md) or where a paste still runs, nothing is inserted. With a
[slow paste](SLOW_PASTE.md) Enter comes after the text, and waits for the echo if the session does.

### Only at an empty prompt

**Settings > Terminal > Press Enter only at an empty prompt** is on at first. Then Enter comes only where MyXterm is sure that an
empty line waits at a prompt of the session's own computer. So it is not pressed

- when something may stand on the line already, at a question, or in a pager,
- in an administrator shell,
- after `ssh` or another command that goes to another computer, until the shell says that it is back (it does if it reports
  its folder with [OSC 7](OSC7.md); without that, until the next connection),
- in an editor, tmux, screen or Mosh,
- for a text with a tab in it, which completes something.

**Off**, all of that is no longer asked: Enter also comes behind a half typed line, at a question for a password, in an editor, in an
administrator shell. MyXterm doesn't know a computer that you reached by `ssh` from here as PROD, so there it comes, too.

**Shells that mark their prompts** (OSC 133) work best: MyXterm sees on the screen whether the line is empty.

**Routers, switches, serial consoles and other shells** don't mark them. There Enter is pressed when the same prompt as before is
back: the one at which you typed last.

- The first prompt of a new SSH or local session is known at once if it begins with a name (`ops@web:~$`, `r1#`).
- At any other prompt MyXterm doesn't know yet, press **Enter** once yourself: one of signs only, after `su`, in a program with a
  prompt of its own, on a serial console or over Telnet, in a tmux window, or when the session runs a command of its own.
- `r1#`, `r1>` and `r1(config)#` are the same prompt, and so are `ops@web:~$` and `ops@web:/etc$`: the name counts. A prompt of signs
  only, such as `$`, has to be exactly the same.
- The prompt has to end in `#`, `>`, `$` or `%`.
- A `%` behind a digit is progress (`45%`), not a prompt.
- MyXterm knows the usual ways to another computer (`ssh`, `mosh`, `telnet`, `tsh ssh`, `Enter-PSSession` and more) and sees another
  name behind the `@` of the prompt, but not every way there is. Don't tick Enter for a button that would do harm there.

Which snippets have a button, and which buttons press Enter, is kept on this computer and not synced. A second MyXterm that is
already open learns of a changed tick only when it starts again.
