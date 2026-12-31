#!/usr/bin/env bash
# RustSec advisories for the vendored russh and russh-sftp (FLOW_CONTROL_R1 M6, R3 S4). cargo-deny and cargo-audit match advisories
# only against registry packages, and the [patch] makes them path packages, so the normal advisory check skips them
# (verified 2026-12-02 with a fake advisory). This copies Cargo.lock, gives both entries back their crates.io source
# and checksum (from russh.env, russh-sftp.env), and runs cargo-audit on that copy: the real dependency set, with both visible.
# Fails on any vulnerability advisory; yanked/unmaintained notices stay warnings, like the main cargo-deny policy.
#
#   scripts/vendor/russh-advisories.sh [extra cargo-audit args, e.g. --db DIR --no-fetch]
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=russh.env
source "$root/scripts/vendor/russh.env"
# shellcheck source=russh-sftp.env
source "$root/scripts/vendor/russh-sftp.env"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# NAME VERSION SHA256: gives that entry of $work/Cargo.lock its crates.io source back.
published() {
  awk -v name="$1" -v ver="$2" -v sum="$3" '
    { print }
    prev == "name = \"" name "\"" && $0 == "version = \"" ver "\"" {
      print "source = \"registry+https://github.com/rust-lang/crates.io-index\""
      print "checksum = \"" sum "\""
      n++
    }
    { prev = $0 }
    END { if (n != 1) { print name " " ver " not found exactly once in Cargo.lock" > "/dev/stderr"; exit 1 } }
  ' "$work/Cargo.lock" >"$work/next"
  mv "$work/next" "$work/Cargo.lock"
}
cp "$root/Cargo.lock" "$work/Cargo.lock"
published russh "$RUSSH_VERSION" "$RUSSH_CRATE_SHA256"
published russh-sftp "$RUSSH_SFTP_VERSION" "$RUSSH_SFTP_CRATE_SHA256"

# The rewritten entries must be the only change.
if [ "$(diff "$root/Cargo.lock" "$work/Cargo.lock" | grep -c '^>')" != 4 ]; then
  echo "russh-advisories.sh: unexpected lockfile rewrite" >&2
  exit 1
fi
cargo audit --file "$work/Cargo.lock" "$@"
