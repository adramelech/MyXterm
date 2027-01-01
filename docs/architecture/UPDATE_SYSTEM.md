# Update system: design

Status: **v1.0, agreed in design review (DES-002 R1, UPDATE_REVIEW_R1)**. Two items need the owner (see the end of this file).
Owner request (2026-11-27): "every run, the application can check for a new version on the website or git".
UI element specs (first-run notice, indicator, Updates tab, restart sheet, rollback/revert, build-age notice, settings): DES-002 §5.

## Goals
1. Users learn about new versions, especially security fixes, without any account, tracking or nagging.
2. Updating is safe: signed, verified, atomic, reversible, and never touches live sessions without consent.
3. Zero cost to speed: nothing before first frame; one scheduled OS timer per day; idle UI thread wakeups stay at zero.
4. Works everywhere: home, corporate (mirror, policy), air-gapped (zero network calls).
5. Claim we can test literally: **a fresh install connects to nothing before the launch check (first frame + 3 s), and to nothing at all when checks are off, offline, turned off by policy, or left to a package manager.** (Owner decision 2026-12-12: the check is on by default; it was off until the user agreed.)

## Consent and timing (DES-002 §3a/3b)
- **On by default** (owner decision 2026-12-12): a copy that updates through MyXterm itself checks at launch and daily while the user hasn't chosen (`Consent::Undecided` schedules like On where `Environment::default_on`). An explicit Off is never flipped. Download and install are not automatic ("When an update is found: Tell me" stays the default).
  - Why no migration of stored `undecided` to `on`: the stored value keeps meaning "never chosen". The default is computed at each launch from the install kind and policy, so a preset install sharing a profile (portable build, then the .deb) stays off, a later change of the default needs no second migration, and an explicit Off is untouched by construction.
- **Disclosure, not a question**: the first launches where checks are on by default show a toast bottom-right in the normal toast stack, so it never covers a pane's identity strip and never resizes a terminal; it never takes focus (its close button is a Tab stop, as on every toast, and counts as OK): "MyXterm checks GitHub for new versions at launch and once a day. [Turn off] [OK] [Details]". It has no timer, is never pushed out by other toasts and stays until answered. Details opens the Updates page, whose status says what a check sends ("Fetches a small signed file from github.com. No identifiers, no version, no system details. GitHub sees your IP address, as with any download."). At most two launches; OK, Turn off, Details or a frequency chosen on the Updates page ends it (`disclosure_shown` in the state). Turn off sets Off and drops the pending check.
- **Still off, no network**: offline, policy off (or locked), no checker or signing keys in the build, and preset installs (deb, rpm, Flatpak, Microsoft Store, Scoop, or a policy that sets `checks`): there an undecided state still means no automatic check, and no notice is shown. The Updates page and Settings show an on-by-default state as "On by default" / "(default)" with Turn off.
- A manual "Check now" checks once and never changes consent.
- **The window "a new version is available"** (owner decision 2027-01-01; before, a toast with Details said so): when MyXterm knows of a version that the user hasn't seen, skipped or snoozed, a window in the middle of the main window names it, with the version in use, the signed plain-text list of changes (scrolling, at most 80 lines), a link to all of them, and **Update**, **Later** (Esc) and **Skip this version**. An offer saved by an earlier check comes up about 1 s after the first frame, without the network.
  - **Once per version**, also after a restart: `window` in the state is written when it was drawn in the active window (version and severity, so a release re-signed as a security release is announced once more). Later leaves only the status-bar mark. The Updates tab in front counts as seen.
  - **Update** does what the Updates tab's button does and opens that tab for the progress. Where MyXterm can't install the update, the window has the tab's advice instead (the command, the file in the browser, or why not).
  - **It waits** for sheets, menus, lists, a question in a pane (sign-in, host key, paste, PROD), the lock, and tabs that ask for themselves or draw over MyXterm (remote desktops, web pages, agents, forms). Not at all: checks off or only when asked, offline, policy, Store and Flatpak, a package manager's copy whose user didn't turn checks on, a version that failed to start here.
  - **It never takes typing away**: it gets the keyboard only when nothing has it, lies over no more than its own box, and for the first 0.5 s presses nothing (a click or key may have been meant for what was there before).
- **"Every run" honored**: while on, each launch is a chance to check; a check runs 3 s after first frame (owner decision 2027-01-01; was 10–60 s, random) if the last success is older than 6 h. While running, one OS timer is armed for the next due time (24 h), re-evaluated on wake. Hard floor of 1 h for anything automatic; manual "Check now" at most once a minute. Failure backoff 1 h → 6 h → 24 h, silent.
- Setting values: At launch and daily (default) · Daily · Weekly · Only when I ask · Off.
- Uses the system proxy; never routes through a session tunnel, SOCKS forward or jump host; never shows a proxy-auth prompt from a background check. No check while the OS reports no network.
- **Build-age notice** (no network): when the compiled-in build date is older than 180 days (to be tuned to the release cadence) and checks are off or undecided, a quiet local notice suggests checking manually.

