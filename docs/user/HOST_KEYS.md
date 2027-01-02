# SSH host keys: when a server's key changed

Every SSH server has a host key. The first time you connect, you check its fingerprint and MyXterm records the key in
your `known_hosts` file. From then on that key is how MyXterm knows it reached the same server.

## What the strip over the terminal says

The strip over an SSH terminal shows `user@host`. When MyXterm's own SSH engine found the server's key in `known_hosts`,
that is all it shows. Anything else has a word that stays even in a narrow pane:

- **connecting**: the server hasn't been checked yet;
- **new host key**: you accepted this key when this tab connected;
- **reported**: the system's OpenSSH or `mosh` program made the connection, and MyXterm repeats what that program was told.

Point at the strip for the whole text, "host key verified" included.

## "Host key changed: not connecting"

The server presented another key than the recorded one. MyXterm stops before it sends anything: no password, no key
signature. There are two explanations:

- **The server really has a new key**: it was reinstalled or replaced, its SSH keys were regenerated, or its name or
  address now belongs to another machine.
- **Someone sits between you and the server** and answers in its place.

MyXterm can't tell which one it is. Ask the person who runs the server for the new fingerprint, over a way that
doesn't go through that server, and compare it with the one on the card. If you can't confirm it, press
**Disconnect**.

## Replace the recorded key

For tabs and tunnels that use the built-in SSH engine:

1. Press **Replace key…** on the card. It lists the recorded and the presented key and every `known_hosts` line that
   goes, is rewritten or stays.
2. Tick "I know why this host's key changed". For a PROD host, or with "Always type the fingerprint" turned on
   (Settings > Security), type the last 6 characters of the presented fingerprint instead.
3. Press **Replace key and connect**. It works 5 seconds after the step opened at the earliest.

Only the presented key is recorded, and only for that host and port; other names on the same line keep their key.
MyXterm refuses, and says which line is the reason, when a certificate-authority or `@revoked` line or a line with a
wildcard covers the host, when the file can't be written, and when it changed while the card was open.

**After a replace** MyXterm is careful with that host until you act:

- MyXterm sends it no saved password by itself until you have answered a sign-in question of that host (a password or a
  code) in a tab or tunnel of the built-in SSH engine and the connection got through. This holds for tabs of both SSH
  engines, tunnels, "Run on hosts" and AI agents. A key's passphrase doesn't count: it stays on your computer and says nothing
  about the host. If only a key signs you in, this lasts until you close MyXterm.
- The first connection doesn't run the session's remote command, sets up no X11 forwarding and starts no remote
  port forward, unless you answered such a question while it signed in. The tab says so. Reconnect to have them.

A tab that uses the system OpenSSH asks for the password then and says why; typing it there doesn't end the hold. A
"Run on hosts" job doesn't run on such a host when it needs the saved password: the host's row says to sign in from a
tab first, and the other hosts run.

## Hosts with a certificate

If `known_hosts` has an `@cert-authority` line for a host, the host can prove itself with a certificate instead of a
recorded key. See [SSH_CERTIFICATES.md](SSH_CERTIFICATES.md).

## Remove a recorded key

**Tools > "SSH keys and known hosts"** lists the recorded hosts. **Remove…** on a line takes it out; the next
connection to that host asks you to check its key like the first one did. A line of a PROD host, or one with a wildcard
or an exclusion, is confirmed by typing.

This is also the way for a tab that uses the system OpenSSH, whose card has no Replace button. Lines marked
`@revoked` or `@cert-authority` are not removed here: edit the file yourself.

## `known_hosts.old`

Before MyXterm replaces or removes a line, it keeps the previous file next to it as `known_hosts.old`, as
`ssh-keygen -R` does. There is one such file: the next replace or removal overwrites it. To undo the last change, copy
it back over `known_hosts`.

## AI agents and "Run on hosts"

Replacing a changed host key, or removing one, doesn't update an AI agent's grant or a "Run on hosts" job. Both stay
pinned to the old key and refuse the host until you review the grant or start the run again.

A reviewed grant pins the new key, but an agent's connection still sends no saved password to that host, or to a jump
host whose key was replaced, until you have signed in to it yourself as described above. Until then an agent's command
that needs the saved password doesn't run, and the agent is told that you must open the session in MyXterm first.
