# ADR-0013: A separate Intel (x86_64) macOS package

Status: accepted (2026-12-06) · Feature: APP-112 · Related: APP-102 (packages), UPD-001/UPD-002 (updates),
`docs/release/SIGNING.md`, `docs/release/UPDATE_KEYS.md`

## Context

Up to 0.1.0 the release workflow built macOS packages for Apple silicon only (`myxterm-macos-arm64-<tag>.dmg`/`.zip`),
so Intel Macs had nothing to install. Owner decision (2026-12-06): ship Intel Macs **today**, as a **separate** package,
and keep the Apple silicon package exactly as it is.

Two hard constraints:

1. Copies of 0.1.0 already installed on Apple silicon must keep finding their update. The app looks up the update
   target `macos-<its own architecture>-app` in the signed `latest.json` (`crates/update/src/target.rs`, `target_id`
   with `Arch::current()`) and downloads the file that target's URL names.
2. An Intel Mac must never be offered the Apple silicon package, and the other way round.

## Decision

1. **Asset names**: keep `myxterm-macos-arm64-<tag>.{dmg,zip}` unchanged and add
   `myxterm-macos-x86_64-<tag>.{dmg,zip}`. Same scheme as every other package (`myxterm-<os>-<arch>-<tag>`), which the
   website's download buttons already match (`mac-intel` slot: `x86_64` in the name, no `arm64`).
2. **Build natively on Intel**: a second macOS leg of the `build` matrix on GitHub's Intel image `macos-15-intel`
   (free for public repositories), label `macos-x86_64`. Same steps as Apple silicon (`cargo xtask bundle-macos`, the
   hardened-runtime rehearsal, the launch check, the `.dmg` mounted and the app started from it), so the Intel app is
   really started before it ships. A new step fails the leg unless both programs in the app (`MyXterm`,
   `myxterm-rdp-engine`) hold exactly the runner's architecture (`lipo -archs`), and the runner is the expected one.
3. **Signing**: `sign-macos` becomes a matrix (`arm64`, `x86_64`), both legs on the Apple silicon runner: signing and
   notarizing never run the code, so no Intel runner is needed there. Each leg re-checks the architecture of the
   unsigned and of the signed app. If the `macos-signing` environment ever gets required reviewers, each leg asks.
4. **Update metadata**: `latest.json` gets `macos-x86_64-app` and `macos-x86_64-dmg` for the Intel files; the
   `macos-arm64-*` targets keep naming the Apple silicon files. One package per target, one architecture per package,
   so constraint 2 holds by construction; constraint 1 holds because nothing about the arm64 entries changes. The app
   needs no change: an Intel build already asks for `macos-x86_64-app`. `update-sign.yml` already accepts any set of
   targets whose files are on the release.
5. **Counts**: `SHA256SUMS`, the preview and the draft release have 10 files (was 8). The draft release and the
   preview say "macOS signed and notarized" only when every macOS zip carries `SIGNED.txt`.
6. **Homebrew**: the casks use `on_arm` / `on_intel` with their own `url` and `sha256` when the release has an Intel
   `.dmg`, and stay Apple-silicon-only (`depends_on arch: :arm64`) when it has none (adramelech/homebrew-tap,
   `scripts/update-casks.sh`).

## Alternatives considered

- **One universal (fat) app** (`lipo -create` of both slices): one download for everybody, no choice to get wrong. Not
  taken: the owner asked to keep the Apple silicon package unchanged; a universal app roughly doubles the download for
  every Apple silicon user; and renaming the macOS assets would have broken the download buttons, the Homebrew tap and
  any script that fetches `myxterm-macos-arm64-*` (0.1.0's updater itself would have kept working, since it follows the
  URL in its target, not the file name).
- **Cross-compiling x86_64 on the Apple silicon runner** (`--target x86_64-apple-darwin`): cheaper runner, but the
  Intel app would only ever start under Rosetta in CI. A native Intel runner tests what Intel users run.

## Consequences

- Release builds take one more macOS runner (`macos-15-intel`, slower than the M-series runners; the 100-minute job
  limit applies). GitHub has announced `macos-15-intel` as its last Intel image; when it is retired the fallback is
  cross-compiling as above and starting the slice under Rosetta.
- The Intel package is built and started in CI only; nobody has run it by hand on an Intel Mac yet (`features.toml`
  APP-112 says so until someone does).
- v0.1.0 itself (published with Apple silicon packages only) can get an Intel `.dmg` built from the same sources on the
  branch `release/0.1.0-intel` (manual run with `as_version=0.1.0`), attached by the owner. Its `latest.json` is not
  changed, so 0.1.0's signed metadata names no Intel target: Intel copies of 0.1.0 find their first update in the next
  release's metadata.
