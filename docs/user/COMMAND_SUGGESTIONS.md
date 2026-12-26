# Command suggestions

MyXterm can offer commands you ran before while you type. It is off by default: **Settings > Terminal > Command
suggestions**.

- **On a key only**: **⌘J** (macOS) or **Ctrl+Shift+J** (Windows, Linux), or "Suggest a command" in the command box,
  opens a short list at the cursor: the newest commands that start with what you typed, then your snippets. ↑ and ↓
  choose, Enter puts the command on the line, Esc closes; any other key closes the list and is typed as always.
- **While typing**: the rest of the newest matching command also shows in grey after the cursor. **Right** or **End**
  takes all of it, **⌥→** (macOS) or **Ctrl+→** one word. Every other key goes to the shell as before.

Taking a suggestion only types it. It never presses Enter.

## What is offered

- Commands you typed in MyXterm **on this host with this login, since MyXterm started**. They are the ones Tools > Command history
  shows: kept in memory only, gone when you quit. If you pause recording there, nothing new is offered either.
- Snippets of one line without variables.
- Never: anything typed while the terminal didn't show it (passwords), lines that look like they hold a password, a
  token or a key, and commands of another host. Local tabs that keep their own history offer only their own.

Nothing is sent anywhere, and no AI is involved.

## What it needs

MyXterm must know for sure what you have typed. For that the shell has to mark its prompts (OSC 133); a plain prompt is
never guessed at. Put these lines at the end of the start-up file **on each server** (and on your own computer for local
tabs). They mark the prompt, and they name the host, so MyXterm knows when you are back after an `ssh` to another one.

bash (`~/.bashrc`):

```bash
__myxterm_d() { printf '\033]133;D;%s\007\033]7;file://%s%s\033\\' "$?" "${HOSTNAME:-$(hostname)}" "${PWD// /%20}"; }
PROMPT_COMMAND="__myxterm_d${PROMPT_COMMAND:+;$PROMPT_COMMAND}"
PS1='\[\033]133;A\007\]'"$PS1"'\[\033]133;B\007\]'
PS0='\033]133;C\007'
```

zsh (`~/.zshrc`):

```zsh
__myxterm_d() { print -n "\e]133;D;$?\a\e]7;file://${HOST:-$(hostname)}${PWD// /%20}\e\\" }
__myxterm_c() { print -n "\e]133;C\a" }
precmd_functions=(__myxterm_d $precmd_functions)
autoload -Uz add-zsh-hook
add-zsh-hook preexec __myxterm_c
PS1=$'%{\e]133;A\a%}'"$PS1"$'%{\e]133;B\a%}'
```

If you already have the lines from [prompt marks](LINKS_AND_PROMPTS.md) or [OSC 7](OSC7.md), replace them with these.

## When nothing shows

Press the key: the bar over the terminal says why.

- **No marks**: see above. Local shells on Windows can't pass them on yet, and most network devices have none.
- **Tab, an arrow key or the shell's own history was used on this line**: MyXterm can't follow what the shell did with
  it. The next line works again.
- **Another host**: after `ssh`, `docker exec` and similar commands nothing is offered until the shell names the first
  host again (the OSC 7 part of the lines above) or you reconnect. An alias or a script that goes to another host is
  noticed only if the shell there names its host too.
- **PROD and administrator tabs** never show grey text, because a stray arrow key would take it. The list works.
- **Something stands after the cursor**: fish and zsh-autosuggestions draw suggestions of their own, and a prompt can
  have a part at the right edge. The grey text stays away then; the list works.
- **Several panes get what you type** (multi-input), or a full-screen program runs.

The grey text is drawn over the terminal and is not part of it: copying, searching, session logs and saved output never
contain it. Screen readers don't read it either; use the list.

Tried on Windows 11 with bash on a Linux server. Not verified yet: zsh, and MyXterm on macOS or Linux.
