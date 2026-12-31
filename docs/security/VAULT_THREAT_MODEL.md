# Vault file threat model (VAULT-002)

Scope: the opt-in encrypted vault file (ADR-0008), format v1 ([`VAULT_FORMAT.md`](VAULT_FORMAT.md)), and the parts
of the app that will create, unlock and write it. The OS keychain store (ADR-0003) is the comparison point.

The application-wide model (servers, terminal output, transfers, imports, updates, PROD safety) is
[`THREAT_MODEL.md`](THREAT_MODEL.md).

Status legend: **done** = implemented and tested in `crates/vault-format` (phase 1) · **planned (phase N)** = designed,
not built · **none** = no mitigation exists; stated so nobody assumes one.

## 1. What the vault file is for, and what it is not

- **For:** Linux and headless users with no Secret Service (today they cannot store secrets at all), and Windows/Linux
  users who want their stored passwords unreadable by other processes of the same user **while the vault is locked**.
- **Not:** a security upgrade over the macOS Keychain. The Keychain binds items to the signed app and to the login
  secret, and an attacker with a copy of the disk cannot guess offline against it. A vault file can be copied and then
  attacked offline at leisure; only the master password and the KDF stand in the way. The app must never describe the
  vault as "more secure" than the OS store in general.
- **Not:** a sync product. Users who want one password database across machines can use KeePassXC through VAULT-102.

## 2. Assets

| Asset | Where it lives |
|---|---|
| Stored secrets (passwords, keys, one-time code seeds, API tokens) | Inside the payload, encrypted under the data key (DK) |
| Data key (DK, random 32 B) | Wrapped in the file's slots; in memory only while unlocked |
| Key-encryption key (KEK) | Derived from the master password; in memory only for the moment a slot is wrapped or unwrapped |
| Master password | Only in the user's head; in memory while typed and while the KDF runs |
| Device key (optional, biometric unlock) | In the OS store, bound to biometrics where the OS can do that |
| Labels and the credential list | `credentials.toml` index, **plaintext** (as today); the opt-in text says so |

## 3. Attackers considered

1. **File thief**: has a copy of the vault file (stolen laptop disk, backup, cloud folder, Time Machine), no live access.
2. **Folder writer**: can replace or edit the file between runs (shared or synced folder, restored backup, a sync
   client with conflicts).
3. **Same-user malware**: runs as the user on the machine, while the vault is locked or unlocked.
4. **Hostile remote content**: a server the user connects to, which controls what a terminal prints or what an RDP or
   VNC session paints.
5. **Crafted file**: someone who hands the user a malicious vault file (or swaps one in) to crash the app or exhaust
   memory.
6. **Bystander / screen capture**: sees the screen or a screen share.

## 4. Threats and mitigations

