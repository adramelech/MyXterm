# Releasing v0.1.0, the first stable release

The steps from a QA-approved `release/0.1.0` pull request to a published stable release. Everything that changes the
public state (merging, tagging, signing, publishing) is the owner's step; nothing here runs by itself before the tag.
Background: `docs/release/SIGNING.md`, `docs/release/UPDATE_KEYS.md`, `docs/release/MICROSOFT_STORE.md`,
`website/README.md` ("Release state sentence", "Scheduled news").

## What the pull request already contains

- `CHANGELOG.md`: section `## [0.1.0] - 2026-12-06` (summary, Known limitations, everything since rc.5) and an empty
  `## [Unreleased]` above it. `scripts/release/release-notes.sh` puts this section at the top of the GitHub release;
  `cargo xtask update-metadata` signs a plain-text copy of it into `latest.json` (the update card's notes).
- The version: `apps/desktop/Cargo.toml` (and every crate) is already `0.1.0`; release builds take the version from the
  tag anyway (`MYXTERM_VERSION` in `release-build.yml`), so nothing in Rust changes for the tag.
- `release-build.yml` job `draft-release`: a tag without a pre-release part (`v0.1.0`) now creates a draft **release**
  marked Latest (`--latest`), not a pre-release; `v*-rc.N` tags still make pre-releases.
- Update channel tests (`crates/update`): every 0.1.0-rc.N copy is offered 0.1.0 (previews on, off or locked off by
  policy); an installed 0.1.0 follows stable releases unless the user turns on Include preview builds.
- Website (7 languages): "v0.1.0 is the first stable release" with the known limitations linked
  (`/docs/changelog#v0.1.0-limitations`), `RELEASE = "v0.1.0"` in `scripts/website/release.py`, the 0.1.0 section of
  the release notes page, the roadmap toward 1.0, Homebrew `myxterm` and Scoop `myxterm/myxterm` as the main install
  lines. The news post "MyXterm 0.1.0, the first stable release" (`scripts/website/news/` and its six translations) is
  dated 2026-12-06, so the site shows it from that day on: merge on release day, and tag right after.

## 1. Before merging (on the `release/0.1.0` branch)

1. QA passed on the pull request's preview build (the release-build rehearsal of the PR).
2. Bring in `main`: `git fetch origin && git merge origin/main`. Entries that other pull requests added under
   `## [Unreleased]` in `CHANGELOG.md` move into `## [0.1.0]` if they are in this release (they are, if merged
   before the tag). Add them to the 0.1.0 section of `website/docs/changelog.html` too, then
   `python3 scripts/website/i18n.py extract` and translate what it marks stale (fact segments fail the build).
   A limitation fixed by then comes off the known-limitations lists (CHANGELOG, release notes page, news post and its
   translations, `ROADMAP.md`); BUG-048 (PR #164) already has.
3. Release date `D` (YYYY-MM-DD, the day you tag): set in the `## [0.1.0]` heading (done: 2026-12-06; if the tag
   moves to a later day, change the heading, the news post's date and file names below, and `news_test.py`).
4. News post, to appear on the site with the merge (done for D=2026-12-06; this is how it was dated):
   ```sh
   D=2026-12-08   # the release day
   for d in scripts/website/news scripts/website/news/{de,es,fr,pt-br,ru,uk}; do
     git mv "$d/2099-01-01-myxterm-0-1-0.md" "$d/$D-myxterm-0-1-0.md"
     sed -i '' "s/^publish: 2099-01-01$/publish: $D/" "$d/$D-myxterm-0-1-0.md"
   done
   src=$(shasum -a 256 "scripts/website/news/$D-myxterm-0-1-0.md" | cut -c1-12)
   sed -i '' "s/^source: .*/source: $src/" scripts/website/news/{de,es,fr,pt-br,ru,uk}/$D-myxterm-0-1-0.md
   python3 scripts/website/news.py lint && python3 scripts/website/news.py build && python3 scripts/website/i18n.py check
   ```
   The post says the release "is published on GitHub": merge only when you tag right after.
   `scripts/website/news_test.py` counts the posts dated after 2026-12-08 (`test_unpublished_posts_appear_nowhere`:
   18 with `D` = 2026-12-06, 19 if `D` is later than 2026-12-08) and lists the posts published on 2026-12-08.
5. Commit, push, wait for CI green. Mark the pull request ready and merge it (a merge commit; the website deploys from
   `main` with the merge, and the IndexNow workflow submits the changed pages by itself).

## 2. Tag

```sh
git fetch origin
git tag -a v0.1.0 origin/main -m "MyXterm 0.1.0"
git push origin v0.1.0
gh run watch -R adramelech/MyXterm "$(gh run list -R adramelech/MyXterm --workflow release-build.yml --branch v0.1.0 --limit 1 --json databaseId --jq '.[0].databaseId')"
```

What happens automatically on the tag (`release-build.yml`, about 25-30 minutes):

- `notices`, `build` (macOS arm64, Windows x64, Linux x64; version 0.1.0 baked in from the tag; MSI version 0.1.0,
  which replaces an installed 0.1.0-rc.N in place; `.deb`/`.rpm` 0.1.0 sorts after 0.1.0~rc.5), `sign-macos`
  (Developer ID + notarization), `sign-windows` (no certificate yet: unsigned), `msix` (Store package, MSIX version
  0.1.99.0 > rc.5's 0.1.5.0), Linux smoke tests, `checksums` (`SHA256SUMS` + build provenance), `release-gate`.
- `draft-release`: a **draft release** `v0.1.0` (not a pre-release, marked Latest when published) with the 8 packages,
  `SHA256SUMS`, the Store `.msix`, and a body that starts with the `[0.1.0]` section of `CHANGELOG.md`.
- `update-metadata` + `Attach latest.json (unsigned)`: `latest.json` with channel `stable`, inert until signed.
- `store-submit`: submits the Store package if the `ms-store` environment has its secrets (otherwise a notice). If
  0.1.0-rc.5 is still in certification, Partner Center may refuse a second submission: then submit 0.1.0 by hand
  after the first one finishes (`docs/release/MICROSOFT_STORE.md`).
- Nothing is published: the draft is visible only to the repository's writers.

## 3. Check the draft

```sh
gh release view v0.1.0 -R adramelech/MyXterm --json isDraft,isPrerelease,name,assets --jq '{isDraft,isPrerelease,name,assets:[.assets[].name]}'
```

Expect `isDraft: true`, `isPrerelease: false`, the name "MyXterm v0.1.0 (release; macOS signed and notarized)", and
`myxterm-macos-arm64-v0.1.0.{dmg,zip}`, `myxterm-windows-x86_64-v0.1.0.{msi,zip}`,
`myxterm_0.1.0_amd64.deb`, `myxterm-0.1.0-1.x86_64.rpm`, `MyXterm-0.1.0-x86_64.AppImage`,
`myxterm-linux-x86_64-v0.1.0.tar.gz`, `SHA256SUMS`, `latest.json` and the `-store.msix`. Install the `.dmg` once and
check About: 0.1.0.

## 4. Sign the update metadata (owner, offline key)

```sh
zsh ~/myxterm-keys/sign-updates.sh v0.1.0
```

It checks every package's build provenance (built by `release-build.yml` at `refs/tags/v0.1.0`), that `latest.json`
names these files with their real SHA-256 and size and version 0.1.0 (it prints the channel: `stable`), signs with the
release key (password from the Keychain item `myxterm-release-key`), verifies the signature against the
`release.pub` in the repository and uploads `latest.json.minisig`. Sign **before** publishing: stable copies read
`releases/latest/download/latest.json` as soon as the release is public, and unsigned metadata is refused.

## 5. Publish

```sh
gh release edit v0.1.0 -R adramelech/MyXterm --draft=false --prerelease=false --latest
gh release view v0.1.0 -R adramelech/MyXterm --json isDraft,isPrerelease,isLatest
curl -sIL https://github.com/adramelech/MyXterm/releases/latest/download/latest.json.minisig | grep -i '^HTTP'
```

## 6. After publishing

- **In-app update:** on a copy of 0.1.0-rc.5, Help > Updates > Check now offers 0.1.0 "Verified" (previews on by
  default for an RC; with the switch off it comes from the stable URL).
- **Homebrew:** `adramelech/homebrew-tap`'s `update-casks.yml` runs every 6 hours; start it now with
  `gh workflow run update-casks.yml -R adramelech/homebrew-tap`. `scripts/update-casks.sh` writes `Casks/myxterm.rb`
  from the newest non-pre-release `v*` release (here 0.1.0, `conflicts_with cask: "myxterm@rc"`) and moves
  `Casks/myxterm@rc.rb` to the newest release of any kind (also 0.1.0). The workflow audits both casks
  (`brew audit --strict`) before it commits. Check: `brew update && brew info --cask adramelech/tap/myxterm`.
- **Scoop:** merge adramelech/scoop-bucket pull request #1 (stable manifest `myxterm`, `checkver` on GitHub's latest
  release), then run Actions > Excavator: it moves `myxterm` and `myxterm-rc` to 0.1.0 with the hash from
  `SHA256SUMS`.
- **Website:** `/download` buttons show v0.1.0 (stable is preferred over any release candidate; the page caches the
  GitHub answer for 10 minutes); `/docs/changelog#v0.1.0` and `/roadmap` are live. If the news post was dated in step
  1.4 it is live too; otherwise publish it now in a small pull request (step 1.4 with today's date). After that merge,
  `indexnow.yml` runs by itself; `gh workflow run indexnow.yml -R adramelech/MyXterm` re-submits by hand.
- **Records:** `docs/features.toml` / `docs/bugs.toml` notes that name "no stable release", `docs/PROJECT_STATUS.md`,
  the next action, and the owner-local listings (winget, AUR) if they are pursued.
