# Releasing v0.1.2

A patch release: the fixes users reported after 0.1.0 and 0.1.1 (mouse in terminal programs #220, `~/.ssh/config` jump
hosts #205, follow terminal folder #207, MobaXterm import, tool-page scroll and scrollbar, window geometry #212/#221,
Tunnels colours #219, Windows serial #217, #196, RDS licensing, Store package policy). Release date 2026-12-12. Follow
`docs/release/RELEASE_0.1.0.md` sections 2 to 6 with these differences.

- The fixes come from `release/batch-2026-12-11` (PR #232), which also holds `CHANGELOG.md` section
  `## [0.1.2] - 2026-12-12`: the tag build takes the release notes and `latest.json` from it. The pages pull request
  (`docs/release-0.1.2-pages`, #236, "Release 0.1.2 pages (merge at tag time)") sets the 0.1.2 section of the release
  notes page, the feature and docs pages, `RELEASE = "v0.1.2"` in `scripts/website/release.py`, the roadmap, the README
  badge and the news post `2026-12-12-myxterm-0-1-2-mouse-and-jump-hosts` (7 languages, dated 2026-12-12). Merge it only
  after the GitHub release is published: the post says v0.1.2 is published on GitHub, and every other page goes live at
  merge.
- Hand-test results (Dot, manual QA B27 to B33 on Windows 11, Linux and macOS): RDP to a Windows Server with RDS
  licensing (Per Device, grace period) fails on 0.1.1 with `invalid securityHeaderFlags` during licensing and reached the
  desktop three times in a row with the fixed build, including the license-upgrade path (Windows 11). macOS Zoom off
  after a zoomed restart gives the size before zooming (macOS). The mouse in mc, htop, vim and tmux (Windows 11 over SSH;
  mc and tmux on Linux; tmux and the PROD first click on macOS). Follow terminal folder from Windows 11. MobaXterm import
  with a test export: credential user and RDP/VNC types (Windows 11). `~/.ssh/config` notice and imported routes with a
  test config (Linux). The window size and place on macOS and, maximized, on Linux (Xfce). The wheel on every tool page
  (Windows 11, Linux) and the tool-page scrollbar (Linux). The Tunnels colours (macOS, Windows 11). The complete session
  log after closing with the X button (Windows 11, Linux, macOS). The renderer name (Windows 11).
- Serial (#217, BUG-106): the Windows overlapped I/O fix is in this release (`CHANGELOG.md` 0.1.2, news post, release
  notes page). Automated tests only; not yet tried with a real COM port.
- Tag: `git tag -a v0.1.2 origin/main -m "MyXterm 0.1.2"`, push it, watch `release-build.yml`. Packages are named
  `...-v0.1.2.*`.
- Sign: `zsh ~/myxterm-keys/sign-updates.sh v0.1.2`, then publish with `--draft=false --prerelease=false --latest`.
- Microsoft Store: the package now declares flexible virtualization and needs Windows 11 (APP-102, ADR-0012); submit it
  with `store-submit.yml` as before and check the certification result.
- After publishing: Homebrew and Scoop follow the release by themselves (`gh workflow run update-casks.yml -R
  adramelech/homebrew-tap` to start it now); `/download` shows v0.1.2 from the GitHub API.
- Not tested by hand (automated tests only): serial on Windows with a real COM port (BUG-106); Shift+wheel (BUG-116);
  the RDP modifier keys (BUG-121); the control-socket folder fix (BUG-095); the small-screen fit at 1366x768 and 125 %
  (BUG-105); Shift+drag selection over mc, htop, vim and tmux (BUG-101); window geometry on Windows and on several
  displays (BUG-102, BUG-109); the tool-page scrollbar on Windows and macOS (BUG-110); the Tunnels colours fully on Linux
  (BUG-104); follow terminal folder on Check Point (BUG-099); `~/.ssh/config` hosts connected through a real jump host
  (BUG-103); a real user's MobaXterm export (BUG-100, BUG-097); the update install and RDP clipboard cleanup when closing
  with the X button (BUG-111); installing the Store package from the Store (APP-102).