| # | Threat | Keychain store | Vault file | Mitigation | Status |
|---|---|---|---|---|---|
| T1 | Offline guessing after the file is stolen | Not possible without the OS login secret or hardware | **New, and the main risk.** Only the password and the KDF protect it | Argon2id, memory-hard, default 256 MiB / t = 3, floor 64 MiB / t = 3, calibrated to ≥ 500 ms at creation; minimum password length 12, a blocklist and a strength estimate (estimate only, never sent anywhere); honest copy in the opt-in step | KDF **done**; length and the first guesses of a guesser are refused, **done**; the estimate on screen **planned (phase 3)** |
| T2 | Copies that live forever (backups, cloud version history, `.bak`) | Not applicable | **New.** A later password change does not touch old copies | Every password change creates a new DK and a new salt, so an old copy plus the old password reveals nothing about later files; the app tells the user that old copies still open with the old password and that a leaked master password means rotating the stored passwords | New DK on rekey **done** (tested); messaging **planned (phase 3)** |
| T3 | Mix-and-match: delete one entry, restore an old value of one entry, combine two versions | Item-level tampering only | **New** | The whole table is one AEAD message with every header byte as associated data; there are no separately authenticated entries | **done** |
| T4 | Rollback: replace the whole file with an older valid copy | Not applicable | **New.** Cryptography cannot detect it | Generation counter in the authenticated header; the app keeps "last seen (vault id, generation)" in local state and warns on an older generation (restoring a backup is legitimate, so the user can accept), and asks before opening a different vault id | Counter **done**; tracking **done** in `crates/vault/src/file_store.rs` (an older file, or another one with the same generation, blocks reads and writes until the person agrees; restoring a backup that is more than one version behind asks, too). A copy written elsewhere with a **higher** generation isn't noticed: that needs the file's ancestry in the table; the question on screen **planned (phase 3)** |
| T5 | Downgrade: edit the format or algorithm fields | Not applicable | **New** | Format and suite are in the checksum and in every AEAD's associated data; one suite per format, no negotiation; a newer format is refused and never rewritten | **done** |
| T6 | Sync conflict: two machines or two app instances write | Not applicable | **New.** Last writer would silently drop the other's changes | Every write happens under an advisory lock file and starts from the file that is there at that moment: it is read, authenticated, changed and written, so nothing of another writer is lost and nothing has to be chosen (the app is not single-instance). Not on a file system without locks, and not against a program that replaces the file between that read and the rename (milliseconds): there the last one wins, and the other notices it by T4 if the number is the same or lower. A password changed elsewhere asks for a new unlock | **done** (two processes writing at once; a sync program's own conflict copies are not merged) |
| T7 | Crafted header asks for huge KDF memory or passes (memory/CPU exhaustion) | Not applicable | **New** | Ceiling checked before any allocation: m ≤ 1 GiB, t ≤ 16, p ≤ 8; file ≤ 64 MiB; header ≤ 4 KiB; every length checked; exactly one password slot, so one open runs one KDF | **done** (allocation-tracking test with a 4 GiB claim; property test; fuzz targets) |
| T8 | Malformed file crashes the parser | Not applicable | **New** (the header is parsed before authentication) | Fixed-size, length-checked binary header; no panics on any input; fuzzed | **done** (property test; three libFuzzer targets run on the dev Mac; a time-boxed fuzz job runs in the security workflow on every push and pull request) |
| T9 | Same-user malware **while unlocked** | Reads items (Windows and Linux freely; macOS prompts for a foreign binary) | Can read process memory or log keystrokes | **None in either design.** The DK is in memory while unlocked; we do not claim otherwise | **none** |
| T10 | Same-user malware **while locked** | Windows and Linux: reads everything | Needs the master password | This is the one real gain, on Windows and Linux only. Lock on sleep, screen lock and inactivity; lock wipes the DK | Wipe on drop **done**; lock rules **planned (phase 3)** |
| T11 | Fake unlock prompt drawn by a terminal or a remote desktop | OS draws its own prompt | **New** | The password field exists only in one app-level surface attached to the window chrome, outside any remote content, opened only by the user's chord or click; an in-pane card only says "Vault locked" and names the chord; a background reconnect never opens the prompt | **planned (phase 3)** |
| T12 | Keystroke capture of the master password (event taps) | Not applicable | **New** | Secure keyboard entry on macOS while the field has focus (always paired with a disable on blur, hide and close); dead keys and IME supported so every password can be typed | **planned (phase 3)**; until then no master-password prompt ships |
| T13 | Biometric unlock that is only a UI gate | Not applicable | **New** | Device slot wraps the DK under a device key the OS releases only after biometrics: macOS data-protection keychain with biometry access control (signed builds only, never on unsigned builds); Windows Hello key in the TPM. Linux: not offered. The password slot always stays, so biometrics never help against T1 | Slot format **done**; OS integration **planned (phase 4)** |
| T14 | Secrets in swap, hibernation images or crash dumps | OS handles its own memory | **New** for the DK while unlocked | Lock (wipe the DK) before sleep, from the will-sleep notification; page-lock the DK page where allowed (failure is logged, not fatal; `rekey` holds the old and the new DK at once, so two pages; notes in issue #488); disable core dumps and exclude the DK page from dumps on Linux; no memory in any crash report | **planned (phase 3)**; "never swapped" is not promised |
| T15 | Unwiped copies of secrets in the heap | Same concern | Same concern | Keys in heap boxes wiped on drop; KEK wiped right after unwrap; Argon2 memory is our own buffer, wiped before it is freed; decrypted payload wiped on drop; the plaintext is written only into the pre-sized output buffer and encrypted in place; the NFC password is built in one pre-sized buffer (already-NFC input is copied without the normalising iterator); the BLAKE2b state and input buffer inside Argon2 and the Poly1305 state are wiped on drop (their `zeroize` features are switched on explicitly). Abort paths (not unwind) skip destructors, and moves can leave stack copies the compiler made: accepted | **done** for the format crate, **by construction, not tested** (no test can observe freed memory without `unsafe`) |
| T16 | A damaged file loses every secret | OS handles it | **New** | Header checksum tells "damaged" from "wrong password"; atomic writes (temp file, sync, rename, directory sync), exactly one `.bak`, never a partial load | **done** (a process killed while it saves, deletes and changes the password, at times spread over a few writes, not at every step). The backup takes the place of a missing or damaged file only, and the damaged one is kept aside. After a delete or a password change the backup is the new version, too; killed in between, the next unlock does that |
| T17 | Online guessing in the app | OS rate-limits | Meaningless offline | A short delay after a wrong password stops accidental input only; it is not described as protection | **planned (phase 3)** |
| T18 | Secrets in logs, diagnostics or exports | Same concern | Same concern | An unlock failure logs only "unlock failed" (no length, no timing); the vault file, `.bak` and index are excluded from diagnostics bundles and from settings export | **planned (phase 2/3)** |
| T19 | Screen capture or bystander during reveal/copy | Same concern | Same concern | No reveal by default; reveal and copy only after re-entering the master password or an OS presence check, policy-lockable, off for credentials used by production sessions; concealed clipboard flags and a timed clear | **planned (phase 6)** |

## 5. What the vault file does not protect against

- Malware running as the user while the vault is unlocked (T9). It can read the DK from memory or record the master
  password as it is typed. Nothing in either store design prevents this.
- A weak master password against an attacker with the file (T1). The KDF makes each guess expensive; it cannot make a
  guessable password safe.
- Old copies of the file opened with the password that was current when they were made (T2).
- A whole-file rollback the user accepts (T4).
- Labels, host names in the index and the number of 4 KiB blocks of the file: these are not hidden.
- What the cleartext header reveals to anyone with the file: the vault id (links copies of the same vault), the key id
  (so every password change is visible), the generation (how many writes), the KDF parameters, and the number and ids
  of enrolled devices.
- Loss of the master password: there is no recovery, by design.
- An attacker with root or administrator rights, or physical access to a running unlocked machine.

## 6. Error classes the user sees

Opening never guesses and never loads part of a file (details in [`VAULT_FORMAT.md`](VAULT_FORMAT.md) §9):
**not a vault** · **damaged** (offer the backup) · **wrong password** · **newer format** (update MyXterm; the file is
never rewritten) · **KDF settings out of range** (refused before any memory is allocated) · **too large**.
