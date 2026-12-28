#!/usr/bin/env bash
# x-server-shipped-macos.sh <package.dmg> <arch>: starts the X server of the finished package, the very file that people get.
# The server decides by the kernel's flags of its signature whether it runs at all, and only the last signature is the one
# that counts. On a runner of that architecture, without the certificate.
set -euo pipefail
dmg=${1:?usage: x-server-shipped-macos.sh <package.dmg> <arch>} arch=${2:?arm64 or x86_64}
here=$(cd "$(dirname "$0")" && pwd)
[[ "$(uname -m)" == "$arch" ]] || { echo "::error::the $arch package on a $(uname -m) runner"; exit 1; }
work=$(mktemp -d)
trap 'hdiutil detach -quiet "$work/dmg" 2> /dev/null || true; rm -rf "$work"' EXIT
hdiutil attach -nobrowse -readonly -mountpoint "$work/dmg" "$dmg" > /dev/null
ditto "$work/dmg/MyXterm.app" "$work/MyXterm.app"
hdiutil detach "$work/dmg" > /dev/null
app=$work/MyXterm.app
: > "$work/MyXterm.portable"   # by hand on a Mac of one's own: its test files stay out of the real profile
codesign --verify --deep --strict "$app"
codesign -dvv "$app/Contents/MacOS/myxterm-xserver" 2>&1 | grep -E '^(Identifier|Authority|Signature|TeamIdentifier|CodeDirectory)' || true
"$here/x-server-pair-macos.sh" "$app" "$arch"
"$app/Contents/MacOS/MyXterm" --self-check --x-server
"$here/x-server-hostile-macos.sh" "$app/Contents/MacOS"
echo "the X server of $(basename "$dmg") runs in its cage"
