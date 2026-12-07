# Releasing v0.1.1

A patch release (terminal scrollbar, #175). Follow `docs/release/RELEASE_0.1.0.md` sections 2 to 6 with these differences.

- The `release/0.1.1` pull request has already set: `CHANGELOG.md` section `## [0.1.1] - 2026-12-07`, `RELEASE = "v0.1.1"`
  in `scripts/website/release.py`, the 0.1.1 release notes section, the roadmap, and the news post
  `2026-12-07-myxterm-0-1-1-terminal-scrollbar` (7 languages, dated 2026-12-07). Merge, then tag right away: the post says
  the release is published on GitHub.
- Tag: `git tag -a v0.1.1 origin/main -m "MyXterm 0.1.1"`, push it, watch `release-build.yml`. Packages are named `...-v0.1.1.*`;
  the Intel Mac package is now built by the workflow.
- Sign: `zsh ~/myxterm-keys/sign-updates.sh v0.1.1`, then publish with `--draft=false --prerelease=false --latest`.
- After publishing: Homebrew and Scoop follow the release by themselves (`gh workflow run update-casks.yml -R adramelech/homebrew-tap`
  to start it now); `/download` shows v0.1.1 from the GitHub API.
- Not tested by hand: the scrollbar, Shift+PgUp / Shift+PgDn and the new-tab history fix (BUG-093) and the thumb drag fix (BUG-094) on any OS (automated tests only); the Intel Mac package on an Intel Mac.
