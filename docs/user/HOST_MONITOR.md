# How is this host doing?

MyXterm can show the CPU, memory, disks and network of a Linux host you are signed in to: in full in the **Monitor** panel under
the session tree, and in short at the bottom of the window.

## The panel

View > **Commands, monitor, snippets**, then the **Monitor** side; or "Host monitor" in the command palette; or a click on the
pulse in the status bar of an SSH tab. It shows the host whose tab is in front.

It starts by itself once you are signed in: one shell command that only reads runs over the tab's own connection and
answers a question every two seconds. Nothing is installed on the host; the host may log the command.

The figures and the names of disks and processes can be copied: drag over them, then Ctrl+C (macOS: Command+C) or right-click >
**Copy**. What is copied are the figures of that moment.

## Turning it off

- **For one session**: Edit session, under "Sign in with", untick **Show the host's load (CPU, memory, disks, network)**.
  Then no command runs on that host for it. **Stop** in the panel does the same for the session in front, **Start** turns
  it on again. For a connection that isn't saved, Stop holds until it ends.
- **For all PROD hosts**: Settings > Security > **Host monitor on PROD hosts**. An administrator can set this by policy.
- **In the status bar**: **Hide from the status bar** in the panel, or Settings > Appearance > **Host load in the status
  bar**. Hosts are then asked only while the Monitor panel is open.

## In the status bar

You see beside the name of the host in front, at the bottom of the window:

| | |
|---|---|
| CPU | all CPUs together; pointing at it shows the load |
| MEM | memory in use |
| DISK | the fullest disk; pointing at it says which one |
| NET | received and sent per second, all interfaces together |

- A click on any of them opens the panel. The keyboard stays in the terminal. With the keyboard: "Host monitor" in the
  command palette.
- A dash means "not known yet". After a change of tab you see dashes until that host has answered: never the figures of the
  tab before, and never old ones. When the connection ends the figures go.
- In a narrow window they give way one by one, the network first, the CPU last, and all of them before the host's name.

The host is asked **also while the panel is closed**, as long as its tab is in front and the window can be seen. A tab in the background or a minimized window asks nothing. On Windows, and on Linux depending on
the desktop, a window that is only covered by others counts as seen.

## When there are no figures

The button's tooltip says why:

- It is turned off for this session, or for PROD hosts.
- The session uses the system's `ssh`: the monitor needs MyXterm's own SSH engine.
- The host isn't Linux, or a menu or a network device answers instead of a shell. A saved session's host that answered so
  once isn't asked again by itself; Start in the panel tries it again.
- The tab is in a container: the figures would be the host's, so only the panel shows them, and says so.
- Mosh, Telnet, serial, local and remote desktop tabs have no button: there is no SSH connection to ask over.

Tabs in a window of their own have neither the button nor the figures yet.

## Many hosts on one page

**Board of hosts** in the command palette, or **Watch on the board of hosts** in the right-click menu of a folder in the session
list. You choose up to 100 saved SSH sessions; the choice is kept. Each host has a row with its state, CPU, load, memory,
fullest disk and network, and a line of the last three hours. A click on a column's title sorts: the highest figure comes first.

- The board begins with the list of hosts. Beside each one you chose it says how it would be signed in to: the account, the way
  there, and the key, agent or saved login. Nothing is connected to before you press **Watch**.
- MyXterm uses the connection of an open tab to the host, if the tab is signed in as the account of the session. Without one, the
  board signs in with what the session has saved. It never asks you anything and never accepts a host key: a host that needs you
  says so in its row, and **Open tab** signs in there as usual.
- A host of **PROD** is never signed in to by itself: open a tab to it, or press **Connect** below its row. One press is one try;
  when the connection ends, the next one needs a press again.
- A saved login that one host refuses, or leaves without an answer, isn't sent to any other host. The button of a host that needs it,
  "Use the login … again", allows it once more. The same holds for an SSH agent that waits for a touch or a confirmation.
- Each host is asked every 10 seconds, by the same command that only reads as in the panel, and only while the board can be
  seen. The button **Ask every 10 s** takes 30 or 60 seconds instead. Behind another tab or in a minimized window nothing is
  asked, and the board's own connections close after ten minutes.
- The hosts log each sign-in, and a host with auditing also each question. MyXterm writes a line of its own about each sign-in
  into the folder of the records of "Run command on hosts", `run-on-hosts/board-<year>-<month>.jsonl`: time,
  session, host, account, way, kind of sign-in and result, never a password.
- A host that doesn't answer keeps its row, marked, and is tried again more and more rarely. The others don't wait for it.
- **Mark from** sets from which percentage CPU, memory and disk get a mark. The CPU has to stay over it for a minute. There is
  no sound and no notification.
- The history is kept in memory only and is gone when the board closes. A gap in the line means that nobody asked.

## Processes

**All processes…** in the Monitor panel, or "Processes of this host…" in the command palette, lists the processes of the Linux host
in front. Type to search by name, command, account or number; a click on a column's title sorts. The list is read when it opens
and when you press Refresh.

- **End process…** asks the process to end, so that it can save its work. **Force to end…** ends it at once.
- **Priority…** changes its nice value: the lower the number, the more of the CPUs it gets. Only root may lower it.
- The question names the host, the account that is signed in there, the process and its number. If that number belongs to another
  process by then, or the process runs another program, nothing is done.
- On a PROD host you type the name and the number of the process first. To end the service that takes the connections to the host you
  type them everywhere: without it nobody can sign in any more.
- MyXterm doesn't use sudo: other accounts' processes can be changed when you are signed in as root only.

## Graphics cards

A host with NVIDIA cards and `nvidia-smi` also shows each card's load, memory and temperature, read every 10 seconds in the panel and
every minute on the board. Other hosts aren't asked for it and show nothing.
