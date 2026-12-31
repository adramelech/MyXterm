# Code signing: getting MyXterm past SmartScreen and Gatekeeper

Status 2026-12-03: **Apple: active, signed and notarized since 2026-12-03.** Every `main` and `v*` build signs
`MyXterm.app` and the `.dmg` with `Developer ID Application: Pavel Stegnii (GSP98WGP7L)`, notarizes and staples both
(section 3, "What CI does"). First verified on main build 0bbbf8d (run 47037657767): on a Mac, `spctl -a -vv -t install`
on the downloaded `.dmg` and `spctl -a -vv` on the app inside both say `accepted, source=Notarized Developer ID`, and
`xcrun stapler validate` passes for both. **Windows: unsigned** (SignPath declined, see section 1; the Store package is
signed by Microsoft): SmartScreen says "Windows protected your PC… Unknown publisher" (seen on a lab Windows Server 2022
with `preview-2396081`). **Linux:** no GPG signature yet; Linux has no install gate. Previews built before 2026-12-03
are ad-hoc signed only and still need System Settings → Privacy & Security → Open Anyway on macOS.

Only a signature from a certificate the OS trusts removes the warning. Each route below needs the owner's identity
(and, for Apple, money), so **applying is an owner action**. The build side is in place (see "What CI does"), so signing
turns on as soon as a certificate exists. Prices and terms are as remembered on 2026-11-28: **check them when
applying.**

## Recommended plan

| Platform | Route | Cost | Who | Result |
|---|---|---|---|---|
| Windows | **SignPath Foundation** (free code signing for open-source projects) | free | owner applies; CI does the rest | signed `.exe`/`.msi`, publisher "SignPath Foundation"; SmartScreen reputation builds over downloads |
| Windows | **Microsoft Store** (MSIX) + **winget** | free (individual developer account) | owner creates the Partner Center account; CI builds the MSIX | Store packages are signed by Microsoft: no SmartScreen warning |
| macOS | **Apple Developer Program** → Developer ID Application certificate + notarization | **$99 / year** (paid; account active, Team GSP98WGP7L) | owner creates the certificate and API key; CI signs and notarizes | opens with no warning; Homebrew cask possible |
| Linux | none required; optional GPG-signed apt/dnf repository, Flathub | free | later | — |

Alternatives, if the plan above stalls:
- **Certum "Open Source Code Signing" certificate** (Windows): a certificate in the owner's name for open-source
  developers, low cost (about €50–100 / year), smart card or Certum's cloud signing. Works with `signtool` in CI.
- **Azure Trusted Signing**: about $10 / month; identity rules for individuals depend on the country.
- **EV certificates** no longer give instant SmartScreen reputation (since 2024), so they are not worth their price here.

What signing does **not** do: a brand-new certificate can still show a SmartScreen warning for its first few hundred
downloads, until reputation accrues. The Store route avoids that. Never tell users to turn SmartScreen or Gatekeeper
off; "More info → Run anyway" / "Open Anyway" is acceptable for preview builds only.

**The Unix shell's three programs** (`myxterm-unix.exe`, `myxterm-awk.exe`, `myxterm-less.exe`) have to be signed before `myxterm.exe` is built,
because it knows their sums. The order and the places in the workflow: `docs/release/UNIX_TOOLS.md`, "Signing".

## Owner steps

### 1. SignPath Foundation (Windows, free)
**Status: applied 2026-11-28, declined.** Re-apply once the project has public use. Until then the Microsoft Store
package is the signed Windows route and the `.msi` / `.zip` stay marked unsigned, unless a certificate from
"Alternatives" above is bought. The steps below are kept for the re-application.
1. Go to SignPath's open-source programme page (signpath.org) and apply for the project.
2. Paste the application text from the section below; repository `https://github.com/adramelech/MyXterm`.
3. When approved, SignPath gives an organisation ID, a project slug and a CI user API token. Add them as GitHub
   repository secrets (Settings → Secrets and variables → Actions):
   `SIGNPATH_ORGANIZATION_ID`, `SIGNPATH_PROJECT_SLUG`, `SIGNPATH_API_TOKEN` (and the signing-policy slug they name).
   Only the owner sees or handles the token.

