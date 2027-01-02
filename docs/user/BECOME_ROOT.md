# Become root after sign-in

Edit session > Advanced > **Become root after sign-in** runs `su -` or `sudo -i` instead of the login shell. `su` asks for root's
password, `sudo` for yours. You type it in the tab, or you let a button do it.

## The button

With the **built-in SSH engine** a session can have a saved password for that question. When the question is there, the line above the
terminal shows **Send root password**. One press types the password once. The shortcut is ⌥⌘U on macOS and Ctrl+Shift+F7 on Windows and
Linux; you can change it in Settings > Keyboard. MyXterm never sends the password by itself.

**What you should know first.** Whoever controls your account on the server can imitate the question and gets what is sent, just as
when you type it. MyXterm makes sure that it is the right server and that you pressed the button. It can't make sure that `su` or `sudo`
over there is the real one. If that worries you, sign in as root with a key instead.

An AI agent that works on the server with the same account can change what that account runs, and so bring about a false question
at your next sign-in. Give agents an account of their own.

### Set it up

1. Save the password on the Credentials page. Its host list has to name the server (no `*`). For `su -` the login is `root` or empty,
   for `sudo -i` it is your user name on the server.
2. Connect to the server once, so that MyXterm knows its key.
3. Edit session > Advanced: choose `su -` or `sudo -i`, then the password under it, and answer the question with **Allow**.

Passwords that a password manager keeps can't be used for this yet.

### When there is no button

- The session uses the system's `ssh`. The session editor offers to switch it to the built-in engine.
- The server shows another key than the one it had when you chose the password. Check the key, then choose the password again.
- You connected to a server whose key was new, or that only a certificate vouches for.
- The tab was opened by MyXterm (a workspace, several sessions at once, a reconnect). Click in the terminal once.
- You typed, pasted or sent something first, or the question is older than two minutes.
- The question isn't one MyXterm knows. `sudo` gets a text of its own from MyXterm. For `su` MyXterm knows the usual questions in about
  20 languages, and your login shell on the server has to be a usual one (`sh`, `bash`, `zsh`, `dash`, `ksh`).
- The pane is watch only.

### On PROD

The first press asks, the second one sends.

### Wrong password

If the server refuses the password, or the connection ends before the result is known, the button stays away until you say in the session
editor that the password is right. That way a wrong password isn't sent again and again until the account is locked.

### Where it is kept

The password stays in your computer's password store. The session has only its name, the server's keys and whether the last result is known.
None of that is synced, shared with a team or taken from an import or a restored backup.

Some servers show a star for each character (`pwfeedback` of `sudo`). Then the length of the password is on the screen and in the
session log.

If the server shows the password in the terminal although it shouldn't, MyXterm blanks it on the screen, writes `[not logged]` into the
session log in its place and tells you. If the server sent so much meanwhile that some of it was in the log already, MyXterm says that,
too: then change the password.
