# ADR-0012: Microsoft Store MSIX

Status: accepted (2026-11-29) · Feature: APP-102 · Related: ADR-0010 (portable mode), UPD-001/UPD-002 (updates),
`docs/release/SIGNING.md`, `docs/release/MICROSOFT_STORE.md`

## Context

Every Windows build is unsigned, so SmartScreen warns on the zip and the MSI ("Unknown publisher"). The owner decided on
2026-11-29 to distribute on Windows through the **Microsoft Store**: an individual developer account is free, and
Microsoft signs every package the Store delivers, so Store installs get no warning. The owner registers the account and
submits; the project builds the package.

## Decision

1. **Package**: an MSIX (`packaging/msix/AppxManifest.xml.in`), `Windows.Desktop` only, x64, full trust
   (`runFullTrust`, `EntryPoint="Windows.FullTrustApplication"`): MyXterm is an ordinary Win32 program (ConPTY shells,
   the system OpenSSH client, serial ports, the RDP helper process), not a sandboxed app. `myxterm` works on the
   command line through an app execution alias. Logos at scale 100/125/150/200/400 and target sizes 16–256 are drawn
   from the app icon by `scripts/release/msix_assets.py` and indexed with `makepri` (`resources.pri`).
2. **No second build**: the release workflow's `msix` job packs the exact `myxterm.exe` and `myxterm-rdp-engine.exe`
   of the Windows zip with `makeappx` (Windows SDK on the runner), **unsigned**: the Store signs it. The `.msix` is a
   workflow artifact for Partner Center, never a GitHub release asset, never in `SHA256SUMS` or `latest.json` (an
   unsigned MSIX can't be installed by users anyway).
3. **Store build detected at run time**, not by a build feature, by **one predicate**:
   `myxterm_paths::is_store_build()` (`Layout::is_store_build`), used by every caller (portable marker, update kind,
   start-up update bookkeeping, the two update helpers, About). It is true when
   - `myxterm-package-identity` gets a package identity from Windows (`GetCurrentPackageFullName`), **fail-closed**:
     only the explicit answer `APPMODEL_ERROR_NO_PACKAGE` means "no package"; any other answer, or a failure of the
     family-name or path call, or an unreadable name, still counts as packaged (the unreadable parts stay empty).
     Wrongly assuming a package only turns self-update and the portable marker off; wrongly assuming none could let a
     Store copy run the MSI updater over the shared data folder;
   - or, should the identity ever be missing, the executable sits exactly at `%ProgramFiles%\WindowsApps\<package>\<exe>`
     (Windows only), a folder only Windows' package installer can write. Any other folder named `WindowsApps` (the
     per-user execution-alias folder, `D:\Tools\WindowsApps\…`) is not the Store: a zip unpacked there keeps its
     updates (review MSIX_STORE R1 M2; tested both ways in `crates/paths`).

   For the Store copy:
   - the built-in update checker stands down: no checks, no downloads, no swap bookkeeping at start, the update helpers
     refuse to run; Settings › Updates and About say "Updates come from Microsoft Store." A Store copy can never be
     mistaken for the per-machine MSI (which lives under Program Files too) and download an MSI;
   - portable mode is impossible: the `MyXterm.portable` marker is not looked for (the package folder is read-only and
     Microsoft-signed, and the package never carries one);
   - data locations are still decided by `myxterm-paths` only.
4. **Real profile folders, not MSIX's private copy**: the manifest turns file-system write virtualization off
   (restricted capability `unvirtualizedResources` + `desktop6:FileSystemWriteVirtualization disabled`). Writes to
   `%APPDATA%\MyXterm` and `%LOCALAPPDATA%\MyXterm` go to those real folders: the same data as the MSI and zip builds,
   and **uninstalling the Store app keeps it**, as the MSI's uninstall does. With virtualization on (the default),
   new files would land in `%LOCALAPPDATA%\Packages\<family>\LocalCache\…`, invisible to other programs and **deleted on
   uninstall**: a user's sessions, tunnels and logs gone with an uninstall or a reinstall is a data-integrity failure.
   This needs Windows 10 2004 (build 19041), so `MinVersion` is `10.0.19041.0` (Windows 10 1809–1909 are out of
   support except LTSC 2019, which ships without the Store; those users keep the MSI or zip).
