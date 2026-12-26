# ADR-0015: Local shells as administrator run in a separate elevated window, not in a tab

- Status: accepted (2026-12-17)
- Issue: #360
- Design: `docs/design/ADMIN_TAB.md`. An independent security review was held before this decision.

## Context
Users want a local `cmd` / PowerShell with administrator rights without elevating all of MyXterm. Two designs were weighed:

- **A, an elevated tab inside the normal window:** an elevated host process owns the ConPTY and relays bytes to the medium-integrity app.
- **B, a separate elevated window:** the Windows Terminal model.

## Decision
**B.** A separate, minimal elevated program, `myxterm-admin-shell.exe`, shows its own window with local shells only.

- **Why not A:** while an A tab is open, any medium-integrity process of the same user can drive the elevated shell
  by sending input to MyXterm's window (`SendInput`, posted key messages). UIPI does not filter medium → medium. Pipe
  ACLs, PID checks and nonces don't touch that path. Windows Terminal refuses to mix elevated and non-elevated tabs
  for this reason. sudo for Windows defaults to a new window and documents inline mode as the weaker option.
- **What B's elevated program contains:** terminal view + ConPTY only. No saved sessions, vault, SSH, RDP, tunnels,
  updater, importers, plugins or network code is linked in. MyXterm's own profile data is never read: no session
  store, custom shell paths, settings, themes or logs. Shells come from a fixed list that the elevated program
  resolves itself.
- **What it does not protect against (amendment 3):**
  - In admin-approval mode the window is **as strong as Windows' own "Run as administrator", not stronger**. The
    shell is the user's shell. PowerShell loads PSReadLine at start, and other modules on use, from the user's own
    module folder, which any program of the user can write; `-NoProfile` does not change that.
  - **Any program of the user can start `myxterm-admin-shell.exe` and cause a consent prompt for it.** MyXterm only
    asks after a menu click, but a prompt alone does not prove that MyXterm asked.
- **When a consent prompt appears:** only on a direct user gesture ("Open as administrator" in a local session's menu or the
  New-tab menu). Never on restore, presets, paste-to-connect, Run on N or command-line arguments, and never retried
  automatically. `ShellExecuteExW` with verb `runas` runs off the UI thread, and a refusal is reported calmly.
- **Which installs offer it:** only installs whose program folder is not writable by non-administrators (MSI / Program Files). The
  check runs before the launch and again inside the elevated program. Portable and Scoop installs get an explanation
  instead of a prompt, because a DLL planted beside the executable would otherwise run elevated. Disabled in the
  Microsoft Store (MSIX) package until tested there.
- **How it is marked:** ADMIN in the title text, a distinct frame, and the account it runs as (different under
  over-the-shoulder elevation). Separately, the main app marks its local tabs ADMIN whenever their shell's
  token is elevated, including when MyXterm itself was started as administrator. UI_SPEC §5 treats ADMIN as a class at
  least as strict as PROD.
- **What the consent dialog says:** our binaries are not yet code-signed, so it shows "Unknown publisher". The docs say so
  plainly.

## Consequences
- What users asked for ("in a tab") is not delivered literally. The elevated window is the trade for not opening a UAC-bypass channel.
- A may be revisited only:
  - after Authenticode signing;
  - opt-in, off by default and policy-lockable;
  - refused under over-the-shoulder elevation and Windows 11 Administrator protection;
  - with every additional must of the review met.
- Before code depends on them, the Win32 behaviours this relies on are verified on the Windows 10 and 11 lab VMs and recorded: the rights of the `runas` handle, the environment the elevated process inherits, and how Administrator protection presents the token.

## Plan
1. Lab verification of the Win32 behaviours (Dot, lab-win10 and lab-win11).
2. ADMIN marking from the token in the main app, including a MyXterm started as administrator, plus the UI_SPEC §5 class and its tests.
3. `myxterm-admin-shell.exe` (library + thin `main`, no test-mode switch in the shipped binary), the MSI packaging, the
   writable-folder check, the consent-on-gesture launch, and the docs.
