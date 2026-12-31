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
