# Mosh sessions

A Mosh session goes on after the computer sleeps or changes its network. MyXterm can open one in two ways:

| Client | Where | What it is |
| --- | --- | --- |
| mosh on this computer | macOS, Linux | The `mosh` program you installed. The default where there is one. |
| Built in (preview) | Windows, macOS, Linux, App Store edition | MyXterm's own Mosh-compatible client. Nothing to install on your computer. |

Choose with **Mosh client** under **Edit session > SSH login**. On Windows and in the App Store edition there is only the
built-in one.

## What the host needs

- `mosh-server` (the package is called `mosh`), and a UTF-8 locale.
- A UDP port that the firewall lets in: 60000 to 61000 unless you set another range in **UDP ports**.
- SSH straight to the host. Mosh sends UDP to it, and UDP can't go through a jump host or a proxy.

If the host doesn't find `mosh-server` by itself, write its full path into **Path of mosh-server**. The path and
the ports belong to that host: when a team or a synced computer moves the session to another one, both are cleared.

## The built-in client

It signs in as an SSH tab does: the same check of the host key, the same sign-in card, the same keys. SSH ends once the
host answers over UDP.

It is a preview. What to know before you rely on it:

- **The session ends when MyXterm closes or updates.** It can't be taken up again later. For work that must outlive
  MyXterm, start `tmux` on the host.
- There is no local echo yet, so on a slow line you see what you type after one round trip.
- No scrollback: Mosh sends the screen, not all output. For the same reason there is no session log.
- No files panel, tunnels or ZMODEM. Open an SSH session to the same host for these.
- The picture is at most 500 columns by 200 rows.

### When the host doesn't answer

The strip above the terminal says **Not confirmed for 3 s** or **last heard from {host} 12 s ago**, and **Keys aren't taken**.
What you see is then the last screen that arrived. What was sent before may still arrive when the connection is back.

After more than 30 seconds, a night with the lid closed for example, MyXterm sends no input again before the host is back. It
first asks the host what it has. If something you typed before the gap is missing there:

- In a **PROD** session, and in a tab that is locked, nothing is sent by itself. A question over the terminal says how many bytes
  you typed how long ago. **Send now** sends them, **Close tab** ends the shell on the host without them. Keys don't answer it.
- In every other session it is sent, and a note says how much arrived late. That can be up to 8 KB, also the start of a paste.

A host that stays silent is asked less and less often, down to once a minute. Press any key to ask at once; a change of
network does the same. The key itself isn't sent.

### Pasting a lot of text

Mosh carries input in small pieces and waits for the host to confirm them, so a long paste takes a while: about a second for
30 KB when the host is 200 ms away and back. The strip says how much is left, and **Esc** stops it.

On a line that loses packets a paste takes longer. When the host confirms nothing for a moment the paste waits, and goes on when
the host answers. New keys aren't taken meanwhile.

If the host confirms nothing for 6.5 seconds (up to 10 on a very slow line), or the computer slept longer than that, the paste ends there. The strip and a note
say how many bytes went out; the rest is dropped and never sent later. The last bytes may not have arrived, so look at the screen
before you paste again. The shell on the host learns that the paste is over, also when you stopped it with **Esc**, before anything
you type next.

### AI agents

Agents can't use a Mosh session yet. Give them an SSH session to the same host.

Closing a tab ends the shell on the host if the host can be reached. MyXterm also tells the host when a session couldn't start
or broke off. If not, the shell stays there until mosh-server gives
up: after 7 days, unless the host sets `MOSH_SERVER_NETWORK_TMOUT`. MyXterm says so before it closes the tab.

**A crash, a power cut, or ending MyXterm by force leaves the shell of every Mosh tab on its host**, for the same 7 days. MyXterm
can't say it then, and nobody can use those shells again, because their key is gone. To end them, sign in and look for
`mosh-server` with `pgrep -a mosh-server`. A shorter time on the host helps: `MOSH_SERVER_NETWORK_TMOUT=172800` is two days.
