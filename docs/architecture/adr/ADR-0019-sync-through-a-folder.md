# ADR-0019: Sync through a folder the person owns, with changes that wait

- Status: accepted (2026-12-25)
- Feature: SYNC-001 (sessions, folders, environment labels, snippets)
- Code: `crates/sync`, `apps/desktop/src/sync_*.rs`; user page: `docs/user/SYNC.md`

## Context
People with several computers want the same sessions on each. We run no server and want no account. The folder may be written by a
cloud provider, a share's other users, or somebody with a stolen computer. A session names a host that a saved password goes to, so
sync is a way to redirect it.

## Decision
1. **One file per computer**, replaced whole, named at random. Nobody writes another's file, so no locks and no compare-and-swap
   are needed, and a plain folder will do.
2. **State, not messages.** Each item has a version vector and a hash. No clock decides anything. Equal content joins without a new
   number; a person's decision is an edit of its own. A deletion is a record; something missing never is one.
3. **Encryption is the vault file format (ADR-0008), unchanged.** All computers share one data key, wrapped by a passphrase. The
   purpose is checked inside the payload.
4. **The passphrase is always made by MyXterm** (120 bits). The OS keychain holds the data key and the passphrase. This isn't the
   memorised master password that ADR-0008 forbids to store. No keychain: no sync.
5. **What comes in is untrusted.** Every field is in a table: free, waits when it changes the place, waits when it weakens a guard,
   or never leaves the computer. A test fails for a field that isn't in the table. Guards are compared as they come out here, with
   this computer's labels.
6. **The source is a claim.** Whoever has the passphrase can write a file under any computer's name. Texts say "the file of
   Laptop", and nothing is decided by it. Signatures per computer would stop one member posing as another, and not a stolen
   computer; they come with sync for teams, if at all.
7. **Mine or theirs, no "keep both".** Two people pressing "keep both" at the same time make four sessions and the conflict again.
   What loses goes to a store for one step back.
   A deletion is no way around that: this computer keeps what a deleted item was, and one that comes back under its id is judged
   against it. Only what waits because very much came at once can be taken together.
8. **An open tab keeps the entry it was opened with**, also when it reconnects.

## Consequences
- A lost profile is a new connection with a preview, under a new device id. A restored one notices from its own file or from what the
  others have seen of it, and takes a new id.
- All files put back to a consistent older state can't be noticed by a new computer.
- Names count as taken for as long as somebody remembers them: a rename through a name that was free for one pass waits too.
- The stores are written by the app between two halves of a pass. The intent is on the disk before, and what arrived is found out
  by reading, so a crash at any point loses nothing.
- Tunnels are not synced, but go through sessions that are. When a person takes another place for a session, its tunnels lose what
  runs without a person: autostart, reconnecting, and listening for other computers.
- A version vector names at most 64 computers. An item that would need more is left as it is, and all others go on.
- Every pass writes the whole file; with 10,000 sessions that is about 2 MB.

## Alternatives
- **One shared file:** lost updates, and conflict copies made by the cloud app.
- **Newest wins:** clocks are wrong, and a planted change with a late date would always win.
- **Take every change that decrypts:** the attacks above.
- **A CRDT library or `age`:** more code in the trusted part for less than what is needed (waiting changes, the vault format).
- **A server of ours:** against the project's rules.
