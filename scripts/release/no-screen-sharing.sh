#!/usr/bin/env bash
# The helper that shares this computer's screen (SRV-102, engines/screen-engine) is in no package until its release
# conditions are met: hand tests, a virus scan, a second review. Without the file the page isn't offered. When it may go
# out, this script and its calls go away in the same change that packs it.
#
#   no-screen-sharing.sh sources          nothing that builds or packs a release names the helper (ci.yml, each push)
#   no-screen-sharing.sh built DIR        the folder a release was built in doesn't have it (release-build.yml)
#   no-screen-sharing.sh packages FILE... no list of files of these packages has it (.zip .msi .msix .tar.gz .deb)
#   no-screen-sharing.sh self-test
set -euo pipefail
name='screen[-_]?engine'   # as a file, a crate, or a name in an installer's tables

fail() { echo "::error::$*"; exit 1; }

list() {
  case "$1" in
    *.tar.gz) tar -tzf "$1" ;;
    *.deb) dpkg-deb -c "$1" ;;
    *.zip|*.msi|*.msix) 7z l "$1" ;;
    *) return 1 ;;
  esac
}

packages() {
  local f names seen=0
  for f in "$@"; do
    names=$(list "$f") || fail "can't list $f"
    # A list without the program is not a list of a package.
    grep -qi 'myxterm' <<<"$names" || fail "$f lists no file of MyXterm"
    if grep -Eqi "$name" <<<"$names"; then fail "$f holds the helper that shares the screen"; fi
    seen=$((seen + 1))
  done
  [ "$seen" -gt 0 ] || fail "no package was looked at"
  echo "$seen packages, none with the helper that shares the screen"
}

built() {
  [ -d "$1" ] || fail "$1 isn't there"
  if find "$1" -maxdepth 2 -type f -iname '*screen-engine*' | grep .; then fail "$1 has the helper that shares the screen"; fi
  echo "$1 has no helper that shares the screen"
}

sources() {
  cd "$(dirname "$0")/../.."
  local named
  # ci.yml keeps the helper's crates out of the app and calls this script.
  named=$(grep -rlIiE --exclude=ci.yml --exclude=screen-probe.yml --exclude="$(basename "$0")" -e "$name" \
    .github/workflows packaging scripts || true)
  [ -z "$named" ] || fail "the helper that shares the screen is named in: $named"
  grep -q 'no-screen-sharing.sh built' .github/workflows/release-build.yml || fail "release-build.yml doesn't check what it built"
  grep -q 'no-screen-sharing.sh packages' .github/workflows/release-build.yml || fail "release-build.yml doesn't check its packages"
  echo "nothing that packs a release names the helper that shares the screen"
}

self_test() {
  local d; d=$(mktemp -d)
  mkdir "$d/myxterm"; : > "$d/myxterm/myxterm.exe"
  tar -czf "$d/good.tar.gz" -C "$d" myxterm
  (packages "$d/good.tar.gz") > /dev/null || fail "self-test: a good package was refused"
  (built "$d/myxterm") > /dev/null || fail "self-test: a good folder was refused"
  : > "$d/myxterm/myxterm-screen-engine.exe"
  tar -czf "$d/bad.tar.gz" -C "$d" myxterm
  if (packages "$d/good.tar.gz" "$d/bad.tar.gz") > /dev/null; then fail "self-test: a package with the helper passed"; fi
  if (built "$d/myxterm") > /dev/null; then fail "self-test: a folder with the helper passed"; fi
  if (packages) > /dev/null; then fail "self-test: no package passed"; fi
  echo "self-test ok"
}

case "${1:-}" in
  sources) sources ;;
  built) built "${2:?a folder}" ;;
  packages) shift; packages "$@" ;;
  self-test) self_test ;;
  *) echo "usage: $0 sources | built DIR | packages FILE... | self-test" >&2; exit 2 ;;
esac
