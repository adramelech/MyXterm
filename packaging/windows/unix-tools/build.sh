#!/bin/bash
# Builds the two programs beside the Unix shell for Windows (TOOL-105, ADR-0023): build.sh <output folder>
#   myxterm-awk.exe   GoAWK (MIT)
#   myxterm-less.exe  less (its own 2-clause licence), without shell commands, editor, log files and lesskey files
#
# Runs as root in the Fedora container that the workflows pin by its digest; it needs the network only for its tools and
# the sources, each checked against its SHA-256 in sources.txt. What the Unix shell starts is decided by the sums of the
# results: they are compiled into myxterm-unix.exe.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
OUT=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
T=x86_64-w64-mingw32ucrt
export LC_ALL=C SOURCE_DATE_EPOCH=1797552000

echo "== tools"
mkdir "$W/tools"
while read -r sum url; do
  curl -fsSL --proto '=https' --retry 4 --retry-all-errors --max-time 600 -o "$W/tools/$(basename "$url")" "$url"
  echo "$sum  $W/tools/$(basename "$url")" | sha256sum --check --quiet
done < <(grep -v '^#' "$HERE/tools.txt")
# What makes the file is pinned by tools.txt (no signature there, so no check of one); the helpers around it are Fedora's of today.
dnf -q -y --setopt=install_weak_deps=False --setopt=tsflags= --setopt=localpkg_gpgcheck=False install "$W"/tools/*.rpm \
  make patch unzip findutils diffutils tar gzip curl perl-interpreter > "$W/dnf.log" 2>&1 || { tail -20 "$W/dnf.log"; exit 1; }
rpm -q ucrt64-gcc ucrt64-binutils ucrt64-crt

echo "== sources"
while read -r sum name url; do
  f=$W/$(basename "$url")
  curl -fsSL --proto '=https' --retry 4 --retry-all-errors --max-time 600 -o "$f" "$url"
  echo "$sum  $f" | sha256sum --check --quiet
  mkdir "$W/$name"
  case $f in
    *.zip) unzip -q "$f" -d "$W/$name.zip" && mv "$W/$name.zip"/github.com/*/*/* "$W/$name/" ;;
    *) tar -xzf "$f" -C "$W/$name" --strip-components 1 --no-same-owner ;;
  esac
done < <(grep -v '^#' "$HERE/sources.txt")
for p in "$HERE"/patches/*.patch; do
  tree=$(sed -n 's/^For: //p' "$p")
  patch -s -p1 --fuzz=0 -d "$W/${tree:?}" -i "$p"
done

echo "== awk"
# No other modules (go.mod names none), no C, no paths of this machine in the program.
(cd "$W/goawk" && env GOROOT="$W/go" GOPATH="$W/gopath" GOCACHE="$W/gocache" GOTOOLCHAIN=local GOFLAGS=-mod=mod GOPROXY=off \
  CGO_ENABLED=0 GOOS=windows GOARCH=amd64 "$W/go/bin/go" build -trimpath -buildvcs=false -ldflags='-s -w -buildid=' \
  -o "$OUT/myxterm-awk.exe" .)

echo "== less"
# SECURE_COMPILE switches the ways to start a program off; without these they aren't even in the file (checked below). Links in
# a text are shown, not opened.
for d in HAVE_POPEN HAVE_SYSTEM OSC8_LINK; do
  sed -i -E "s/^(#define $d +)1\$/\10/" "$W/less/defines.wn"
  grep -qE "^#define $d +0\$" "$W/less/defines.wn" || { echo "::error::defines.wn: $d isn't where it was"; exit 1; }
done
(cd "$W/less" && make -f Makefile.wng SHELL=sh CC=$T-gcc SECURE_COMPILE=1 less.exe \
  XCFLAGS="-std=gnu17 -fstack-protector-strong -D_FORTIFY_SOURCE=2 -ffile-prefix-map=$W=/w" \
  XLDFLAGS="-static -s -Wl,--dynamicbase,--nxcompat,--high-entropy-va,--no-insert-timestamp") > "$W/less.log" 2>&1 \
  || { grep -v -- ' -c -I' "$W/less.log" | tail -30; exit 1; }
cp "$W/less/less.exe" "$OUT/myxterm-less.exe"

echo "== check"
for f in awk less; do
  x=$OUT/myxterm-$f.exe
  head=$($T-objdump -p "$x")
  for flag in DYNAMIC_BASE NX_COMPAT HIGH_ENTROPY_VA; do
    grep -q "$flag" <<<"$head" || { echo "::error::myxterm-$f.exe doesn't say $flag"; exit 1; }
  done
  # Only libraries of Windows itself.
  dlls=$(sed -n 's/.*DLL Name: //p' <<<"$head" | tr 'A-Z' 'a-z' | sort -u)
  if grep -vE '^(kernel32|user32|shell32|advapi32|ws2_32|winmm|bcryptprimitives|api-ms-win-crt-[a-z0-9-]+)\.dll$' <<<"$dlls"; then
    echo "::error::myxterm-$f.exe needs a library that Windows doesn't have"; exit 1
  fi
done
# Without SECURE_COMPILE less could start programs.
if $T-objdump -p "$OUT/myxterm-less.exe" | grep -E '\b(CreateProcess[AW]|_popen|_wpopen|system|_wsystem|ShellExecute[AW])\b'; then
  echo "::error::myxterm-less.exe can start programs"; exit 1
fi
# The same texts are in the app's own list (scripts/release/third_party_notices.py).
cmp "$W/goawk/LICENSE.txt" "$HERE/licenses/GoAWK.txt"
cmp "$W/go/LICENSE" "$HERE/licenses/Go.txt"
cmp "$W/less/LICENSE" "$HERE/licenses/less.txt"
runtime=/usr/share/licenses/ucrt64-crt
{
  echo "myxterm-awk.exe is GoAWK 1.34.0, https://github.com/benhoyt/goawk, with one change (patches/goawk-windows.patch):"
  echo; cat "$W/goawk/LICENSE.txt"
  echo; echo "It contains the Go standard library and runtime:"; echo; cat "$W/go/LICENSE"
  echo; echo "myxterm-less.exe is less 710, https://www.greenwoodsoftware.com/less/, built without the ways to start other programs:"
  echo; cat "$W/less/LICENSE"
  echo; echo "It contains parts of the MinGW-w64 runtime ($(rpm -q ucrt64-crt)),"
  echo "and was built with $(rpm -q ucrt64-gcc) and $(rpm -q ucrt64-binutils). The runtime's licence:"; echo; cat "$runtime"/{COPYING,DISCLAIMER,DISCLAIMER.PD}
} > "$OUT/UNIX-TOOLS-NOTICES.txt"
(cd "$OUT" && sha256sum myxterm-awk.exe myxterm-less.exe | tee SHA256SUMS)
