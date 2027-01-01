# SSH agents: Bitwarden, 1Password, Pageant and others

An SSH agent holds your private keys and signs with them, so that MyXterm never sees a key. Password managers such as
Bitwarden and 1Password have one built in.

## Which agent MyXterm asks

With the **system's `ssh`** (what tabs use on macOS and Linux unless you choose otherwise) `ssh` finds the agent itself, by
its own rules.

With **MyXterm's SSH engine** (what tabs use on Windows), in this order:

1. `IdentityAgent` in `~/.ssh/config` (on Windows `%USERPROFILE%\.ssh\config`), for this host or for all;
2. the one in the environment variable `SSH_AUTH_SOCK`;
3. on Windows the agent of OpenSSH, then Pageant.

For example, for Bitwarden on macOS or Linux, and none for one host:

```
Host old-switch
    IdentityAgent none

Host *
    IdentityAgent ~/.bitwarden-ssh-agent.sock
```

As in OpenSSH, the first line that fits a host counts. `Host` is compared with the address in the session, and for a session
from the `~/.ssh/config` group with its name there. `~`, `%d`, `%h`, `%n`, `%p`, `%r`, `%u`, `${VARIABLE}`, `$VARIABLE`, `SSH_AUTH_SOCK` and
`none` are understood. Where MyXterm can't work out what the file says, for example
because of `Match exec`, it asks the usual agent.

**This is the only line of `~/.ssh/config` that MyXterm's engine uses.** Addresses, keys, jump hosts and the rest come from
the session.

- Jump hosts are asked with the agent of the host behind them.
- **Run on hosts** and the page **SSH keys** use what the file says for every host.

## The agent isn't asked, or not the right one

- Open **SSH keys** and press the button that asks the agent. It lists the keys the agent offers.
- If signing in fails, the tab says what was tried. "agent (…, not answering)" means that nothing listens at the path in
  `IdentityAgent`: is the password manager running, unlocked, and its SSH agent switched on?
- A server closes the connection after a few keys that don't fit. Choose the key file in the session (its `.pub` file is
  enough), then only that key of the agent is used.

## Agent forwarding

Forwarding lets a server use the keys of your agent while you are connected. For now only the system's `ssh` can do it: tick
**Agent forwarding** in Edit session > Advanced. It is off by default, because whoever is root on that server can use your
keys as well. To only pass through a server, use a jump host instead.