### 2. Microsoft Partner Center (Store + winget, free)
1. Create an individual developer account at Microsoft Partner Center with your Microsoft account.
2. Reserve the app name (MyXterm is subject to the trademark decision, T13.4).
3. Note the publisher identity string the account shows (`CN=…`); it goes into `packaging/msix/store-identity.json`
   (full checklist: `MICROSOFT_STORE.md`).

### 3. Apple Developer ID (macOS)
**Status: active, signed and notarized since 2026-12-03** (Team GSP98WGP7L; certificate valid until 2028-01-01). Everything below runs on the
owner's Mac; the certificate's private key, the .p12 password and the API key leave it only as GitHub secrets.

**3.1 Certificate signing request (CSR).** Keychain Access → menu Keychain Access → Certificate Assistant → Request a
Certificate From a Certificate Authority. User Email Address: your Apple ID email; Common Name: `Pavel Stegnii`;
CA Email Address: empty; **Saved to disk** → Continue. This writes `CertificateSigningRequest.certSigningRequest` and
keeps the private key in the login keychain.

**3.2 Developer ID Application certificate.** developer.apple.com → Account → Certificates, Identifiers & Profiles →
Certificates → **+** → **Developer ID Application** → Continue → Profile Type **G2 Sub-CA (Xcode 11.4.1 or later)** →
upload the CSR → Continue → Download `developerID_application.cer` and double-click it, so it joins its private key
in the login keychain. Check: `security find-identity -v -p codesigning` lists
`"Developer ID Application: Pavel Stegnii (GSP98WGP7L)"`.

**3.3 Export the .p12.** Keychain Access → login → My Certificates → expand `Developer ID Application: Pavel Stegnii
(GSP98WGP7L)` so the private key shows → select the certificate → File → Export Items → Personal Information
Exchange (.p12) → `cert.p12` → a new, strong export password (keep it in your password manager). Keep the file out of
any repository folder and delete it after 3.5.

**3.4 App Store Connect API key (notarization).** appstoreconnect.apple.com → Users and Access → Integrations →
App Store Connect API → Team Keys → **+** → name `MyXterm notarization`, Access **Developer** → Generate. Note the
**Key ID** and the **Issuer ID** (above the table), then **Download API Key**: `AuthKey_<KEYID>.p8` (downloadable once).

**3.5 GitHub environment and secrets.** The secrets live in the environment `macos-signing`, which only the branch
`main` and `v*` tags may use, so no pull request or other branch ever sees them. Create or update it (safe to rerun):
```sh
repo=adramelech/MyXterm
gh api -X PUT "repos/$repo/environments/macos-signing" --input - <<'JSON'
{"deployment_branch_policy": {"protected_branches": false, "custom_branch_policies": true}}
JSON
gh api -X POST "repos/$repo/environments/macos-signing/deployment-branch-policies" -f name=main -f type=branch
gh api -X POST "repos/$repo/environments/macos-signing/deployment-branch-policies" -f name='v*' -f type=tag
gh api "repos/$repo/environments/macos-signing/deployment-branch-policies" --jq '.branch_policies[] | "\(.type) \(.name)"'
```
(Web UI: Settings → Environments → New environment `macos-signing` → Deployment branches and tags → Selected branches
and tags → branch `main`, tag `v*`. Add no required reviewers: they would hold every push to `main`.)

