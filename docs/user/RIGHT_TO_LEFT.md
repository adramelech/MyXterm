# Hebrew and Arabic in the terminal

Text in Hebrew, Arabic, Persian, Urdu and other scripts that are written from right to left is shown in its reading order,
with numbers and Latin words in place. The letters of Arabic words are joined.

Settings > Terminal > **Hebrew and Arabic from right to left** turns this off. Do that for a program that turns such text
round itself, for example Emacs in a terminal: with both, words read backwards.

## What stays the same

- Only the picture changes. Programs get the same bytes as before, and the cursor moves as the program tells it to. In a
  word from right to left it therefore goes to the left as you press →.
- **Selecting** follows the text as you read it, and what you copy has the original order. The same holds for logs,
  recordings and search.
- Table columns and the panes of tmux stay where they are: text is arranged between frames, and between gaps of two and
  more spaces.

## Limits

- A line that wraps is arranged row by row.
- Every letter takes one cell of the grid. Arabic is readable, but not as fine as in a text editor, and lam with alef is
  two letters. How it looks depends on the fonts of the system, because terminal fonts seldom have these letters.
- The suggested command after the cursor isn't shown in a line with such text.
