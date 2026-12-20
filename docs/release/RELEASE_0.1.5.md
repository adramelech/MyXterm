# Releasing v0.1.5

A feature release that carries everything users asked for and reported since 0.1.3. There is no separate 0.1.4:
its items are in this release. Release date 2026-12-20. Follow `docs/release/RELEASE_0.1.0.md` sections 2 to 6 with
these differences.

Highlights, most visible first (the full list is in `CHANGELOG.md`, section `## [0.1.5] - 2026-12-20`):

- Tabs in windows of their own and back (#342): Move tab to new window, Move tab to main window, Move pane to new tab.
- Several sessions in one split tab, with explicit shared input (multi-input): "Open n in split", "Move them here",
  a "Receiving / Not receiving" state with its reason on every pane (#342, #410, #411, #425).
- Automatic reconnect of lost SSH sessions, off by default, never for PROD (#327).
- Tunnels: sign in with a password, keyboard-interactive or a one-time code (#335); per-session -L, -R and -D forwards,
  stop, start and copy each forward, one-click SOCKS proxy; PROD forwards ask twice.
- Web sessions in a MyXterm tab (macOS only in this release) (#301); RDP and VNC in tabs without a console window on
  Windows.
- Files panel: select several entries, download folders, Download to..., drag files out (#369, #326), edit a remote
  file in your own editor (F4), a Download folder or "Ask where to save" (#337).
- Edit a multi-line paste before it is sent (#302); right-click menu in text fields (#332) and in the terminal, text
  pointer, "Right: copy or paste" (#344, #391); fonts from MyXterm's fonts folder without installing them (#391).
- Interface size 100 to 200 % (#347), tab width, "+" button choices and menu, icons for sessions and folders, background
  tint by environment, command history, full screen, hide the `~/.ssh/config` group, new-output marks in background tabs.
- Interface in Russian, German, Spanish, French, Brazilian Portuguese, Ukrainian and Simplified Chinese (machine
  translations, chosen in Settings > Language; English stays until you choose).
- Old switches and routers: legacy SSH algorithms per session (#346); keyboard-interactive before password (#359).
- Windows: ADMIN class and "Open as administrator" for local shells (#360); WinGet manifests from CI.
- AI agents over MCP as a preview on macOS and Linux (Claude Code, OpenCode): every connection and command needs your
  approval card; grants are pinned to host, user and host key. Windows waits for a later release.
- Many fixes (see Fixed in the changelog), including the endless redraw with two windows and the AI-agents preview, and
  the update check no longer redrawing every window.

## Release steps

- The release pull request (`release/0.1.5`) holds `CHANGELOG.md` section `## [0.1.5] - 2026-12-20` (every entry that
  was under Unreleased and the earlier 0.1.5 section, with Known limitations) and this file. The tag build takes the
  GitHub release body and `latest.json` from that section. The version still comes from the tag (`MYXTERM_VERSION` in
  `release-build.yml`); the crates keep `0.1.0` in `Cargo.toml`, as for earlier releases.
- Candidate: the `preview-<sha>` pre-release that `release-build.yml` publishes for the release PR's merge commit on
  `main` (the same commit is tagged). Candidate: `preview-<sha>`, merge commit `<sha>`; its `SHA256SUMS` must match the
  files that were tested.
- Tag: `git tag -a v0.1.5 origin/main -m "MyXterm 0.1.5"`, push it, watch `release-build.yml`. Packages are named
  `...-v0.1.5.*`.
- Sign: `zsh ~/myxterm-keys/sign-updates.sh v0.1.5`, then publish with `--draft=false --prerelease=false --latest`.
- After publishing: Chocolatey, Homebrew, Scoop and the WinGet pull request follow as for 0.1.3; check the Microsoft
  Store certification result.
- Pages pull request (`docs/release-0.1.5-pages`): the 0.1.5 section of the release notes page,
  `RELEASE = "v0.1.5"` in `scripts/website/release.py`, the roadmap, the README badge and the news post (7 languages,
  dated 2026-12-20). Merge it only after the GitHub release is published.
- Downloads and checksums (filled in from the published release):
  - Windows `.msi`: `<url>`, SHA-256 `<sha256>`
  - Windows `.zip`: `<url>`, SHA-256 `<sha256>`
  - macOS `.dmg`: `<url>`, SHA-256 `<sha256>`
  - Linux packages: `<url>`, SHA-256 `<sha256>`

## How it was tested

- Automated: CI on macOS, Windows and Linux (build, unit and integration tests, clippy, fmt, deny, audit). The final
  state of CI for the release commit is recorded by the release pull request, not here.
- Manual QA, one pass, on a release candidate (build a5617ca for Windows 11 and Linux; a local build, 30ff9d83, for
  macOS; the macOS build was not the packaged release candidate):
  - Windows 11 (portable build): package and CLI smoke, interactive self-check (credential storage), start, local
    PowerShell, key SSH with the built-in engine, Move tab to new window and back, automatic reconnect, terminal
    right-click menu and the fonts folder link, built-in VNC, and the text-field menu (partly).
  - Rocky Linux (portable x64 build): package smoke, start, local Bash, Move tab to new window and back.
  - macOS (local build): start, local zsh, key SSH, Files listing, Move tab to new window and back with a live SSH
    shell, "Move them here" with two live sessions and shared input, edit-paste, automatic reconnect, forwards and SOCKS
    on a session marked PROD, Download folder and "Ask where to save", terminal right-click menu and fonts folder, the
    Russian interface, and Claude Code approving and rejecting commands through MCP.
- Partly checked by hand: Web tab on macOS (a public HTTPS page rendered; sign-in cancel and navigation not checked),
  built-in RDP on Windows 11 (reached the server login screen only), VNC on macOS, the text-field menu on Windows 11
  (Copy and a second field not checked), Files listing on macOS (two-way transfer not tested).
- Packaged macOS app: the CI build is ad-hoc signed and Gatekeeper rejected it in QA; the release build is signed and
  notarized by the release workflow, and that package was not started by hand.

## Not verified

- Drag files out of the Files panel (#369, #326): not confirmed on any system by hand.
- Windows and Linux: most of the batch has only automated tests, including SFTP transfers, the Download folder, edit-paste,
  shared input in splits, forwards and SOCKS, Move tab with SSH and Files, and dragging a tab out or closing the second
  window.
- Linux desktops that draw their own title bars (GNOME on Wayland) with detached windows, and Windows 10.
- Web tabs in the packaged macOS app; Web tabs do not exist on Windows and Linux in this release.
- MCP: OpenCode, and anything on Windows (not available) and Linux (not tried by hand).
- RDP after login, and RDP or VNC on Linux; VNC on Windows was checked only for rendering.
- Interface languages other than Russian; screen readers (VoiceOver, NVDA, Orca).
- Icons for sessions, background tint, command history, the ADMIN class and "Open as administrator", legacy algorithms,
  interface size, tab width, the "+" menu and the Local group: automated tests only.
- Credential storage on macOS and Linux; updating from an older version through the app.

See `CHANGELOG.md` for the Known limitations of this release (older versions cannot read a sessions file saved with web
sessions, icons or a background tint; web tabs are macOS only; the MCP server is a preview on macOS and Linux).
