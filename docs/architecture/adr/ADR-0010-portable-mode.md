# ADR-0010: Portable mode and the single data-location resolver

Status: accepted (2026-11-28) · Feature: APP-101 · Related: APP-103 (configurable data location), VAULT-002 (vault file)

## Context

The Windows `.zip` ran without an installer but kept everything in `%APPDATA%\MyXterm`, so it was not portable the way
MobaXterm Portable is: copying the folder to a USB stick did not take sessions or settings along, and running it on a
borrowed PC left files in that PC's profile. Data locations were also resolved in several places
(`myxterm_sessions::data_dir`, `platform::cache_dir`, hand-written `HOME`/`USERPROFILE` look-ups in five crates, a
macOS cache path used on Linux for SSH control sockets).

## Decision

1. **One resolver**: the `myxterm-paths` crate (std only) owns every per-user location: config, logs, cache, home,
   MyXterm's own known_hosts and the future vault folder. `myxterm_sessions::data_dir()` and `platform::cache_dir()` stay
   as thin wrappers so in-flight branches (RDP certificate pins use `data_dir()`) follow automatically.
   `crates/paths/tests/only_resolver.rs` scans the workspace and fails on `dirs::`, `APPDATA`, `LOCALAPPDATA`,
   `USERPROFILE`, `XDG_*_HOME`, `var("HOME")`, `Library/Application Support` or `Library/Caches` outside the resolver
   (test code and three read-only uses of other programs' folders are listed with a reason).
2. **Switch**: portable mode is on when a file `MyXterm.portable` sits next to the executable. Its contents are ignored.
   A `data/` folder alone does **not** switch it on: a stray folder beside an installed binary must never redirect
   where data goes. The Windows `.zip` and the Linux `.tar.gz` ship the marker; the `.msi`, `.deb`, `.rpm`, AppImage,
   macOS `.zip` and `.dmg` never do, and the release workflow checks both. (macOS: see the amendment of 2026-12-04
   below; the first version honoured a marker next to the executable, which for an app is inside its bundle.)
3. **Layout**: `<exe dir>/data/config` (settings, sessions, tunnels, credential index, pins), `data/logs`,
   `data/cache` (temporary `.rdp` launch files), `data/ssh/known_hosts`, later `data/vault` (VAULT-002; only the path
   exists today). `config/` holds exactly what `%APPDATA%\MyXterm` holds, so moving between installed and portable is
   copying that folder.
4. **Read-only media**: at start the resolver creates `data/` and writes and removes a probe file (no fsync, it runs before the first frame). If that fails,
   the copy stays portable and becomes **read-only**: it loads what is in `data/`, the session store refuses changes
   (`Store::lock`), settings are not saved, default-folder logging and new credentials are refused with the reason,
   the private cache (RDP) is unavailable, and a banner plus a `PORTABLE · READ-ONLY` plate say why. It **never falls
   back** to the profile directories. Chosen over refusing to start because a read-only stick of shared sessions
   (handed out by a team) is a real use.
5. **SSH known_hosts**: a portable copy uses only `data/ssh/known_hosts` for MyXterm's own engine. It does not read the
   host PC's `~/.ssh/known_hosts`: a key planted there must not be trusted without a prompt, and keys trusted on the
   stick must travel with it. Sessions that use the system OpenSSH client keep OpenSSH's own files, as OpenSSH decides
   them. Default identity files (`~/.ssh/id_*`) and the agent are still the current user's.
6. **Runtime sockets** (OpenSSH ControlMaster for the system client and tunnels, Unix only): in portable mode they go
   to `$XDG_RUNTIME_DIR` or the temp directory, never into `data/` (a FAT/exFAT stick can't hold a socket) and never
   into the profile's cache. Installed Linux now uses `~/.cache/myxterm/cm` (it used a macOS path before).
7. **Secrets**: the OS keychain is per computer, so saved passwords do not travel. Settings › Security, the Credentials
   page and the status-bar tooltip say so. Nothing ever writes a secret into `data/`
   (`crates/vault/tests/portable_no_secrets.rs` scans every byte for a fixture secret in UTF-8, UTF-16LE and hex).
   The opt-in encrypted vault file (VAULT-002) will make them portable, in `data/vault`.
8. **Windows registry**: MyXterm writes nothing to HKCU or HKLM at run time: no file associations, protocol handlers,
   autostart, jump lists or recent-documents entries exist (checked in the app and in the pinned GPUI revision, which
   only sets the process AppUserModelID in memory). Windows itself may record that a program ran (Explorer's
   UserAssist/MUICache, Prefetch); no program can prevent that. The `.msi` (not portable) writes one HKCU value as its
   Start-menu shortcut key path.

## Amendment 2026-12-25: system notifications (TERM-145)

Point 8 still holds for portable copies. An installed MyXterm on Windows writes one value once the user switches
"Also send a system notification" on: `HKCU\Software\Classes\AppUserModelId\org.myxterm.MyXterm`, `DisplayName`
(GPUI does it; Windows shows no notification of an unpackaged program without it). In portable mode the setting is off
and says why.

## Amendment 2026-12-04: macOS app bundles (BUG-071)

Manual QA on RC4/RC5: a marker next to the executable of a Mac app is `MyXterm.app/Contents/MacOS/MyXterm.portable`.
Adding it invalidates the code signature (`codesign`: "a sealed resource is missing or invalid") and the copy no
longer opens a usable window; `data/` would have been written into the bundle as well.

1. **Next to the bundle.** When the executable is inside an app bundle (the outermost `*.app` folder that has it
   under `Contents/`), the marker is `<folder of the bundle>/MyXterm.portable` and the data folder is
   `<folder of the bundle>/MyXterm Data/` (same `config/`, `logs/`, `cache/`, `ssh/`, `vault/`). Named, not `data`:
   on Windows and Linux the archive unpacks into a folder of MyXterm's own, on a Mac the folder around the app is
   whatever the user dropped it into. Nothing is ever read as a switch from, or written into, the bundle.
2. **The in-bundle marker is dropped**, not kept as a fallback: honouring it would mean either writing `data/` into
   the bundle or keeping a layout that only works with a broken signature. It is detected only to say so (banner,
   About, Settings › Security, `--paths`), and the copy runs installed.
3. **`/Applications`, `~/Applications` and `~/Downloads` are never portable.** The marker lives in a folder that is
   not MyXterm's own, so a third party can create it: a browser can save `MyXterm.portable` and (unpacked) a
   `MyXterm Data` folder with prepared sessions and known hosts into Downloads. Applications is where the `.dmg`
   and the Homebrew cask install: a packaged copy stays installed, as the Store copy does. A folder of the user's
   own inside them is fine. A marker in one of the three is ignored and reported like the in-bundle one.
4. **App Translocation** (a quarantined app opened where it was unpacked runs from
   `/private/var/folders/…/AppTranslocation/<id>/d/X.app`): the real folder can't be seen without private API, so the
   copy is installed and the data-location rows and `--paths` say why and what to do (move the app with Finder).
   No banner: most first launches from Downloads are translocated and never asked for portable mode.
5. **Read-only volume** (still in the mounted `.dmg`, a write-protected stick) with a marker beside the bundle:
   decision 4 applies unchanged (portable, read-only, never the profile).
6. A bare executable on macOS (development builds) keeps the rule of decision 2.

No macOS package ships the marker: an unpacked, quarantined download is translocated at first launch, so a shipped
marker would not take effect until the user moves the app anyway. The release workflow's "no marker in the macOS
.zip and .dmg" checks stay.

Not verified: a signed, notarized `MyXterm.app` run by hand in each of these places (unit tests cover the rules with
bundle-shaped paths on every OS).

## Alternatives considered

- **`--data-dir` flag / environment variable** (APP-103): useful and still planned, but a USB stick needs the switch to
  travel with the files; a flag needs a launcher script.
- **`data/` folder as the switch** (no marker): simplest for users, but makes any `data` folder next to an installed
  binary redirect its data; rejected.
- **Refuse to start when `data/` is read-only**: safer for writes, but kills the shared read-only stick; rejected in
  favour of an explicit read-only mode.
- **Read the host's `~/.ssh/known_hosts` as a second file**: more convenient on the user's own PC, unsafe on a
  borrowed one; rejected.

## Not verified

The layout, the read-only path and the marker checks are unit-tested on macOS and run by CI on Linux and Windows
(`release-build.yml` extracts the portable archive into a folder with spaces and non-ASCII characters and checks
`--paths`). Not done by hand yet: a real USB stick on Windows, a FAT32/exFAT stick on Linux, a write-protected stick.
