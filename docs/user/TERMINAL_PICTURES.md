# Pictures in the terminal

Programs can show a picture between the lines of a terminal: a photo or a drawing with `chafa`, `img2sixel` or `timg`, a
chart from `gnuplot` (`set terminal sixelgd`). MyXterm knows two ways to send one, sixel and kitty's graphics protocol.

Settings > Terminal > **Pictures in the terminal** says where: **Not in PROD** (as MyXterm comes), **Everywhere** or **Off**.
Where pictures are off, programs are told of a terminal without them, and what they send anyway is left out.

A picture scrolls with its lines. Clearing the screen or writing over a line takes it away there.

## What a server can't do with it

- **Name a file.** kitty's protocol lets a program say "show the file with this name". MyXterm refuses that: only a picture
  that is in the output itself is shown.
- **Fill the memory.** A picture has at most 4 million dots and 4096 on a side. A session keeps 48 MB of pictures, all sessions
  together 256 MB; then the oldest go.

## Limits

- Not in local shells on Windows: Windows itself draws those and passes no pictures on. SSH sessions on Windows have them.
- Not while long lines are shown without wrapping, and not in recordings that are played again.
- tmux passes sixel on only if it was built for it (tmux 3.4 and newer, `--enable-sixel`).
- Animations, pictures behind text, parts of a picture and kitty's placeholder characters aren't supported; programs get an
  answer that says so.
- Selecting and copying takes text only.
