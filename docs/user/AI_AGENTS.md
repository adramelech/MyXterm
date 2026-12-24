# AI agents (MCP): let a coding agent run commands through MyXterm

> **Status: in development (issue #357, MCP-001).** The pieces described here are being built in steps. Release builds
> do not contain the feature yet: the `myxterm mcp` command and the Agents page arrive with steps 2 and 3, and until
> then the setup below does not work. This page describes the design so you can follow along and comment on the issue.

MyXterm can act as an MCP server (Model Context Protocol) for AI tools on your own computer, such as OpenCode and
Claude Code. The agent asks; **you approve every connection and every command inside MyXterm**. Nothing listens on the
network: the agent starts a small helper, `myxterm mcp`, that talks to the running MyXterm app through a private
channel on this computer.

## What an agent can do (first version)

- `list_profiles`: see the saved SSH sessions you granted to it, with their environment class.
- `run_command`: run one command on a granted session. You see the exact command, the host and the agent's stated
  reason in an approval card in MyXterm; nothing is sent until you approve it there.
- `command_status`, `cancel_command`: follow or withdraw a request.

It cannot type into your terminals, read your passwords or keys, change sessions, grants or settings, or touch PROD
sessions: an agent can't be granted a PROD session at all, and a session without an environment tag counts as PROD.

## Safety rules you can rely on

- **Off by default.** You turn it on in Settings, pair each tool, and allow agents again after every start of MyXterm.
- **Grants** are per tool and per session, for LAB and STG sessions only, and they expire (8 hours for LAB, 1 hour
  for STG by default, 7 days at most). A grant pins the session's host, user, jump hosts, proxy and host key; if any
  of these changes, the grant is suspended until you review it. Replacing a changed host key (on the
  sign-in card, or in Tools > "SSH keys and known hosts") doesn't update grants or a "Run on hosts" job: both stay
  pinned to the old key and refuse the host until you review the grant or start the run again.
- **Every command needs your approval** in MyXterm. For LAB and STG sessions you can allow the *exact same* command
  to repeat for a few minutes; any different byte needs a new approval.
- **Output is data.** What the host prints goes back to the agent with control characters removed and in its own
  field, marked as coming from the remote host. If the output contains a password or key MyXterm knows for that host,
  the whole result is withheld and the agent is paused.
- **Audit log.** Every request, decision and result is written to a hash-chained log under your session-logs folder
  (`agents/`), before anything is sent to a host.
- The agent runs as you on your computer. These rules protect your servers from a confused or misled agent; they do
  not protect MyXterm's files from a program that is already running as you.

## Setup (when the feature is available)

Pairing a tool in MyXterm's Agents page gives it a client id such as `opencode-7f3a` and shows the snippet to paste.
The path to the program is:

| System | Path |
| --- | --- |
| macOS | `/Applications/MyXterm.app/Contents/MacOS/MyXterm` |
| Windows | `C:\Program Files\MyXterm\myxterm.exe` (or `myxterm.exe` if it is on your PATH) |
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
(nothing reached the host) and `outcome_unknown` (the command may have run: check before retrying).

## Not verified yet

Claude Code and OpenCode end to end, Windows and Linux, and how each tool's own call timeout interacts with the wait
for your approval. See `docs/design/MCP_SERVER.md` (sections 15, 16 and 20) for the full design and the test plan.
