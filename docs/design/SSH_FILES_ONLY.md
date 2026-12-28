# SSH sessions that open files only (SFTP-110) and accounts without a terminal (BUG-313)

Many servers and devices have accounts made only to fetch files. The server signs them in, answers a request for a
terminal with one line ("This service allows sftp connections only.") or with an exit status of 1, and closes that channel.
Up to 1.0.1 MyXterm always asked for a terminal first, so with the built-in engine such an account gave no files at all.

## What the person sees

- **Open as: Terminal / Files only** in the session editor of an SSH session. "Files only" opens the two-panel Commander tab
  directly, as FTP and S3 sessions do. The default stays Terminal; older sessions files don't change.
- **Open files only** in the session's right-click menu and in the command palette: the same, this one time.
- In a normal terminal tab, when the account turns out to have no terminal: one line and a button **Open files** (part B).

## A. How a files-only tab is made

The connection of a files-only tab belongs to a terminal pane (`TerminalView`) that the Commander tab holds and only that tab
shows (`ssh_carrier.rs`: the "carrier"). While it signs in, whenever it asks something, and after its connection ended, the pane
is in place of the remote file list; in between the list is there. The pane never shows a terminal, because nothing asks for one:

- **Built-in engine**: `stream_spec_files` signs in like `stream_spec_linked`, opens no session channel, and waits until the
  tab closes or the connection ends. The Files worker opens its `sftp` channel on that connection.
- **System's OpenSSH**: `ssh -N -T` as a ControlMaster with a socket of its own; `RemoteCommand`, forwards, agent, X11, Kerberos
  tickets, `Tunnel` and `LocalCommand` are switched off on the command line whatever `~/.ssh/config` says. Files go over
  `ssh -s sftp` through the master, as today. `ForkAfterAuthentication=no` goes along to every `ssh` of the tab where it is known
  (OpenSSH 8.7 and later, asked once with `ssh -V`): with `yes` in the config, ssh would outlive its tab. An older ssh ends at
  an option it doesn't know, and has no such line in its config to switch off. `IgnoreUnknown` on the command line isn't used:
  it replaces the person's own, and their config then stops at the first line that needed it.
  Without a private folder for the socket (Windows) this engine can't carry files, and the tab says to use the built-in one.
- **SCP**: where there is no SFTP subsystem, the tab shows the same SCP form as the Files panel.
- **No commands** (review R1 S1): `Files::start_files_only` runs no helper command beside the SFTP channel: no host name, no
  checksum, no `tar` stream for many small files, no question for the terminal's or the temporary folder (`/tmp` is looked at over
  SFTP). SCP needs a channel with the command `scp` for each file; nothing else is run there either. Files as root can't start.
  The price: a copy over SFTP is checked by its **size**, and the transfer list says so with the reason ("size verified (no
  checksum: no commands are run on a files-only connection)"); a download that was cut off starts from the beginning, because
  its first part can't be compared; a folder of many small files goes file by file. SCP copies are still read back and compared.

Why a pane: every question of an SSH sign-in is asked there today, for both engines. The host's key (new, changed, revoked),
passwords, one-time codes, key passphrases, jump hosts, the proxy, the second press for PROD and the reconnect bar are the
**same code** as for a terminal, not a copy that could differ.

Every files-only tab begins as a tab that isn't connected yet (`ColdTab`) and goes through `connect_cold`: the team's question
about a new or moved address, "Ask for credentials on connect", the read of saved logins and the App Store edition's limits
are therefore in front of it like in front of any other tab. `SshTarget::for_files` then takes the startup command, forwards,
agent, X11 and container out of the target.

A session that was edited and leads elsewhere now isn't open in the tab that is still at the old place (`leads_there`, the rule of a
terminal's `shows_session`; review R1 B1): opening it makes a new tab, and the old one keeps its old name.

