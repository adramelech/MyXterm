# ADR-0003: Vault: OS secret stores on macOS, Windows and Linux; credentials index; askpass adapter

Status: **Accepted for P0** · 2026-11-27 · design review: DES-005 (VAULT_SESSION_EDITOR_R1)

## Decision
- New crate `crates/vault` (`myxterm-vault`, `#![forbid(unsafe_code)]`). It has a `SecretStore` trait with one real backend per OS and **no file fallback anywhere**.
- The service name is `org.myxterm.MyXterm` for release builds. Debug builds and runs with `MYXTERM_DEV_KEYCHAIN=1` use `org.myxterm.MyXterm.dev`, so development never touches real items.
- Backends:

  | OS | Type | Crate | Item layout |
  |---|---|---|---|
  | macOS | `KeychainStore` | `security-framework` | Generic password. Service = the service name; account = the opaque credential id; label `MyXterm credential <id>` (no hostnames). Explicitly **non-synchronizable** (no iCloud Keychain). |
  | Windows | `CredentialManagerStore` | `windows-native-keyring-store` + `keyring-core` | `CRED_TYPE_GENERIC`, target `org.myxterm.MyXterm/<id>`, `CRED_PERSIST_LOCAL_MACHINE` (this user on this machine; never `ENTERPRISE`/roaming). |
  | Linux | `SecretServiceStore` | `secret-service` (blocking API, pure-Rust zbus, DH-encrypted session) | Collection `default`; attributes `{application: <service>, id}`; label `MyXterm credential <id>`. No provider, no session bus, or no default collection gives `Error::Unavailable`: the UI explains it, and nothing is written to a file. |
  | Other OSes | `Unsupported` | none | Always fails with a clear error. |

  `MemoryStore` is for tests.
- **The stored item is authoritative (DES-005 B1).**
  - Its value is a small versioned binary record: `MXK\x01 | kind | username | hosts | secret`. Release decisions read the scope from it.
  - `credentials.toml` is a non-authoritative index (id, label, kind, presence flag) for drawing lists without touching the store. It has `deny_unknown_fields`, so a hand-added `hosts`/`username`/`password` field is an error.
  - Records are capped at 2560 bytes on every OS (the Windows `CRED_MAX_CREDENTIAL_BLOB_SIZE`). The secret is capped at 1024 bytes.
- **Askpass is an adapter, not the broker (DES-005 B2–B4, §2.3). It is Unix only.**
  - The socket sits in the 0700 control directory and the token is 256 bits.
  - The secret is released at most once per connection. A repeated prompt is reported as `Rejected` and is never resent.
  - The peer is checked by uid and pid (`getpeereid` + `LOCAL_PEERPID` on macOS, `SO_PEERCRED` on Linux) and by parent pid, which must equal the pane's `ssh`.
  - Only the exact `user@host's password:` prompt is answered.
  - `SSH_ASKPASS_REQUIRE=force` must not be enabled until the broker handles every prompt kind.
  - On Windows, stored passwords reach SSH only through the native SSH engine (M06). Windows OpenSSH has no ControlMaster, and the peer checks are Unix-specific.
- Dependencies. All licenses are already on the `deny.toml` allow-list, so `deny.toml` is unchanged.

  | Crate | Version | Platform | License |
  |---|---|---|---|
  | `security-framework` | 3.7 | macOS | MIT OR Apache-2.0 |
  | `windows-native-keyring-store` | 1.1, default features off (no regex search) | Windows | MIT OR Apache-2.0 |
  | `keyring-core` | 1.1 | Windows | MIT OR Apache-2.0 |
  | `secret-service` | 6.0, `crypto-rust` | Linux | MIT OR Apache-2.0 |
  | `nix` | 0.31 | Unix | MIT |
  | `subtle` | 2.6 | Unix | BSD-3-Clause |
  | `zeroize` | 1.9 | all | Apache-2.0 OR MIT |
  | `getrandom` | 0.3 | all | MIT OR Apache-2.0 |

  `secret-service` 6 brings zbus 6, which is already in the graph through GPUI's Linux notifications (`notify-rust`). The Windows store wraps `CredWriteW`/`CredReadW`/`CredDeleteW` via `windows-sys`, so our crate needs no `unsafe`.