Set the secrets from the files, never pasting a value into a command line or a chat (run in the folder that holds the
files; `gh secret set` without a value prompts with hidden input):
```sh
repo=adramelech/MyXterm
base64 -i cert.p12 | gh secret set MACOS_CERT_P12_BASE64 --env macos-signing --repo "$repo"
gh secret set MACOS_CERT_PASSWORD --env macos-signing --repo "$repo"        # prompts: the .p12 export password
base64 -i AuthKey_<KEYID>.p8 | gh secret set ASC_KEY_P8_BASE64 --env macos-signing --repo "$repo"
gh secret set ASC_KEY_ID --env macos-signing --repo "$repo"                 # prompts: the Key ID
gh secret set ASC_ISSUER_ID --env macos-signing --repo "$repo"              # prompts: the Issuer ID
gh variable set APPLE_TEAM_ID --env macos-signing --repo "$repo" --body GSP98WGP7L   # not a secret
gh secret list --env macos-signing --repo "$repo"; gh variable list --env macos-signing --repo "$repo"
```
Then delete `cert.p12` (the key stays in the login keychain) and keep `AuthKey_<KEYID>.p8` in your password manager or
delete it (a lost key is revoked and replaced in App Store Connect).

**3.6 Verify.** Start the workflow by hand on `main`: `gh workflow run release-build.yml --ref main --repo
adramelech/MyXterm` (or Actions → release-build → Run workflow → main). In the `sign-macos` job, "Sign and notarize
MyXterm.app (Developer ID)" and "Sign and notarize the .dmg (Developer ID)" must show `Accepted` from the notary
service, `The validate action worked!` from the stapler and `source=Notarized Developer ID` from `spctl`; the archives
carry `SIGNED.txt`. Then download the `.dmg` artifact on a Mac and open it: no Gatekeeper prompt.

Renewal: the certificate is valid until 2028-01-01; repeat 3.1–3.3 and replace `MACOS_CERT_P12_BASE64` and
`MACOS_CERT_PASSWORD` before then. Apps signed earlier keep working (secure timestamp).

