# Old devices: character set, Backspace, function keys, BREAK

Switches, console servers, PBXs and DOS programs don't always speak UTF-8 or know the keys of today's terminals. Four
settings of a session help: **Edit session → Terminal**.

## Character set

SSH, Telnet and serial sessions. Choose it from the list; you can type part of its name, "437" for instance. There are
the ISO 8859, Windows, DOS and KOI8 sets of European languages and the common ones of Chinese, Japanese and Korean.
Unless you choose one, it is UTF-8.

- It works both ways: what the device sends is read in it, and what you type or paste is sent in it. Session logs,
  recordings and what you copy are UTF-8.
- If you type or paste something the set has no code for, **nothing of it is sent**, and the terminal says which
  character it was. MyXterm doesn't put a `?` in its place: in a shell that is a wildcard.
- A change counts at once for open tabs of the session. Text that is already on the screen stays as it is.
- On Windows a session that uses Windows' own `ssh` can't have another set. Use the built-in engine.

Frames made of letters like `ÉÍÍ»` are DOS text: choose CP437, or CP850 in Western Europe.

## Backspace and Delete

If a device prints `^?` or does nothing when you press Backspace, switch on **Backspace sends Ctrl+H**. Ctrl+Backspace
then sends the other code. **Delete sends DEL (127)** is for devices that print `~` or `[3~` for the Delete key. When you
type into several terminals at once, each gets the code of its own session.

## Function keys

If F1 to F12 do nothing on the device or print characters, choose another set on the same page:

- **xterm** (the usual one) and **VT220** differ in F1 to F4. VT220 is what PuTTY sends if nothing is changed there.
- **Linux console** differs in F1 to F5.
- **SCO** has codes of its own for all twelve keys, also with Shift and Ctrl.

## BREAK

**Send BREAK** (⌥⌘B, on Windows and Linux Ctrl+Shift+F9) holds a serial line in BREAK for the time set in the session. In
a Telnet session it sends Telnet's own BREAK key, and in an SSH session the BREAK request of SSH; a console server passes
both on to the device behind it. A server that doesn't know the request ignores it, and MyXterm can't see which. With the
system's own `ssh` instead of the built-in one it isn't possible. Be careful: many routers stop and go to their boot
monitor when they get a BREAK on the console.

## Terminal type

See the first setting on the same page. Choose vt100 if a device prints stray characters.
