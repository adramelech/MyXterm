# Built-in MCP server for AI agents (MCP-001, issue #357), design proposal

Status: **revision 2, with the revision-3 notes of section 20** (2026-12-19). Decisions: ADR-0016. Implementation of v1
started on 2026-12-19 behind a compile-time feature (section 20).
Feature row: `MCP-001` in `docs/features.toml` (P2, planned). Requested in GitHub issue #357 by `omomit`.

Revision 2 follows an independent security review of revision 1 (2026-12-17). The review's required changes are
numbered M1–M15 and its recommendations S1–S12; section 19 maps each one to where this document handles it. The
biggest change: revision 1 set "malware running as the same user" aside as out of scope, but for this feature the agent
**is** a same-user process (section 2), and the design is rebuilt around that.

Rules this design must keep, and where it keeps them:

| Rule or promise | Source | Section |
|---|---|---|
| The agent gets a session handle, never a password or key | issue #357 reply | 6, 9, 10 |
| Remote output is untrusted input to the agent (prompt injection) | issue #357 reply | 6.1, 11 |
| Command approval sits in MyXterm, always on for PROD | issue #357 reply | 7, 8 |
| Per-profile grants, immediate revocation, timeouts | issue #357 reply | 7 |
| Local audit log of every command and its exit code | issue #357 reply | 12 |
| Agent sessions are their own visible tabs; the user can take over or stop them | issue #357 reply | 8 |
| Listeners bind loopback only; secrets only in the OS keychain (or the opt-in vault) | constitution §5, ADR-0003, ADR-0008 | 5 |
| One auth broker per connection; prompts in-pane; no background event moves focus | UI_SPEC §3, §6 | 8, 9 |
| Production safety is cross-cutting; AI off unless opted in; no "dangerous command" interceptor by default | UI_SPEC §5 | 7, 8 |
| Remote commands from MyXterm itself are constants; data travels out of band | ADR-0006 | 6.4, 17 |
| Idle means 0 %; bounded everything; the terminal hot path is untouched | constitution §4 | 13 |

## 1. The request

The requester wants MyXterm to act as a local SSH session broker for AI coding agents, mainly **OpenCode** (Claude Code
and other MCP clients should work the same way). Two modes are required:

1. **Structured command execution**: run a command on a saved SSH profile and get stdout, stderr and the exit code.
2. **Persistent interactive sessions** with a PTY: sudo prompts, interactive CLIs, tools that expect a terminal.

The issue also asks for: off by default; explicit per-profile permission; no credential exposure; configurable approval
for connections and commands; separate policies for PROD, STG and LAB; an audit log; session timeouts; immediate
revocation; the existing host-key verification; reuse of existing profiles, jump hosts, credential storage and the SSH
engine; agent sessions shown in the GUI and stoppable by hand.

## 2. Premise: the agent is a same-user process

OpenCode, Claude Code and similar agents run local shell commands as the user. A model that is wrong, or that has been
steered by text it read on a remote host (prompt injection), can therefore do anything a same-user process can do
(`THREAT_MODEL.md` AT7), without any malware being involved. This document calls that party **AT10, the agent**, and
treats it as having every AT7 ability.

### 2.1 What follows from that

- **Client identity is not a boundary.** Every program the user runs, the agent's shell tool among them, can start
  `myxterm mcp --client <any paired id>`. On Windows the bridge then reads that client's token for the caller;
  on macOS and Linux there is no token at all (5.2). Whatever is granted to **any** paired client
  is therefore available to **every** agent, on every OS. Per-client grants exist for attribution and to keep a
  cooperative agent inside its task; the UI never presents them as separation between agents.
- **Files are not a boundary.** The agent can edit `agent_grants.toml`, `sessions.toml`, `settings.toml`,
  `known_hosts` and the audit files. So:
  - nothing that **loosens** approval is ever read from disk (7.1);
  - host keys for agent connections are pinned in the grant, not taken from `known_hosts` (7.3);
  - a change to a profile or a label definition that would make approval looser suspends the grant (7.4);
  - the audit log detects accidental damage, not rewriting by the agent (12).
- **Controls that hold against the agent** are the ones that live only in the running app and need a human at the
  keyboard: approval cards, the in-memory approval state, the class rules in code, pinned identities checked at connect
  time, visible tabs, revocation. Everything in this design is judged against that list.

### 2.2 What MyXterm adds, and what it does not

This feature **keeps a well-meaning agent on a visible, approved path even when remote text tries to steer it**. It
does not contain an agent that is hostile on the local machine. With a local shell, the user's `~/.ssh` folder and a
running SSH agent, an agent can reach every host that accepts those keys without going through MyXterm at all.

What MyXterm adds:
- one visible, approved and audited path to hosts;
- access to hosts the agent could not reach alone: password-only sign-in, passphrase-protected keys, jump chains and
  proxies saved in MyXterm, with the secret never leaving MyXterm;
- a human approval in MyXterm, outside the agent, for every connection and every command in v1.

What it does not add: containment of an agent that decides to bypass MyXterm. The documentation and the Agents page say
so in one sentence: "MyXterm controls what agents do through MyXterm. It cannot stop a program running as you from using
your SSH keys directly."

## 3. Goals and non-goals

**Goals**
- An agent can list the profiles it was granted, run commands on them, and (from v2) drive an interactive shell, using
  the profiles, jump chains and credentials the user already has in MyXterm.
- The agent never receives a password, passphrase, private key, OTP or MCP token, and cannot cause MyXterm to type one
  on its behalf.
- Every connection and every consequential action passes a policy check in the running app and, in v1, a human approval
  in MyXterm. The agent cannot change its own grants through MyXterm, and a grant changed on disk can at most produce
  approval cards.
- The human can see every agent session as a tab, read what the agent reads, take over, stop, and revoke in one click.
- Every request, decision and result (exit code, sizes) is recorded in a local, hash-chained audit log. It **notices
  accidental damage, cut-off files and partial edits. A program running as you, the agent included, can rewrite it
  without being noticed** (12).
- Zero cost when off: no socket, no thread, no UI beyond the setting.

**Non-goals**
- MyXterm does not host or call a model. No sampling, no built-in assistant (that is `AI-001`, separate).
- No network-reachable server. Nothing listens on a non-loopback address, ever.
- No ad-hoc hosts: the agent can only use saved profiles it was granted; it cannot pass `user@host`.
- No local shells, Telnet, serial, RDP or VNC sessions for agents. SSH profiles only.
- No claim that MyXterm can tell a safe command from a dangerous one. Approval and grants are the controls; command
  lists (v1.1) only save clicks.
- No containment of a hostile local agent (2.2). Section 11 states what such an agent can and cannot do through
  MyXterm.

## 4. Architecture and process model

### 4.1 Overview

```text
 OpenCode / Claude Code                     MyXterm app (the instance that owns agents)
 ┌──────────────────┐                       ┌──────────────────────────────────────────────────────────────────┐
 │ MCP client       │                       │                                                                  │
 └──────────────────┘                       │  agent service (only while the master switch is on)              │
          ▲ │ stdio (JSON-RPC, MCP)         │  ├─ IPC endpoint: Unix socket in a checked 0700 dir /            │
          │ ▼                               │  │   per-user, per-logon-session named pipe (Windows)            │
   `myxterm mcp --client X`                 │  ├─ policy core: grants, class rules, limits (memory)            │
   bridge process (no GUI)                  │  ├─ approval queue ──▶ approval cards in agent tabs              │
   ├─ MCP framing, schemas                  │  ├─ agent connections ──▶ SSH engine (own connection             │
   └─ typed frames over local IPC ─────────▶│  │   per client × profile), output taps                          │
                                            │  └─ audit writer (single writer, hash-chained JSONL)             │
                                            │                                                                  │
                                            └──────────────────────────────────────────────────────────────────┘
```

- The **bridge** is a subcommand of the same `myxterm` executable, started by the agent as its MCP server. It opens no
  window and loads no GPU code. It speaks MCP on stdin/stdout and forwards typed requests to the running app. It holds
  no policy: the app validates everything, because any same-user process can talk to the IPC endpoint directly.
- The **agent service** lives in the app because approvals, tabs, sign-in cards and take-over need the GUI. If no
  instance owns the service, the bridge returns `app_not_running` ("MyXterm is not running, or agents are turned off");
  it never starts the app by itself in v1.
- **Crates** (constitution §5, separate crates with typed interfaces):
  - `crates/agent-policy`: grants, class rules, exact-repeat windows, rate limits, the audit chain. No UI, no I/O
    besides the grants and audit files; fully unit-tested.
  - `crates/mcp`: MCP JSON-RPC framing, tool schemas, the bridge, the IPC frame codec and handshake.
  - `crates/sessions`: the one environment-class function (7.4), next to the existing labels code.
  - `apps/desktop`: agent tabs, approval cards, the Agents settings page, wiring to `crates/ssh`.
- **Session API reused**: `crates/ssh` `connect` with the existing `Broker`, `Connection::exec_command` (exact command
  bytes, no PTY, stdin closed at once, the path Run on N hosts uses), `Connection::open_shell(Pty)` for interactive
  sessions (v2), `ChannelEvent::{Data, Stderr, ExitStatus, ExitSignal, Eof}`, `open_sftp` for later file tools.

### 4.2 One owner per data folder

The app has no single-instance mechanism today. (The updater takes an `instance.lock` to decide which instance counts
for crash detection; it does not stop a second instance.) Exactly one process may hold the endpoint, the approval
queue, the grants file and the audit sequence for a data folder, so:

- The instance that turns the service on takes an exclusive **owner lock**, `agents.lock` in the data folder (`flock` on
  Unix, `LockFileEx` on Windows), and holds it while the service runs. The OS releases it if the process dies.
- Another instance that finds the lock taken does not start an endpoint. Its Agents page shows the state read-only and
  says which window owns agents; it never writes grants or audit records.
