# Anti-idle

A firewall, a switch or a shell can end a session in which nobody pressed a key for some minutes (`exec-timeout` on network devices,
`TMOUT` in a shell). SSH's own keepalive doesn't count as a key there. For a session where you want it, MyXterm presses one now and
then.

It is off until you turn it on: Edit session > **Terminal** > **Anti-idle**. SSH, Telnet and serial sessions have it.

> The device logs idle sessions out on purpose. Keeping it awake leaves an open session on this computer. Your organisation's rules
> may forbid that.

| Field | Meaning | Usual |
|---|---|---|
| After minutes without a key | 1 to 29. Take one minute less than the device's own time. | 4 |
| What is pressed | A space and Backspace, so nothing stays on the line. Enter is for devices that count finished lines only: if the device asks a question at that moment, Enter is the answer, and in the middle of a text for a shell or a database it adds an empty line. Before the first Enter of a connection, and on a serial line before each one, a space and Backspace go out and must come back clean. | Space and Backspace |
| Ends after hours without you | 1, 2, 4, 8 or 12 hours after your own last key or click in that pane. There is no "for ever". | 2 |

A PROD session needs a tick of its own that names the host, and pressing Enter there a second one. If the session leads to another
host, port or user name later, or becomes PROD later, anti-idle is off until you turn it on again. A tab that is still connected to the old
address gets nothing of the new setting.

The setting stays on this computer. It is not part of the session: copies, imports, backups, sync and team folders don't have it.
AI agents can't turn it on.

## When a key is pressed

Only at a prompt that MyXterm knows: three commands in a row were typed at it on this connection. After that a key goes out only
when the cursor stands behind exactly this prompt and nothing else is on the line. So nothing is pressed

- in a question, a pager (`--More--`), an editor or another program that fills the screen,
- while something you typed is on the line, or a card of MyXterm waits for you,
- in a pane that is on watch only,
- when a prompt changes each time, for example with a clock in it,
- in shells that switch the cursor keys to their application mode at the prompt, as zsh does in many setups.

If a device writes a log line behind the prompt, the line no longer matches, no key is pressed, and the device may log you out.

Two seconds after the keys MyXterm looks again. If the line isn't the bare prompt, for example because the device shows `^H` for
Backspace, it stops for this connection and says so.

## What you see

The strip above the terminal shows **AWAKE**, and the tab a small clock. If it can do nothing just now, the strip says why. Point at
it for the prompt, the time of the last key and how many there were. Press it to stop for this connection.

A session log says in a line of its own that MyXterm pressed a key, so nobody reads it as yours.

## When it ends

- after the hours you chose, counted from your own last key or click. Keys from a snippet, from another pane or from an AI agent
  don't count,
- when the computer slept or its screen was locked. On Linux MyXterm can't tell that the screen is locked, so it doesn't end there.
  On macOS it relies on something that Apple doesn't document: if a new macOS changes it, only the hours and sleep end it,
- when the connection ends. A new connection starts knowing no prompt.

## Good to know

- **Configuration mode.** `fw01(config)#` becomes a known prompt after three commands, like any other. On devices with one lock for
  the configuration, a session that is kept awake there can hold the lock for hours. Leave configuration mode first.
- Which keys a device counts is up to its maker. Nobody has tried this with MyXterm on Cisco, Juniper, Palo Alto or Fortinet devices
  yet. If a space and Backspace aren't enough on yours, choose Enter.
- Telnet and serial: the device must show what you type. If it doesn't, no prompt is learned and nothing is pressed.
