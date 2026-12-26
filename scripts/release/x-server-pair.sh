#!/usr/bin/env bash
# x-server-pair.sh <folder with myxterm.exe> [store]: the X server beside it is the one it starts (docs/release/X_SERVER.md), or
# there is none and packaging/windows/x-server/in-release says so. store: the content of the Store package, which needs a yes in
# in-store too.
set -euo pipefail
dir=${1:?usage: x-server-pair.sh <folder> [store]}
switches=$(dirname "$0")/../../packaging/windows/x-server
want=$(cat "$switches/in-release")
if [[ "${2:-}" == store && "$want" == yes ]]; then want=$(cat "$switches/in-store"); fi
if [[ "$want" != yes ]]; then
  if [ -e "$dir/myxterm-xserver.exe" ]; then echo "::error::the X server is in $dir, and in-release or in-store says $want"; exit 1; fi
  echo "no X server in $dir"; exit 0
fi
test -s "$dir/X-SERVER-NOTICES.txt" || { echo "::error::no X-SERVER-NOTICES.txt in $dir"; exit 1; }
sum=$(sha256sum "$dir/myxterm-xserver.exe" | cut -d' ' -f1)
[[ "$sum" =~ ^[0-9a-f]{64}$ ]] || { echo "::error::no SHA-256 of the X server"; exit 1; }
grep -a -q "$sum" "$dir/myxterm.exe" || { echo "::error::myxterm.exe doesn't carry the SHA-256 of the X server beside it"; exit 1; }
echo "myxterm.exe starts the X server beside it: $sum"
