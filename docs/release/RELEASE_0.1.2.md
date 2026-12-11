# Releasing v0.1.2

A patch release: the fixes users reported after 0.1.0 and 0.1.1 (mouse in terminal programs #220, `~/.ssh/config` jump
hosts #205, follow terminal folder #207, MobaXterm import, Settings scroll, window geometry #212/#221, Tunnels colours
#219, #196, RDS licensing, Store package policy). Follow `docs/release/RELEASE_0.1.0.md` sections 2 to 6 with these
differences.

- The fixes come from `release/batch-2026-12-11` (PR #232). The pages pull request (`docs/release-0.1.2-pages`, "Release
  0.1.2 pages (merge at tag time)") has already set: `CHANGELOG.md` section `## [0.1.2] - 2026-12-15`, the 0.1.2 section
  of the release notes page, the feature and docs pages, and the news post `2026-12-15-myxterm-0-1-2-mouse-and-jump-hosts`
  (7 languages, dated 2026-12-15). It has **not** set `RELEASE = "v0.1.2"` in `scripts/website/release.py` or moved the
  roadmap items to "done": do that in the same merge, after the GitHub release is published (the checklist in that pull
  request has the exact lines).
- Release date: 2026-12-15 is a placeholder. If the tag is on another day, change it everywhere the pull request lists
  (CHANGELOG heading, release notes page, this file, the 7 news drafts and the `source:` hashes of the 6 translations).
  The news post is published by the first site build on or after its `publish:` date (UTC); the rest of the pages go
  live when the pull request is merged.
- Hand-test results: fill the `<!-- QA: fill from Dot B27 results -->` markers (news post in 7 languages, release notes
  page, this file) before merging; `news.py lint` fails while a draft still holds an HTML comment.
  <!-- QA: fill from Dot B27 results -->
- Serial (#217): <!-- TODO-217: keep only if fix/serial-windows-overlapped is merged before the tag --> if the
  Windows serial fix is merged before the tag, its CHANGELOG entry moves from Unreleased into `## [0.1.2]`, and the
  TODO-217 placeholders in the news post and release notes page become real lines; otherwise delete them.
- Tag: `git tag -a v0.1.2 origin/main -m "MyXterm 0.1.2"`, push it, watch `release-build.yml`. Packages are named
  `...-v0.1.2.*`.
- Sign: `zsh ~/myxterm-keys/sign-updates.sh v0.1.2`, then publish with `--draft=false --prerelease=false --latest`.
- Microsoft Store: the package now declares flexible virtualization and needs Windows 11 (APP-102, ADR-0012); submit it
  with `store-submit.yml` as before and check the certification result.
- After publishing: Homebrew and Scoop follow the release by themselves (`gh workflow run update-casks.yml -R
  adramelech/homebrew-tap` to start it now); `/download` shows v0.1.2 from the GitHub API.
- Not tested by hand (from `CHANGELOG.md` and `docs/bugs.toml`, state on 2026-12-11): the mouse in mc, htop, vim and tmux
  (BUG-101); the MobaXterm credential user and RDP/VNC import (BUG-100, BUG-097); `~/.ssh/config` jump hosts against a
  real bastion (BUG-103); the control-socket folder fix (BUG-095); the Settings scroll on Windows (BUG-098); window
  geometry in full screen, on several displays, on Windows and Linux (BUG-102); the small-screen fit on Windows and
  Linux (BUG-105); the Tunnels colours on Linux (BUG-104); follow terminal folder on Check Point and from Windows
  (BUG-099); RDP against an RDS-licensed server (BUG-096); installing the Store package from the Store (APP-102).
