# Port knocking

Some servers keep their SSH port shut and open it only after packets to a certain row of ports (`knockd` and others).

Edit session > **Network** > **Knock first**: the ports in their order, with spaces between them. `8000/udp` is a UDP port, a
number alone is TCP:

    7000 8000/udp 9000

Before each connection of the session MyXterm sends one packet to each port, waits a moment and connects. This is in MyXterm's
own SSH engine: with the system's `ssh` the session window says so and doesn't save the row.

| Field | Meaning | Usual |
|---|---|---|
| Pause between knocks | 50 to 5000 ms. Too short, and packets can arrive in another order. | 200 ms |
| Wait after the last | Up to 10000 ms: the server needs time to open the port. | 500 ms |
| Addresses | IPv4 only or IPv6 only, for a server that listens for knocks on one of them. | both |

**What it is good for.** It hides a port from scanners. Anybody who can see your traffic can read the row and repeat it. It does
not replace keys, passwords or updates. The row is saved as plain text with the session, and it is in backups and in your sync
folder.

## MyXterm asks first

A row that came with an imported, copied or synced session is sent only after you have seen the host and the ports and pressed
**Knock and connect**. **Open all** asks once for all of them. If the host or the row changes, MyXterm asks again. A row that you
type yourself needs no question. The answer stays on this computer.

## Where nothing is sent

- Through a jump host or a proxy: the knocks would come from your computer and the connection from somewhere else. The tab and
  **Connection details** (command palette) say "Not knocked". If the jump host needs it, put the ports into the jump host's own saved session,
  in its Network page; MyXterm then knocks there first.
- Tunnels of remote desktops, Telnet and the Tunnels page that use the system's `ssh`, and Mosh: they refuse such a session.
- AI agents can't use such a session. Team folders don't carry the row.
- While another connection to the host is open, MyXterm tries the port first and knocks only if it is shut: some servers use one row
  to open and to close.

After a lost connection MyXterm knocks and connects at most four times by itself, if you have automatic reconnect on. More would
look like a port scan.

## If it doesn't connect

MyXterm can't know whether a knock was heard, and says nothing about it.

- The server must see the knocks and the connection from the same address. With two internet lines, or behind some mobile networks,
  it doesn't.
- Try a longer pause and a longer wait.
- Compare the order, and which ports are UDP.
