# Another session's login: finding it for many sessions at once (VAULT-101)

**Probe:** `place::tests::many_sessions_look_for_their_twins_in_one_table`, which prints both numbers. 10,000 saved sessions at
5,000 addresses; the 5,000 without a login each look for the one that has it, as "Run on" does for all its sessions.

**Host:** M1 Pro, macOS 26.6, busy with other builds. **Unoptimized test build**, one run; the optimized build isn't measured.

| | Time |
|---|---|
| One table by address (now) | 28.3 ms |
| Each session walks over all, 50 measured and multiplied by 100 (before) | 3.88 s |

A session that is opened alone still walks over all once: 0.8 ms in the same run. Both happen before the sign-in card, on the
thread that asks. Reading the logins' records from the keychain isn't part of it.