## Alternatives considered
- **The `keyring` umbrella crate (v3/v4).** It's the same family as the Windows and Linux store crates we use, but it doesn't fit as the top-level dependency:
  - On macOS it doesn't let us set non-synchronizable or the label we want, so `security-framework` stays there.
  - Its Windows default persistence is `Enterprise` (roaming); we need `Local`, which the store crate takes as a modifier.
  - Its default feature set pulls in every store (keyutils, D-Bus, sample/db stores).

  So we depend on the per-OS store crates directly, behind our own trait.
- **Hand-written Win32 (`windows-sys` `CredWriteW` etc.).** This would need `unsafe` pointer and UTF-16 plumbing in our crate, which breaks `forbid(unsafe_code)` and duplicates the store crate.
- **`oo7` for Linux.** It's pure Rust and well maintained. But its high-level `Keyring` picks an *encrypted file* backend inside Flatpak, which is a file fallback we don't want implicitly. The GPUI copy is a git fork. And it's async-only. `secret-service` has a blocking API and no file mode.
- **`dbus-secret-service` (libdbus).** It links the system libdbus C library, and every `-sys` crate needs a manual review. zbus is pure Rust.
- **Security.framework via `objc2`/`objc2-security`.** The item APIs are C (`SecItem*`), so this needs `unsafe` CFDictionary plumbing in our crate.
- **`rustix` instead of `nix` for peer credentials.** Its license is fine, but rustix 1.1 exposes `SO_PEERCRED` only on Linux. It has no `getpeereid` or `LOCAL_PEERPID` for macOS.
- **Parent pid via `sysctl(KERN_PROC_PID)` / `proc_pidinfo`.** These need `unsafe` or the bindgen-built `libproc`. We use `/bin/ps -o ppid= -p <pid>` instead: structured args, a SIP-protected absolute path, an empty environment, a few milliseconds per prompt. On Linux we read `/proc/<pid>/stat`. The peer helper is blocked on the socket during the lookup, so its pid can't be reused.

## Verification status
- macOS: unit tests pass, and the opt-in real-store tests (`MYXTERM_TEST_KEYCHAIN=1`) pass on the dev Mac (2026-11-27). No access prompt appeared, and no item was left behind.
- Windows and Linux: `cargo check -p myxterm-vault --all-targets` for `x86_64-pc-windows-msvc` and `x86_64-unknown-linux-gnu` is clean locally. **Neither has run.**
  - CI must run the unit tests on both.
  - CI should also run the opt-in real-store test: Windows runners have Credential Manager; Linux needs `gnome-keyring` plus a D-Bus session (`dbus-run-session`) and an unlocked default collection.

## Known gaps (tracked)
- No `userPresence` ACL on macOS. It needs the data-protection keychain, which needs an entitlement, which needs a real signing identity (DES-005 B5; Developer ID is a pending owner action). `require_presence` is an app-level LocalAuthentication gate that is not implemented yet. Windows Hello and Linux equivalents: not started.
- Ad-hoc-signed macOS builds: the item ACL is tied to the binary, so a rebuild or update may prompt once per item (**[verify]**).
- Credential Manager and Secret Service protect per user, not per app (DES-005 §4.8). This is the argument for VAULT-002.
- Askpass:
  - The peer's executable path is not checked (DES-005 §2.3 step 3).
  - The app-side checks are not wired yet: the `ssh -G` pre-flight, `ssh -V` ≥ 8.5, `StrictHostKeyChecking=ask` and `PreferredAuthentications`.
  - No integration test against real OpenSSH yet.

## Consequences
Secrets and their scope never touch a file on any OS. Editing `sessions.toml` or `credentials.toml` can't redirect a stored password to another host. `CredentialStore` and askpass are independent of the backend.

