#!/usr/bin/env bash
# Looks for private macOS API in finished programs (App Review Guidelines 2.5.1; review MAC_APP_STORE_R1 M8).
#   macos-private-api.sh <MyXterm.app or a program>...
# Every text in each program that macOS itself knows as a method name starting with "_", or as a class that no public
# header mentions, fails the check; so do private frameworks, and the names of private functions that are looked up at
# run time. The names come from the macOS this runs on, so run it on the newest one there is.
# What it can't see: a name put together at run time. Our own code has none.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d "${TMPDIR:-/tmp}/myxterm-private-api.XXXXXX")
trap 'rm -rf "$tmp"' EXIT

# Names that are no use of a private API, with the reason. One per line: "<kind> <name>  # why".
allowed=(
)

sdk=$(xcrun --sdk macosx --show-sdk-path)
xcrun clang -fobjc-arc -Wno-deprecated-declarations -Wall -framework Cocoa "$here/macos-private-api.m" -o "$tmp/known"
# Every word of every public header: a class in here is documented enough.
# (-L: some headers are links.)
find -L "$sdk/System/Library/Frameworks" "$sdk/usr/include" -name '*.h' -print0 2> /dev/null \
  | xargs -0 cat | LC_ALL=C grep -aoE '[A-Za-z_][A-Za-z0-9_]+' | LC_ALL=C sort -u > "$tmp/public"
[[ $(wc -l < "$tmp/public") -gt 50000 ]] || { echo "the SDK's headers weren't found under $sdk" >&2; exit 2; }

programs=()
for arg in "$@"; do
  if [[ -d "$arg" ]]; then
    while IFS= read -r f; do
      if file -b "$f" | grep -q 'Mach-O'; then programs+=("$f"); fi
    done < <(find "$arg" -type f)
  else
    programs+=("$arg")
  fi
done
[[ ${#programs[@]} -gt 0 ]] || { echo "usage: $0 <MyXterm.app or a program>..." >&2; exit 2; }

bad=0
say() { echo "::error::$1: $2" >&2; bad=1; }
for p in "${programs[@]}"; do
  name=$(basename "$p")
  strings -a -n 4 "$p" | LC_ALL=C grep -aoE '[A-Za-z_][A-Za-z0-9_:]{3,}' | LC_ALL=C sort -u > "$tmp/words"
  "$tmp/known" "$tmp/public" "$p" > "$tmp/found"
  while IFS= read -r hit; do
    for a in ${allowed[@]+"${allowed[@]}"}; do [[ "${a%%  #*}" == "$hit" ]] && continue 2; done
    say "$name" "$hit is not public API"
  done < "$tmp/found"
  # Classes that are linked, not looked up by name, stand in the symbol table only.
  nm -u "$p" 2> /dev/null | sed -n 's/^_OBJC_CLASS_\$_//p' | LC_ALL=C sort -u | LC_ALL=C comm -23 - "$tmp/public" > "$tmp/linked"
  while IFS= read -r c; do say "$name" "class $c (linked) is not public API"; done < "$tmp/linked"
  # Captured first: grep that finds its match early would end the pipe with an error.
  linked=$(otool -L "$p")
  if grep -q 'PrivateFrameworks' <<< "$linked"; then say "$name" "links a private framework"; fi
  # At least one word with small letters, as in every real name (CGSMainConnectionID): the tables of code addresses in a
  # program give short runs of capitals by chance ("CGSLBG").
  if LC_ALL=C grep -E '^_?(CGS|SLS)[A-Z][A-Za-z]*[a-z]{2}[A-Za-z]*$|^_AXUIElementGetWindow$|^responsibility_' "$tmp/words" > "$tmp/functions"; then
    say "$name" "names a private function: $(tr '\n' ' ' < "$tmp/functions")"
  fi
  if strings -a "$p" | grep '/System/Library/PrivateFrameworks/' > "$tmp/paths"; then
    say "$name" "names a private framework: $(head -3 "$tmp/paths" | tr '\n' ' ')"
  fi
  echo "$name: $(wc -l < "$tmp/words" | tr -d ' ') names looked at"
done
[[ $bad -eq 0 ]] || exit 1
echo "no private API found (macOS $(sw_vers -productVersion))"
