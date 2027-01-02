# Links (OSC 8) and prompt marks (OSC 133)

## Links

Programs can print text that links somewhere else (OSC 8): `ls --hyperlink=auto`, `gcc` diagnostics, `systemctl`,
`git`, `delta` and others. MyXterm shows such text normally; when you point at it, it is underlined and a plate at the
bottom of the pane shows **the address it really goes to**, with the host in bold. The text on screen is chosen by the
program and can say anything; the plate is what counts.

Nothing opens on its own. ⌘-click (macOS) or Ctrl-click (Windows, Linux) a link, or use **Links on screen…** in the
palette (Tab moves between links, Enter activates, C copies the address, Esc ends). What happens depends on the kind of
address:

| Address | What ⌘/Ctrl-click does |
|---|---|
| `https://` / `http://` with a normal host | opens in your browser |
| … whose text names a different host, or whose address hides the host (`good.com@evil.example`, `%`-escaped host) | a card shows the full address; Enter opens |
| `mailto:` `ssh:` `sftp:` `ftp:` `tel:` `telnet:` `rdp:` `vnc:` | a card shows the full address; Enter opens it with your system's app |
| `file://` from a local shell, for a file on this computer | a card; Enter **shows** the file in Finder / the file manager (never opens or runs it) |
| `file://` from a remote session, or naming another machine | never opens (Copy only) |
| `javascript:` `data:` `vbscript:` `ms-…:` `smb:` `shell:` `search-ms:` and similar | never opens (Copy only) |
| anything else | a card with **Copy** first; O opens it with your system's handler; Enter does nothing |

Limits: an address longer than 2083 characters, with spaces or non-ASCII characters, or without a proper scheme is not
treated as a link (the text still shows). A session keeps at most 4096 link addresses (1 MB); the oldest are forgotten
first and their text stops being a link.

`ssh:` and `telnet:` links come back to MyXterm if it is [the program for them](OPEN_LINKS.md): then you see its own card.

Plain web addresses without OSC 8 open from a card after ⌘/Ctrl-click, and **Links on screen…** lists them too. If a command on the
server waits for the answer of the link, the card can [bring it there](BROWSER_SIGN_IN_BACK.md).

## Host addresses

⌘-click (Ctrl-click on Windows and Linux) an IP address, `address:port` or `name.domain:port` in the text. A card shows what
each choice would open; nothing connects until you choose one:

| Key | Opens |
|---|---|
| Enter | **SSH**: the address goes into the connection box, where you can add a user name; Enter there connects |
| T | **Telnet** in a new tab, on the port in the text or 23 |
| W | **Web page** in a new tab. `https://`, but `http://` on ports 80, 3000, 5000, 8000, 8008, 8080 and 8888 |
| P | **Ping** in Network tools, with the address filled in; Enter starts it |
| C / Esc | copies the address / closes the card |

The connection starts from your computer, not from the host in that terminal: an address that only that host can reach needs a
session with a jump host. Addresses that mean another machine here than there (`127.0.0.1`, `0.0.0.0`, multicast,
`fe80::…`) get no card.

## Prompt marks

If your shell marks its prompts (OSC 133), MyXterm can:

- jump to the previous / next prompt: **⌘↑ / ⌘↓** (macOS), **Ctrl+Shift+PgUp / PgDn** (Windows, Linux), also in the
  palette;
- show a small red square in the left margin next to the prompt of a command that failed (exit code not 0);
- copy the output of the last command: **Copy last command output** in the palette;
- copy a command together with what it printed: **Copy command and its output** in the palette. It takes the last command that
  ran; after you went back with **Previous prompt**, the one at the top of the pane. The prompt is left out if the shell marks
  its end (`133;B`, as in the lines below);
- offer commands you ran before while you type: [Command suggestions](COMMAND_SUGGESTIONS.md), off by default;
- tell you when a long command ended in a tab in the background: [Alerts](ALERTS.md).

The terminal stays a normal terminal: there are no command blocks, and copying, searching and logging are the same
with or without marks. Marks are hints from the shell: a program can print fake ones, so they only move the view and
colour the margin, never run anything.

Not available yet in local shells on Windows.

### fish

Recent fish versions (4.0 and later) send these marks themselves.

### bash (`~/.bashrc`)

```bash
__myxterm_d() { printf '\033]133;D;%s\007' "$?"; }
PROMPT_COMMAND="__myxterm_d${PROMPT_COMMAND:+;$PROMPT_COMMAND}"
PS1='\[\033]133;A\007\]'"$PS1"'\[\033]133;B\007\]'
PS0='\033]133;C\007'
```

`__myxterm_d` must come first in `PROMPT_COMMAND` so it sees the command's exit code. `PS0` needs bash 4.4 or later.

### zsh (`~/.zshrc`)

```zsh
__myxterm_d() { print -n "\e]133;D;$?\a" }
__myxterm_c() { print -n "\e]133;C\a" }
precmd_functions=(__myxterm_d $precmd_functions)
autoload -Uz add-zsh-hook
add-zsh-hook preexec __myxterm_c
PS1=$'%{\e]133;A\a%}'"$PS1"$'%{\e]133;B\a%}'
```

Put these lines after any prompt theme so the theme doesn't replace `PS1` afterwards.

## If something looks wrong

`MYXTERM_PTY_PARSER=alacritty` (environment variable, set before starting MyXterm) switches local shells on macOS and
Linux back to the previous parser for this release: links are then not filtered and prompt marks are not recorded.

## Your own highlighting

**Settings › Terminal › Highlight output › Your own words…** (or **Your own highlighting…** in the command box) gives words a
colour of your choice in every terminal: a customer, a circuit number, a host you must not touch. Capital letters don't matter,
and a word is found only on its own: `BGP` isn't found inside `eBGPv4`. For parts of words and variants, turn on
**Pattern (regular expression)**, e.g. `vlan ?(10|20)\b`.

Your rules win over the built-in colours. Paste a line of output into the last field to see how it will look. Only the picture on
the screen changes: copied text, session logs and what the server gets stay as they are. There can be 50 rules.

**Tell me when it appears** also watches for the word in every session: see [Alerts](ALERTS.md#a-word-you-wait-for).
