# Writing several lines before sending them

**Compose text…** in the search box (⌘K / Ctrl+Shift+K) opens a small box over the terminal you are in. Write or paste
there in peace: nothing reaches the host yet.

| Key | What it does |
|---|---|
| Enter | a new line; what stands behind the cursor moves into it |
| Up, Down | the line above or below |
| Backspace in an empty line | takes the line away; the × beside a line does the same |
| ⌘Enter / Ctrl+Enter | sends all lines |
| Esc | closes the box; the text is there again when you open it in this tab |

- **The last line is not run.** It waits at the prompt, so you can look once more and press Enter yourself. Newer shells,
  such as bash on most Linux systems, take the text as one paste: then all lines wait there for that Enter. Put an empty
  line after it if it is to run too.
- The lines go the way of a paste. In a PROD or administrator terminal the box says where it goes, with shared input it
  says that other panes get it too, and characters you can't see are shown before anything is sent.
- A clipboard with several lines becomes several lines here. The same works when you press **E** on the question that
  MyXterm asks before a paste.
- Up to 100 lines. For more, or for a device that loses characters, see
  [Pasting slowly into a slow device](SLOW_PASTE.md).

The text you didn't send is kept in memory only, until the tab closes.