Update (2026-11-28): ADR-0008 adds an **opt-in** encrypted vault file as a second store a user can choose per profile. It is never a fallback: with no keyring and no opt-in, storage still fails and no file is written.

## Addendum (2026-11-27): external password managers as credential sources (VAULT-102)

Status: **Accepted for P0**, partial; revised after design review VAULT-102-R1 (VAULT_102_R1, with a written response). Code: `crates/vault/src/external.rs`.

### Decision
- **Reference, not secret.** A named credential may name an `ExternalRef` instead of holding a secret:
  - 1Password: `op://vault/item[/section]/field`.
  - Bitwarden: item UUID, password field only.
  - KeePassXC: absolute path to an existing `.kdbx`, plus the entry path.
- **Where the reference lives.** In the keychain record next to the scope (record `MXK\x02`; credentials without a source keep `MXK\x01`). `credentials.toml` only gets `provider = "…"`. If the hint and the record disagree, nothing is released.
- **Scope required.** An external credential must have at least one allowed host; a record rewritten to an empty scope is malformed.
- **Release in three steps:**
  1. `prepare_release(id, host)` is synchronous and cheap. It checks the rejected mark, the record, the scope and the confirmed executable, and runs nothing. It returns a `PendingRelease` whose `card_text()` names the provider, reference, user and host for the consent card.
  2. `fetch(&pending, opts)` queues the CLI on that provider's own worker thread (serial, bounded queue of 32). It returns a cancellable future. The CLI never runs on the caller's thread or in a shared pool.
  3. `finish_release(pending, secret)` checks the value like a stored secret (1–1024 bytes). If anything in the store changed during the fetch, it also re-checks that the scope, source and user are unchanged.
