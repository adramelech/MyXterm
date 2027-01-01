#!/usr/bin/env bash
# unix-tools-pair.sh <folder with myxterm.exe> [store]: the Unix shell beside it is the one it starts, and awk and less are the
# ones that the shell starts (docs/release/UNIX_TOOLS.md); or none is there and packaging/windows/unix-tools/in-release says so.
# store: the content of the Store package, which needs a yes in in-store too.
set -euo pipefail
dir=${1:?usage: unix-tools-pair.sh <folder> [store]}
switches=$(dirname "$0")/../../packaging/windows/unix-tools
want=$(cat "$switches/in-release")
if [[ "${2:-}" == store && "$want" == yes ]]; then want=$(cat "$switches/in-store"); fi
if [[ "$want" != yes ]]; then
  for f in unix awk less; do
    if [ -e "$dir/myxterm-$f.exe" ]; then echo "::error::myxterm-$f.exe is in $dir, and in-release or in-store says $want"; exit 1; fi
  done
  echo "no Unix shell in $dir"; exit 0
fi
test -s "$dir/UNIX-TOOLS-NOTICES.txt" || { echo "::error::no UNIX-TOOLS-NOTICES.txt in $dir"; exit 1; }
knows() {
  local sum
  sum=$(sha256sum "$dir/$2" | cut -d' ' -f1)
  [[ "$sum" =~ ^[0-9a-f]{64}$ ]] || { echo "::error::no SHA-256 of $2"; exit 1; }
  grep -a -q "$sum" "$dir/$1" || { echo "::error::$1 doesn't carry the SHA-256 of the $2 beside it"; exit 1; }
  echo "$1 starts the $2 beside it: $sum"
}
knows myxterm.exe myxterm-unix.exe
knows myxterm-unix.exe myxterm-awk.exe
knows myxterm-unix.exe myxterm-less.exe
