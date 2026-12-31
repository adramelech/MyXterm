# ssh:// and telnet:// links of other programs

A browser, a wiki or a monitoring page can have links such as `ssh://ops@web.example:2222`. MyXterm can be the program that
opens them.

## Turn it on

**Open ssh:// links with MyXterm…** in the command box shows which program opens these links now. *Use MyXterm* takes them,
*Don't use MyXterm* gives them back. MyXterm never does it by itself.

| | What *Use MyXterm* does |
|---|---|
| Windows | writes `ssh` and `telnet` under `HKEY_CURRENT_USER\Software\Classes`, for your account only. Windows may ask once which program to use |
| macOS | asks the system; it may want your consent. *Don't use MyXterm* gives the links back to Terminal |
| Linux | puts `org.myxterm.MyXterm.links.desktop` into `~/.local/share/applications` and tells `xdg-mime` (package xdg-utils) |

Not possible: the version from the Microsoft Store or the Mac App Store, and a Flatpak.

After you move MyXterm to another folder, open the window again and press *Use MyXterm* once more.

## What a link does

**Nothing connects by itself.** MyXterm shows a card with the exact user, host and port. Your saved sessions for that
address come first, with their environment (PROD, …); below them is *Connect without a saved session*. Enter alone does
nothing until you have moved to a row with Tab, and a click in the first moment after the card came is ignored, because it was
meant for something else.

If you are typing in MyXterm at that moment, no card comes: a message says that a link waits, and *Show* opens the card. At
most eight links wait.

MyXterm reads the user name, the host and the port, and nothing else:

- A **password** in the link is never used, kept or shown. The card says that there was one.
- Paths, options and everything after the port are left out.
- A link with odd characters in it, or of another kind, isn't opened; a message says so.
- Telnet isn't encrypted; the card says so each time.

While MyXterm is [locked](APP_LOCK.md), a link waits until you unlock it.

## For other programs

`myxterm --link ssh://ops@web.example:2222` does the same. It has to be the first option, and nothing after the link is read.
If MyXterm runs already, the running one shows the card.
