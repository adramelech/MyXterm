# ADR-0020: Team folders are signed plain files with a chained list of people

- Status: accepted (2026-12-26)
- Feature: TEAM-001; part of SESS-108
- Code: `crates/team`, `apps/desktop/src/teams_*.rs`; user page: `docs/user/TEAM_FOLDERS.md`

## Context
A team wants one list of servers without sharing passwords, without an account and without a server of ours. The storage is theirs
and may be written by others. A session names the host that somebody's password goes to, so whoever can change it can redirect it.
Sync (ADR-0019) seals its files with one passphrase: every reader is a writer, nobody can prove who changed what, and one person
leaving means a new passphrase for all.

## Decision
1. **Readable TOML, one file per session, each signed with Ed25519** over a canonical form of its content. Git shows what changed.
   The price is that whoever opens the folder reads the addresses; the program says so before the first file.
2. **Owners and editors.** Owners sign the list of people, editors only sessions. Each list names the one before it by hash and the
   file holds all of them. A member walks forward from the list it has; a change of the owners needs the person's yes.
3. **The team's code is the hash of the first list** and never changes. An invitation carries it; without one the team counts as
   not checked.
4. **What is shared is one small struct**, not a table of exceptions: what isn't in it can't be sent.
5. **A session of a team carries a mark** in `sessions.toml` (format 6). Older versions refuse the file instead of connecting without
   the question. The functions that build a connection refuse a session that still has to ask.
6. **After a new place is taken, everything that gives the host power goes off**, whatever its scope, and one press puts it back. The
   question takes a place only when nothing else waits with it; otherwise it leads to the page that shows every reason.
   The person's own ssh config gives a team's host no forwards and no delegation: when ssh can't switch them off alone, the
   final arguments go through `ssh -G` first and a connection that would forward is refused.
7. **The folder is used through directory handles**, no link is followed, and only `team.toml` and `<id>.toml` are written.
8. **MyXterm never runs git, never watches and has no timer.** It looks when the window comes to the front, or when asked.

## Consequences
- A former editor's signatures end with the new list, but what they know stays with them.
- An old signed file put back is noticed only by a computer that has seen the newer one. A newcomer, or somebody whose state was lost,
  can't tell; the first connection asks. A list of ids and numbers signed by an owner would close this, later.
- Updates can be held back by the storage; the page shows the date of the last change and can't prove more.
- A new session with a harmless name can lead to a foreign host. The first connection asks, and AI agents never get such a session.
- With the last owner's key gone the team is made again; session ids stay, so people keep their own part.
- Proxies, gateways, tunnels, FTP, S3 and read-only sources over HTTPS or SFTP aren't in it yet.