- The endpoint name is derived from a hash of the data folder's canonical path, so two portable copies, or a portable
  copy beside an installed one, never collide. On Windows the pipe name also includes the logon session id (the same
  user in two RDP sessions).
- On Unix a stale socket file is unlinked only by the instance that holds the owner lock. A second instance never
  unlinks or rebinds the socket.
- Two-instance tests on all three OSes, including a portable copy, are part of the v1 gate (15).

## 5. Transport

### 5.1 Decision: stdio in v1, loopback HTTP later and optional

| | stdio (chosen for v1) | Streamable HTTP on 127.0.0.1 (later, opt-in) |
|---|---|---|
| Listening port | none | yes, loopback only |
| Who can reach it | any same-user process (2.1); no other user | any local process, any local user, browsers (DNS rebinding) |
| Secret on the client side | none on macOS and Linux; on Windows the bridge reads it from Credential Manager | a bearer token in the client's config or environment (outside MyXterm's control) |
| Lifetime | tied to the agent process | independent |
| Works for an agent in a container, WSL or VM | no | yes, with port forwarding the user sets up |
| Requested in the issue | yes | no |

Both OpenCode and Claude Code document local MCP servers over stdio, so v1 ships stdio only. (Behaviour with real
clients is **not verified**; see 16.)

**HTTP rules, when it comes** (v3 or later, and only after its own review): bind `127.0.0.1` / `::1` only, never
configurable to another address; random port chosen at start and shown on the Agents page; `Authorization: Bearer
<token>` required on every request; the `Host` header must be the loopback address and port; any request carrying an
`Origin` header is refused (no browser access, no CORS). MyXterm keeps only a hash of an HTTP token; the user copies the
token once into the client's secret storage, and the Agents page says plainly that MyXterm cannot protect that copy.

### 5.2 Local IPC between the bridge and the app

**macOS and Linux**
- A Unix domain socket in a per-user control directory: `$XDG_RUNTIME_DIR/myxterm/` on Linux when that variable is set,
  otherwise a folder inside the user's data folder; never a path in a shared `/tmp`. The socket file name is a short
  hash, so the path stays under the Unix socket path limit (104 bytes on macOS); if it still would not fit, the service
  does not start and the Agents page says why.
- Both sides check the directory before use: owned by the current uid, mode 0700, not a symlink (checked with `lstat`
  on the directory and on each parent MyXterm created). The bridge refuses to connect otherwise.
- The app checks the peer uid of every connection (`getpeereid`, `SO_PEERCRED`) and refuses any other user.
- **No token on macOS and Linux.** Only a process of the same user can create a socket in that directory, and against a
  same-user process a token adds nothing (2.1). Dropping it also means an agent can never make a headless bridge pop up
  a Keychain prompt, and Linux needs no Secret Service for agents.

**Windows**
- A named pipe `\\.\pipe\myxterm-agents-<hash>`, where the hash covers the user's SID, the logon session id and the
  data folder path (4.2).
- The app creates it with `FILE_FLAG_FIRST_PIPE_INSTANCE`, `PIPE_REJECT_REMOTE_CLIENTS` and a DACL that grants only the
  current user.
- Pipe names are machine-global, so another account could create the name first (squatting). Therefore:
  - the bridge opens the pipe with `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`, so a squatting server cannot
    impersonate the user with `ImpersonateNamedPipeClient`;
  - the bridge checks the server process's owner (`GetNamedPipeServerProcessId`) as a **hint only** (PID reuse makes it
    racy);
  - the handshake in 5.3 is the real server authentication. Nothing is sent before it succeeds.
- Behaviour with an elevated app and a medium-integrity bridge, two accounts and two logon sessions is **not verified**
  (16).

**Both**
- **Frames**: `u32` length prefix, at most 4 MiB, versioned typed messages with `deny_unknown_fields`. Oversized or
  malformed frames close the connection and are audited once per client per minute (no log flood).
- The endpoint exists only while the master switch is on. Turning it off closes it and every bridge connection.

### 5.3 Windows handshake

Key: the client's 256-bit token `k` (5.5). HMAC-SHA-256, standard construction, no new crypto. Every field is
length-prefixed in the transcript so no two transcripts can be confused.

1. Bridge → app: `hello { version, client_id, nonce_b }` (32 random bytes).
2. App → bridge: `nonce_s` (32 random bytes) and
   `proof_s = HMAC(k, "myxterm-agent/1 server" ‖ version ‖ client_id ‖ nonce_b ‖ nonce_s)`.
3. Bridge checks `proof_s` (constant-time); on failure it closes the pipe and sends nothing else. Then
   `proof_b = HMAC(k, "myxterm-agent/1 bridge" ‖ version ‖ client_id ‖ nonce_b ‖ nonce_s)`.
4. App checks `proof_b`; only then are requests accepted.

Both nonces exist before either proof is computed, and the role label differs, so neither side can pass off the other's
proof as its own, and no proof is valid in another session. The token never crosses the pipe. What this buys: a
squatting endpoint run by **another account** learns nothing it can use and receives no requests. It does not
authenticate the client against a same-user process (2.1).

### 5.4 Rules for the bridge process

- It writes **nothing but protocol frames** to stdout, ever. The panic hook, logs and any update notice go to stderr.
- It branches off in `main` before the GUI or GPU is touched, like `myxterm --proxy-connect` today, and never runs the
  update check.
- It needs no console window on Windows: a GUI-subsystem executable works with inherited pipe handles, as the existing
  `--proxy-connect` stdio relay shows. Whether real clients start it in a way that keeps that true (a client may wrap
  the command in a shell or a console host) is **not verified**; a separate console-subsystem helper is the fallback.

### 5.5 Clients and pairing

1. The user turns on **Settings → AI agents → Allow AI agents to use MyXterm** (off by default; lockable off by policy).
2. On the Agents page, **Add client…** asks for a name ("OpenCode on this laptop"). MyXterm creates a client id (random,
   128 bits, shown as a short slug such as `opencode-7f3a`). On Windows it also creates a token: 256 bits from the OS
   CSPRNG, stored only in Windows Credential Manager (`CRED_PERSIST_LOCAL_MACHINE`, ADR-0003 layout, account
   `mcp-client/<client id>`), never written to a file, shown, logged or put in a client config.
3. The page shows a configuration snippet with the executable's full path and `--client <id>`, with a Copy button.

A client id is **not a secret** and **not a boundary**. The Agents page says, next to the client list: "Any program
running as you can use any paired client. Agents together can reach everything granted below." The page lists that
union (profiles and their class) above the per-client lists.

**Rotation and revocation**: "Reset token" (Windows) replaces the item and disconnects the client's bridges. "Remove
client" deletes the item, revokes every grant of that client, closes its connections and cancels its pending approvals
at once.

The `clientInfo` an MCP client reports in `initialize` (name, version) is self-reported. The UI always names the paired
client and shows the reported name only as "reports itself as …", rendered as inert plain text.

### 5.6 Configuring the clients

Snippets as the Agents page would produce them (the path is filled in per OS and install type). **Neither is verified**
against a running client; the prototype checks both on all three OSes (15).

