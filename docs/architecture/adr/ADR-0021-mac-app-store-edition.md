# ADR-0021: A Mac App Store edition from the same code, by one compile-time switch

- Status: accepted for building (owner, 2026-12-26); submission is the owner's step
- Feature: MAS-001
- How it is built, submitted and described: `docs/release/MAC_APP_STORE.md`

## Context
Apps in the Mac App Store run in macOS's app sandbox. Measured there (macOS 26.6): a shell gets no controlling terminal, the
system's `ssh` in a terminal doesn't start, no program outside the app and the system folders starts, and only folders the
user picked can be read. Everything that is network work runs normally: SSH, files, RDP, VNC, tunnels, serial.

## Decision
1. **One switch, `mac-app-store`.** The same crates, the same tests. With it the parts that can't work or that the store does
   itself aren't compiled or aren't offered. Without it nothing changes, and the ordinary build tests both decisions
   (`apps/desktop/src/edition.rs` takes the edition as an argument).
2. **Remote work only.** No local terminal and no way around the sandbox: no script that runs outside it, no exception
   entitlement, no text that hints at one. The app is complete without them.
3. **The rule is enforced where programs start.** `crates/spawn-lock` starts only the app's own engines and `ping`, and every start
   on every system goes through it, checked by a test. The sandbox itself would let an app start more.
4. **An own bundle id, `org.myxterm.MyXterm.mas`,** with its own data, its own keychain entries and its own known hosts. Both
   editions can be on one Mac. Nothing is copied from one to the other unless the user does it with a file.
5. **No private macOS functions.** GPUI uses three undocumented methods and we looked up one undocumented class. The store
   build leaves them out (`third_party/gpui_macos`, feature `public-api-only`; `crates/webview`), and
   `scripts/release/macos-private-api.sh` scans every finished program, because our source shows only our own part.
6. **What isn't there is said once and where somebody looks for it,** never as a dead button and never
   unasked: the Help menu, About, Settings, the session that needs it. One link compares the editions; a build switch removes it.
7. **Folder grants.** The user picks folders in macOS's own panel; the app remembers them as security-scoped bookmarks. A folder
   that contains the user's scripts folder for this app (the home folder, `~/Library` and above) is refused: see
   `docs/security/THREAT_MODEL.md` 5.11. So are folders whose files the Mac runs or obeys (`~/.ssh`, start items). Files are
   remembered for reading only.
8. **SSH is one engine and one list of server keys.** VNC and Telnet through an SSH server, carried by the system's `ssh -W`
   elsewhere, run over the built-in engine here (`crates/sshterm/src/inside.rs`), with the same pipes, cards and rules.
9. **Its own workflow** (`mac-app-store.yml`), started by hand. The certificates are only in its last job, in an environment of
   their own. An upload goes to TestFlight; handing it to App Review is never automated.

## Consequences
- Two editions to describe, and one more build to test before a release.
- A new feature that starts a program, reads a fixed path or opens a socket in a shared folder has to say what it does
  in this edition; the spawn guard and the self-check find the first kind.
- `third_party/gpui_macos` has to follow every update of GPUI (`scripts/vendor/gpui_macos.sh`).

## Differences from the independent review
The review allowed the edition without the extra package and named its conditions. Done as asked: no trace of a script way,
the folder grant measured and refused, the third private method removed and the finished programs scanned, server keys brought
over with the sessions, privacy answers only after a capture. Different, and why:
- **Web pages of devices stay in the edition.** They use macOS's own web view, are part of the daily work with network
  equipment, and the age rating says so.
- **macOS 27** is checked on GitHub's image in the workflow, not on a machine of ours.
- **A refused folder stays open until the app quits.** The review asked to release it; macOS has no way to do that (measured).
- **Server keys** come over by a button of their own, from the known_hosts file the user picks, not inside the file with the sessions:
  the exported file has no place for them, and OpenSSH's own list can be used the same way.

## Alternatives
- **A separate code base or a branch:** two apps that drift apart.
- **Finding out at run time** whether the app is sandboxed: the updater and the rest would still be in the program that App
  Review looks at.
- **A helper or a script from our website** for the local terminal: possible later, decided on its own; not in the first version,
  because a refusal of it would hold up everything else.
