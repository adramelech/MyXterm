# How is this host doing?

MyXterm can show the CPU, memory, disks and network of a Linux host you are signed in to: in full in the **Monitor** panel under
the session tree, and in short at the bottom of the window.

## The panel

View > **Commands, monitor, snippets**, then the **Monitor** side; or "Host monitor" in the command palette; or **Host monitor**
in the status bar of an SSH tab, beside the pulse. It shows the host whose tab is in front.

Nothing is sent to a host before you press **Start** for it. Then one shell command that only reads runs over the
tab's own connection and answers a question every two seconds. Nothing is installed. For a saved session Start is
remembered until you press Stop.

## In the status bar

After you pressed Start for a host you see beside its name, at the bottom of the window:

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

To take the figures away, press **Hide from the status bar** in the panel, or switch off Settings > Appearance > **Host load
in the status bar**.

While it is on, a host you pressed Start for is asked **also while the panel is closed**, as long as its tab is in front and
the window can be seen. A tab in the background or a minimized window asks nothing. On Windows, and on Linux depending on
the desktop, a window that is only covered by others counts as seen.

## PROD hosts

A PROD host waits for Start in each tab and after each new connection; the status bar changes nothing about that. Until then
its button says "PROD: not watched in this tab". Settings > Security > **Offer the host monitor on PROD hosts** turns it
off for all of them.

## When there are no figures

The button's tooltip says why:

- The session uses the system's `ssh`: the monitor needs MyXterm's own SSH engine.
- The host isn't Linux, or a menu or a network device answers instead of a shell.
- The tab is in a container: the figures would be the host's, so only the panel shows them, and says so.
- Mosh, Telnet, serial, local and remote desktop tabs have no button: there is no SSH connection to ask over.

Tabs in a window of their own have neither the button nor the figures yet.
