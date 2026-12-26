# Pasting slowly into a slow device

Some consoles lose characters when a whole configuration is pasted at once: serial consoles of switches and routers,
old Telnet servers, boot loaders. MyXterm can send a paste line by line for them.

Edit session > **Terminal**, for each session on its own:

| Setting | What it does |
|---|---|
| Pause after each line (ms) | waits this long after every line; start with 100 to 300 |
| Characters at once | sends at most so many characters, then waits; empty: a whole line |
| Pause after them (ms) | how long it waits then |
| Next line waits for: The echo | Enter is sent only when the device shows the line, the next line only when the cursor left it |
| Next line waits for: The prompt | the same, and then the device must show a prompt (`#`, `>`, `$`, `%`, or the character your prompt ended with when you pasted) |

A pause begins when the text has left your computer, so on a slow serial line it is a real pause. It works the same in
serial, Telnet and SSH sessions. Text with several lines is shown to you first, as always.

## While it runs

A card at the top of the pane counts the lines. **Esc**, **Ctrl+C** or **Stop** ends it at once and sends nothing more;
the pane then says after which line it stopped. In a program that marks pasted text (a modern shell or editor) the mark
that ends the paste is still sent, otherwise the program would take everything you type later for pasted text.

What you type meanwhile is **not sent**: it would land in the middle of a line on the device. A second paste and BREAK
wait too. With shared input, what you type in another pane comes after the paste here.

If the echo or the prompt doesn't come for 10 seconds, the paste stops where it is and says so. It never goes on by
guessing:

- **The device doesn't show the line** (a password, for example): press **Enter** or **Go on** to continue.
- **No prompt** (`--More--`, a yes/no question): type the answer, your keys go to the device now. The paste goes on by
  itself when the prompt is back.

A paste into a program that marks pasted text goes in as one block, so only the pauses count there. The paste ends when
the connection is lost or the tab is closed. Nothing of it is sent after a reconnect.

Tested with simulated devices and tried over SSH on Windows 11, not yet with a real console.