Target: 0.1.5 (around the start of January 2027) if step 1 holds.

## Amendment 1 (2026-12-17): what the ADMIN class does in the main app

**Context.** Step 2 marks local tabs ADMIN when their shell's token is elevated, including every tab when MyXterm itself
was started as administrator. The decision above said ADMIN is "at least as strict as PROD". UI_SPEC §5 turns
right-click paste off for PROD. Many Windows administrators run elevated all day. In the same release, #344 adds
right-click copy/paste for exactly these users. Every local tab would then refuse the click they asked for, with no
safety gain beyond the multi-line guard that already exists (Fable, release-0.1.4 review, M3.8 and M8).

**Decision.** An elevated local tab is in the ADMIN class:
- **Always shown:**
  - an `ADMIN` text tag in the identity strip, the tab, the status bar and every confirmation;
  - its own band, distinct from PROD/STAGE/LAB without relying on colour;
  - the account the shell runs as.
- **As for PROD, by default (configurable and policy-lockable like the PROD rows):**
  - multi-line paste is always confirmed;
  - the tab is excluded from broadcast and multi-input unless ticked;
  - close confirms;
  - snippets go through preview.
- **Different from PROD:** mouse and right-click paste follow the user's own setting. It is not turned off. A single-line
  paste into the user's own elevated shell, by the user's explicit click, is the same act as typing it. The multi-line
  guard above still applies.
- **Source of truth:**
  - The mark comes only from the shell process token (`TokenElevation`), read once when the shell starts.
  - It is never taken from a session file, a preset or an import.
  - It cannot be switched off per tab.

**Consequences.** The UI_SPEC §5 table gets an ADMIN column. The ADMIN tests are part of the production-safety release
gate:
- the tag and band are shown;
- multi-line paste is confirmed;
- the tab is excluded from broadcast;
- right-click paste follows the setting;
- a non-elevated tab is never ADMIN.

**Review (Fable, 2026-12-17):** amendment accepted with MUSTs M1–M9. The full review is kept outside git. The binding points, which take precedence over the text above where they differ:
- **Paste rules.** ADMIN uses the strict paste rule: any line break, including a trailing one, or a hidden character means a confirmation, on every paste route (`strict_paste = PROD || ADMIN`). Mouse and right-click paste are refused only for PROD (`mouse_paste_refused = PROD`). Every mouse paste goes through `paste_text`, and the clipboard is read once.
- **Reading the token.** The token is read from the shell's own `CreateProcess` handle, once per shell process. If the read fails, the pane counts as ADMIN.
- **What ADMIN means.** ADMIN means the shell was started elevated. Elevation later inside the shell (sudo, gsudo) is not detected, so the absence of the mark is no guarantee. ADMIN applies to local panes on Windows only.
- **Close confirmation.** For ADMIN this follows the general local-tab rule (confirm when a program other than the shell is running), not "always".
- **MyXterm started elevated.** The app shows "Administrator:" in the window title and a mark in the status bar, plus a one-time non-modal note. The drag-and-drop message filter is never widened; the UIPI limit on dragging from Explorer is documented.
- **Release gate.** Tests T1–T17 of the review are part of the production-safety release gate. Windows code is compiled on CI before the tag.

## Amendment 2 (2026-12-18): step 3 as built (TERM-112, 0.1.4)

Step 3 ships in 0.1.4. These points record how it was built and what it does not cover yet.

- **Program and manifest.** `crates/admin-shell` builds `myxterm-admin-shell.exe`. GPUI embeds its own `asInvoker`
  manifest, so the program can't require elevation in its manifest. It is started with the `runas` verb and refuses to
  show anything unless its own token is elevated. Its first call limits library loads to `System32`
  (`SetDefaultDllDirectories`), and it is linked with `/DEPENDENTLOADFLAG:0x800`.
- **What it links.** `tests/deps.rs` runs `cargo tree` for every shipped target and fails on saved sessions, vault,
  SSH, RDP, VNC, tunnels, updater, file transfer, profile paths, translations or any network crate. GPUI brings Zed's
  `http_client`, `http` and `url`: these are interface types with no transport, and they are allowed. Linux builds
  only a stub, so GPUI's Linux D-Bus stack is not part of it.
