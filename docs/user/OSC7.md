# Let the Files panel follow your terminal folder (OSC 7)

The Files panel can follow the folder your remote shell is in ("Follow terminal folder", off by default) and offers a
one-click "Go to terminal folder". It learns the folder in one of two ways.

**Linux servers, nothing to set up (since 0.1.2).** While Follow is on, each time you press Enter in the terminal
MyXterm waits 0.4 s and then asks the server where the terminal is. It runs one fixed, read-only command on its own
channel of the same SSH connection; that command reads `/proc` and finds the folder of the program in the
foreground of your terminal. Nothing is typed into your terminal, and the shell's history doesn't change. It works
in bash, sh, Check Point Expert mode and other shells with no OSC 7. It can't tell when:

- the server isn't Linux (no `/proc`), or the account can't run commands (SFTP-only accounts, network devices);
- the foreground program belongs to another user (after `sudo -i` or `su`): the panel stays where it was;
- two terminals share one connection;
- you're inside `tmux` or `screen`.

When the foreground program is `ssh`, `telnet`, `docker` or a similar client, the panel says the terminal is on a
different host and stays where it is.

**OSC 7 from the shell, on any server.** If the shell sends the standard OSC 7 sequence, MyXterm uses that and
never asks the server. MyXterm never changes remote shells by itself: add one of the snippets below to your shell's
start-up file **on the server** if you want this.

The report names the host (`$HOSTNAME` / `hostname`). The Files panel only follows it when that host is the one the
panel is bound to; after a nested `ssh` to another machine the panel says "terminal is on a different host" and stays
where it is.

## bash (`~/.bashrc` on the server)

```bash
__myxterm_osc7() {
  local p=${PWD// /%20}
  printf '\033]7;file://%s%s\033\\' "${HOSTNAME:-$(hostname)}" "$p"
}
PROMPT_COMMAND="__myxterm_osc7${PROMPT_COMMAND:+;$PROMPT_COMMAND}"
```

## zsh (`~/.zshrc` on the server)

```zsh
__myxterm_osc7() {
  printf '\033]7;file://%s%s\033\\' "${HOST:-$(hostname)}" "${PWD// /%20}"
}
autoload -Uz add-zsh-hook
add-zsh-hook chpwd __myxterm_osc7
__myxterm_osc7
```

## fish

fish 3.x already sends OSC 7 on every directory change; nothing to add.

## What MyXterm accepts

- `file://host/absolute/path`, terminated by BEL or ST; at most 4096 bytes.
- Percent-encoding is decoded (`%20` → space; UTF-8 names work). Spaces may also be sent unencoded.
- Ignored: relative paths, `..` segments, control characters and invisible format characters such as bidi overrides
  (also when percent-encoded), invalid UTF-8, an empty or odd host name, other URL schemes. Ignored reports change
  nothing.
- The host must match exactly (ignoring case). Before the server has answered `hostname`, it is compared with the host
  as the session names it; after that, with the server's own name, plus the IP address if you connected by IP. There
  are no short-name rules: `web01` does not match `web01.example.com`, so make the snippet print the same name as
  `hostname` does (the snippets above do).
- A report is only a claim: anything printed into the terminal (`cat` of a file, a log line) can contain one, and a
  nested host with the same name can't be told apart. Follow is a convenience and stays off by default.