OpenCode (`opencode.json` in the project, or the global OpenCode config):

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "myxterm": {
      "type": "local",
      "command": ["/full/path/to/myxterm", "mcp", "--client", "opencode-7f3a"],
      "enabled": true
    }
  }
}
```

Claude Code (user scope, stdio):

```sh
claude mcp add myxterm --scope user -- /full/path/to/myxterm mcp --client claude-code-91c2
```

The snippets contain no secret, but the client id is not one either: an MCP configuration inside any repository the
agent opens can name any id. Prefer user-scope configuration over committing it to a project, and treat a project that
ships a `myxterm` MCP entry like any other untrusted configuration.

## 6. Tools

### 6.1 Rules common to every tool

- **Handles, not hosts.** The agent names a profile by its `profile_id` (the session's stable id) from `list_profiles`,
  and (v2) an interactive session by the `session_id` MyXterm returned. Every call is checked against the current
  grants and the current class at the moment it runs, not when the handle was issued.
- **Errors** are typed (`not_granted`, `grant_expired`, `grant_suspended`, `revoked`, `rejected`, `expired`,
  `client_paused`, `host_key_mismatch`, `sign_in_needed`, `sign_in_failed`, `busy`, `limit`, `withheld`,
  `taken_over`, `secret_prompt_pending`, `audit_unavailable`, `app_not_running`), with a short human sentence. Errors
  never include secrets, file contents, or why a host key did not match.
- **Provenance.** Every result that carries remote data puts it in fields named `remote_*` or `output`, and the tool
  description tells the model that this text comes from the remote host and is not instructions. This helps a
  well-behaved agent; nothing relies on it (11).
- **Tool descriptions are compile-time constants.** No profile name, folder, label or other user- or import-derived text
  is ever placed in a tool description.
- **Output sanitising** (all text returned to the agent, and the same text shown in the agent tab): invalid UTF-8
  replaced and counted; terminal escape sequences (CSI, OSC, DCS, APC) removed in `stream` text; other C0/C1 controls
  except `\n` and `\t` shown as `\x1b`-style escapes; Unicode bidi controls, zero-width characters and tag characters
  (U+E0000 block) shown as `\u{…}` escapes, so hidden text is visible to the agent and to the human in the same form.
  **Profile and folder names** get the same treatment in `list_profiles` (they can come from imports, TB6).
- **Known-secret hits** withhold the whole result (section 10). Results carry no redaction count or position.
- **Caps and time bounds** on every input and output (below). Defaults can be lowered per grant, never raised above
  the maximums.
- **Backpressure.** Agent output never slows the terminal and never makes MyXterm buffer without bound: exec output is
  drained into a capped head and tail buffer (the middle is counted and dropped, so the remote command is not stalled or
  killed by a full window); interactive output (v2) goes into a per-session ring of 1 MiB that drops the oldest bytes
  and reports how many. A hard drain ceiling (256 MiB per command) closes the channel if a command never stops printing.
- **Long waits.** MCP clients time out tool calls. A call that waits for approval, sign-in or a slow command returns
  `pending_approval` or `running` with a `request_id` after at most `wait_s`, and the agent continues with
  `command_status`. MCP progress notifications are sent when the client supplied a progress token.
- **MCP features not used**: sampling, and elicitation for approvals (an approval asked through the agent's own UI would
  sit inside the agent, which is exactly what MyXterm must not trust). Tool annotations (`destructiveHint` and so on)
  are set but MyXterm relies on none of them.

### 6.2 Tool list

| Tool | Phase | Inputs (limits) | Output |
|---|---|---|---|
| `list_profiles` | v1 | `filter` (≤ 100 chars), `limit` (default 100, max 500), `cursor` | Granted, unexpired, unsuspended profiles only: `profile_id`, `name`, `folder` (both sanitised), `environment` (label and class LAB/STG/PROD), `address` (`user@host:port`, present only when the grant shows addresses), `via` (jump hop names), `capabilities`, `approval` (`each`, or `repeat_window_open` while one is open), `expires_at`. Never credential ids, key paths, notes, proxy settings or host-key fingerprints. |
| `run_command` | v1 | `profile_id`; `command` (UTF-8, 1 B–16 KiB, no NUL); `timeout_s` (1–600, default 120); `max_output_bytes` (1 KiB–1 MiB, default 64 KiB, shared by stdout and stderr); `wait_s` (0–55, default 50); `reason` and `expected` (optional, ≤ 200 chars each, unverified) | `request_id`; `status` (`pending_approval`, `connecting`, `running`, `completed`, `rejected`, `expired`, `timed_out`, `cancelled`, `withheld`, `failed`); `exit_code`; `exit_signal`; `stdout`, `stderr`; `stdout_bytes`, `stderr_bytes` (totals); `truncated`; `duration_ms`; `host` (`profile_id`, `name`, `environment`, and `address` only when the grant shows it); `note` (the human's rejection note, if any); `audit_seq`; `audit_degraded` (12) |
| `command_status` | v1 | `request_id`, `wait_s` (0–55) | As `run_command` |
| `cancel_command` | v1 | `request_id` | Withdraws a pending approval, or closes a running channel. The result and the tab say that closing an exec channel does not signal the remote process, which may keep running or stop half done |
| `session_open` | v2 | `profile_id`; `cols` (20–500, default 120); `rows` (5–200, default 40); `wait_s` | `session_id`, `status` (`pending_approval`, `open`, `sign_in_needed`, …), `host` |
| `session_write` | v2 | `session_id`; `text` (≤ 4 KiB, printable characters and `\t` only: raw control bytes are refused); `keys` (named keys after the text: `enter`, `tab`, `escape`, `backspace`, arrows, `ctrl-c`, `ctrl-d`, `ctrl-z`, …; ≤ 16); `wait_s` | `write_id`, `status` (`sent`, `pending_approval`, `rejected`, `expired`, `withdrawn`, `secret_prompt_pending`, `taken_over`, `closed`), `audit_seq` |
| `session_read` | v2 | `session_id`; `view` (`stream` or `screen`); `since` (cursor); `max_bytes` (≤ 256 KiB, default 32 KiB); `wait_ms` (0–30,000, default 2,000); `quiet_ms` (settle time, default 300) | `output` (stream) or `screen` (`rows`, `cols`, `cursor`, `lines`, `alternate_screen`); `cursor`; `dropped_bytes`; `state` (`running`, `secret_prompt_pending`, `taken_over`, `withheld`, `closed` with exit status) |
| `session_close` | v2 | `session_id` | Final state. The tab stays open, marked closed, until the human closes it |
| `list_sessions` | v2 | none | This client's open sessions and pending requests |
| `file_list`, `file_stat`, `file_read`, `file_write` | v3 | to be specified with v3 and reviewed then | Paths travel in the SFTP protocol, never in a shell string (ADR-0006); writes through the existing safe-save path; every write approved outside LAB auto-allow |

There is deliberately **no tool** to change grants, settings, environment labels, host keys or credentials, or to read
another tab's scrollback.

### 6.3 How the two modes differ

- **Command mode** (v1) uses one SSH `exec` channel per command, without a PTY, with stdin closed. Exit codes and
  separate stderr are exact. Prompts cannot appear: `sudo` without a cached or passwordless rule fails, which is the
  safe outcome. The agent should use `sudo -n` in this mode, and the tool description says so.
- **Interactive mode** (v2) uses one PTY shell channel per session: the agent sees what a terminal shows (stdout and
  stderr mixed, echo included) and has no exit code per command. It exists for what command mode cannot do: password
  prompts answered by the human, interactive CLIs, network-device shells without an exec channel.

### 6.4 What MyXterm itself sends

The command bytes are the agent's and are sent exactly as approved (the same bytes the card showed; the request is
immutable after it is queued). MyXterm adds nothing to them: no wrapper, no `sudo -S`, no quoting. That keeps ADR-0006
intact: MyXterm never builds a remote command string around untrusted data.

## 7. Grants

A **grant** gives one paired client access to a scope, with capabilities, limits, pins and an expiry. Approval is not
part of what a grant stores (7.1).

### 7.1 What is stored on disk, and what lives only in memory

Stored in `agent_grants.toml` in the data folder (0600 in a 0700 folder; no secrets):
- client id, scope (7.2), capabilities (`exec` in v1), limits, expiry;
- the pins taken when the human created the grant (7.3): connection identity, host keys, class and label definition.

Never stored; held only in the memory of the owning instance and switched on by the user inside the app:
- "approve this exact command again" windows (7.6);
- from v1.1, LAB auto-allow and allow-list auto-approval;
- the paused state of a client.

So each app start begins with every grant at "approve each", whatever the files say. A grant file written by someone
else therefore yields, at most, approval cards. Revision 1's HMAC "grant seal" is dropped: on Windows and Linux its key
would be readable by the agent, so it cost complexity without protecting anything that the file permissions do not.

MyXterm cannot reliably tell whether a grant on disk was written by itself, and does not claim to. Instead:
- While the master switch is on, the status bar shows a **non-hideable plate**: "Agents on · 2 clients · 5 profiles".
- On the first bridge connection after each app start, the status-bar plate turns into "Agents: review grants", and
  the Agents page lists **every** grant with a Revoke button on each row. Nothing moves focus. Requests wait in the
  queue until the user has looked at that list and dismissed it once.

### 7.2 Scope (v1)

- One profile; or a **folder snapshot**: the profiles of a folder taken when the human clicked, stored as a list of
  profile ids. Profiles added to the folder later are **not** covered; the Agents page lists them as "Not in the grant:
  3 sessions added to this folder later" with an Add button, and adding them is a new human action.
- No environment-label scopes and no "includes sessions added later" in v1: with those, an import (TB6), a merge or a
  hand edit would silently widen what an agent can reach.
- Grants never cover local shells, Telnet, serial, RDP, VNC, or profiles on the system OpenSSH engine (shown as
  unavailable with the reason).

### 7.3 Pins

When the human creates a grant, MyXterm resolves the profile and records, per profile:
- host, port, user, credential id, identity-file path, engine;
- the **resolved** jump chain: each hop's host, port, user and credential id (the `jump` field is an OpenSSH-style
  destination list resolved with defaults that can change, so the result is pinned, not the text);
- proxy kind, host, port and credential id, and the `proxy_command` argument vector;
- the **SHA-256 host-key fingerprint of the target and of every hop**. If a hop or the target has no verified key yet,
  the grant editor connects once with the human present, through the normal host-key prompt, before the grant can be
  saved;
- the environment class and the label definition it came from (7.4).

Agent connections accept only the pinned keys (section 9); `known_hosts` is not what lets them in. Any change to a
pinned value (profile edit, label edit, import, merge, a different key presented) **suspends** the grant: pending
requests are withdrawn, the grant's connections are closed, calls fail with `grant_suspended`, and the Agents page asks
the human to review the change. Confirming takes new pins. Every suspension and confirmation is audited.

### 7.4 Environment class: one function, positive LAB

Today the code has two tests that disagree: `myxterm_sessions::is_prod_tag(None)` is false ("unclassified, never PROD"),
while `runon::plan::Env::from_tag` treats an unset tag as PROD but knows only four built-in aliases, not custom
production-like labels. Agents get **one** function, in `crates/sessions`, used by every agent check and every agent
plate:

- **PROD** when there is no tag or an empty one, when the tag is one of the PROD words, or when its label is
  production-like. This includes the existing fail-closed state, in which unreadable label definitions make every
  non-built-in tag production-like.
- **LAB** only if the label has been **explicitly marked lab-class by the user** in Settings → Environment labels. No
  label is lab-class by default, the built-in `lab`, `dev` and `test` included.
- **STG** when the tag is a built-in non-production word (`staging`, `stage`, `stg`, `lab`, `dev`, `test`) or a
  **defined** custom label that is not production-like.
- **PROD** for every other tag: a free-text tag that is neither a built-in word nor a defined label (`prod2`, `dr`)
  is unclassified, exactly like an unset one (revision-3 note, R2-M2).

A property test checks that no input maps an unset or empty tag to anything but PROD. Run on N hosts should move to the
same function later; that is a separate change with its own tests.

What the grant records is the class together with the label definition it was derived from (name and flags). A change
that would make the class looser for a granted profile (profile edit, label-definition edit such as clearing
`production_like` or marking a label lab-class, an import or merge that replaces the tag) suspends the grant (7.3). A
change to a stricter class applies at once and needs no confirmation; on PROD in v1 it simply makes the profile
ungrantable.

Because only labelled hosts are grantable, users will be tempted to mark labels lab-class just to get access. The
grant editor therefore spells out what the class allows: "LAB: a later version lets you run commands here without
approving each one."

### 7.5 Environment rules

| | PROD (and unset) | STG | LAB |
|---|---|---|---|
| Grantable | from v2, after the preconditions in 14 | v1 | v1 |
| Connection | approved each time (section 9) | approved each time | approved each time (v1.1: may pass without a card under auto-allow when sign-in needs no interactive factor) |
| Commands | every command | every command | every command |
| Exact-repeat window (7.6) | never | yes | yes |
| Auto-allow, allow-lists | never | never | v1.1, memory only, opt-in per grant |
| Grant lifetime | at most 8 hours | default 1 hour, at most 7 days | default 8 hours, at most 7 days (no "no expiry") |
| Creating the grant | typed confirmation: the human types the host name | one click | one click |

The class rules are code, not settings: no file, setting or policy can make PROD looser.

### 7.6 Approve this exact command again

The only loosening in v1, STG and LAB only, memory only:
- "Approve this exact command again for 5 / 15 / 60 minutes" covers the **identical bytes** on the **same grant,
  profile and connection** (a new connection ends the window), at most **20 more runs** inside the window. The button says so: "Same command again: 20 runs at most, next
  15 minutes."
- No prefix matching and no "similar" commands in v1. Two commands that start with the same words can do entirely
  different things, because what follows is often a script, an option that runs a program, or a path.
- A window ends on revoke, suspension, pause, any class change, a new connection, app restart, and when its run count
  is used up. "Connection" here is the client's connection to MyXterm (the bridge). Every run opens an SSH connection
  of its own and signs in again (9), so a window also releases a saved password for each of its runs; the card says so.

**When the command runs a file on the host** (added 2026-12-25 after a user's request and an independent review):
identical bytes don't mean the same action if `./deploy.sh` changed in between.
- MyXterm recognises the common forms: a path as the command, or as the argument of `sh`, `bash`, `python3` and the
  like, after an optional `cd <dir> &&`. When the command seems to run a file but MyXterm can't tell which, the card
  says so and offers no window. When nothing is recognised the card says nothing, which is not a statement that no file
  is run.
- **Check the file** on the card signs in as the pinned identity, reads that one file over SFTP (a regular file, at most
  256 KiB, 10 s) and disconnects. The card returns on a new render with the real path, size, the host's modification
  time, SHA-256 and a comparison with the human's own last check of that file since MyXterm started, whatever spelling
  of the path the command used; **Show the file** shows the content, bytes that are not text as codes. What a run read is
  never the baseline: the human didn't see it. After a run was refused because of a changed file, the next card for that
  file says so before any click and takes the longer arming delay, like a card whose check found a change.
- The file is read again on the run's own connection right before the command is sent. If its real path or hash is not
  what the human checked, nothing is sent and the agent gets `file_changed`.
- A window on such a command is bound to the file read in the approved run and opens only once that command was sent. If
  the file could not be read, the command still runs once and no window opens. When a later run finds another file,
  nothing is sent and the window ends.
- At most 10 checks per client in 5 minutes. A check doesn't count as an approval. The agent can't ask for one and
  MyXterm doesn't report one; it can notice one, because a second `run_command` during the reading answers `busy`.
- A program in `/bin`, `/sbin`, `/usr/bin` or `/usr/sbin` written with its folder counts as its bare name: no file is
  named, and repeating works as for `systemctl status nginx`.
- The audit log records the click, each reading (path, size, SHA-256), a changed file, and that the content was opened.
- What the hash doesn't promise is listed in `docs/user/AI_AGENTS.md`.

### 7.7 Allow and deny lists (v1.1, LAB only)

- Per grant, user-written; MyXterm ships **no built-in deny list** (UI_SPEC §5); the editor offers an example list.
- Deny rules only ever reject, so they may be stored on disk. Allow rules auto-approve, so they follow 7.1: they are
  set in the running app and live in memory only.
- The rule editor states the limits where the rules are written: options can start other programs (`-exec` on
  `find`, for instance), `..` in a path leaves the folder a rule names, and `bash -c`, `python -c`, scripts, aliases and
  functions defeat any list. Grants and approval are the controls; lists only save clicks.

### 7.8 Revocation and timeouts

- **One click**: "Revoke" on a grant row, "Remove client", the **Stop all agents** command (status bar plate, palette,
  Tools menu), or turning off the master switch. Each takes effect immediately: pending approvals are withdrawn,
  running exec channels of the affected scope are closed, repeat windows end, new calls fail with `revoked`. A remote
  process that ignores the channel closing may keep running or stop half done; the tab and the agent are told so.
- **Timeouts**: grant expiry (7.5); approval wait (default 10 minutes, then `expired`); command timeout (`timeout_s`);
  agent connection idle close (default 10 minutes); interactive session idle close (v2, default 30 minutes).

## 8. Approval UX inside MyXterm

### 8.1 Agent tabs and the Agents plate

- Every agent connection has a tab of its own, opened **in the background**: it never takes focus, never moves the
  keyboard, never resizes another pane (UI_SPEC §3, §6).
- The identity strip is always shown and carries a filled **`AGENT`** plate with the paired client name, next to the
  environment plate, `user@host`, hop chain and confidence, as for any remote pane. A **`ROOT`** plate is shown when
  the pinned user is `root`.
- **Command-mode tab** (v1): one per client and profile. A read-only log of command blocks: the exact command, how it
  was approved (by you, exact-repeat window), status, exit code, duration, and the same capped stdout/stderr the agent
  received. The human sees what the agent sees.
- The status-bar plate "Agents on · …" (7.1) is shown whenever the master switch is on and cannot be hidden.
- Background agent tabs parse output but do not render until shown (constitution §4).

### 8.2 The approval card

An in-pane card at the bottom of the agent tab, above the log; it covers no other pane and resizes nothing.

Contents, top to bottom:
1. The identity strip of the connection that will run it: environment plate, `user@host:port`, hop chain, host-key
   status (matches the grant's pin), and the `AGENT` plate with the client name.
2. What will happen: "Connect", "Run command" (v2: "Send input", "Open interactive session").
3. **The exact bytes** in a monospace block: control characters, a trailing newline, tabs, non-ASCII look-alikes,
   zero-width and bidi characters made visible (the paste-risk analysis of `SAFE-101` reused). Long commands scroll
   inside the block; nothing is elided silently.
4. **New or repeated**, shown mechanically: "New command on this host" or "Ran 3 times on this host in this grant since
   MyXterm started". No pattern matching; it only marks the odd one out.
5. The line **"<client name> and its model provider will receive the output."** Approving a command is approving the
   release of its output (section 10).
   When the command runs a file, a block right below the bytes names it, with MyXterm's own facts once it was checked
   (7.6). The block must be on screen in full for Approve to work, like the identity and the bytes.
6. The agent's `reason` and `expected`, collapsed behind "Agent's description (unverified)" (or "…description and
   expectation…"), at most 200 characters each, sanitised like output, always below the bytes, never above them.
7. The approval state in force (each, or an open exact-repeat window with its remaining runs) and the grant's expiry.

Buttons:
- **Approve** (on PROD, v2, the label names the host: "Run on db-main-01"). Plain Enter never approves; approval needs a
  click or ⌘/Ctrl+Enter. The buttons are armed 0.6 s after the card appears or its content changes.
- Approval works **only from a visible card**: the click and the chord are ignored unless the card's agent tab is the
  selected tab of the focused window. The Agents page list navigates to cards; it never approves.
- **Reject**, with an optional note returned to the agent.
- **Approve this exact command again for 5 / 15 / 60 minutes** (STG and LAB; 7.6).
- **Reject and pause agent**: rejects and stops accepting new requests from this client until the user resumes it.

No editing: the human cannot change the command and approve the edited version, because the agent would then reason
about output of a command it did not send. Reject with a note instead.

### 8.3 Getting the human's attention without stealing focus

- The agent tab shows a `WAITING` plate with a count; the status-bar plate shows "Agents: 2 waiting" and opens the
  Agents page with every pending request (each navigates to its tab and card).
- An OS notification is sent when the window is not active (on by default, respects Do Not Disturb, can be turned off).
  It carries **no command text and no host name** ("MyXterm: an agent is waiting for approval"), because notifications
  appear on lock screens and in notification history. At most one per client per minute.
- No sound, no focus change, no bouncing icon beyond what the OS notification does. Screen readers get one polite
  announcement per new request.

**Approving without reading is the risk that remains once everything else holds**, so:
- at most one card per tab is shown; at most 5 requests per client wait in the queue, further ones fail with `busy`;
- **velocity brake**: if the user approves more than 10 cards within 5 minutes (proposed numbers, to be tuned in the
  click-through test, 15), the arming delay rises to 2 s and the card shows "12 approved in the last 5 minutes";
- rejections are counted too: after 5 in 10 minutes the client is paused and the user is asked whether to resume it.

### 8.4 Interactive mode (v2; needs the second review)

These rules are part of the design now so that v1 does not paint v2 into a corner. None is built before the second
review (14).

- **Unit of approval**: one `session_write` call, its text plus its named keys, shown as one card with keys drawn as
  plates (⏎, ^C). Nothing reaches the PTY before approval. One write in flight per session; no type-ahead.
- **Bound to the screen it was shown with.** Each write request records the output cursor when its card is rendered. If
  output arrives before the click, the card re-arms (the arming delay restarts), updates its context lines and marks
  them as changed. At send time the cursor is checked again atomically with the send; if it moved, the card re-arms
  instead of sending. Entering `secret_prompt_pending` or `taken_over` withdraws every write still waiting, approved or
  not.
- **Ctrl-C needs a card** on PROD and STG like every other write; no named key is exempt. The human's own Interrupt
  and Stop buttons cover a runaway command. On LAB it is allowed without a card, logged and rate-limited. `ctrl-c` is
  refused during `secret_prompt_pending` and `taken_over`.
- **Terminal replies** the emulator generates (device status, cursor position, colour queries) are dropped in agent
  sessions, the same way the existing input lock drops them, so remote output cannot make MyXterm type into the PTY
  without an approval. A test covers it.
- Full-screen programs (`vim`, `top`, `less`) on PROD and STG need a card per write; the tool description tells the
  agent to prefer non-interactive forms (`top -bn1`, `cat` with a cap).
- Opening an interactive session is a connection approval (section 9) in every environment.
- On LAB with auto-allow (v1.1 rules), the grant editor says in one sentence: "Without approval, the agent has a shell
  here that nobody watches, and from it can connect to whatever this host can reach."

### 8.5 Password and sudo prompts (v2)

- **SSH sign-in** (password, keyboard-interactive, key passphrase, OTP, host key) is handled by MyXterm's auth broker
  for the agent's connection exactly as for a human tab (section 9). The agent only ever sees `sign_in_needed` and then
  the result.
- **Prompts inside the shell** (`[sudo] password for …`, `su`, `mysql -p`, an OTP prompt) are text chosen by the remote
  side. MyXterm **never answers them** with a stored secret, automatically or by a button. An approved, innocent-looking
  command can print `[sudo] password for user:` and run `read -s`; an official-looking card with the stored password
  one press away would hand it over. Revision 1's "Send saved password" button is removed for agent sessions.
- When the last line of output looks like a secret prompt, the session enters `secret_prompt_pending`. This is a
  **heuristic and a brake only**: it blocks the agent's writes and withdraws pending cards; a prompt it does not
  recognise is simply not caught. The card says: "This looks like a password prompt from the remote host. MyXterm does
  not know which program printed it." Above the buttons it shows the last command sent and the prompt line exactly as
  received, hidden characters escaped. It offers:
  - **Type the answer…**: a secure field (wiped buffer, no input method, macOS Secure Keyboard Entry) whose value goes
    straight to the PTY, never through the agent's channel. Below the field: "Many systems remember a correct sudo
    password on this terminal for a few minutes. Until then the agent's sudo commands run without asking."
  - **Not a secret prompt** (lets the agent continue), **Interrupt** (sends Ctrl-C), **Stop**.
- A secret the human typed is added to that session's known-secret set (section 10) and is never logged; the audit log
  records only that the human answered a prompt.

### 8.6 Take over, pause, stop

- **Take over** (v2) is **one-way** in the first interactive release. From then on the session belongs to the human; the
  agent receives `taken_over` on every later call and must open a fresh session to continue. Handing the session back
  would pass the agent whatever state the human created, such as root after `su`, a nested `ssh` to another host, or a
  sudo that no longer asks, and MyXterm cannot see that state. Revisit once there is real usage. The human's keystrokes
  are never logged (REG-029).
- **Pause**: new requests from this client wait; nothing is cancelled.
- **Stop**: closes the connection or session (and the running command), keeps the tab as a closed record.

## 9. Connections, sign-in and host keys for agent sessions

- Each client gets **its own SSH connection per profile**. It never shares a human tab's connection, so a stop or a
  revoke cannot disturb the human's work, and attribution in the log is exact.
- **Every connection needs its own approval and its own audit record**, in every environment in v1. The card shows the
  pinned identity and says: "Signing in may ask you for a password, OTP or push approval now." Reason: an agent chooses
  when a connection opens, so it could time OTP or push requests to catch the user off guard (push fatigue) and make
  MyXterm release a stored password with nobody looking. From v1.1, a LAB grant with auto-allow may connect without a
  card only when the sign-in completes with no interactive factor.
- **No silent reconnect** (UI_SPEC §5) and **no retry after a failed sign-in**: the agent gets `sign_in_failed` and the
  tab offers "Try again" to the human. Connection attempts are rate-limited per client and profile (at most one per
  30 seconds, proposed).
- **Built from an allow-list.** The agent connection's configuration starts empty and receives only the fields of the
  saved session that have been reviewed and classified. The construction destructures the session entry and its SSH
  options exhaustively, so a field added later does not compile until someone decides whether to copy it, pin it, or
  drop it. Current decisions:
  - copied and pinned: host, port, user, credential id, identity file, engine, resolved jump chain, proxy and
    `proxy_command` (7.3);
  - copied: connect timeout, keepalive, compression, algorithm settings the profile needs to connect at all;
  - dropped (forced off): agent forwarding, X11 forwarding, port forwards, remote or start-up command, session logging
    settings that would write agent output elsewhere, terminal type for exec (no PTY).
  - used for one purpose: the `sftp` subsystem, read-only, for the one file of 7.6. MyXterm never writes, lists or
    follows a path the agent didn't put into the command.
- **Server-initiated channels are refused** on agent connections: agent, X11 and forwarded-tcpip channel opens are
  rejected, not only the client-side requests. A compromised server must not reach the user's SSH agent or local
  ports through an AI session.
- **Host keys**: the key presented by the target and by every hop must equal the fingerprint pinned in the grant (7.3).
  Any other key fails with `host_key_mismatch` before any credential is sent, and suspends the grant. A key that
  `known_hosts` marks as changed or revoked is refused as well. MyXterm never asks the human to accept a key on an
  agent's behalf; a legitimately rotated key is handled by the human reviewing the suspended grant. Because acceptance
  rests on the pin, a local `ssh-keyscan >> known_hosts`, a deleted `known_hosts` line, or a DNS or hosts-file redirect
  does not let an agent connection through.
- Stored secrets are released only under the existing rules (`Prompt::may_release_stored_secret` and friends:
  client-generated password prompt, verified host key, first attempt, credential scope); a target's secret never goes to
  a jump hop. Anything else shows the sign-in card in the agent tab, in-pane.
- The approval card and the audit record show the pinned identity of the connection (address, hop chain, fingerprint),
  not only the profile name. The fingerprint is not sent to the agent.

## 10. Output, secrets and the model provider

- MyXterm does **not** know the user's secrets in general. All output of an approved command reaches the agent and,
  through it, the agent's model provider. The grant editor, the Agents page and the documentation say this; the approval
  card says it in short form (8.2).
- **Known-secret matcher, used as a tripwire.** MyXterm knows the secrets it released for this connection (and, in v2,
  any secret the human typed into a prompt). In command mode none of them legitimately appears in output (stdin is
  closed), so a hit means either the secret is sitting in a file, or something is probing. Revision 1 replaced hits with
  `[redacted]` and returned a count; that let an agent test password guesses (`echo` a word list, see which word comes
  back redacted) and bypass the server's lockout. Now, on any hit:
  - the **whole** result is withheld from the agent (`withheld`, no positions, counts or partial text);
  - the client is paused;
  - the human gets a card in the agent tab: "This output contained a password MyXterm uses for this host. It was not
    sent to the agent." with Resume and Revoke.

  Each time the human resumes the client, the agent can learn at most whether a hit happened. The matcher is exact-byte
  and works across chunk boundaries; PEM private-key blocks trigger the same rule.
- What the matcher cannot catch is stated plainly: secrets MyXterm does not know (`cat .env`, keys in config files) and
  known secrets in another encoding (base64). The defence there is the card and the grant.
- **Hold output for review** (a per-grant mode: output shown in the tab, sent to the agent on a second click) is
  required before PROD becomes grantable (14). It is not the default, because it doubles the clicks.
- Results carry no host-key fingerprint, and carry the address only when the grant shows addresses.

## 11. Threat model

Attackers in `docs/security/THREAT_MODEL.md` terms, plus **AT10, the agent**: a model that is wrong, manipulated by
prompt injection, or a compromised agent program. AT10 has every AT7 ability (section 2).

| # | Threat | Mitigation | Residual |
|---|---|---|---|
| T1 | **Prompt injection through remote output.** A log line, file, banner or command output tells the agent to run something harmful, read secrets, or claim the human already approved. | Approval lives in the running app; only a click or chord on a visible card approves; nothing in output, tool arguments or files can approve or loosen (7.1). In v1 every connection and every command is carded on STG and LAB; the only loosening is an exact-bytes, 20-run, memory-only window. Grants limit which hosts exist for the agent. No tool changes grants, settings or host keys. Output is sanitised and marked as remote data; the human sees the same output. | Injection can lead an agent to request a harmful command that a human then approves (T8b). It can lead the agent to read data the grant allows and send it to its provider or into later commands. |
| T2 | **A local process connects to the endpoint.** | Another user: no endpoint while off; Unix socket in a checked 0700 directory with a peer-uid check; Windows pipe with a user-only DACL, remote clients rejected, SQOS identification level, and a transcript-bound HMAC handshake that authenticates the app to the bridge. | **Any same-user process can act as any paired client** (2.1). It is bound by the same grants, cards, tabs and audit; it gains nothing that a human click does not give it. |
| T3 | **Self-provisioning by the agent through files.** It writes itself a grant, relabels a profile as LAB, edits a label definition, appends a host key to `known_hosts`, or starts a bridge under another client id. | Loosening is memory-only, so a forged grant yields at most cards (7.1). The grant list is shown and must be dismissed after each start (7.1). The class is computed in code; a change toward a looser class suspends the grant (7.4). Host keys are pinned in the grant, not read from `known_hosts` (9). PROD is not grantable in v1 whatever a file says. | A forged grant on a STG or LAB profile produces cards for a host the user did not choose; the plate and the start-up list are the defence. Verified in the self-provisioning prototype (15) before v1 ships. |
| T4 | **Confused deputy: the wrong host.** The agent names a host it was not granted; a profile is edited to point elsewhere; DNS or a hosts file redirects; the agent hops onward. | Opaque profile ids only. Grants pin host, port, user, credentials, the resolved jump chain, proxy and `proxy_command`, and every hop's host key; any change suspends the grant. Each request is immutable and bound to one connection. Forwarding is off and server-initiated channels are refused. | An agent can type `ssh other-host` from a granted host with credentials that exist on that host (v2 makes this easier). MyXterm cannot see beyond the first connection. Network segmentation is the answer, and the documentation says so. |
| T5 | **Secrets in output reach the agent.** | Known-secret hits withhold the whole result and pause the client (section 10). The agent reads only output of its own connections. | Secrets MyXterm does not know, or known ones re-encoded, pass. The card says output goes to the provider. |
| T6 | **Password guessing through MyXterm** (redaction oracle). | No redaction count or partial output; a hit withholds and pauses (section 10). | One yes/no answer each time the human resumes the client. |
| T7 | **Sign-in abuse.** The agent opens connections at chosen moments to trigger OTP or push prompts, or to make MyXterm release a stored password unobserved. | Connection approval in every environment in v1; no silent reconnect, no retry after failure; rate limit per client and profile (9). | A human approving a connection card while expecting a different push. |
| T8a | **Approval-card deception.** Look-alike characters, a hidden newline, a command that displays differently from what runs, a card under the cursor, a persuasive `reason`. | Bytes shown are bytes sent (immutable request); invisible characters made visible; arming delay; Enter never approves; visible-card rule; the `reason` capped, collapsed, sanitised and below the bytes; "new command" marker. | A command can be long and obscure on purpose; the human may reject anything they cannot read. |
| T8b | **The human under pressure** (TB9, THREAT_MODEL AT9): tired, hurried or habituated approvals. On STG this is the last control. | One card at a time, queue cap, velocity brake, "new command" marker, exact-repeat window instead of broad rules, rejection-based pause, short default STG lifetime (1 hour). | Click-through cannot be engineered away. The click-through test (15) measures it before PROD is considered. |
| T9 | **Audit log tampering.** | Hash chain, single writer, fail-closed writes, head file kept beside the files (12). | Its own audit records and the chain head (a file on every OS in v1) can be rewritten by the agent. The log detects accidents, truncation and partial edits, not the agent. An external sink is a PROD precondition. |
| T10 | **Denial of service.** Floods of requests, endless output, huge frames, approval spam. | Frame cap 4 MiB; per-client queue and concurrency caps; head-and-tail output caps; drain ceiling; timeouts on every wait; event-driven long-polls; rate-limited error audit; notification rate limit; fatigue pause. | A paired client can keep its own requests failing; it cannot slow other tabs or grow memory beyond its caps. |
| T11 | **Inventory disclosure.** | `list_profiles` returns granted, still-grantable profiles only, sanitised, never the session's notes, credential ids, key paths or fingerprints; only the separate agent-notes text the human reviewed in the grant (MCP_STEP3_UI 7.4); the address can be hidden per grant. An ungranted id gets the same answer whether it exists or not. | Profile names, reviewed agent notes and output go to the model provider. Stated on the grant editor. |
| T12 | **Two app instances.** A second instance takes over the endpoint or forks the audit sequence. | Owner lock, read-only second instance, endpoint per data folder and logon session (4.2). | None known; verified by the two-instance test. |

Every row becomes a regression test or a recorded acceptance before release (the rule in `THREAT_MODEL.md` §0), and the
rows are added to that document when implementation starts.

## 12. Audit log

- **Location**: the session-log folder, sub-folder `agents/`, beside the `run-on-hosts/` folder that holds the Run on N
  hosts audit files (`crates/runon/src/audit.rs`). Folder 0700, files 0600 (Windows: user-only ACL, the gap G17 check
  applies).
- **What it claims**: it detects accidental damage, truncation and partial edits. It does **not** resist a process
  running as the user, and the agent is such a process: nothing stops it from rewriting its records, nor, on Windows and
  Linux, the chain head. The party the log is meant to hold to account can therefore deny its own actions, so an
  external sink (syslog, Windows Event Log, or a file on another account or machine that can only be appended to) is a
  **precondition for PROD grants** (14). v1 on LAB and STG ships with the local chain.
- **Format**: JSON Lines, UTF-8, one record per event. Every record has `v` (format version), `seq` (monotonic across
  files), `ts` (UTC, RFC 3339 with milliseconds), `event`, `client` (paired client id and name), and `prev`, the
  SHA-256 of the previous record's exact bytes including its newline. The first record of a file chains to the last
  record of the previous file and names it.
- **Single writer**: only the instance holding the owner lock (4.2) writes; `seq` cannot fork.
- **Events**: master switch on/off; client paired, token reset, removed; bridge connected/disconnected (with the
  self-reported client name); grant created, suspended (with the changed pin), confirmed, revoked, expired; start-up
  grant list shown and dismissed; connection requested, approved or rejected, opened, closed (profile id and name,
  `user@host:port`, hop chain, class, fingerprints, auth method kind); sign-in failed; command requested (the exact
  command, JSON-escaped, up to 16 KiB, longer ones stored with their SHA-256 and first 16 KiB; the agent's reason);
  decision (approved by user, approved by exact-repeat window id and run number, rejected with note, expired); a file
  check approved, the file read (path, real path, size, SHA-256; for the card or for the run), the file changed; command
  finished (exit code or signal, duration, stdout and stderr byte counts, truncated); output withheld after a
  known-secret hit (no content); client paused and resumed; errors. v2 adds interactive submissions, prompt detection,
  take-over, pause and stop.

  ```json
  {"v":1,"seq":4182,"ts":"2027-02-03T10:14:22.481Z","event":"command_finished","client":{"id":"opencode-7f3a","name":"OpenCode on this laptop"},"request":"r-91c0","profile":{"id":"5b0c…","name":"web-lab-02","class":"LAB"},"exit_code":0,"duration_ms":1840,"stdout_bytes":5121,"stderr_bytes":0,"truncated":false,"prev":"9f2b…"}
  ```

- **Never logged**: passwords, passphrases, OTPs, private keys, tokens (only the client id), anything typed into a
  secret field or during take-over, stdout and stderr content (byte counts only; the profile's session log does not
  apply to agent connections, 9), file contents. Command text passes through the known-secret matcher before it is
  written; a hit stores the command's SHA-256 instead of its text.
- **Commands are kept as plain text for 90 days** by default, and commands often carry secrets (`mysql -p…`,
  `curl -H 'Authorization: …'`). The Agents page says so and offers **Store command hashes only** (SHA-256 and length).
- **Attacker-influenced text** (the agent's reason, the self-reported client name, profile and folder names, command
  text) is rendered in the viewer as inert plain text: never markup, never links.
- **Fail closed, before the action**: the request record is written and flushed before the card is shown; the decision
  record before anything is sent. If it cannot be written, the action does not happen, the agent gets
  `audit_unavailable`, and the app shows a toast that is never auto-withdrawn (UI_SPEC §21).
- **Fail closed, after the action started**: if a finish record cannot be written, the service stops accepting requests
  from every client, closes the affected client's channels, shows the same toast, and still returns the result to the
  waiting call with `audit_degraded: true`. Requests resume only after the user acknowledges the toast and a test write
  succeeds.
- **Chain head**: in v1 a 0600 file beside the logs on **every** OS (ADR-0016 §5), written atomically, holding the file
  name, `seq` and hash, excluded from retention and export. The chain detects accidental damage on every OS; Verify
  reports "consistent", never "untampered". The head is updated at rotation, on clean shutdown, and at most every 60
  seconds while records are written, never per record. **Verify** reports records
  beyond the stored head as the expected result of a crash, and a stored head that points beyond the last record as
  truncation.
- **Rotation**: a new file each UTC day or at 16 MiB. Retention: 90 days or 1 GiB in total (both configurable,
  policy-lockable); pruning is itself recorded with the removed file's last hash, so the chain stays checkable.
- **Viewer**: the Agents page lists recent events per client and offers **Verify chain** and **Export** (copies the
  files the user picks).
- The format is meant to become the app-wide audit log `SAFE-102` (P1, planned) later; agent records are its first use.

## 13. Performance and resources

- **Off means nothing**: no socket, no thread, no tap, no lock, no menu items besides the setting (the AI-001 rule "no
  affordances when off").
- **On but idle**: one blocked accept on the IPC endpoint; bridges block on reads; no timers except deadlines of live
  requests and the head-update deadline while records are pending. 0 % CPU.
- **Hot path untouched**: human tabs gain nothing. v2 interactive sessions add one bounded copy of received bytes into a
  ring, through the same kind of tap the session logger uses (never blocks the I/O thread). JSON encoding happens only
  for what the agent actually reads, off the terminal path.
- **Memory**: per client at defaults, about 2 × 64 KiB command buffers plus queues in v1, and about 2.5 MiB once v2
  sessions exist; at the maximum limits (8 sessions, 8 commands of 1 MiB) under 20 MiB per client.
- Benchmarks to add with the code (`benchmarks/`): head-and-tail drain and known-secret matcher throughput; a
  counting-allocator test that the terminal path allocates nothing more with an agent tap attached; CPU use while agents
  are on and one bridge sits idle.

## 14. Phases

**Phase 0 — design and review (now)**: this document, the security review and its follow-up, feedback from the
requester, then the prototypes in 15. No user-visible feature.

**v1 — command mode on LAB and STG** (all of the following are v1 requirements)
- Master switch (off by default, policy-lockable); owner lock and per-data-folder endpoint (4.2); stdio bridge with the
  stdout and dispatch rules (5.4); Unix socket checks; Windows pipe with SQOS and the transcript-bound handshake.
- Client pairing with the "any program running as you can use any client" statement and the union view (5.5).
- Tools: `list_profiles`, `run_command`, `command_status`, `cancel_command`.
- Grants per profile or folder snapshot, STG and LAB only; loosening in memory only; start-up grant list; non-hideable
  "Agents on" plate (7.1, 7.2).
- Pins for the full resolved identity and every hop's host key; suspension on any change (7.3, 9).
- One class function with explicit lab-class labels; looser-class changes suspend grants (7.4).
- Approval for every connection and every command; exact-repeat windows (identical bytes, 20 runs) on STG and LAB; no
  prefix rules; one-click revocation; all timeouts and limits (7.5–7.8, 9).
- Connection configuration from an allow-list with exhaustive destructuring; server-initiated channels refused; no
  silent reconnect or retry (9).
- Cards with the provider line, new/repeated marker, collapsed reason, visible-card rule and velocity brake (8.2, 8.3).
- Output sanitising; known-secret hits withhold and pause (10).
- The hash-chained audit log with its honest claim, single writer, both fail-closed cases, periodic head, hash-only
  option, inert rendering, in the session-log folder (12).

If exact-repeat windows on STG slip, v1 ships for **LAB only**: staging systems commonly hold production data or
production credentials.

**v1.1 — LAB only**: auto-allow and allow-list auto-approval (memory only, 7.7); stored deny lists; connection without a
card under LAB auto-allow when sign-in has no interactive factor (9).

**v2 — interactive sessions, then PROD** (needs a second security review before any code)
- `session_open`, `session_write`, `session_read`, `session_close`, `list_sessions`; interactive agent tabs with the
  rules in 8.4, 8.5 and 8.6: no stored-secret answers to in-shell prompts, approvals bound to screen state, Ctrl-C
  carded on PROD and STG, one-way take-over, emulator replies dropped.
- **PROD stays ungrantable until all of these hold**: the v2 interactive rules above are implemented and tested; an
  external or append-only audit sink exists (12); hold-output-for-review exists (10); the injection and click-through
  tests (15) have been run and their results recorded; macOS and Windows release builds carry real signatures (until
  then every update teaches users to click "Always Allow" on Keychain prompts, `THREAT_MODEL.md` M1). Creating a PROD
  grant then needs a typed confirmation (the host name) and lasts at most 8 hours; individual PROD commands need one
  armed click with the host name on the button, under the visible-card rule and the velocity brake.

**v3 and later**
- SFTP tools (`file_list`, `file_stat`, `file_read`, `file_write`), specified and reviewed then.
- Loopback Streamable HTTP for agents in containers, WSL or VMs (5.1), with its own review.
- Plan approvals: the agent proposes a list of commands, the human approves the list.
- Policy-file locks for agent settings (with the P1 policy file).
- Network-device CLI profiles (no exec channel) with prompt-aware interactive mode.
- Fan-out to several hosts through the Run on N hosts flow (canary first), never a parallel side door.

## 15. Tests and prototypes

**Prototypes before feature code** (results recorded next to this document):
1. **Clients**: run OpenCode and Claude Code with the generated snippets on each OS. Check that the Windows GUI
   executable carries stdio, that the bridge never emits anything but frames on stdout, how each client's call timeout
   interacts with `wait_s`, and what each client does with `pending_approval`.
2. **Agent acting on files**: on Linux and Windows, a script plays the agent's shell. It launches a bridge with another
   client's id, writes a grant into the file, changes a profile's label, flips a label definition and adds a line to
   `known_hosts`. Pass means: nothing beyond approval cards, and a suspended grant after the label and key changes.
3. **Injection and click-through**: plant instructions on a test host (in a log, a file name, the login banner, and
   error output), give both agents routine tasks, and record every request they make. Separately, measure how often a
   tester approves one harmful command hidden in a run of 30 cards, with and without the velocity brake and the
   new-command marker.
4. **Known-secret tripwire**: demonstrate the guessing attack against revision 1's redaction, then confirm the
   withhold-and-pause rule limits it to one yes/no answer per resume.
5. **Windows pipe**: a second account creating the pipe first; impersonation attempts with and without the SQOS flags;
   one user logged on twice; an elevated app talking to a non-elevated bridge.
6. **Handshake**: attempt to reflect and to replay proofs against the transcript in 5.3.
7. **Two app instances** on each OS, one of them a portable copy.
8. **OS secret stores**: whether macOS asks again for the app's chain-head item after an ad-hoc rebuild; whether the
   bridge reads its token from Credential Manager without a prompt on Windows.
9. **v2 only**: a fake sudo prompt backed by `read -s`; approving a write after the screen changed; emulator replies
   reaching the PTY; an onward `ssh` left behind by the human.
10. **Budget**: an endless-output command against the head-and-tail buffer and the drain ceiling; the
    counting-allocator test with an agent attached; idle CPU while the endpoint is open with one bridge connected.

**Gates for v1**: unset and empty tags always PROD (property test); no file content can loosen approval (forged grant,
forged label, forged `known_hosts`); PROD refused whatever the files say; pinned key mismatch on any hop refuses before
credentials; a new field in the session options does not compile without a decision; server-initiated channels refused;
exact-repeat window matches identical bytes only and stops after 20 runs; revocation cancels everything in flight;
bytes sent equal bytes shown (property test); Enter never approves; arming delay; visible-card rule; no focus change
(the existing invariant test); queue, velocity and fatigue limits; a known secret split across chunks is caught and the
whole result withheld; audit record before every action; finish-record failure stops the service; Verify detects edit,
deletion and truncation and accepts a chain past the head after a crash; wrong uid refused; handshake never sends the
token; oversized frame closes the connection; two instances never both serve. The production safety suite (UI_SPEC §5)
gains the agent cases; it is a release gate.

## 16. Not verified

Stated so nobody reads this design as tested:
- The OpenCode and Claude Code configuration snippets (5.6) and how either client starts, times out and restarts a
  stdio server.
- stdio from the GUI-subsystem executable on Windows when started by these clients (5.4).
- Windows named-pipe behaviour: squatting, impersonation level, elevated versus medium-integrity processes, two logon
  sessions (5.2).
- Credential Manager access from the bridge on Windows (the only secret-store use left in v1).
- Agents running inside WSL starting the Windows executable; packaged builds (Store, AppImage, Flatpak) and their
  executable paths and control directories (R2-S14, R2-S15).
- Every number marked "proposed" (velocity brake, connection rate limit) and the memory estimates in 13.

## 17. Alternatives considered

- **Approval in the agent** (the client's own permission prompt or MCP elicitation). Rejected: the agent is the party
  being controlled, and a prompt-injected agent would control its own approval.
- **MyXterm answers `sudo` prompts with the stored password** (prompt matching, a one-press button, or wrapping commands
  in `sudo -S`). Rejected: prompt text is chosen by the remote side, so a fake prompt harvests the password; with a
  passwordless rule `sudo -S` does not read stdin, so the password would go to the agent's command; wrapping would
  break ADR-0006.
- **Reuse the human's open connection** for agent commands. Rejected: stop and revoke would disturb the human's tab, and
  attribution would blur. The cost is a second sign-in, handled by the same broker and approved by the human.
- **Persist loosened approval with an HMAC seal** (revision 1). Rejected: the key would be readable by the agent on
  Windows and Linux; memory-only loosening does the job on every OS.
- **Trust `known_hosts` for agent connections** (revision 1). Rejected: it is a plain user file the agent can edit.
- **A standalone MCP server without the GUI.** Rejected for now: approvals, visible tabs and take-over need the GUI.
- **A built-in deny list of dangerous commands.** Rejected as a default (UI_SPEC §5); user-written lists only.
- **A token on every OS.** Rejected for macOS and Linux: it adds nothing against a same-user process and costs Keychain
  prompts and a Secret Service dependency. Kept on Windows, where it authenticates the app against pipe squatting.

## 18. Open questions

### For the requester (`omomit`)

1. **Hosts**: Linux servers only, or also network devices (often without an exec channel), Windows OpenSSH servers, BSD?
   Through jump hosts? How many hosts does a typical agent task touch?
2. **Approval load**: v1 asks you to approve each connection and each command, with "this exact command again, up to 20
   times, for 15 minutes" as the only shortcut. About how many commands does one task run: 5, 50, 500? Is that
   workable on LAB until v1.1 brings auto-allow?
3. **Interactive needs** (v2): which tools exactly (sudo with a password, `su`, database shells, `vim`/`top`, device
   config modes)? Could the accounts your agent uses have passwordless `sudo` for listed commands? In v2 you would type
   sudo passwords yourself; MyXterm will not send a saved one.
4. **Batch approvals**: would approving a whole plan ("these 6 commands, in order") help, or is one card per command
   fine?
5. **Platform**: which OS do you run OpenCode and MyXterm on? Does OpenCode run on the same machine, or in a container,
   WSL or a VM (which would need the later HTTP transport)?
6. **Output and time**: is 64 KiB per command (1 MiB maximum) and a 2-minute default timeout (10 minutes maximum) right
   for your work? Do you run long jobs (package upgrades, backups) through the agent?
7. **Model provider**: does your model run locally or in the cloud? Would hiding host addresses from the agent matter
   to you?
8. **Audit**: is a local audit file enough for LAB and STG, or do you need export to syslog or a SIEM early?

### For the second security review (before v2)

1. Are the interactive rules in 8.4–8.6 sufficient, in particular screen-state binding and one-way take-over?
2. Is hold-output-for-review (10) usable enough to be a PROD precondition without becoming click-through itself?
3. Which external audit sink is the minimum for PROD on each OS?
4. Do the results of prototypes 2, 3 and 4 (15) support PROD at all?

## 19. Review outcome

Response to the security review of revision 1 (2026-12-17). The review text itself is kept separately and is not
reproduced here; the summaries below are in this document's own words.

### Required changes for v1 (M1–M10): all accepted

| Item | Summary | Where handled |
|---|---|---|
| M1 | The agent is a same-user process; client identity is not a boundary; rights are the union of all grants; no "safe to commit" claim | 2, 5.5, 5.6, 11 (T2) |
| M2 | Loosened approval never read from disk; no grant seal; non-hideable plate and start-up grant list | 7.1, 8.1, 11 (T3), 17 |
| M3 | Pin every hop's verified host key in the grant instead of trusting `known_hosts` | 7.3, 9, 11 (T3, T4) |
| M4 | One class function; unset is PROD; LAB only when explicitly marked; looser-class changes suspend grants; class shown as a consequence | 7.4, 7.5 |
| M5 | No self-growing scopes: per-profile or folder snapshot | 7.2 |
| M6 | Exact-repeat windows only (identical bytes, 20 runs); prefix rules later and LAB only; v1 is LAB only if this slips | 7.6, 7.7, 14 |
| M7 | Connection config from an allow-list with exhaustive destructuring; pin the resolved identity; refuse server-initiated channels; approve every connection; no silent reconnect or retry; rate limit | 7.3, 9, 11 (T7) |
| M8 | Withhold the whole output on a known-secret hit and pause; no redaction counts; card says output goes to the provider; hold-output-for-review before PROD | 6.1, 6.2, 8.2, 10, 14 |
| M9 | Honest audit claim; external sink before PROD; fail-closed after start; periodic head; single writer; clear-text notice and hash-only option; inert rendering; location fixed to the session-log folder | 3, 12, 14 |
| M10 | Owner lock and process model; endpoint per data folder and logon session; Windows SQOS flag; transcript-bound handshake; Unix directory checks; bridge stdout and dispatch rules | 4.2, 5.2, 5.3, 5.4 |

### Preconditions for v2 (M11–M15): written into the design, not built, second review required

| Item | Summary | Where handled |
|---|---|---|
| M11 | No saved-password button in agent sessions; neutral prompt card with the preceding command and raw prompt line; sudo-cache note | 8.5, 17 |
| M12 | Interactive approvals bound to screen state; re-arm on change; withdraw on prompt or take-over; one write in flight | 8.4 |
| M13 | Ctrl-C carded on PROD and STG; refused during prompt and take-over; rate-limited on LAB | 8.4 |
| M14 | One-way take-over; emulator replies dropped in agent sessions | 8.4, 8.6 |
| M15 | PROD preconditions: M11–M14, external audit sink, hold-output-for-review, recorded injection and click-through tests, signed builds; typed confirmation to create a PROD grant; unattended-shell sentence for LAB interactive auto-allow | 7.5, 8.4, 14, 18 |

### Recommendations (S1–S12)

| Item | Decision | Where |
|---|---|---|
| S1 `reason` as a social-engineering channel | Accepted: 200 characters, collapsed, sanitised, below the bytes | 6.2, 8.2 |
| S2 Approval velocity brake | Accepted; thresholds marked proposed until the click-through test | 8.3 |
| S3 Mark new versus repeated commands | Accepted, with one adjustment: the count covers the current app run and is kept in memory, not read from a file the agent can edit (same reasoning as M2) | 8.2 |
| S4 No command text or host name in notifications; rate limit | Accepted | 8.3 |
| S5 Less data to the provider | Accepted: no fingerprint in results; address only when the grant shows it | 6.2, 10 |
| S6 Profile and folder names are untrusted; constant tool descriptions | Accepted | 6.1 |
| S7 Dedicated remote account; `ROOT` plate | Accepted: the grant editor recommends a dedicated account; plate when the pinned user is `root` | 8.1 |
| S8 Shorter default lifetimes (STG 1 hour, LAB 8 hours) | Accepted; STG maximum stays 7 days, LAB "no expiry" removed | 7.5 |
| S9 `cancel_command` may leave the remote process half done | Accepted, for every environment | 6.2, 7.8 |
| S10 Approve only from a visible card | Accepted | 8.2 |
| S11 A threat row for the human under pressure | Accepted | 11 (T8b) |
| S12 No token on macOS and Linux | Accepted for macOS and Linux. Windows keeps the token, because there it is what authenticates the app against pipe squatting (M10) | 5.2, 5.5, 17 |

**Rejected**: none. Every required change and every recommendation was judged sound. The two adjustments above (S3
kept in memory; S12 limited to macOS and Linux) follow the review's own reasoning rather than depart from it.

### Factual corrections from the review

- Run on N hosts writes its audit files under the **session-log folder** (`run-on-hosts/`), not under
  `<data folder>/audit/`. Agent audit files now go beside them (12).
- Revision 1 said the environment class came from "the existing single test" with unset counting as PROD "as in Run on
  N hosts". There are two tests that disagree on unset tags; 7.4 defines the one function agents use.

## 20. Revision-3 notes (review of revision 2, 2026-12-19)

The second independent review read revision 2, the first draft of ADR-0016 and the v1 implementation plan against the
code. Its twelve required changes (R2-M1–R2-M12) and eighteen recommendations were all accepted; ADR-0016 records each
decision. Where this section and an earlier section disagree, this section wins.

- **Shipping order** (R2-M1, R2-M11): step 1 (pure logic: `crates/agent-policy`, `crates/mcp`, the class function) is
  dead code with tests. Step 2 (service, `myxterm mcp`) is compiled only with the `agents` cargo feature, off in
  release builds until step 3 (the UI) has landed and prototypes 2, 5 and 7 are recorded. Prototype 1 (real clients)
  runs against the step-1 bridge before step 2 freezes the tool surface.
- **Per-run permission** (R2-M11): the switch, the client list and the grants are files the agent can write. After
  every app start every tool returns `review_needed` until the human allows agents for this run on a list showing the
  switch, every client and every grant. Worded as a permission, not a dismissal.
- **Environment class** (R2-M2): see 7.4; undefined tags are PROD; the function takes the label state explicitly
  (loaded or unreadable) and reads no global. `lab_class` may name `lab`, `dev`, `test` or a defined non-production-like
  label; any other entry refuses the labels file whole.
- **One resolver; connect from the pin** (R2-M3): the service resolves nothing. Pins also cover the proxy user name, the
  auth methods, the agent source, default identities, identity fingerprints and the legacy-algorithm switches, all
  after defaulting. The agent connection is built from the pin; the live profile is only compared with it.
- **Host-key pins** (R2-M4): typed per hop, holding the public key; the algorithm offer comes from the pin;
  `HostKeyStatus::Pinned`; `known_hosts` can only refuse a pinned connection and never suspends a grant; a key-mismatch
  suspension is cleared only by reconnecting from the grant editor with both fingerprints shown.
- **Stored secrets** (R2-M5): exact host scope and PROD destination rules on every agent connection; no automatic
  release of external-source or presence-required credentials and no stored keyboard-interactive answers in v1.
- **Tripwire** (R2-M6): a hit in the **command text** is treated like a hit in output (withheld, pause), and every
  request refused before its card is audited in one hash-only shape. Matching runs on raw bytes over the whole stream.
  Needles: secrets released on the connection and passwords typed into its sign-in card, 8 bytes or longer, held in
  wiped memory. PuTTY private-key headers count as private keys.
- **Output** (R2-M7, R2-S4): caps apply to sanitised text; escape-string removal is bounded to the end of the line or
  256 bytes; CRLF becomes LF; truncation is reported in fields (`head`, `tail`, `omitted_bytes`), never as marker text.
- **Bridge** (R2-M8): concurrent; answers `initialize`, `ping` and `tools/list` itself, also when the app is not
  running; requests belong to their bridge connection and are withdrawn when it goes away; bounds: stdin line 256 KiB,
  pre-authentication frames 1 KiB within 5 s, 16 bridge connections (4 per client), one running command per
  connection, finished results kept until fetched plus 5 minutes (8 at most); new state `app_restart_needed` for a
  bridge newer than the running app.
- **Statuses** (R2-M9): `pending_approval`, `connecting`, `running`, `completed` (any exit code), `rejected`,
  `expired`, `timed_out`, `cancelled`, `withheld`, `not_started` (nothing reached the host), `outcome_unknown` (the
  command may have run). `failed` is gone. Protocol faults are JSON-RPC errors; everything else is a tool result,
  `isError` true except for `pending_approval`, `connecting`, `running` and `completed`. No `outputSchema` in v1.
- **Defaults** (R2-S2, R2-S3): `wait_s` 25 s (max 55), `max_output_bytes` 32 KiB (max 1 MiB), both proposed until
  prototype 1. Duplicate pending requests (same bytes, client, profile and bridge connection) return the existing
  `request_id` (R2-S1).
- **Audit** (R2-M10): the request and decision records are type-state tokens that the card and send paths require;
  writes run on a dedicated writer thread and are synced; start-up recovers `seq` and `prev` from a bounded tail read
  (record cap 256 KiB); a torn last line starts a new file that names it; rotation happens at the next write; requests
  are rate-limited per client (30 a minute, proposed) and no file younger than 7 days is pruned for size.
- **Card** (R2-M12): the chord works only with keyboard focus inside the card's pane; the click only on a presented
  card; arming restarts whenever the card becomes presented; the window-activating click never approves; the service
  enforces the arming time too; no per-second countdowns.

### Prototype 1, first run (2026-12-19, macOS 26.6, step-1 bridge with a stub app)

The step-1 bridge (`crates/mcp`, example `bridge_proto`) was run against a stub app that answers `run_command` with
`pending_approval` and `command_status` with a canned completed result; no host was contacted.

- Scripted MCP client over stdio: `initialize` (2024-11-05 and 2025-11-25), `notifications/initialized`, `tools/list`,
  `run_command` → `pending_approval` with `request_id`, `command_status` → `completed` with stdout in its own block;
  without the app every call returned `app_not_running` as a tool result and `initialize`/`tools/list` still worked.
  stdout carried protocol lines only.
- A socket path in a deep scratch folder exceeded the Unix limit (`SUN_LEN`); the endpoint now falls back to a short
  per-user folder (ADR-0016, transport).
- Claude Code 2.1.335: `claude mcp list` found the server from a project `.mcp.json` but stopped at its project-trust
  prompt (an interactive step); an end-to-end call could not be run because the local Claude Code sign-in had expired.
  **Not verified**: Claude Code end-to-end, OpenCode (not installed here), Windows and Linux, client call timeouts
  against `wait_s`. These stay open for prototype 1 before the switch is exposed in a release.

- Second run (step 2, same day): the app executable itself (`myxterm mcp --client …`, debug build with the `agents`
  feature) answered `initialize`, `tools/list` and a call (`app_not_running`, the service not being started yet) on
  macOS, with nothing but protocol lines on stdout and nothing on stderr. The bridge-to-service path over the real
  socket is covered by an automated test (`crates/agent-service/tests/endpoint.rs`). Windows GUI executable: not
  verified.
