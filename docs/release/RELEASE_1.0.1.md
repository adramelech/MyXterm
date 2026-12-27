# Releasing v1.0.1

A small release for one fault of 1.0.0 and older: the update of a Windows portable copy from inside the program installed
nothing (BUG-288, #435). The list is in `CHANGELOG.md`, section `## [1.0.1] - 2026-12-27`.

Steps as in `RELEASE_1.0.0.md`: tag `v1.0.1`, wait for the draft, sign, publish, then Homebrew, Scoop, Chocolatey, WinGet and the
pages (`RELEASE = "v1.0.1"`), which are merged only after the GitHub release is published.

## How it was tested

- Automated: CI on macOS, Windows and Linux; the final state is recorded by the release pull request.
- Windows 11, as an ordinary user, 1.0.1-rc.2, 27 December 2026, by script with the real packages: update of a portable copy
  from 0.1.3, 0.1.5 and 1.0.0, and of a 1.0.0 without `MyXterm.portable`. All files new, the user's own files and data untouched,
  no work folder left, the old version kept for the way back.
- The same package by hand: an update cut off in the middle, the way back, a second update and a folder with a space and Cyrillic
  letters worked. One fault was found: the helper didn't wait for a running MyXterm (BUG-289). It is corrected after rc.2; the
  repeat with rc.3 is recorded in the release pull request.

## Not verified

- An update on a FAT or exFAT stick, from a read-only folder, or while OneDrive or a virus scanner holds a file: the program tries
  again for five seconds, then undoes the update.
