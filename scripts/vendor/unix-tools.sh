#!/usr/bin/env bash
# The vendored crates of the Unix shell helper, engines/unix-tools/vendor/<name> = the upstream source named in
# unix-tools.env, cut down to what is built (Cargo.toml, the licence files, src/ without main.rs), + <name>/myxterm.patch. The two files
# of ours beside them are myxterm.patch and MYXTERM_PATCH.md (what the patch does, who wrote it, how to leave it).
#
#   scripts/vendor/unix-tools.sh check [NAME]   CI: rebuild each copy from upstream + patch and fail on any drift
#   scripts/vendor/unix-tools.sh diff NAME      regenerate myxterm.patch from the edited copy (after changing the patch)
#   scripts/vendor/unix-tools.sh update NAME    after editing the pin in unix-tools.env: fetch it, re-apply the patch
#                                               (fails loudly on any conflict, leaving the tree untouched)
#
# Needs: curl, tar, git, shasum or sha256sum. Writes only below a temporary directory until it has succeeded.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
vendor="$root/engines/unix-tools/vendor"
# shellcheck source=unix-tools.env
source "$root/scripts/vendor/unix-tools.env"
ours=(MYXTERM_PATCH.md myxterm.patch)

die() { echo "unix-tools.sh: $*" >&2; exit 1; }
sha256() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }

top="$(mktemp -d)"
trap 'rm -rf "$top"' EXIT

# names → every vendored crate; pin NAME → "source pin licence"
names() { awk 'NF == 4 { print $1 }' <<<"$UNIX_TOOLS_VENDORED"; }
pin() { awk -v n="$1" 'NF == 4 && $1 == n { print $2, $3, $4 }' <<<"$UNIX_TOOLS_VENDORED"; }

# fetch NAME → $work/a (the pristine source, only the parts we keep)
fetch() {
  local source hash licence
  read -r source hash licence <<<"$(pin "$1")"
  [ -n "${hash:-}" ] || die "$1 is not in unix-tools.env"
  : "$licence"
  work="$top/$1"
  mkdir -p "$work/a" "$work/x"
  case "$source" in
    crate:*)
      local crate version got
      IFS=: read -r _ crate version <<<"$source"
      curl -sSfL --retry 3 -o "$work/crate" "https://static.crates.io/crates/$crate/$crate-$version.crate"
      got="$(sha256 "$work/crate")"
      [ "$got" = "$hash" ] || die "$crate-$version.crate: SHA-256 $got, expected $hash"
      tar -xzf "$work/crate" -C "$work/x" --strip-components 1
      ;;
    git:*)
      git init -q "$work/x"
      git -C "$work/x" -c core.autocrlf=false fetch -q --depth 1 "https://github.com/${source#git:}" "$hash"
      git -C "$work/x" -c core.autocrlf=false -c advice.detachedHead=false checkout -q FETCH_HEAD
      [ "$(git -C "$work/x" rev-parse HEAD)" = "$hash" ] || die "$1: fetched the wrong commit"
      ;;
    *) die "$1: unknown source '$source'" ;;
  esac
  local f
  for f in "$work/x"/LICENSE* "$work/x/COPYRIGHT" "$work/x/Cargo.toml" "$work/x/src"; do
    [ ! -e "$f" ] || cp -R "$f" "$work/a/"
  done
  # Only the libraries are built: their own programs would each need a second main.
  find "$work/a/src" -name main.rs -delete
  rm -rf "$work/a/src/testing" "$work/a/src/bin"
  compgen -G "$work/a/LICENSE*" >/dev/null || die "$1: upstream has no licence file"
}

# Copies the vendored tree without our own files to $work/b.
ours_stripped() {
  mkdir -p "$work/b"
  (cd "$vendor/$1" && tar -cf - --exclude ./MYXTERM_PATCH.md --exclude ./myxterm.patch .) | (cd "$work/b" && tar -xf -)
}

apply_patch() { # NAME DIR
  local patch="$vendor/$1/myxterm.patch"
  [ -s "$patch" ] || die "$1: myxterm.patch is missing or empty (use the published crate instead of a copy)"
  # --directory needs a repository; a scratch one keeps git from looking at ours.
  git -C "$2" init -q
  git -C "$2" apply --check -p1 "$patch" || die "$1: myxterm.patch does not apply cleanly; resolve it by hand"
  git -C "$2" apply -p1 "$patch"
  rm -rf "$2/.git"
}

check() {
  local f
  for f in "${ours[@]}"; do [ -f "$vendor/$1/$f" ] || die "$1/$f is missing"; done
  fetch "$1"
  # Every file the patch touches says so (Apache-2.0 section 4(b); the same courtesy for MIT code).
  while read -r f; do
    grep -q "Modified by the MyXterm project" "$vendor/$1/$f" || die "$1/$f is patched but doesn't say so"
  done < <(sed -n 's/^+++ b\///p' "$vendor/$1/myxterm.patch")
  # `unsafe` that a patch adds is named in its MYXTERM_PATCH.md, so that a reader of that file knows where to look.
  if grep -qE '^\+.*\bunsafe\b' "$vendor/$1/myxterm.patch" && ! grep -qw unsafe "$vendor/$1/MYXTERM_PATCH.md"; then
    die "$1: the patch adds unsafe code and MYXTERM_PATCH.md doesn't say so"
  fi
  apply_patch "$1" "$work/a"
  ours_stripped "$1"
  if ! diff -r "$work/a" "$work/b" >"$work/drift.txt"; then
    cat "$work/drift.txt" >&2
    die "vendor/$1 differs from its upstream + myxterm.patch (above)"
  fi
  echo "vendor/$1 = $(pin "$1") + myxterm.patch: OK"
}

case "${1:-}" in
  check)
    [ $# -le 2 ] || die "usage: $0 check [NAME]"
    for n in ${2:-$(names)}; do check "$n"; done
    for d in "$vendor"/*/; do
      n="$(basename "$d")"
      [ -n "$(pin "$n")" ] || die "vendor/$n is not in unix-tools.env"
    done
    ;;
  diff)
    [ $# -eq 2 ] || die "usage: $0 diff NAME"
    fetch "$2"
    ours_stripped "$2"
    # --no-prefix with directories named a and b gives a/… b/… paths (git apply -p1).
    (cd "$work" && git diff --no-index --no-prefix --no-color a b >"$work/p.patch") || true
    mv "$work/p.patch" "$vendor/$2/myxterm.patch"
    echo "wrote vendor/$2/myxterm.patch ($(grep -c '^diff --git' "$vendor/$2/myxterm.patch") files)"
    ;;
  update)
    [ $# -eq 2 ] || die "usage: $0 update NAME"
    fetch "$2"
    apply_patch "$2" "$work/a"
    for f in "${ours[@]}"; do cp "$vendor/$2/$f" "$work/a/$f"; done
    rm -rf "${vendor:?}/$2"
    mv "$work/a" "$vendor/$2"
    echo "re-vendored $2. Next: Cargo.lock, MYXTERM_PATCH.md, the tests, then: $0 check $2"
    ;;
  *)
    sed -n '2,12p' "$0"
    exit 2
    ;;
esac
