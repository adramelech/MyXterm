# Windows installer (.msi)

The Microsoft Store package (.msix) is a separate route with the same `myxterm.exe`: `MICROSOFT_STORE.md`, ADR-0012.

Source: `packaging/windows/myxterm.wxs` (WiX Toolset 3.14, preinstalled on GitHub's `windows-latest`). Built and
tested by `.github/workflows/release-build.yml`. Feature: APP-102. UNSIGNED until there is an Authenticode certificate
(owner gate, `docs/release/SIGNING.md`).

## What it does

- **Per-machine** install (owner decision) into `C:\Program Files\MyXterm`: `myxterm.exe`, `LICENSE.txt`,
  `NOTICE.txt`, `THIRD_PARTY_LICENSES.md`, and `myxterm-rdp-engine.exe` once the build produces it (see below).
  Also `myxterm-xserver.exe` with `X-SERVER-NOTICES.txt` (`X_SERVER.md`), and `myxterm-unix.exe`, `myxterm-awk.exe` and
  `myxterm-less.exe` with `UNIX-TOOLS-NOTICES.txt` (`UNIX_TOOLS.md`).
  Windows asks for administrator approval.
- **Start menu** shortcut for all users (`%ProgramData%\Microsoft\Windows\Start Menu\Programs\MyXterm.lnk`), not
  advertised, so it shows the exe's icon and "Open file location" works.
- **Two pages** (issue #433) when the `.msi` is opened by hand: **Install** with "Put a shortcut on the desktop" (off by
  default; Public Desktop, for all users), and at the end **Start MyXterm now** (on). An update, by hand or from the app,
  shows only the last page and keeps the desktop shortcut as it was. MyXterm is started without administrator rights
  unless the installer itself was started with them. `/qn` and `/passive` show no page. English only for now.
- **Installed apps** entry: publisher Pavel Stegnii, icon, "About" link https://myxterm.org, support link
  https://github.com/adramelech/MyXterm/issues, update link to the Windows download page, no "Modify" button.
- **Never** installs the portable marker (`MyXterm.portable`), so the installed app always uses the per-user folders.
- The exe carries the same icon and a version resource (Properties › Details: MyXterm, Pavel Stegnii, the version),
  from `apps/desktop/build.rs`.

## Version mapping

Windows Installer compares only `major.minor.build`, each at most 255.255.65535, and ignores anything else.

| Build | Binary version (`--version`, About) | MSI ProductVersion |
|---|---|---|
| tag `vX.Y.Z` | `X.Y.Z` | `X.Y.Z` |
| tag `vX.Y.Z-rc.1` (pre-release) | `X.Y.Z-rc.1` | `X.Y.Z`, the same as its release |
| any other run (branch, manual) | `0.0.0-dev+<commit>` | `0.0.<workflow run number>` |

- A tag whose numbers don't fit (major or minor above 255, patch above 65535) fails the build.
- `AllowSameVersionUpgrades` is on, so the final `X.Y.Z` replaces an installed `X.Y.Z-rc.1` in place (ICE61 warns about
  this and is the one ICE suppressed). The flip side: an `-rc` MSI also "upgrades" over the final release of the same
  numbers. Don't install a pre-release over its own release.
- Development MSIs use the run number, so a later CI build always upgrades an earlier one, and any real release
  (≥ 0.1.0) upgrades every development build.

## Upgrades and downgrades

`MajorUpgrade` with a fixed `UpgradeCode` (`70EE062F-82F1-440E-A881-C6160ED1F069`, **never change it**: a new one makes
Windows install side by side). Installing a newer MSI removes the older one first, so there is always one entry in
Installed apps. Installing an older MSI over a newer one is refused with: "A newer version of MyXterm is already
installed. To install this older version, first uninstall MyXterm in Settings > Apps (your sessions and settings are
kept)." (`msiexec` exits 1603.)

## Uninstall keeps your data

Uninstalling removes the program files and the Start menu shortcut only. The installer never wrote anything of yours,
so these stay:

- settings, saved sessions, tunnels, the credential list and session logs: `%APPDATA%\MyXterm`
- temporary files: `%LOCALAPPDATA%\MyXterm`
- known SSH hosts: `%USERPROFILE%\.ssh\known_hosts` (shared with OpenSSH)
- saved passwords: Windows Credential Manager (generic credentials named `org.myxterm.MyXterm/…`)

**To remove your settings too** (optional, after uninstalling): delete `%APPDATA%\MyXterm` and `%LOCALAPPDATA%\MyXterm`,
and remove the `org.myxterm.MyXterm/…` entries in Control Panel › Credential Manager › Windows Credentials. There is deliberately no
checkbox for this in the installer.

## Silent install, for administrators

```powershell
msiexec /i .\myxterm-windows-x86_64-<tag>.msi /qn /l*v install.log    # install or upgrade
msiexec /i .\myxterm-windows-x86_64-<tag>.msi /qn DESKTOPSHORTCUT=1   # with a desktop shortcut
msiexec /fa .\myxterm-windows-x86_64-<tag>.msi /qn                    # repair
msiexec /x .\myxterm-windows-x86_64-<tag>.msi /qn                     # uninstall
```

## What CI checks (windows-latest, every release build)

`light` runs the ICE validation suites with warnings as errors (`-wx`, ICE61 suppressed), and `smoke` runs them again on
the finished MSI. Then, with a user-data fixture in `%APPDATA%\MyXterm` and a test entry in Credential Manager:
install an older build (`0.0.0`, same files) → upgrade to the new MSI (one Installed-apps entry, version, publisher,
links, icon, files, shortcut target, `--version`, `--paths` says installed, exe version resource, no portable marker) →
a downgrade is refused with the message and changes nothing → repair restores a deleted file → silent uninstall removes
the program folder, the shortcut and the entry, while the fixture file (same hash) and the credential remain. Then once
more with `DESKTOPSHORTCUT=1`: the shortcut is there, an upgrade keeps it, uninstall removes it. The `msiexec` verbose logs are uploaded when a step fails.

Not verified by hand yet: the two pages (CI installs silently), installing on a Windows 10/11 desktop, the Installed apps page as a user sees it,
SmartScreen with the MSI.

## RDP helper slot

`myxterm-rdp-engine.exe` (PROTO-003, not merged yet) is in the component list behind `<?if $(var.RdpEngine) = "yes" ?>`.
The workflow passes `-dRdpEngine=yes` when `target\release\myxterm-rdp-engine.exe` exists after the build, and also
copies it into the portable `.zip`. Nothing else needs to change when it lands, as long as the release build produces
that file next to `myxterm.exe`.