## Source
Order: policy mirror(s) → `https://github.com/adramelech/MyXterm/releases/latest/download/latest.json` → `https://myxterm.org/latest.json` (after the domain exists).
**A configured mirror never silently falls back to the public internet.** HTTPS only; redirects only to an allow-list of hosts (github.com and its release-asset host, named in docs for firewall admins), max 3 hops.
Metadata ≤ 64 KB, 10 s timeout, strict parsing, unknown fields ignored. Normal TLS validation, no certificate pinning (it would break corporate TLS inspection; the signature is the root of trust).
Request: no cookies, no query string, no `Accept-Language`/`Referer`, generic User-Agent; the comparison is local.
A rate-limit response just means "try later", silently. Mirrors serve identical signed bytes (they can withhold, never forge).
While the repo is private, GitHub release assets need authentication, so private alpha builds use a mirror or report "no update source reachable". The app never embeds a token.

## Metadata (`latest.json` + detached minisign signature)
Fields: `schema`, `channel` (1.0 clients accept only `stable`), `version`, `date`, `expires` (120 days), `notes` (**signed plain text**, strict subset, size-capped, no HTML/images/remote content), optional `notes_url` (opened in the system browser only on an explicit click that shows the address),
`security {severity, advisories}`, `min_safe_version` (**advisory only: it can never block, disable or degrade the app**), `targets {id: {url, sha256, size}}`, `provenance` link.
Client rejects: bad/missing signature, downgrade below the installed version, wrong target, unknown schema. Expired metadata = "can't confirm freshness" (calm state, never installable). Clock earlier than the signing date → "system clock looks wrong", not "expired".
`x_server {stop_up_to}` (optional, SSH-018) is the one entry that switches something off: MyXterm's own experimental X server on Windows, up to that server build, never anything else of the app. It counts from every verified and fresh file, on either channel and also when no update is offered; the number only goes up and is kept in `updates/x-server-stop`, read before every start of the server, so it holds offline. A record that can't be read stops the server until the next verified check. A stop that arrives also ends the servers that this MyXterm is running. The number is in the tracked file `packaging/windows/x-server-stop`, which `update-metadata` reads for every release on both channels; `cargo xtask stop-x-server <build>` raises it, nothing lowers it (checked against the history and, in CI, against the pull request's base). A release from an older branch takes the file from `main` first. It reaches only copies that check for updates.
**Keys**: two compiled-in public keys. The *release key* signs metadata; the *root key* (offline, hardware token or paper + retrievable backup) signs only "release key is now X" statements. A rotation signed only by the outgoing release key is rejected.
The signature proves who published the hashes, not that the binary is benign: we also publish build provenance attestations and work toward reproducible builds.

## Apply (DES-002 §2.7)
- **No auto-download, no auto-install by default.** Every download starts from a user action ("install automatically" is an opt-in setting).
- Self-updating installs: macOS .app (DMG/ZIP), Windows per-user EXE/portable, AppImage if user-writable, and probably Homebrew cask and WinGet (**verify** that cask "updates itself" stanzas and WinGet's installed-version tracking tolerate self-update; keep the installed-version record correct).
  Notify-only (exact command shown): DEB/RPM (compile-time marker), **Scoop** (see "Package managers" below), non-writable locations. Per-machine MSI: "Update now" runs the verified new MSI after quit (Decision 2). **Flatpak: checker compiled out**; Updates page says "Updates are delivered by Flatpak". **Microsoft Store (MSIX, ADR-0012)**: the same binary detects its package identity at run time and never checks, downloads or swaps (start-up bookkeeping and the Windows helpers stand down too); Updates page and About say "Updates come from Microsoft Store".
- macOS: detect App Translocation / read-only path → "Move MyXterm to Applications to enable updates". Test unsigned self-replacement against Gatekeeper and endpoint protection on a clean machine.
- Windows: a small unelevated swap helper runs from the install dir after the main process exits. **Never elevation, services, scheduled tasks, launch agents or auto-start entries.** The updater exists only while the app runs.
- Flow: download (resumable, rate shown, one-click limit) → verify SHA-256 + signature chain → stage → swap at quit. The indicator reads "1.3.0 ready, installs when you quit" until then.
- **Restart sheet**: the default button is "Install when I quit"; plain Enter can never restart; live sessions are listed (PROD flagged), and running tunnels, transfers and file operations make "Restart now" ask too (BUG-064); unsaved editor buffers block the restart; sessions come back as cold tabs.
- **Auto-rollback only together with a session-store snapshot** taken before the new version first opens the database. "Started" = first frame + 10 s alive; after two failed starts, roll back and restore the snapshot (the notice says changes from the failed seconds are lost). The snapshot is taken by the quit-time helper if it's slow at 10k sessions.
- **User revert**: the previous version is kept for 14 days ("Revert to 1.2.4" in the Updates page; floor of 2 steps). Not for per-machine MSI installs, which Windows Installer updates (see "MSI" below).
- "Skip this version" can't skip a security release below `min_safe_version`; muting is limited to 7 days. "Remind me later" (1 day / 1 week) exists as a non-modal snooze (Decision 1).
- Beta: no channel selector in 1.0. Pre-release builds check the preview channel only when the user opts in (Decision 3).

## Package managers
A copy that a package manager installed is that manager's to update: the manager records which version is installed, and
a copy that replaced its own files would make the record wrong (the manager would then "update" to a version that is
already there, or remove the wrong files).

| Manager | Package | How the app knows | What the app does |
|---|---|---|---|
| Scoop (Windows) | `myxterm-rc` in the bucket <https://github.com/adramelech/scoop-bucket> (the portable .zip; Excavator updates the manifest from GitHub Releases) | The executable is in `<root>\apps\<app>\<version or current>\`, and `<root>` is `%SCOOP%`, `%USERPROFILE%\scoop`, `%SCOOP_GLOBAL%` or `%ProgramData%\scoop`, or the version folder holds Scoop's `install.json` or `manifest.json` (`target::scoop_app`; checked after the Store identity and before the portable marker, which this copy also has) | Checks as usual (same consent; the first-run strip is not shown, as for DEB/RPM). An available update is notify-only: "Installed with Scoop. To update, run: scoop update \<app\>" with the command to copy; no download button, no "Download in the browser", no staging, no swap. The quit-time install also refuses for this kind. `<app>` is the folder name, so a later `myxterm` (stable) manifest needs no change. |
| Homebrew cask (macOS) | `adramelech/tap/myxterm@rc`, `myxterm` | Not detected | Self-updates like any `.app` (the open item under "Apply": verify that the cask tolerates it). |
| DEB / RPM | release assets | dpkg's file list / location | Notify-only with the exact command. |
| Flatpak, Microsoft Store | | compile-time / package identity | No checker / no checks at all. |

Not changed for Scoop: finishing an interrupted swap, automatic rollback and "Revert" of an update that an older
release candidate installed into the Scoop folder itself still work, so such a copy can return to the version Scoop
recorded. Data is the portable `data` folder, which Scoop keeps in `persist\<app>\data` (`docs/user/DATA_LOCATIONS.md`).

## Release signing (DES-002 §2.8)
Recommended: **CI builds artifacts, hashes and provenance; the owner signs `latest.json` offline** with a hardware-held key and uploads the signature (one manual step per release; the most valuable secret never enters CI).
Fallback if the owner rejects the manual step: sign in a separate workflow with no third-party actions and no build steps, in an environment that requires owner approval.
Bus factor: the offline root key and a written recovery procedure make loss or theft of the release key survivable. OS code signing (Apple/Windows certs) is separate and optional (owner gate: costs money).

## Performance
Updater code isn't on the startup path; the network runtime starts lazily; the check is one GET of a < 64 KB file; one OS timer per day. CI gate: cold start is unchanged with updates on.

## Step-count gate (DES-002 §6)
First-run answer ceiling 1 · manual check 3 · install on quit 2 (floor 1) · install now with live sessions 3 (floor 2, Enter never restarts) · notify-only 2 · revert 3 (floor 2) · turn off 3 · security update 2.
**Release fails** if any install or restart happens without a user action, if Enter alone reaches a restart with live sessions, or if a fresh profile makes any network connection before the first-run answer.

## Tests
Signature valid/invalid/missing · rotation signed only by the old key is rejected · root-signed rotation is accepted · expired and wrong-clock states · downgrade rejected · wrong-target hash ·
truncated download + resume · kill during swap · crash-at-start → rollback with snapshot restore · revert within 14 days · undecided/offline → zero sockets (socket-level test) ·
mirror configured + unreachable → no public fallback · redirect outside allow-list rejected · 1 h hard floor under a crash loop · Flatpak build has no checker symbol · repeat-Enter safety test on the restart sheet.

## Owner decisions
1. Consent model: ask on first run (DES-002; adopted) vs. default on. The owner asked for "every run". This design does that once the user turns checks on.
2. Release signing: one manual offline signing step per release (recommended) vs. the isolated CI fallback.

## Decisions (2026-11-28, owner, for the implementation UPD-001 / UPD-002)
1. **"Remind me later" exists**: a non-modal snooze on the update (Tomorrow / In a week) beside "Update now" and "Skip this
   version". Skip can't skip a release with security severity high or critical, or one that the installed version is below
   `min_safe_version` for: it mutes such a release for at most 7 days instead; any snooze of it is capped at 7 days, too.
   Nothing is ever modal; focus is never taken.
   *Changed 2027-01-01 (owner):* a new version is announced in a window, once (see "Consent and timing"). It blocks nothing
   and doesn't take the keyboard from a terminal or a field.
2. **Install methods**: per-machine MSI gets "Update now": download and verify the new MSI, then after the app quits run
   `msiexec /i <verified msi>` (Windows shows its own UAC prompt; MyXterm itself never elevates, installs services or
   scheduled tasks). DEB/RPM stay notify-only with the exact command; Flatpak compiled out; AppImage self-replaces if
   writable; the macOS `.app` self-replaces (translocated / read-only / disk image → "Move MyXterm to Applications"); the
   Windows portable zip (`MyXterm.portable` next to the exe) and an unpacked per-user zip self-replace the folder's files
   through an unelevated swap helper after exit.
3. **Previews**: pre-release builds do check, against the pre-release channel only if the user turns on "Include preview
   builds" (default off: stable only). While only previews exist, the switch says so.
   *Amended 2026-12-04 (BUG-051, owner request "an old version shows that a new one is out"):* the default follows the
   installed version: a copy that is itself a pre-release (`0.1.0-rc.3`) includes pre-releases until the user sets the
   switch; a stable copy stays stable-only. An explicit user choice (`previews_set` in `state.json`) and the policy lock
   `allow_previews = false` win. The releases-API lookup takes the highest SemVer tag with signed metadata, not the
   first release in GitHub's list order.
   The automatic `preview-<short sha>` pre-releases that every push to `main` publishes (release-build.yml, job
   `publish-preview`) carry no `latest.json` and no signature, so no client is ever offered one, previews switch on
   or off: stable clients read only `releases/latest` (never a pre-release), the preview lookup takes only a release
   with both `latest.json` and `latest.json.minisig`, and update-sign.yml signs `v*` tags only.

### Implementation decisions (maintainer, 2026-11-28)
- **One check = two small GETs** (`latest.json`, then its detached `latest.json.minisig`, same source, each capped:
  64 KB / 4 KB), as in "Metadata" above; with previews on, the releases list at `api.github.com` is read first (capped at
  2 MB, three fields parsed). No request ever carries a query string; redirect targets chosen by GitHub may (signed asset
  URLs).
- **Client**: a small blocking HTTP/1.1 client over rustls (aws-lc-rs, OS trust store through rustls-platform-verifier, no
  pinning) on a worker thread started only for a check or a download; DNS bounded by the same 10 s deadline. Proxy: `HTTPS_PROXY`
  / `ALL_PROXY` / `NO_PROXY`, else macOS `scutil --proxy` or the Windows per-user Internet Settings; HTTP CONNECT only. SOCKS,
  `https://` and credentialed proxies and PAC are **refused with the reason, never replaced by a direct connection**; Windows
  "Automatically detect settings" (WPAD) is not evaluated; a 407 is reported, never prompted for. Downloads have a time budget
  (2 min + 1 s per 32 KiB) on top of the 30 s idle limit.
- **Download source** is decided from the policy in force when the download starts (never from where the offer was found):
  with a mirror configured, the mirror's folder or nothing; otherwise only `https://github.com/adramelech/MyXterm/releases/download/…`.
- **Policy** fails closed: unreadable, oversized, not TOML, an unknown `[updates]` key or an invalid value → updates off, with the
  reason. macOS/Linux: the file and its folder must be root-owned and not group/world-writable, else ignored with a notice.
  Windows: `HKLM\SOFTWARE\Policies\MyXterm\Updates` only; a `%ProgramData%` file is ignored with a notice.
- **Check results (2026-12-04, BUG-059/060/061/065)**: when every public source answers 404, nothing is published on
  that channel: "No stable release yet. Release candidates come with Include preview builds." (pre-release copy, previews
  off) or "You have the newest stable release (x)", an answer with no backoff, never "not found". In mirror mode a 404
  stays an error naming the mirror. Otherwise a failed check reports the first failure that is not a 404 (for example a
  rate-limited release list on `api.github.com`), not the 404 of a fallback tried after it. Up to date reads
  "MyXterm x is up to date. Verified." At start, a saved offer of the version now running (or older) is dropped with its
  "is available" line. A build whose version is `0.0.0[-…]` (the per-commit `0.0.0-dev+<commit>` previews of `main`)
  is never offered a release: it usually holds changes newer than every release, and SemVer can't tell; the page
  names the newest release instead.
- **Release notes in `latest.json` (BUG-063)**: `cargo xtask update-metadata --changelog CHANGELOG.md` takes the
  version's own `## [x]` section, else a multi-line annotated-tag message, else the `## [Unreleased]` section, as plain
  text (an entry's bold title or first sentence, ≤ 200 characters; ≤ 60 lines and 8 KB; markup and invisible characters
  removed). For notes that describe exactly one release, cut a `## [x] - date` section before tagging.
- **Replay**: the newest signing date seen is remembered; an older signed file from any source is refused ("older information"),
  never offered.
- **Package kind**: the compile-time marker `MYXTERM_PACKAGE` wins when a build sets it (distro and Flatpak builds); the
  official release workflow builds one binary per OS and packs it several ways, so official builds are told apart by
  location: `$APPIMAGE`, dpkg's database, `/usr/…`, `%ProgramFiles%` (MSI), the portable marker, a `.app` bundle. A Windows
  package identity (or a path under `\WindowsApps\`) comes first of all: that copy is the Store's (ADR-0012).
- **Swap**: journaled. Files: copy/hard-link the old one to a backup, then rename the new one over it (atomic). Folders
  (`.app`): atomic exchange (`renamex_np(RENAME_SWAP)` / `renameat2(RENAME_EXCHANGE)` through rustix, safe API), so the install
  path always holds one whole version. An uncommitted swap is always rolled back at the next start (never rolled forward).
  Unix swaps at quit in-process. Windows runs every swap (install, rollback, revert) in a helper after the app has exited
  (`myxterm --apply-update <updates>/helper/job.json`, Windows only, from a copy of the new exe for an install or of the current
  one for going back; the copy is opened write-locked and checked against its source before it is started). Going back copies
  the kept version (never moves it) and removes nothing before the swap commits, so a failed attempt can be retried.
- **MSI**: a checked helper copy (`--install-msi`) waits for the app to exit, opens the MSI write- and delete-locked, checks
  size and SHA-256 (passed on the command line from the verified metadata) through that handle, and runs
  `%SystemRoot%\System32\msiexec.exe /i` while holding it. A read-only folder outside Program Files is not an MSI install.
  *Clarified 2026-12-04 (BUG-062):* an MSI update is a Windows Installer major upgrade, not a MyXterm swap, so **an MSI
  install has no user revert, no kept previous version, no session-store snapshot and no automatic rollback**; Windows
  Installer undoes a failed install itself. The Updates page says so in place of "Revert to x": go back by installing
  the older `.msi` from the releases page (Windows refuses a lower MSI version until MyXterm is uninstalled; sessions
  and settings are kept). Revert and rollback exist for the self-replacing kinds (macOS `.app`, Windows zip/portable,
  AppImage).
- **Snapshot** = copies of `sessions.toml` and `settings.toml`, taken by the old version at quit before the swap; restored on
  rollback and on user revert (14 days); the files a restore replaces are kept as `snapshot/<version>-replaced` for 14 days.
- **Failed start** = a start of the new version that neither reached "started" (first frame + 10 s) nor quit cleanly; only the
  instance holding `updates/instance.lock` (an OS file lock) counts. Two failed starts → rollback. A rolled-back version is
  shown as "failed to start on this computer · Try again"; a security release among them keeps the indicator.
- **Key rotation state** (the highest accepted root-signed rotation, with the statement and its root signature) is persisted in
  its own `keys.json` from every verified check, re-verified against the compiled-in root key on use; a damaged record fails
  closed (only metadata carrying a root-signed rotation is accepted, and the record is re-learnt from it).
- **AppImage**: `$APPIMAGE` is used only when this executable runs from inside `$APPDIR`.
- **Not yet built**: the build-age notice (needs a build date baked into release builds), rate limit for downloads,
  "installed by Homebrew/WinGet" detection, the "Activity" log of the last 20 update events, the pre-swap snapshot taken by a
  helper for 10k-session stores, OS code signing (owner gate), "no check while the OS reports no network" (the offline flag is
  always false today), a quiet notice for endless network failures or 30+ days without a verified check, Windows updates of
  sub-folders and removed files (the zip's top-level files only), macOS quarantine/code-signature checks of the new bundle.