**3.7 The App Store edition** (`mac-app-store.yml`, `MAC_APP_STORE.md`) has two certificates of its own, made on 2026-12-27:
*Apple Distribution* for the app and *Mac Installer Distribution* for the package (Apple still names it "3rd Party Mac
Developer Installer"), and the profile *MyXterm Mac App Store* for `org.myxterm.MyXterm.mas`. They are the secrets
`MAS_CERTS_P12_BASE64`, `MAS_CERTS_PASSWORD` and `MAS_PROFILE_BASE64` in the environment `macos-signing`. No private
key was left on the Mac: lost secrets mean new certificates, not a search.

- **The `.p12` holds three things:** both certificates with their keys, and Apple's intermediate certificate *Worldwide
  Developer Relations, G3*. Without the intermediate `security find-identity -v` calls both invalid and lists nothing, and
  `macos-mas.sh import-cert` ends with "holds no valid … certificate", though they are in the file.
- **Renewal, every year: all three expire on 2027-12-27.** Before that day: both certificates new, then the profile new (it names
  the certificate), a new `.p12` with the intermediate, the three secrets replaced, one run of the workflow. An app already
  in the store isn't touched by an expired certificate; only a new upload needs a valid one.
- Don't revoke a certificate while a build signed with it waits for review: Apple may call that build invalid.
- State: `import-cert` took the file on a Mac. Signing and upload **haven't run**: the workflow does both only from `main`.
- The upload uses the API key of section 3.4. Its role, Developer, is enough: Apple's page on uploading builds names Account
  Holder, Admin, App Manager or Developer
  (https://developer.apple.com/help/app-store-connect/manage-builds/upload-builds/). Submitting for review needs a higher
  role, so this key can't do it.

## Secrets to add

GitHub → repository → Settings → Secrets and variables → Actions → **New repository secret**. Names are exact.
Nothing else has to change: the next `release-build` run on `main`, on a tag or started by hand signs. Pull requests
never sign (and never see the secrets).

**macOS (Developer ID + notarization)**: in the **`macos-signing` environment** (section 3.5), not as repository
secrets; `APPLE_TEAM_ID` there is a variable. A repository secret of the same name is still read, as a fallback.

| Secret | Value |
|---|---|
| `MACOS_CERT_P12_BASE64` | the **Developer ID Application** certificate with its private key, exported from Keychain Access as `.p12`, then `base64 -i cert.p12 \| pbcopy`. Its presence is what turns macOS signing on |
| `MACOS_CERT_PASSWORD` | the password chosen when exporting the `.p12` |
| `APPLE_TEAM_ID` | the 10-character Team ID (developer.apple.com → Membership). The build refuses a certificate of another team |

and, for notarization, **one** of these two sets (the API key is preferred: it is not tied to the Apple ID's password
and can be revoked on its own):

| Secret | Value |
|---|---|
| `ASC_KEY_ID` | App Store Connect → Users and Access → Integrations → Team Keys: the key's ID (role "Developer" is enough) |
| `ASC_ISSUER_ID` | the Issuer ID shown on the same page |
| `ASC_KEY_P8_BASE64` | the downloaded `AuthKey_<id>.p8`, base64-encoded (`base64 -i AuthKey_XXXX.p8 \| pbcopy`) |

| Secret | Value |
|---|---|
| `APPLE_ID` | the Apple ID e-mail of the developer account |
| `APPLE_APP_PASSWORD` | an app-specific password made at account.apple.com for that Apple ID |

With the certificate but neither notarization set, the app is signed and **not** notarized; the run says so in a
warning, and Gatekeeper still warns users.

**Windows (Authenticode), only if a certificate is bought**: in the **`windows-signing` environment**, never as
repository secrets. The environment does not exist yet; create it with the same branch rule as `macos-signing`
(only `main` and `v*` tags) **before** adding any secret: the commands of section 3.5 with `windows-signing` in place
of `macos-signing`, then `gh secret set WINDOWS_CERT_PFX_BASE64 --env windows-signing …`. (GitHub creates an
environment that a workflow names on the first run that asks for it, empty and with no branch rule: if
`windows-signing` already shows up under Settings → Environments, add the rule to it.)

| Secret / variable | Value |
|---|---|
| `WINDOWS_CERT_PFX_BASE64` (secret) | a code-signing certificate with its private key as `.pfx`, base64-encoded. Its presence turns Windows signing on |
| `WINDOWS_CERT_PASSWORD` (secret) | the `.pfx` password |
| `WINDOWS_TIMESTAMP_URL` (variable, optional) | the RFC 3161 timestamp server of the certificate's issuer; default `http://timestamp.digicert.com` |

Certificates issued since June 2023 live on a hardware token or in the issuer's cloud and cannot be exported as a
`.pfx`. For such a certificate (Azure Trusted Signing, Certum SimplySign, SignPath) the provider's call goes into
`Sign-Files` in `scripts/release/windows-sign.ps1` behind its own secrets; that part is **not written yet**, because the
route is not chosen. The `.pfx` path is what exists and is tested (with a throw-away certificate) today.

**Not secrets of this workflow:** the update-signing keys (`UPDATE_KEYS.md`) and the Store identity
(`MICROSOFT_STORE.md`) are separate.

## What CI does

All of it is in `.github/workflows/release-build.yml`; the scripts are `scripts/release/macos-sign.sh`,
`scripts/release/macos-dmg.sh`, `scripts/release/windows-sign.ps1` and `scripts/release/windows-msi.sh`.

**No job that compiles sees a signing secret** (since 2026-12-04). `cargo build` runs every dependency's `build.rs`
and procedural macros, and `cargo install` / `cargo xtask` compile more; any of them could read the environment, the
runner's files or a later step's scripts. So the work is split:

| Job | Runs | Can see |
|---|---|---|
| `build` (Linux, macOS, Windows) | `cargo build`, `cargo xtask bundle-macos`, `cargo install cargo-deb …`, packaging, every test that starts the programs | no environment, no secret, a read-only token |
| `sign-macos` (macos-15; one run per architecture, `arm64` and `x86_64`) | sparse checkout of `scripts/release` + `packaging/macos`; unpacks the unsigned zip, `codesign`, `notarytool`, `stapler`, `hdiutil`; never starts the app | environment `macos-signing` (on `main` and `v*` only): `MACOS_CERT_P12_BASE64`, `MACOS_CERT_PASSWORD`, `ASC_KEY_ID`, `ASC_ISSUER_ID`, `ASC_KEY_P8_BASE64` (or `APPLE_ID` + `APPLE_APP_PASSWORD`), variable `APPLE_TEAM_ID` |
| `sign-windows` (windows-latest) | sparse checkout of `scripts/release` + `packaging/windows`; unpacks the unsigned zip, `signtool`, WiX (`candle`, `light`, `smoke`), administrative extraction of the `.msi`; never starts a program | environment `windows-signing` (on `main` and `v*` only): `WINDOWS_CERT_PFX_BASE64`, `WINDOWS_CERT_PASSWORD`, variable `WINDOWS_TIMESTAMP_URL` |

`build` uploads the macOS and Windows packages as `unsigned-<file name>`; the signing jobs upload the final names
(`myxterm-macos-arm64-<tag>.zip`/`.dmg`, `myxterm-macos-x86_64-<tag>.zip`/`.dmg`, `myxterm-windows-x86_64-<tag>.zip`/`.msi`), and only those are what
`SHA256SUMS`, the preview and draft releases, `latest.json` and the Store package (`msix`, from the signing job's zip)
are made from. On a pull request, another branch or a fork the signing jobs get no environment and no secret and
still run: they repack the unsigned files (macOS: around the ad-hoc signed app; Windows: a rehearsal of the repack and
the `.msi` rebuild on scratch copies, then the tested files unchanged), so every run takes the same path and the
names never change. The trade-off: the signed programs are no longer started in CI (the signing jobs must not run what
they sign); `build` starts the same programs unsigned, and the signing jobs check the signed files statically
(`codesign --verify`, `spctl`, `stapler validate`, `Get-AuthenticodeSignature`, the notices file, the package layout).
What a signing job signs is still what `build` produced: the split keeps the keys away from build code, it does not
make a compromised dependency's output trustworthy (`cargo deny`, pinned and reviewed dependencies do that part).

- **macOS, every run:** a rehearsal signs a *copy* of `MyXterm.app` ad hoc with the same options a Developer ID build
  gets (hardened runtime, `packaging/macos/entitlements.plist`) and starts it (`--version`, `--self-check`). This proves
  the options and the entitlements file; it does not prove that the window and a shell work under the hardened
  runtime (that needs a person: manual checklist).
- **macOS, with the secrets (job `sign-macos`):** import the `.p12` into a temporary keychain with a random
  password; sign the RDP helper, then the app, with `codesign --options runtime --timestamp` (no `--deep`);
  `notarytool submit --wait`; `stapler staple`; the step fails unless `spctl` reports `Notarized Developer ID`. The
  `.zip` and the `.dmg` are made from the stapled app; the `.dmg` is then signed, notarized and stapled itself. The
  keychain is deleted at the end, also after a failure. The note inside the archives becomes `SIGNED.txt` (same first
  sentence as the build's `UNSIGNED.txt`: version, commit, platform).
- **Entitlements:** one, `com.apple.security.automation.apple-events`, so that a program started in a tab
  (`osascript`, for example) can ask to control another app; macOS asks the user per app. No JIT, no unsigned
  executable memory, no disabled library validation, no camera or microphone. The file explains each choice.
- **Windows, every run:** both programs are linked with Control Flow Guard (`/guard:cf`), ASLR, high-entropy VA and
  NX, and the build checks the PE header for them. A self-test signs copies of both programs with a throw-away
  self-signed certificate and checks the signature, so the hook is known to work before a real certificate exists.
- **Windows, with the secrets (job `sign-windows`):** `myxterm.exe` and `myxterm-rdp-engine.exe` from the build's
  unsigned zip are signed (SHA-256, RFC 3161 timestamp), the zip is made again with `SIGNED.txt`, the `.msi` is
  rebuilt around the signed programs from the same WiX source with the same MSI version
  (`scripts/release/windows-msi.sh`) and signed; the Store `.msix` is packed from that zip. Every file must verify as
  `Valid` with a timestamp (`Get-AuthenticodeSignature`) or the job fails. The rebuilt `.msi` must carry exactly the
  files of the `.msi` that `build` installed, upgraded, repaired and uninstalled, with only the two programs changed
  (administrative extraction and SHA-256 per file), and pass ICE validation; it is not installed again (that would
  run the program in the job that holds the certificate).
- **Not signed on purpose:** `myxterm-xserver.exe`. `myxterm.exe` carries its SHA-256 and starts no other file
  (`X_SERVER.md`); a signature would change it. The same for `myxterm-unix.exe` and, by the sums in that one,
  `myxterm-awk.exe` and `myxterm-less.exe` (`UNIX_TOOLS.md`).
- **Store**: done (ADR-0012): the release workflow's `msix` job packs the release `myxterm.exe` into an unsigned
  MSIX for Store upload and tests a test-signed copy on the runner; the publisher comes from
  `packaging/msix/store-identity.json` (step 2.3). The first submission is manual; later `v*` tags submit
  automatically (`MICROSOFT_STORE.md`, Automatic submission).
- **winget**: a manifest pointing at the GitHub release asset and its SHA-256, submitted as a PR to
  `microsoft/winget-pkgs` after each real release.

The Developer ID path (import, signing, notarization, stapling) has run and was verified on 2026-12-03 (Status
above). Since the job split (2026-12-04) it runs in job `sign-macos`; that job **is not verified with the real
secrets yet**: pull requests never get them, so the first push to `main` after the split is its first real run (check
it as in section 3.6). The release title and notes follow the build: `publish-preview.sh` and the draft-release step
say "macOS signed and notarized" only when the macOS archive carries `SIGNED.txt`. Not verified, because no
certificate exists: the real Authenticode path of job `sign-windows` (signing, timestamp server, `Valid` status, the
rebuilt `.msi`); its unsigned rehearsal runs on every build.

## SignPath application text (ready to paste)

> **Project:** MyXterm — https://github.com/adramelech/MyXterm (website https://myxterm.org)
>
> **What it is:** a free, open-source (Apache-2.0) remote-infrastructure workstation for macOS, Windows and Linux:
> terminal, SSH, SFTP/FTP(S), tunnels, serial consoles, Telnet, RDP/VNC launchers and network tools, for network,
> security and systems engineers. Free forever: no paid edition, no accounts, no telemetry.
>
> **Why signing:** Windows users get a SmartScreen "Unknown publisher" warning on every build. We want users to be
> able to verify that a download really comes from this repository's CI.
>
> **Build:** fully automated on GitHub Actions (`.github/workflows/release-build.yml`) from tagged commits on a
> branch-protected `main`; Actions are pinned by commit SHA; builds are reproducible from the public source;
> dependency licences and advisories are checked in CI (`cargo deny`, secret scanning).
>
> **Maintainer:** Pavel Stegnii (GitHub `adramelech`). Contributions under DCO sign-off.
>
> **Artifacts to sign:** `myxterm.exe` (x86_64) and, later, its MSI installer.

## Verification after signing
- Windows: `Get-AuthenticodeSignature myxterm.exe` → `Status: Valid`; download on a clean VM and check whether
  SmartScreen still warns (record it; reputation takes time).
- macOS: `spctl -a -vv MyXterm.app` → `accepted, source=Notarized Developer ID`; open the downloaded `.dmg` on a
  clean Mac with no warning.
