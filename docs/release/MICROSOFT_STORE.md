# Microsoft Store (MSIX)

Owner decision 2026-11-29: MyXterm is distributed on Windows through the Microsoft Store. The Store signs the package,
so Store installs get no SmartScreen warning. Design and alternatives: ADR-0012. The MSI and the portable zip stay
(`WINDOWS_INSTALLER.md`); the Store build is the same `myxterm.exe`.

Status: live since 2026-12-22: https://apps.microsoft.com/detail/9P17PJMVCL8P

| Piece | Where |
|---|---|
| Manifest template | `packaging/msix/AppxManifest.xml.in` |
| Store identity (owner fills in) | `packaging/msix/store-identity.json` |
| Logo images (generated, not committed) | `scripts/release/msix_assets.py` |
| Packing (makepri + makeappx, unsigned) | `scripts/release/msix.ps1` |
| Package version from the tag | `scripts/release/msix_version.py` |
| CI install test (test-signed copy) | `scripts/release/msix-test.ps1` (**CI only**: it deletes MyXterm's data folders; it refuses to run off GitHub Actions or where MyXterm data exists) |
| Workflow jobs | `msix` (build, test) and `store-submit` (Store submission on canonical-upstream `v*` tags) in `.github/workflows/release-build.yml`; the submission itself, and its dry run, in `.github/workflows/store-submit.yml` |
| Store-build behaviour in the app | `crates/package-identity`, `crates/paths`, `crates/update/src/target.rs`, `apps/desktop/src/self_check.rs` |

## Owner checklist

Everything below is the owner's (an account in your name, a submission under your name). Nothing here costs money.

1. **Register** as an individual developer: https://storedeveloper.microsoft.com (sign in with your Microsoft account,
   choose *Individual*, complete the identity check). Free for individuals.
2. **Reserve the name** "MyXterm": Partner Center › Apps and games › New product › MSIX or PWA app › name `MyXterm`.
   (Subject to the trademark note in `docs/research/NAME_CHECK.md`.)
3. **Copy the identity into the repo**: Partner Center › Apps and games › MyXterm › Product management ›
   **Product identity**. Put its three values into `packaging/msix/store-identity.json`:
   - `Package/Identity/Name` → `IdentityName` (looks like `12345PavelStegnii.MyXterm`)
   - `Package/Identity/Publisher` → `Publisher` (looks like `CN=1A2B3C4D-…`), copied exactly
   - `Package/Properties/PublisherDisplayName` → `PublisherDisplayName`
   `PublisherDisplayName` must equal the developer in `docs/PROJECT_INFO.md` (the build checks it; change both
   together). These values are public (every Store package shows them); committing them is fine. Open a PR with that one change,
   or ask the agent to do it. The workflow stops warning about `PLACEHOLDER` once they are in.
