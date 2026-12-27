#!/bin/bash
# The pictures for the page in the Mac App Store: 2560x1600 PNG without transparency, drawn by the App Store edition's
# own code and fonts with made-up hosts on documentation addresses. No window opens and nothing of this Mac's user is
# read (the scenes: apps/desktop/src/picture_site_tests.rs).
#
#   scripts/release/mas-screenshots.sh <folder> [scene,scene…]
#
# MYXTERM_PICTURE_THEME=light and MYXTERM_PICTURE_LANG=de work as there. MYXTERM_PICTURE_SIZE=1440x900 gives 2880x1800,
# the other size Apple takes. Set CARGO to run cargo through a wrapper.
set -euo pipefail
[ $# -ge 1 ] || { sed -n '2,10s/^# \{0,1\}//p' "$0"; exit 2; }
mkdir -p "$1"
out=$(cd "$1" && pwd)
scenes=${2:-split-prod,workstation,transfers,monitor,hosts,containers}
size=${MYXTERM_PICTURE_SIZE:-1280x800}
case $size in 1280x800) want="2560 1600 no" ;; 1440x900) want="2880 1800 no" ;; *) echo "Apple takes no $size" >&2; exit 2 ;; esac
cd "$(dirname "$0")/../.."
draw=$(mktemp -d "${TMPDIR:-/tmp}/mas-shots.XXXXXX")
trap 'rm -rf "$draw"' EXIT

MYXTERM_PICTURES=$draw MYXTERM_PICTURE_SIZE=$size MYXTERM_PICTURE_OPAQUE=1 MYXTERM_PICTURE_ONLY=$scenes \
  MYXTERM_PICTURE_THEME=${MYXTERM_PICTURE_THEME:-dark} \
  ${CARGO:-cargo} nextest run --offline -p myxterm-desktop --no-default-features --features mac-app-store \
  --run-ignored only -E 'test(=workspace::picture_tests::site::draw)'

n=0
for s in ${scenes//,/ }; do
  n=$((n + 1))
  f=$draw/$s.png
  [ -f "$f" ] || { echo "no scene is called $s" >&2; exit 1; }
  is=$(sips -g pixelWidth -g pixelHeight -g hasAlpha "$f" | awk '/:/ {printf "%s ", $2}' | tail -1)
  case $is in
    *"$want "*) ;;
    *) echo "$s: $is instead of $want" >&2; exit 1 ;;
  esac
  mv "$f" "$out/$(printf %02d "$n")-$s.png"
done
ls -l "$out"