- **Synchronous calls.** `release_for_host` serves stored secrets only and refuses external ones. `secret()` serves stored key passphrases only.
- **No cache, no fallback.** The secret is never cached, and a provider failure is never replaced by another secret.
- **Commands:**
  - `op read --no-newline <ref>`
  - `bw get password <id> --nointeraction`
  - `keepassxc-cli show -s -a password <db> </entry>` (the entry's whole path from the root, see the update of 2026-12-31)

  Each value is one argv element, and there is no shell anywhere.
- **Master passwords.** MyXterm never handles a provider's master password:
  - 1Password unlocks through its desktop app.
  - Bitwarden needs a `BW_SESSION` that existed when MyXterm started. It is read once into a `Secret`, passed only to `bw`, and blanked for every other child: local shells, ssh, tunnels, Files and tools.
  - KeePassXC's database password comes from a one-time masked prompt. It is written to the child's stdin and wiped, never put in argv or the environment.
- **Windows: disabled.** Killing a CLI together with the helpers it starts needs a Job Object, which needs `unsafe`, and every MyXterm crate forbids `unsafe`.

### What a confirmed CLI receives (corrected)
A confirmed CLI is **fully trusted with that provider's vault**:
- `bw` receives `BW_SESSION`, the key that unlocks the whole local vault.
- `op` acts with the 1Password app's authorization. It receives only `OP_ACCOUNT` and `OP_BIOMETRIC_UNLOCK_ENABLED` from our environment. Service-account and Connect tokens are not passed.
- `keepassxc-cli` receives the database's master password.

It can return any value, stall, or print text. The scope still decides *where* a value may go. That is why the executable is confirmed before its first run.

### Threat model
| Threat | Mitigation |
|---|---|
| **A planted or replaced executable** (another local user, a writable `PATH` entry, a swapped symlink target). | **Lookup:** the vendors' standard install folders first, then absolute `PATH` entries only. Windows names are exact (`keepassxc-cli.exe`; never the GUI `keepassxc.exe`). **Checks:** the file, every folder above it and every folder above the link must be owned by the current user or root and must not be group- or world-writable. A root-owned sticky folder such as `/tmp` is allowed only further up, never as the file's own folder. **Pin:** the identity (found path, canonical path, executed path, owner, device, inode, size, mtime) is pinned. The program is never searched for again on its own; a vanished file is an error. **Confirmation:** before its first run, the user sees the program, where it was found and its owner, and confirms once. The confirmation is stored in the OS keychain (item `trust.<provider>`). It is not a secret, but it is integrity-relevant. Any change blocks the run and asks again. Signature checks (Apple team id, Authenticode) are P1. |
| **Environment injection** (`NODE_OPTIONS` into the Node-based `bw`, `LD_PRELOAD`, `DYLD_*`, `OP_CONNECT_*`, debug switches). | `env_clear`, then an exact-name allowlist. `PATH` is rebuilt from the executable's folders, the vendor's checked standard folders and the system folders; the inherited `PATH` is never used. `LC_MESSAGES=C` and `LANGUAGE=C` are set, and `LC_ALL` is dropped. The working directory is `/`. |
| **stdout handling.** | Zeroizing, never-reallocating buffer, capped at 4 KiB. Exactly one trailing newline is trimmed; any other newline or control character rejects the value. Never logged. |
| **stderr as an injection channel or a redaction oracle.** | `Display` of every provider error is MyXterm's own text. CLI text is kept apart (`CliText`): unsafe characters removed (controls, bidi, zero-width, BOM, soft hyphen, tags), at most 300 characters. If it contains the typed password or any line of the output, it is withheld whole. The UI shows it only in a collapsed "What the CLI printed" block, and it is never logged. Bitwarden "locked" is decided by a `bw status` probe, not by wording. |
| **Hung CLI, helpers, pid reuse.** | Timeout (60 s; 10 s for probes) plus cancel. On Unix the CLI runs in its own process group. The group is killed on timeout, cancel or overflow, but only while the CLI is unreaped: macOS has no `waitid(WNOWAIT)`, so we never `killpg` after a reap. After the CLI exits, helpers that hold our pipes get 250 ms, then our ends are closed. A helper that left or outlived the group keeps running; that is the vendor's design, and we only stop reading. Pipes are read with `poll` on the worker thread, so no reader threads can leak. |
| **Record tampering** (same-user code rewrites the keychain item to point at another item or host). | The scope is required and checked before any fetch. The consent card names the reference and host before a fetch. The durable fix is VAULT-002: record authentication with a key from the master password. |

### Remaining exposure
- `BW_SESSION` stays in MyXterm's own environment block. Removing it needs `unsafe` `remove_var`; children never inherit it.
- `std::process` copies the env value it is given into an unwiped buffer.
- argv (vault/item names, item UUID, database and entry paths) is visible to other local users through the process list.

### Alternatives considered
- **Vendor SDKs, Connect servers, in-process KeePass parsing:** these put more secrets and new crypto in our process. The CLIs keep each vendor's unlock UX.
- **Re-resolving the executable on every fetch:** picks up updates, but lets a `PATH` change swap the binary. We pin it and ask again on change instead.
- **Caching the fetched secret:** it contradicts DES-005 §9.3.

### Verification status and gaps
- **Tests:** unit tests and fake-CLI tests (Unix `/bin/sh` scripts) in `crates/vault`. Covered:
  - trust (unconfirmed, changed, missing, unsafe owner or permissions)
  - argv, the environment and `PATH`
  - stdout caps and multi-line rejection
  - timeout with group kill, the helper grace period, cancel
  - withheld CLI text, the Bitwarden status probe, the KeePassXC stdin pipe
  - the worker queue
  - prepare/fetch/finish with generation re-checks, and the scope required before any fetch
  - canaries absent from `Debug`, `Display` and errors
- **Not verified:**
  - the real `op`, `bw` and `keepassxc-cli` (none is installed on the dev Mac; real vaults are never touched)
  - Linux at runtime (cross-checked only)
  - `bw status` output format and `op` behaviour from a GUI parent
- **Not done:**
  - the `SecretInput` field (F3)
  - the in-pane prompt and card at connect, and KeePassXC prompt batching
  - the presence gate for external credentials
  - a descriptor-inheritance test inside the app
  - Windows enablement (Job Object helper crate, known-folder lookup)

### Update (2026-12-31): used at the sign-in of the built-in SSH engine

- **Finish always reads everything again.** `finish_release` works on a store opened after the fetch, with the rejected marks of that moment. It runs every rule of `prepare_release` again and compares the source, the user name and the result of the scope with those of the start. This replaces the generation check of step 3 above.
- **One queue per process** (`crates/vault/src/queue.rs`), shared by every store. Equal requests join one run: the same provider, the whole reference, the same program identity, no typed unlock password, and a provider that allows it. Each waiter still has its own prepare and finish. At most 32 runs wait per provider, and at most 1,000 waiters in all.
- **A short copy in memory.** Tabs that got the same password from one run don't all send it at once: one goes first, the others wait for the server's answer to it. While that server takes its time, one more may try after every 10 seconds, never all of them. If the first one's connection ends without an answer, nobody goes on without a press: old gear hangs up on a wrong password without a word. A tab holds its copy for at most 60 seconds, as a `Secret`; it is wiped with the last waiter. This is the only exception to "never cached".
- **The password of a KeePassXC database** is asked before the connection is made, because servers close a sign-in that waits too long. It is held as a `Secret` from then until the program has it, or until the attempt ends. It is used once.
- **The session key of Bitwarden** is a standing secret, one per run of MyXterm, given only to a confirmed `bw`. It comes from `BW_SESSION` at the start, or a person pastes it into a masked field of the sign-in card. It is kept as a `Secret` in memory, never stored and never logged. It is dropped when `bw status` says that it unlocks nothing, with "Forget the session key" on the Credentials page, and at quit. What can't be such a key (it isn't 64 or more base64 characters) is refused in the card, so a master password typed there by mistake reaches no program.
- **Consent.** The person's own Connect is the consent. The card waits for a press on PROD, for a login that asks before each use, after a restart, after a reconnect, for a duplicated tab and for what the command line opened. Unattended attempts never ask a manager.
- **No fallback.** Each failure has its own state (`crates/vault/src/at_sign_in.rs`) and its own words on the card. Only a person's press leads on, also to typing the password. "Try again" looks again and agrees to nothing: where a person has to agree, the question that names the server still comes. "Get it again" sends a refused password once more, for this sign-in only; the mark stays for all others until a server accepts it.
- **Where.** The target and jump hosts by their own saved session, in terminals, files-only tabs and splits. Not yet: tunnels, proxies, the system's OpenSSH, RDP, Run on hosts.
- **Windows.** `crates/pm-launch` holds the `unsafe` calls: started suspended in a Job Object, three inherited handles, no window, the file held open without write sharing, ACL checks of the file and its folders, no `.cmd` and no shims. It is switched off (`ON_WINDOWS` in `external.rs`) until it has run on a real computer. This replaces "Windows: disabled" above as the reason.
- **What the program is started with.** On macOS and Linux `crates/pm-launch` starts it in a session of its own, without a terminal to ask in, and marks every descriptor but its three to close at the start. A test in the desktop app looks at them with a shell and an SSH connection open.
- **What the programs say.** Their messages were recorded on 2026-12-31 (`crates/vault/tests/fixtures/managers.toml`): KeePassXC 2.7.10 with real databases, Bitwarden's `bw` 2026.11.2 locked and signed out, 1Password's `op` 2.44.0 without an account and without its app. States that need an account are taken from the programs' own texts and are not seen in a run. The words only choose the sentence of the card.
  - `keepassxc-cli` gets settings of our own for one run (`KPXC_CONFIG`), so that it answers in English. A lone title would match an entry of that name anywhere, the recycle bin included, so the path is always given from the root. Two entries of the same name in the same group can't be told apart: it takes the first.
  - It says the same for a wrong password and for a missing key file. `-q` isn't used: with it a wrong password prints nothing at all.
  - `op` reads only English letters, digits, spaces and `- _ .` in the names of a reference. Others are refused when a login is saved; the item's ID works.
- **Still not verified:** an unlocked `bw` and `op` with real accounts, and all three on Windows. A wording MyXterm doesn't know ends as "ended with an error"; nothing is sent in any of these cases.
