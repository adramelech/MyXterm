#!/usr/bin/env bash
# x-server-pair-macos.sh <MyXterm.app> <arm64|x86_64>: the X server in the app is the one it starts, signed as the server itself
# asks for (docs/release/X_SERVER.md), or there is none and packaging/macos/x-server/in-release says so. Starts nothing.
set -euo pipefail
app=${1:?usage: x-server-pair-macos.sh <MyXterm.app> <arch>} arch=${2:?arm64 or x86_64}
from=$(cd "$(dirname "$0")/../../packaging/macos/x-server" && pwd)
server=$app/Contents/MacOS/myxterm-xserver
fail() { echo "::error::$*"; exit 1; }
want=$(cat "$from/in-release")
if [[ "$want" != yes ]]; then
  [ ! -e "$server" ] || fail "the X server is in $app, and in-release says $want"
  echo "no X server in $app"; exit 0
fi
[ -f "$server" ] && [ ! -L "$server" ] || fail "no X server in $app"
grep -q 'X.Org X server' "$app/Contents/Resources/X-SERVER-NOTICES.txt" || fail "no notices of the X server in $app"
[[ "$(lipo -archs "$server")" == "$arch" ]] || fail "the X server is for $(lipo -archs "$server"), not $arch"
sum=$(python3 -I "$from/sum.py" "$server")
[[ "$sum" =~ ^[0-9a-f]{64}$ ]] || fail "no sum of the X server"
[[ "$(LC_ALL=C grep -a -c "$sum" "$app/Contents/MacOS/MyXterm" || true)" != 0 ]] || fail "MyXterm doesn't carry the sum of the X server beside it"
linked=$(otool -L "$server" | sed 1d | awk '{print $1}' | sort | xargs)
[[ "$linked" == "/usr/lib/libSystem.B.dylib /usr/lib/libz.1.dylib" ]] || fail "the X server is linked with: $linked"
# The sum leaves the signature out, so the signature is looked at by itself: its own name, hardened runtime, no entitlement.
codesign --verify --strict "$server"
info=$(codesign -dvvv "$server" 2>&1)
grep -qx 'Identifier=org.myxterm.xserver' <<< "$info" || fail "the X server is signed under another name"
grep -Eq 'flags=0x[0-9a-f]+\(.*runtime.*\)' <<< "$info" || fail "the X server lacks the hardened runtime"
rights=$(codesign -d --entitlements - --xml "$server" 2> /dev/null)
[[ -z "$rights" ]] || fail "the X server has entitlements: $rights"
echo "MyXterm starts the X server beside it ($arch): $sum"
