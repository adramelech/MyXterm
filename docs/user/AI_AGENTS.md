# AI agents (MCP): let a coding agent run commands through MyXterm

> **Status: preview (issue #357, MCP-001), in the macOS and Linux release builds since 0.1.5.** It is off until you turn
> it on in Settings. Windows builds don't have it yet. Tell us what works and what doesn't in the issue.

MyXterm can act as an MCP server (Model Context Protocol) for AI tools on your own computer, such as OpenCode and
Claude Code. The agent asks; **you approve every connection and every command inside MyXterm**. Nothing listens on the
network: the agent starts a small helper, `myxterm mcp`, that talks to the running MyXterm app through a private
channel on this computer.

## What an agent can do

- `list_profiles`: see the saved SSH sessions you granted to it, with their environment class.
- `run_command`: run one command on a granted session. You see the exact command, the host and what the agent says
  about it (its reason and the result it expects) in an approval card in MyXterm; nothing is sent until you approve it
  there.
- `command_status`, `cancel_command`: follow or withdraw a request.

It cannot type into your terminals, read your passwords or keys, change sessions, grants or settings, or touch PROD
sessions: an agent can't be granted a PROD session at all, and a session without an environment tag counts as PROD.

## Safety rules you can rely on

- **Off by default.** You turn it on in Settings, pair each tool, and allow agents again after every start of MyXterm.
- **Grants** are per tool and per session, for LAB and STG sessions only, and they expire (8 hours for LAB, 1 hour
  for STG by default, 7 days at most). A grant pins the session's host, user, jump hosts, proxy and host key; if any
  of these changes, the grant is suspended until you review it. Replacing a changed host key doesn't update the
  grant, and after you review it no saved password goes to that host for an agent until you have answered a sign-in
  question of the host yourself: see [HOST_KEYS.md](HOST_KEYS.md).
- **Every command needs your approval** in MyXterm. For LAB and STG sessions you can allow the **exact same** command
  to repeat for a few minutes; any different byte needs a new approval. Every run signs in to the host again.
- **When the command runs a script on the host**, such as `cd /srv/app && ./deploy.sh`, the card names the file and has
  **Check the file**: see below.
- **Output is data.** What the host prints goes back to the agent with control characters removed and in its own
  field, marked as coming from the remote host. If the output contains a password or key MyXterm knows for that host,
  the whole result is withheld and the agent is paused.
- **Audit log.** Every request, decision and result is written to a hash-chained log under your session-logs folder
  (`agents/`), before anything is sent to a host.
- The agent runs as you on your computer. These rules protect your servers from a confused or misled agent; they do
  not protect MyXterm's files from a program that is already running as you.

## Commands that run a script

"The same command" is not the same action if the script it starts was changed. For the common forms (`./deploy.sh`,
`bash /opt/x.sh`, `cd /srv/app && python3 job.py`) MyXterm finds the file's name in the command and puts it on the card.

- **Check the file** (⌘I, Ctrl+I) signs in to the host now, reads that one file over SFTP and disconnects.
  The command is not run. The card then shows the real path, the size, the time of the last change by the host's clock,
  the SHA-256 and whether the content is the same as the last time you checked it. **Show the file** shows the content
  with line numbers; characters you can't see and bytes that are not text are drawn as codes.
- When you approve, MyXterm reads the file again before it sends the command. If it is not the file you checked, nothing
  runs, and the agent is told that the file changed. The next card for that file says so too.
- MyXterm also reads the file when you approve without checking it, only to write its SHA-256 into the audit log. The
  content is never stored.
- If you allow the command to repeat, the file is read before every run. When it changes, nothing runs and repeating ends.
- If MyXterm can't read the file (no SFTP, no permission, larger than 256 KiB), you can still approve one run, but not a
  repeat. The same goes for a command that seems to run a file when MyXterm can't tell which.

What this does **not** promise:

- The file can change between the reading and the run, and a program on the host can time that. A shell also reads a
  script while it runs, so lines added meanwhile run too.
- Only this one file is checked, not what it loads, downloads or builds.
- The host's shell start-up files decide what `cd`, `bash` and `PATH` mean, a path without a leading `/` may be looked up
  in another folder, and another machine may answer to the same name.
- Size and time are what the host says.
- MyXterm doesn't judge the content. And when the card says nothing about a file, that only means MyXterm didn't
  recognise one. Such a command (`make deploy`, a script found through `PATH`) can still be allowed to repeat, and
  nothing ties the repeats to any file.
- On a host that forces one command on every sign-in (`ForceCommand`, or `command="…"` on the key), reading the file
  most likely starts that command once more. We have not tried this yet.

## Setup

Pairing a tool in MyXterm's Agents page gives it a client id such as `opencode-7f3a` and shows the snippet to paste.
The path to the program is:

| System | Path |
| --- | --- |
| macOS | `/Applications/MyXterm.app/Contents/MacOS/MyXterm` |
| Linux | `myxterm` (or the full path of the binary) |

### OpenCode

In `opencode.json` (your project) or `~/.config/opencode/opencode.json`:

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "myxterm": {
      "type": "local",
      "command": ["myxterm", "mcp", "--client", "opencode-7f3a"],
      "enabled": true
    }
  }
}
```

OpenCode 2 reads this too. Its own way to write it puts the entry under `mcp.servers` and has no `enabled`.

### Claude Code

```sh
claude mcp add myxterm -- myxterm mcp --client claude-code-91c0
```

or in a project's `.mcp.json`:

```json
{
  "mcpServers": {
    "myxterm": {
      "type": "stdio",
      "command": "myxterm",
      "args": ["mcp", "--client", "claude-code-91c0"]
    }
  }
}
```

### What the agent sees while it waits

The first `run_command` usually answers `pending_approval` with a `request_id`; the agent then calls
`command_status` until the status is final. If MyXterm is not running or agents are off, calls answer
`app_not_running`; start MyXterm (and allow agents for this run) and ask the agent to try again.

Statuses: `completed` (any exit code), `rejected`, `expired`, `timed_out`, `cancelled`, `withheld`, `not_started`
(nothing reached the host; also when the script a command runs is not the one you checked, `file_changed`) and `outcome_unknown` (the command may have run: check before retrying).

## Not verified yet

Claude Code was tried by hand on macOS (a command approved, another rejected). Not tried: OpenCode, Linux, and how each
tool's own call timeout interacts with the wait for your approval. Checking a script's file is covered by automated tests
against a real `sftp-server`; not tried by hand on any system yet. See `docs/design/MCP_SERVER.md` (sections 15, 16 and 20) for the full design and the test plan.
