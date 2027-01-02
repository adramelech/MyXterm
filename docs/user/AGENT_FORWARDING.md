# Use your SSH keys on a server (agent forwarding)

With **Agent forwarding** in a session's Advanced settings, programs on the server can use the keys in the SSH agent of
this computer: `ssh` and `scp` from the server to other computers, `git` over SSH, signed git commits. The keys stay on
your computer.

It is off until you turn it on, for each session by itself.

## What it means

While you are connected, the server can sign in to other computers **as you**, and sign git commits. It can't copy your
keys. Whoever is root on the server, or has taken it over, can do the same.

If you only want to pass through a server, use a **jump host** instead: then the server in the middle sees no key and
can't use one.

## How the keys may be used

| Choice | What happens |
|---|---|
| **Ask before each use** (the default with MyXterm's SSH engine) | A card in the pane says which key and, if the request names it, which computer. Allow it once, for 10 minutes or for this connection; or refuse. |
| **Without asking** | The server uses the keys as it likes. It asks all the same on your first connection to a host, when nobody has typed for 10 minutes, and after more than 30 signatures in a minute or 500 in a connection. |

| Keys | |
|---|---|
| **The key that signed in** (the default) | The server sees and uses only the key that opened this session. |
| **Chosen keys** | Their fingerprints, as `ssh-add -l` shows them (`SHA256:…`). |
| **All keys** | Everything in the agent. |

The card never takes the keyboard, Enter and Space don't answer it, and its buttons need a moment after it comes up or moves. Click a button, or run **Answer the SSH agent
question** in the command palette and press `1` (once), `2` (10 minutes), `3` (this connection) or `Esc` (refuse). No
answer for a minute is a no. After three refusals in a row, forwarding is off until you connect again.

Allow a request only if you have just started it yourself. A server that was taken over can wait for the moment when you
expect a question.

"For 10 minutes" and "for this connection" hold for one key and one kind of use, and end when nobody has typed in a pane
of the connection for 10 minutes. After an automatic reconnect every use is refused until somebody has typed there.

**On hosts marked PROD** each use is asked for, also with "Without asking", and there is no "for this connection". The system's
`ssh` can't ask, so a PROD session with forwarding on doesn't connect with it (see below).

**AI agents**: where an AI agent may run commands on the same host as the same user, every use asks, and the card says so.

## What is always refused

- Data that is neither a sign-in to an SSH server nor a signature made by `ssh-keygen -Y sign` (which git uses).
- Adding, removing and locking keys: the server can't change your agent.
- Keys that you haven't forwarded.
- Old RSA signatures with SHA-1, unless the session allows old algorithms; then the card says so.

Keys with a destination (`ssh-add -h`) keep their limits: MyXterm tells your agent where the connection goes.

## Where you see it

`AGENT` in the pane's strip means that the server can use the agent now; `AGENT 3` that it has signed three times in this
connection. **Connection details** lists the uses and, apart from them, what was refused and how often. The server can read the
list of the forwarded public keys without a question.

## Where it isn't used

Run on several hosts, commands of AI agents, the host monitor, helper commands in containers and the Files panel never
forward the agent, whatever the session says. Neither do sessions from an import: they come with forwarding off, and the
import says which ones had it on.

## The system's ssh

On macOS and Linux a session uses the system's `ssh` unless you choose MyXterm's SSH engine. The system's `ssh` can't ask
and can't choose keys:

- A session that is set to ask, or has chosen keys, doesn't connect there; the pane says so. Turn on MyXterm's SSH engine
  for it in the Advanced settings.
- With **Without asking** it forwards all keys and asks nothing.
- A session marked **PROD** with forwarding on doesn't connect there, whatever is chosen: use MyXterm's SSH engine, which
  asks for each use, or turn forwarding off.
- If your own `~/.ssh/config` has `ForwardAgent yes` for the host, `ssh` forwards the agent too. The strip shows `AGENT`.
  For a session marked PROD whose switch is off, MyXterm turns it off, and a note in the pane says so.

MyXterm's SSH engine never takes `ForwardAgent` from `~/.ssh/config`.

## Which agent

The one your session signs in with: `SSH_AUTH_SOCK`, `IdentityAgent` of `~/.ssh/config`, on Windows also the OpenSSH agent
service and Pageant. On the server, `echo $SSH_AUTH_SOCK` shows whether forwarding works. The server needs
`AllowAgentForwarding yes`, which is its default.
