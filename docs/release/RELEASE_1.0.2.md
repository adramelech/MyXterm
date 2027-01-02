# Releasing v1.0.2

Security fixes, and what users asked for and reported since 1.0.1. The list is in `CHANGELOG.md`, section
`## [1.0.2] - 2027-01-03`. If the tag comes on another day, change it there and here before tagging.

Steps as in `RELEASE_1.0.0.md`: tag `v1.0.2`, wait for the draft, sign, publish, then Homebrew, Scoop, Chocolatey, WinGet and the
pages (`RELEASE = "v1.0.2"`, the README's badge and version), which are merged only after the GitHub release is published. The version
of the program comes from the tag; no file holds it.

## What differs this time

- The branch starts at `df1bc1846`, not at the newest `main`, which already holds the features of the next version. Tag the release commit
  itself, not `origin/main`. Afterwards merge the release branch into `main`; there the entries of this section are still under
  `## [Unreleased]`: take them out there, so that each stands in the changelog once.
- The security fixes are public with the first push. Push, CI, tag and publishing belong close together.
- The Windows X server is build 2 (two more patches). Its package, sources and hash must be the ones named in `docs/release/X_SERVER.md`.

## Before the tag

- CI green on the exact release commit on macOS, Windows and Linux (x86-64 too), and the rehearsal of `release-build.yml`.
- By hand: the finished packages on Windows and Linux; "Remember this password" with the system's `ssh`; the window about a new version
  with a local feed and a throw-away key; X11 with an X server that is started again, on a Wayland desktop.

## How it was tested

- Automated, on a Mac and in a Linux container (arm64), against real servers: `docs/testing/RELEASE_1_0_2_HAND_TESTS.md`.
- By hand with the finished packages on Windows 11, Windows 10 1809, Rocky Linux 9 and macOS on 2 January 2027: the same file, "With the finished packages".
- CI: green for 889cfc710; after it only texts and the WinGet script changed. The release commit has its own runs.

## Not verified

See "Open" in `docs/testing/RELEASE_1_0_2_HAND_TESTS.md` and Known limitations in `CHANGELOG.md`.
