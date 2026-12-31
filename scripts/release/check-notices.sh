#!/usr/bin/env bash
# Checks that a THIRD_PARTY_LICENSES.md is the generated notices file (scripts/release/third_party_notices.py), not
# the placeholder in the repository or the old hand-written list. Used by the release build on the generated file
# and on the copy inside every package, and by the package install tests.
#
#   check-notices.sh <file> [<reference file>]     with a reference: the two must be byte-identical
set -euo pipefail
f=${1:?usage: check-notices.sh <file> [<reference file>]}
fail() { echo "::error::$f: $*"; exit 1; }
test -f "$f" || fail "no such file"
size=$(wc -c < "$f")
# Several hundred crates' licence texts: well above this. The placeholder and the old list are under 3 KB.
[ "$size" -ge 100000 ] || fail "only $size bytes: not the generated notices"
for bad in "doesn't ship other third-party code" "PLACEHOLDER: the full file is generated"; do
  if grep -qF -- "$bad" "$f"; then fail "contains \"$bad\""; fi
done
for must in "alacritty_terminal" "- russh " "MYXTERM_PATCH.md" "gpui" "ironrdp" "SIL OPEN FONT LICENSE" "libxkbcommon" "libxcb" "WebView2 loader" \
            "Apache License" "Crates in myxterm-vnc-engine" "Crates in myxterm-rdp-engine" "Permission is hereby granted, free of charge"; do
  grep -qF -- "$must" "$f" || fail "\"$must\" is missing"
done
if [ $# -ge 2 ]; then
  cmp -s "$f" "$2" || fail "differs from $2"
fi
echo "notices ok: $f ($size bytes)"
