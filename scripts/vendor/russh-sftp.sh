#!/usr/bin/env bash
# The vendored russh-sftp in third_party/russh-sftp = the crates.io tarball named in russh-sftp.env, without its .github and
# .gitignore, + third_party/russh-sftp/myxterm.patch + two files of ours (MYXTERM_PATCH.md, myxterm.patch).
#
#   scripts/vendor/russh-sftp.sh check   CI: rebuild the copy from the tarball + patch and fail on any drift
#   scripts/vendor/russh-sftp.sh diff    regenerate myxterm.patch from the edited copy (after changing the patch)
#
# Needs: curl, tar, git, shasum or sha256sum. A new version: see third_party/russh-sftp/MYXTERM_PATCH.md.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
dest="$root/third_party/russh-sftp"
# shellcheck source=russh-sftp.env
source "$root/scripts/vendor/russh-sftp.env"

die() { echo "russh-sftp.sh: $*" >&2; exit 1; }
sha256() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# → $work/a: the published crate without what only its own repository uses; $work/b: our copy without our files.
unpack() {
  local v="$RUSSH_SFTP_VERSION" crate="$work/russh-sftp.crate" got
  curl -sSfL --retry 3 -o "$crate" "https://static.crates.io/crates/russh-sftp/russh-sftp-$v.crate"
  got="$(sha256 "$crate")"
  [ "$got" = "$RUSSH_SFTP_CRATE_SHA256" ] || die "russh-sftp-$v.crate: SHA-256 $got, expected $RUSSH_SFTP_CRATE_SHA256"
  mkdir -p "$work/x" "$work/b"
  tar -xzf "$crate" -C "$work/x"
  mv "$work/x/russh-sftp-$v" "$work/a"
  rm -rf "$work/a/.github" "$work/a/.gitignore"
  (cd "$dest" && tar -cf - --exclude ./MYXTERM_PATCH.md --exclude ./myxterm.patch --exclude ./target .) |
    (cd "$work/b" && tar -xf -)
}

case "${1:-}" in
  check)
    for f in MYXTERM_PATCH.md myxterm.patch; do [ -s "$dest/$f" ] || die "third_party/russh-sftp/$f is missing"; done
    unpack
    grep -q "$RUSSH_SFTP_UPSTREAM_COMMIT" "$work/a/.cargo_vcs_info.json" || die "the crate is of another upstream commit"
    git -C "$work/a" apply -p1 "$dest/myxterm.patch" || die "myxterm.patch does not apply cleanly"
    if ! diff -r "$work/a" "$work/b" >"$work/drift.txt"; then
      cat "$work/drift.txt" >&2
      die "third_party/russh-sftp differs from russh-sftp-$RUSSH_SFTP_VERSION.crate + myxterm.patch (above)"
    fi
    echo "third_party/russh-sftp = russh-sftp-$RUSSH_SFTP_VERSION.crate ($RUSSH_SFTP_CRATE_SHA256) + myxterm.patch: OK"
    ;;
  diff)
    unpack
    # --no-prefix with directories named a and b gives a/… b/… paths (git apply -p1).
    (cd "$work" && git -c core.autocrlf=false diff --no-index --no-prefix --no-color a b >"$work/p.patch") || true
    mv "$work/p.patch" "$dest/myxterm.patch"
    echo "wrote third_party/russh-sftp/myxterm.patch ($(grep -c '^diff --git' "$dest/myxterm.patch") files)"
    ;;
  *)
    sed -n '2,8p' "$0"
    exit 2
    ;;
esac