4. **Build the package**: push a version tag `vX.Y.Z` or `vX.Y.Z-rc.N` on `main`. The release workflow builds every
   package and creates a **private draft release** that carries `myxterm-windows-x86_64-vX.Y.Z-store.msix` (its SHA-256
   is in the release notes). Download that file from the draft (or from the run's artifacts, kept 30 days). It is
   unsigned on purpose: the Store signs it, so it can't be installed directly.
   Package version from the tag (`scripts/release/msix_version.py`): `vX.Y.Z` → `X.Y.(Z×100+99).0`,
   `vX.Y.Z-rc.N` → `X.Y.(Z×100+N).0`, so every tag has its own, increasing version (Windows shows e.g. 1.2.99.0 for
   1.2.0; the app's About shows 1.2.0). Every submission needs a higher version than the last one. The automatic
   `preview-<sha>` builds after each merge are not for the Store (no version number).
5. **Create the submission** (Partner Center › MyXterm › Start your submission):
   - **Pricing and availability**: Free. Markets: all. Visibility: public (or private while testing).
   - **Properties**: category *Developer tools* (subcategory none), or *Utilities & tools*. Privacy policy URL:
     **https://myxterm.org/privacy**. Website: https://myxterm.org. Support contact: https://github.com/adramelech/MyXterm/issues.
     Product declarations: leave "This app has been tested to meet accessibility guidelines" unchecked until it has.
   - **Age ratings**: complete the IARC questionnaire. Honest answers for MyXterm: no violence, sexual content,
     gambling, drugs or bad language; users do not interact or share content with each other through the app; no
     location sharing; no purchases. The app does connect to servers the user chooses (SSH, RDP…) and can download
     files from them: answer "yes" to unrestricted internet access if the questionnaire asks (a terminal can reach
     anything). Expected result: the lowest age rating, possibly with an "unrestricted internet" note.
   - **Packages**: upload the `.msix` from step 4. Device family: Windows Desktop, Windows 11 and later (MinVersion
     10.0.22000.0: flexible virtualization, ADR-0012 §4).
   - **Store listing** (English): description and short description from `README.md`, plus this sentence at the end
     of the description: "Uninstalling MyXterm keeps your saved sessions, settings and logs (%APPDATA%\MyXterm) and
     your saved passwords (Windows Credential Manager), shared with the MyXterm installer and zip; delete them
     yourself to remove everything.", "What's new" from the release
     notes, keywords `SSH, terminal, SFTP, RDP, telnet, serial, tunnels, MobaXterm alternative`, screenshots below.
   - **Submission options › restricted capabilities**: paste the two justifications below.
6. **Submit** and watch for the certification result (usually 1–3 business days). If it fails, send the report to the
   agent: the usual causes are a capability justification, the age rating or a manifest value.

### Restricted capability justifications (ready to paste)

**runFullTrust**

> MyXterm is a desktop terminal and remote-access workstation for system and network administrators (open source,
> Apache-2.0: https://github.com/adramelech/MyXterm). It is a Win32 program: it runs the user's local shells through
> ConPTY (PowerShell, cmd, WSL), starts the Windows OpenSSH client, opens serial (COM) ports, and runs its own
> helper processes (RDP, VNC, and an X server, of which it starts a checked copy in an app container of its own). None of this is possible in an app container, so the app needs full trust.
> It installs no services, drivers or scheduled tasks and writes nothing to the registry.
> MyXterm runs with the user's normal rights, and all its features work without administrator rights. One optional menu
> entry, "Open as administrator", opens the user's own Command Prompt or PowerShell in a separate window
> (`myxterm-admin-shell.exe`), only after that click and only after Windows' own consent prompt.

**Notes for certification** (paste them into that field too; the testers read it first)

> Optional function that uses a consent prompt: open a local tab (the + button), right-click the tab, choose "Open as
> administrator". Windows shows its consent prompt for `myxterm-admin-shell.exe` in this package's folder below
> `C:\Program Files\WindowsApps`; the publisher reads "Unknown" because the program file has no signature of its own,
> only the package has. "Yes" opens a separate, marked window with the chosen shell; "No" shows a short note and nothing
> else happens. MyXterm itself never runs elevated, so the package doesn't declare `allowElevation`. If this function is
> not acceptable, please say so: we have the same package without it ready and will submit that.

If certification refuses it: submit the artifact `store-package-without-admin-window` of the same release run, and take
the Store's name out of the entry "Open as administrator" in the user page, the site and the changelog.

**unvirtualizedResources** (resubmission after the 2026-12-10 report, policy 10.6.3; answers its four questions)

> This submission no longer turns virtualization off for the package. It uses flexible virtualization: file-system
> and registry write virtualization stay on, and exactly two folders are excluded, the app's own data folders
> `$(KnownFolder:RoamingAppData)\MyXterm` and `$(KnownFolder:LocalAppData)\MyXterm`. No registry key is excluded.
> unvirtualizedResources is declared only because Microsoft's flexible virtualization requires it for these
> exclusions.
>
> 1. Why the exclusions are needed: MyXterm is a free, open-source SSH and terminal workstation for administrators
> (https://github.com/adramelech/MyXterm). Its saved sessions (often hundreds), settings, known SSH host keys and
> session logs live in those two folders, the same folders the MSI and zip versions of MyXterm use. With the default
> virtualization, new files there would go to a package-private copy that Windows deletes on uninstall or reinstall,
> so a reinstall would silently lose a user's sessions and host-key trust, and the Store and MSI versions would see
> different data. Nothing else is excluded, so narrower scoping is not possible.
> 2. Locations: only those two folders, written by MyXterm itself. MyXterm writes no registry keys and excludes none.
> Child processes (the shells a user opens in a tab) get no exclusion from the manifest.
> 3. User data: the two folders hold plain-text TOML settings and sessions, known_hosts and optional logs. No passwords
> are stored there; saved passwords are in Windows Credential Manager. Uninstalling keeps the folders, as the MSI does,
> so a reinstall or a switch to the MSI keeps the user's sessions. To remove everything, the user deletes
> %APPDATA%\MyXterm and %LOCALAPPDATA%\MyXterm and the org.myxterm.MyXterm entries in Credential Manager; this is
> documented at https://github.com/adramelech/MyXterm/blob/main/docs/user/DATA_LOCATIONS.md.
> 4. Scope: the capability is used only for these two exclusions, which are essential to keep users' data. Our
> release pipeline installs the package on every build and checks that only these two folders are excluded.

### Screenshots (1366×768 or larger, PNG; at least one, up to ten)

Take them from the packaged app on a Windows 10/11 desktop, dark theme first, with demo data only (`MYXTERM_DEMO=1`:
no real hostnames or users):

1. Hosts page with the sessions sidebar (first run).
2. A local PowerShell tab plus an SSH tab with the identity strip visible.
3. Split panes (2×2 grid).
4. Files panel beside an SSH session.
5. Tunnels tool tab.
6. Settings › Appearance in light theme.
7. Command palette open.

Never put a real hostname, IP, username or customer name in a screenshot.

## Automatic submission

**State (2026-12-03):** the canonical upstream repository's `ms-store` environment has its four secrets, so each
upstream `v*` tag submits its `.msix` automatically, **once the product has a published submission**. Fork tags create
GitHub test releases but never submit to the Store, even if a fork has Store secrets. The Store submission API (and `msstore`) can't make
the first one: it is made by hand (steps 4 to 6 above) and must be **published** (certified and released), not only
submitted. Until then each tag's Store job stops with "No published submission yet" and nothing else is affected.

**Check it any time without submitting**: Actions › **store-submit** › *Run workflow* (branch `main`), or
`gh workflow run store-submit.yml --ref main --repo adramelech/MyXterm`. That dry run signs in with the `ms-store`
secrets and writes the product's state into the run summary: last published submission, pending submission and its
status, and whether a tag would submit now. It never creates, changes, commits or deletes a submission.

### What the workflow does (`.github/workflows/store-submit.yml`, called by job `store-submit` in `release-build.yml`)

- Submits only from a pushed `v*` tag in `adramelech/MyXterm`, after `msix` and `release-gate` passed, the `.msix` that
  run built. Tags on forks, previews (`preview-<sha>`, pushes to `main`), pull requests and manual runs of `release-build`
  never call it. A manual run of
  `store-submit` itself is always the dry run above.
- Nothing in the release depends on it: if the Store step fails, the draft GitHub release is already complete and
  unchanged; only the *Microsoft Store* job is red, with the reason in its summary. Re-run that job after fixing the cause.
- Uses the GitHub environment **`ms-store`** (environment secrets `MS_STORE_TENANT_ID`, `MS_STORE_CLIENT_ID`,
  `MS_STORE_CLIENT_SECRET`, `MS_STORE_SELLER_ID`). Only `v*` tags and `main` may use it (deployment branch and tag
  policy); `main` is there for the dry run and is branch-protected. **No secrets set**: notice and success.
  **Some but not all set**: fails and names the missing ones (a half-finished setup).
- Installs Microsoft's Store Developer CLI (`msstore` v0.4.4, through `microsoft/setup-msstore-cli`, pinned by commit),
  turns its telemetry off, signs in with `msstore reconfigure`, reads the product (`msstore apps get 9P17PJMVCL8P`) and:
  - no submission ever published (the first must be by hand): stops with that message;
  - **a submission already pending** (a draft, in progress or in certification): **stops** and asks you to finish it
    (let it publish) or delete it in Partner Center, then re-run the job. It never deletes it for you (`msstore
    publish` alone would);
  - otherwise `msstore publish` creates a new submission from the last published one (listing, "What's new", pricing,
    markets unchanged), replaces the package with the tag's `.msix` and commits it to certification.
- One Store job at a time (concurrency group `ms-store`), so two tags pushed together don't race.
- The listing is left untouched: the release notes are generic, so update "What's new" in Partner Center yourself if you
  want it changed. If the first submission is set to *publish manually after certification*, later submissions keep
  that, so you can hold a certified version until the GitHub release is published.
- The client secret reaches `msstore` on its command line (v0.4.4 has no environment variable for it); it comes from
  the environment, GitHub masks it in the log, and the runner is a fresh VM discarded after the job. The job checks out
  no code. The status it prints has no upload URLs (certification reports are Partner Center links).

### One-time Partner Center steps (done 2026-12-03, kept for a new key or a new account)

1. **Associate a Microsoft Entra tenant**: Partner Center › ⚙ Account settings › **Tenants** › *Associate* an existing
   tenant you are a Global administrator of (or *Create* one, only if that is free).
2. **Create the API app**: Account settings › **User management** › **Microsoft Entra applications** › *Create Microsoft
   Entra application* (or add an existing one) › role **Manager**.
3. **Add a key**: open the application › *Add new key*. Copy the **key (client secret)** now (it is shown once) and note
   its **expiry date** (put a reminder about two weeks before it).
4. **Note the IDs**: on the same application page, **Tenant ID** and **Client ID**; under Account settings ›
   **Legal info** › *Developer* tab (or Organization profile), the **Seller ID**.
5. **Set the secrets** (each command prompts for the value, so it never lands in your shell history or on a
   command line):

   ```sh
   gh secret set MS_STORE_TENANT_ID     --env ms-store --repo adramelech/MyXterm
   gh secret set MS_STORE_CLIENT_ID     --env ms-store --repo adramelech/MyXterm
   gh secret set MS_STORE_SELLER_ID     --env ms-store --repo adramelech/MyXterm
   gh secret set MS_STORE_CLIENT_SECRET --env ms-store --repo adramelech/MyXterm
   ```

   Check: `gh secret list --env ms-store --repo adramelech/MyXterm` lists four names (never values); then run the dry
   run above.
6. **The first submission by hand** (steps 4 to 6 above) and wait until it is **published**. The dry run then says
   "Ready". The next `v*` tag submits automatically: the run's *Microsoft Store* job, then Partner Center › Apps and
   games › MyXterm for certification.

The product ID `9P17PJMVCL8P` is in `store-submit.yml` (`STORE_PRODUCT_ID`); it is the Store ID under Partner Center ›
Apps and games › MyXterm › Product management › Product identity, and the ID in the Store URL.

**Renewing the client secret** (before it expires; an expired key makes `msstore reconfigure` fail and the tag's
*Microsoft Store* job red): Partner Center › User management › Microsoft Entra applications › the app › *Add new key*; run
`gh secret set MS_STORE_CLIENT_SECRET --env ms-store --repo adramelech/MyXterm` with the new key; run the dry run; after
the next successful submission, remove the old key there. **Turning automation off**: `gh secret delete` the four
secrets (the job goes back to skipping) or delete the `ms-store` environment.

## What the Store build does differently

The same binary decides at run time (ADR-0012):

- **Updates**: the built-in checker never runs; Settings › Updates and About say "Updates come from Microsoft Store."
  The Store installs new versions (whether it waits for, or closes, a running MyXterm with live sessions is **not
  verified**; see below).
- **Portable mode**: impossible. `MyXterm.portable` is ignored.
- **Data** (`docs/user/DATA_LOCATIONS.md`): the real `%APPDATA%\MyXterm` and `%LOCALAPPDATA%\MyXterm`, shared with the
  MSI and zip builds, kept on uninstall. Saved passwords: Windows Credential Manager, as before.
- `myxterm` works in a terminal (app execution alias); `myxterm --paths` prints `package: <full name>`.
- `myxterm --self-check` (no window) checks helper paths, the data folders and Credential Manager, and prints one
  `ok`/`FAIL` line per check; useful in a bug report. It writes a test file into each data folder and a test
  credential, never over existing ones, and removes them again (unless `--keep`).
- **Uninstalling keeps your data and your saved passwords**, as the MSI's uninstall does: `%APPDATA%\MyXterm`,
  `%LOCALAPPDATA%\MyXterm` and the `org.myxterm.MyXterm/…` entries in Credential Manager stay
  (`docs/user/DATA_LOCATIONS.md` says how to remove them).

## What CI checks (job `msix`, windows-latest, every release build and every PR that touches the packaging)

From the Windows zip of the same run: pack with `makepri` + `makeappx` (schema validation of the manifest), list the
package (all files, logos, `resources.pri`, no portable marker, unsigned). Then, on a test-signed copy (self-signed
certificate with the manifest's Publisher, created in the job, trusted only on that runner, deleted afterwards; neither
the certificate nor the signed copy is uploaded):

0. The script refuses to run off GitHub Actions (unless `-ThrowawayMachine`) or where MyXterm data, the test registry
   key or the package already exists, because it deletes MyXterm's data folders at the end.
1. `Add-AppxPackage`; version, publisher, x64, not development mode, installed under `WindowsApps`, capabilities
   `runFullTrust` and `unvirtualizedResources`, files present, no portable marker.
2. Through the app execution alias: `--version`; `--paths` (installed mode, the package's full name, `store: yes`,
   config `%APPDATA%\MyXterm`, cache `%LOCALAPPDATA%\MyXterm`, exe inside the package folder).
   When the package has the X server, also `--self-check --x-server`: it starts in its cage and outside the package's identity,
   lets a program in and leaves no container behind, not even after a killed MyXterm. If this part fails, the job makes and tests
   the package again without the server, says so loudly, and `store-submit` is skipped (`X_SERVER.md`).
3. `--self-check --keep --registry-probe` inside the package: exe is the package's own file; it is a valid OpenSSH
   `ProxyCommand` program; the app relaunches itself (`--version`) and through `--proxy-exec`; the RDP helper starts;
   config and cache folders written and read back; a Credential Manager entry stored and read back; `reg.exe` started
   by the app (as a shell in a tab would be) writes `HKCU\Software\MyXtermSelfCheck`; the administrator shell is offered.
   Then the administrator window is started from inside the package as MyXterm starts it, and must open with its Command
   Prompt (ADR-0015 amendment 4). The runner is elevated already: the consent prompt itself is checked by hand.
4. From outside the package: the test files are in the real `%APPDATA%\MyXterm` and `%LOCALAPPDATA%\MyXterm` and **not**
   in `%LOCALAPPDATA%\Packages\<family>\LocalCache`; the credential and the HKCU key are visible; `myxterm.exe` in the
   package folder starts when run directly by its full path (what a system OpenSSH `ProxyCommand` does), and
   `--paths` started that way says `store: yes` (on the runner it also had the package identity). The RDP helper is also
   tried that way, informationally: Windows refused it on the runner ("Access is denied": only the package's declared
   app executable may be started from outside the package). Nothing needs that; the app starts the helper from inside
   the package (step 3).
5. Informational only: a Start-menu launch; whether a `myxterm` process is running 15 s later (a headless runner may
   have no usable GPU, so a miss is a warning, not a failure).
6. `Remove-AppxPackage`: package and alias gone; a user-data fixture, the files the app wrote, the HKCU key and both
   Credential Manager entries are still there.

Not checked by CI: Store certification (only Microsoft runs it), installing from the Store, Store updates of a running
MyXterm (whether the Store waits for the app to close or closes it over live sessions), Windows 10/11 desktop editions
(the runner is Windows Server), the app window and tiles as a user sees them.