5. **Helpers use the real executable path**: the RDP helper is found next to `std::env::current_exe()`, and the system
   OpenSSH `ProxyCommand` names that path. Started through the alias, `current_exe()` is the package's own file under
   `C:\Program Files\WindowsApps\…`; the CI test checks this from inside the package (`myxterm --self-check`: relaunch, `--proxy-exec`,
   the RDP helper) and that `myxterm.exe` there also runs when started by its full path from outside the package (as
   OpenSSH does for a `ProxyCommand`); started that way it still reports `store: yes`. The RDP helper cannot be
   started from outside the package (Windows refuses it, seen in CI); only the app starts it, from inside, so this needs
   nothing. The package path contains the version and changes with every Store update: the `ProxyCommand` string is
   built per connection (`connect.rs`, `proxy_option`) and never stored in a file. A `ssh.exe` started by the packaged
   app runs in the package context (children inherit it); if children are ever started outside it (breakaway), re-run
   that check.
5a. **Registry: write virtualization off too** (review MSIX_STORE R1 S-gate 1). MyXterm itself writes no registry
   keys, but its children do: a shell in a tab, and whatever the user runs in it, inherit the package context. With
   registry write virtualization on, their `HKCU` writes could land in the package's private hive, invisible to the
   rest of the system and deleted on uninstall: a silent wrong result for an administrator's terminal. CI measured it
   (run 46329063722, manifest without the registry setting): `reg.exe` started by the packaged app wrote
   `HKCU\Software\MyXtermSelfCheck` and the key **was** visible from outside the package. Why it was not virtualized
   there (the restricted capability, the Server SKU, or a rule for new keys) is not documented anywhere we found, so
   the manifest now says `desktop6:RegistryWriteVirtualization disabled` explicitly (same restricted capability, no new
   request) instead of relying on it, and CI asserts the key is visible outside and survives uninstall. The other
   option, starting tab processes outside the package (breakaway), needs `unsafe` in the PTY spawn path and would move
   `ssh.exe` out of the package context (the `ProxyCommand` check would need re-running); not taken.
6. **Saved passwords** stay in Windows Credential Manager, unchanged: a packaged full-trust process uses the same
   per-user store (checked in CI from inside the package, and that uninstalling keeps the entry).
7. **Identity values** (`Name`, `Publisher`, `PublisherDisplayName`) live in `packaging/msix/store-identity.json`; the
   owner copies them from Partner Center. They are public. Until then they are `PLACEHOLDER` and the workflow warns.
8. **CI test** (`scripts/release/msix-test.ps1`): a self-signed certificate whose subject is the manifest's Publisher is
   created in the job, trusted in `LocalMachine\TrustedPeople` of that runner, used to sign a *copy* of the package and
   deleted afterwards; it is never committed or uploaded, nor is the signed copy. The copy is installed with
   `Add-AppxPackage`, exercised through the alias and uninstalled. The script deletes MyXterm's data folders at the end,
   so it refuses to run off GitHub Actions (unless given `-ThrowawayMachine`) and on any machine that already has
   MyXterm data, the test registry key or the package.
9. **Versions**: an MSIX version is a.b.c.d and the Store needs d = 0 and a higher version for every submission.
   `scripts/release/msix_version.py`: `vX.Y.Z-rc.N` → `X.Y.(Z×100+N).0` (N 1–98), `vX.Y.Z` → `X.Y.(Z×100+99).0`, so
   release candidates sort below their release and every tag has its own version. Other tags fail the `msix` job.
   `--version` and About keep the tag's own version.
10. **`--self-check`** is a diagnostic with no window. It writes (two test files, a test credential, a test HKCU key
    with `--registry-probe`) but never over existing ones. It is honoured only as the first argument. If a protocol
    handler (`myxterm://`) or file association is ever added, a URL or file name must never be able to reach
    `argv[1]` unparsed.
11. **Two installed copies** (Store and MSI or zip) share the data folder. That is not new (the MSI and an unpacked zip
    already share it) and not yet designed: which copy may write a newer-format `sessions.toml`, and what an older
    copy does with it, is an open follow-up (review MSIX_STORE R1 should-fix 3), as is an in-app "remove all MyXterm
    data and saved passwords" action for users who expect uninstall to do that.

## Revision 2026-12-10: flexible virtualization (Store policy 10.6.3)

Store certification denied `unvirtualizedResources` as used in §4 and §5a (virtualization off for the whole package,
both file system and registry) and asked why flexible virtualization or narrowly scoped exclusions would not do. They
do, with one cost:

- The manifest no longer has `desktop6:FileSystemWriteVirtualization` / `RegistryWriteVirtualization`. It declares
  `virtualization:FileSystemWriteVirtualization` with exactly two `ExcludedDirectory` entries,
  `$(KnownFolder:RoamingAppData)\MyXterm` and `$(KnownFolder:LocalAppData)\MyXterm`, and no registry exclusion (MyXterm
  writes none). `unvirtualizedResources` stays declared: Microsoft's flexible virtualization requires it for the
  exclusions (https://learn.microsoft.com/en-us/windows/msix/desktop/flexible-virtualization).
- Flexible virtualization is a Windows 11 feature; Windows 10 ignores it and would virtualize new files in AppData
  (deleted on uninstall: §4's data-integrity failure). So MinVersion is now `10.0.22000.0`. Windows 10 users keep the
  MSI, zip and winget packages, which have every feature; nothing is lost, only the Store channel is Windows 11 only.
- Child processes (§5a): with the package-wide switch gone, the job now measures instead of assuming. A child the
  packaged app starts (`reg.exe`, `cmd.exe`, as a shell in a tab would be) writes an `HKCU` key and a new file directly
  in `%APPDATA%`; msix-test.ps1 fails unless both are in the real registry and folder and survive the uninstall. The
  2026-11-30 run already saw a child's `HKCU` write reach the real registry with registry virtualization on. If a
  future Windows virtualizes children, the fix is breakaway (`PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY` with
  `PROCESS_CREATION_DESKTOP_APP_BREAKAWAY_ENABLE_PROCESS_TREE`) in the PTY spawn, not a wider exclusion.
- Precedent: Windows Terminal's Store manifest also declares `unvirtualizedResources` with a narrow
  `virtualization:` exclusion list.

## Alternatives considered

- **Store listing of the unpackaged MSI/EXE** (the Store's "Win32 app" submission, an installer URL): no MSIX work, but
  the Store requires that installer to be **signed by us** with a certificate a CA issued (the Store does not sign
  it), which is the cost and identity problem we are trying to avoid (`SIGNING.md`); the app also updates itself
  outside the Store. Rejected for now; it becomes possible once SignPath (or another certificate) signs the MSI.
- **Azure Trusted Signing** for the MSI and zip: about $10 a month and identity rules for individuals that depend on
  the country; MyXterm must stay free of paid dependencies, and SmartScreen reputation still has to build up. Rejected
  for now (`SIGNING.md` keeps it as a fallback).
- **A build feature for the Store build** (`--no-default-features`, as for Flatpak): compiles the network checker out,
  but needs a second fat-LTO Windows build (~25 minutes) and ships a binary nobody tested as the zip/MSI. Flathub
  requires the checker to be absent; the Store does not. Rejected: one binary, run-time identity from the OS.
- **Keep MSIX virtualization on**: no restricted capability to justify in certification, but data in a private,
  uninstall-deleted folder that other installs of MyXterm can't see. Rejected (data integrity first). If certification
  refuses `unvirtualizedResources`, the fallback is to drop it; that is not just a warning in the app: the Store copy's
  data would then silently diverge from an MSI copy's on the first write, which needs its own design first (open).
- **Detect the Store build by path** only: simple, but a path is not an identity, and a substring match ("any folder
  named WindowsApps") mislabels an ordinary zip and silently stops its updates. Kept only as the anchored fallback in
  the one predicate.
- **`virtualization:ExcludedDirectories`** (newer Windows; the build that introduced it is not verified here): would
  exclude only MyXterm's own folders from file-system virtualization, but raises MinVersion and does nothing for the
  registry writes of child shells. Not taken at first; taken on 2026-12-10 after certification refused the
  package-wide switch-off (see "Revision 2026-12-10"; the job measures the child-shell writes).

## Not verified

- Store certification (Partner Center's checks of the package, `runFullTrust` and `unvirtualizedResources`
  justifications): only Microsoft runs it; it happens when the owner submits.
- What CI verifies on a Windows Server runner is listed in `docs/release/MICROSOFT_STORE.md` ("What CI checks"). Not
  done by hand: installing from the Store on Windows 10/11 desktop, Start-menu tiles as a user sees them, the app
  window of the packaged build as a user sees it (on the runner a Start-menu launch left a `myxterm` process with a
  window titled "MyXterm" after 15 s, run 46313457430; nothing about what it drew was checked).