A files-only tab always has a connection of its own; it isn't shared with a terminal tab of the same session. "Open files only"
beside an open terminal signs in once more. (Files **over** the terminal's connection exist already: the Files panel and "Open in
Commander".)

### Decisions with a trade-off

| Decision | Alternative | Why |
| --- | --- | --- |
| The sign-in pane inside the Commander tab | A terminal tab in a special mode that shows files | The tab would need the special mode in every feature of terminal tabs (split, multi-input, logs, duplicate) |
| | The cards of FTP/S3 (`crates/file-login`) | Its steps know passwords and TLS certificates, not SSH's host keys, jump hosts, prompts of the server and `ssh` in a terminal. A second SSH sign-in would be a second place for security faults |
| One-time tabs aren't the session's tab: not saved in a workspace, not restored, not "already open" | Count them | A workspace would bring them back as terminals; and a click on the session has to open its terminal |
| Opened in bulk, a files-only session waits for its Connect | Let it join the queue | The same as FTP and S3 today. The queue's rules for a failed sign-in look at terminal panes |
| No helper commands | Keep them where the server allows commands | On a device the string would reach a command line that the person can't see, and "no terminal" is the promise. The alternative keeps checksums and `tar` on normal servers; there a terminal session with its Files panel has them |
| No automatic reconnect | As for terminals | A lost connection stops transfers; the person decides when they go on. The reconnect bar is there |
| Forwards, startup command, agent and X11 off | Keep the forwards | "Files only" would open ports nobody sees in a tab without a terminal |

## B. A normal terminal tab on such an account

The shell's end closes the connection of a terminal tab, and that stays so: a normal `exit` ends the tab as before. When all of
these are true, the tab also says in one line that the account seems to have no terminal, and offers **Open files**:

1. a login shell was asked for (no startup command);
2. the server refused it (or its PTY), or ended it within 5 seconds (`SHELL_GONE_WITHIN`);
3. the server ended it, by an exit status or by closing the channel, and the connection itself was still there: not a signal, not
   a lost connection, not this side;
4. nothing was typed, pasted or otherwise sent to it.

Why these: an account without a terminal is closed at once and never reads input. A person who leaves with `exit` or Ctrl+D has
typed something, which is the fact that tells the two apart; the 5 seconds only keep out sessions that a server ends for another
reason (idle time, a login script that ends later). The text of the server isn't read: it is in any language, and a server could
write anything there. When it is wrong (a login script that fails at once) the line still says only "seems", and nothing is opened
unasked.

The button opens a files-only tab as in part A, over a **new** connection. Keeping the first one alive would have meant a connection
that lives on after its tab says "ended", for a button that may never be pressed. The cost is a second sign-in; saved logins,
keys and the agent answer it without the person.

The button goes where the pane went. When the saved session was edited meanwhile and leads elsewhere, it opens nothing and says so.
A typed address keeps its whole way (jump host, proxy), and no session is made.

A server that closes the whole connection together with the shell usually gets no line: that can't be told from a refusal of the
person. When its goodbye arrives a moment after the end of the shell, the line does come (it says "seems", and the button's
sign-in then fails like the first one).
"Open files only" and "Open as" are there for it.

The system's OpenSSH doesn't tell MyXterm these facts apart, so there the line doesn't come. Its Files panel works as before.

## What a reviewer should attack

1. **A way around a question.** Every opening should pass `connect_cold`: menu, palette, tree, "Open files", a second click
   on an open tab whose connection is down. Is there one that reaches `ssh_view` without the team's question or the PROD rule?
2. **PROD.** A session marked PROD while its files-only tab is open: do renames, deletes and uploads ask at once, and does Reconnect
   arm first (`sync_ssh_files`, `press_reconnect`)?
3. **A session edited meanwhile.** Reconnect of a files-only tab whose session now leads elsewhere, or whose jump host changed:
   does it go where a terminal's would, and never with the login of the old place (`stay_in`, `moved_from`)?
4. **No shell, really.** Any channel other than `sftp` (or SCP's `exec`) on such a connection: host name, monitor, agent forwarding, X11,
   forwards from `~/.ssh/config`.
5. **The end of the connection.** Tab closed while signing in, while a key question is open, during a transfer; the app quits; the
   network goes. Does an `ssh` master, a socket or a thread remain?
6. **The system engine's socket.** Its name is unique per tab and lies in the private folder. Can a files-only tab reuse the master of
   another tab, or leave its own behind?
7. **Keyboard focus.** The list takes the pane's place when the sign-in is done. Can that take keys meant for another tab or for the
   password field?
8. **The four facts of part B.** A server that lets the shell wait 4 seconds; a paste or a broadcast into the pane before it ends;
   a tmux session as tabs. Can the line come after a normal `exit`?