- **No profile scripts.** PowerShell starts with `-NoLogo -NoProfile`. Command Prompt starts with `/D`. Any
  medium-integrity process can write `$PROFILE` and the `HKCU` AutoRun value. The user can still run `. $PROFILE`.
  This does not stop PowerShell from loading PSReadLine and other modules from the user's module folder (see the
  Decision and amendment 3).
- **Shipping.** Only the MSI carries the program, in `Program Files\MyXterm`. The portable zip never carries it, and
  neither does the MSIX, which is made from that zip. The release workflow checks both. **The program is not signed
  in 0.1.4**: no code-signing certificate exists, so the consent prompt says "Unknown publisher". `sign-windows` will
  sign it with the other programs once a certificate exists.
- **Offer.** The launcher offers it only when the program beside `myxterm.exe` passes the folder check.
  - Portable, zip and Scoop installs (Scoop global installs included) show an explanation instead.
  - The Microsoft Store package says "not yet".
  - macOS and Linux have no menu entry.
- **Appearance.** The window follows the light or dark appearance. Windows high-contrast mode
  (`SPI_GETHIGHCONTRAST`) is read once at start and selects the high-contrast palette.
- **Known limitations, accepted for 0.1.4:**
  - The window's text is English only: the translations crate is desktop-only, and the language setting lives in the
    user profile.
  - Fallback glyphs come from Windows' system font collection, which includes fonts installed for the user only. The
    fix is a collection of `System32\Fonts` only.
  - PowerShell loads PSReadLine at start, and other modules on use, from the user's module folder.
  - The Win32 behaviours of Plan step 1 and the lab tests T14–T17 have not been run yet.

## Amendment 3 (2026-12-18): implementation review

An independent review of the step-3 code found gaps between this ADR and the code. Fixed in 0.1.4:

- **The checked path is the started path (M1).** `folder::check_program` returns the resolved path (junctions, links
  and `subst` drives resolved, `\\?\` removed; a share is refused). The launcher starts that path. The elevated
  program starts the shell at the resolved path that passed.
- **The shell's program is quoted (M2).** The PTY layer passes the program to `CreateProcessW` as the start of the
  command line with no application name, so it goes in double quotes (`C:\Program.exe` is never tried). A path that
  is not valid Unicode is refused, never converted.
- **The paste bar shows the text (M3).** The first 3 lines, at most 80 characters each, with breaks, tabs, controls
  and hidden characters written out (`<CR><LF>`, `<TAB>`, `<ESC>`, `<U+200B>`), then "+N more lines".
- **A clean environment (M4).** The elevated program first replaces its inherited environment with one it builds:
  - system values it reads itself;
  - the machine environment from `HKLM`, `REG_EXPAND_SZ` expanded against that;
  - the account's identity values from the token and the known folders.

  Dropped from every source: `COR_*`, `CORECLR_*`, `COMPlus_*`, `DOTNET_*`, `__PSLockdownPolicy`,
  `PSExecutionPolicyPreference`. `PATH` and `PSModulePath` keep no folder under the user's profile. Nothing the
  launcher or `HKCU\Environment` set reaches the shell.
- **The documents (M5).** The Decision now says what the window does not protect against, and amendment 2 says the
  program is unsigned in 0.1.4.
- **CI (M7).**
  - The release build reads `DependentLoadFlags` from the program's load configuration and fails unless it is
    `0x800`.
  - The MSI test starts the installed program and requires it to be alive after 5 s with either its own window or
    its refusal message box, then ends it.
- **Smaller fixes:**
  - System32 is the elevated program's working folder and the launch directory (S1).
  - Folders above the program's folder may not allow adding files (S3).
  - The T9 test has its marker (S4).
  - The Store package is checked not to carry the program (S7).
  - The gesture source scan also refuses imports of the launch function (S9).

**T7 (snippets into an ADMIN pane go through preview):** MyXterm has no snippets yet. The test comes with that
feature.

**Follow-ups, not in 0.1.4:**
- **S2:** build `myxterm-admin-shell` in its own `cargo build` invocation, so the shipped features are the ones
  `tests/deps.rs` checks.
- **S5:** when the folder check refuses an MSI install, show the path and the principal in the greyed row or a
  details line, not only on stderr.
- **S6:** fallback glyphs from a `System32\Fonts`-only collection.
- **S8:** closing the window while a program other than the shell runs asks first.
- **S10:** after lab check L3, keep the user's module folder out of PowerShell's search if a verified way exists.
  Otherwise consider Command Prompt for "New terminal as administrator" when the default shell is not
  PowerShell-specific.

**Release gate:** M6 (lab checks L1–L5, L7, L9, L10 and T14–T17 on Windows 10 and 11) is the owner's and the lab's.
Until it passes, the release notes say "not verified on Windows" for this feature by name.

## Amendment 4 (2026-12-26): the Microsoft Store package

The Store package carries `myxterm-admin-shell.exe` too, and MyXterm offers the two menu rows there. The Decision above
said "disabled in the Store package until tested there".

What was measured on Windows Server 2025 (the CI runner), with a test-signed copy of the package. The runner's processes
are elevated already, so **no consent prompt was shown and no token changed there**. That path was tried by hand on
Windows 11 on 2026-12-26 (test-signed package, results below); without it the row would not have stayed on:

- `C:\Program Files\WindowsApps` and the package's folder belong to `TrustedInstaller` or `SYSTEM`, and `BUILTIN\Users` can only
  read and run. The folder check (M3) passes without a change to its rule.
- `ShellExecuteExW` with the verb `runas` on the program's path works for a process **inside** the package: the window
  opens, elevated, with its shell.
- The same call from **outside** the package fails with "Access is denied". That is no protection: a program of the same
  user can start a process inside the package (`Invoke-CommandInDesktopPackage`) and cause the prompt from there, as it
  can with the MSI copy. What protects is the same as there: the prompt itself, one argument out of a fixed list, no
  profile code, and the folder check.

What stays as it was: the same program file, the same checks in both processes, a user gesture for every launch, the
consent prompt, the clean environment. The manifest has no new capability. Microsoft describes `allowElevation` as
allowing "auto-elevation, either at launch or during runtime"; whether the Store asks for it in a case like ours is not
known. If certification refuses the program, `msix.ps1 -WithoutAdminShell` makes the same package without it, and the
menu row then says that it isn't in the Store version.

**By hand on Windows 11 (build 26300, a preview build; consent prompt on the secure desktop), 1.0.0-rc.9 signed with a
test certificate:**

- An administrator's account with a non-elevated MyXterm: the row is offered; the prompt names `myxterm-admin-shell.exe`,
  publisher unknown, and with details the path below `C:\Program Files\WindowsApps\PavelStegnii.MyXterm_…`. *Yes* opens
  the ADMIN window at High integrity. *No* gives the calm note, nothing is retried, and MyXterm goes on working.
- Writes of a shell in that window were real, checked from outside: `HKCU`, `HKLM`, roaming and local `AppData`,
  `C:\Windows\Temp`, `C:\Program Files` and the profile folder. Nothing landed in the package's own copies, so the shell
  needs no breakaway from the package.
- A standard user is asked for an administrator's name and password; the refusal is as calm. Signing in with another
  account there, and Administrator protection, were not tried.
- `Start-Process -Verb RunAs` on the program's path from outside the package: "Access is denied".

Still open: a user who is not an administrator can make Windows swap the package for another genuine version of it
(an update, or a repair). The folder check runs again in the elevated program, on the files it was started from.

- **Who can offer it is decided by the folder, not by the kind of installation.** A package moved to a drive whose
  folders others can change gets the explanation instead.
- **The program travels beside the zip in the release workflow**, which still never carries it (`store-admin-shell`,
  from the signing job to the package's job).
- **CI:** the package's test requires that the installed app offers it (`--self-check`), then starts the window from
  inside the package and requires its title and its Command Prompt.

