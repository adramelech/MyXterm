#!/usr/bin/env bash
# The Windows Installer package of a release build (docs/release/WINDOWS_INSTALLER.md), with WiX Toolset 3.14 (preinstalled
# on windows-latest; nothing is downloaded). Used by two jobs of .github/workflows/release-build.yml: `build` (the
# unsigned programs, then the install/upgrade/repair tests) and `sign-windows` (the same package again around the
# Authenticode-signed programs; that job holds the signing secrets and runs nothing it built).
#
#   windows-msi.sh <MSI version> <dir with myxterm.exe and myxterm-admin-shell.exe> <repo dir> <out.msi>
#
# The administrator shell (TERM-112, ADR-0015) is required: only the .msi carries it (never the zip or the .msix).
#
# <repo dir> provides LICENSE, NOTICE, THIRD_PARTY_LICENSES.md and packaging/windows/ (myxterm.wxs, the icon, the pictures).
# light runs the ICE validation suites itself; ICE61 (same-version upgrades, on purpose) is the only one suppressed,
# and every other ICE warning fails the build (-wx). Runs in Git Bash.
set -euo pipefail

ver=${1:?usage: windows-msi.sh <MSI version> <bin dir> <repo dir> <out.msi>}
bin=${2:?} repo=${3:?} out=${4:?}
wixbin="$(cygpath -u "${WIX:-C:\\Program Files (x86)\\WiX Toolset v3.14\\}")/bin"
ls -l "$wixbin/candle.exe" "$wixbin/light.exe" > /dev/null
test -f "$bin/myxterm.exe" || { echo "::error::no myxterm.exe in $bin"; exit 1; }
test -f "$bin/myxterm-admin-shell.exe" || { echo "::error::no myxterm-admin-shell.exe in $bin"; exit 1; }
xserver=no
if [ -f "$bin/myxterm-xserver.exe" ]; then xserver=yes; test -f "$bin/X-SERVER-NOTICES.txt" || { echo "::error::no X-SERVER-NOTICES.txt in $bin"; exit 1; }; fi
unix=no
if [ -f "$bin/myxterm-unix.exe" ]; then
  unix=yes
  for f in myxterm-awk.exe myxterm-less.exe UNIX-TOOLS-NOTICES.txt; do test -f "$bin/$f" || { echo "::error::no $f in $bin"; exit 1; }; done
fi
rdp=no
if [ -f "$bin/myxterm-rdp-engine.exe" ]; then rdp=yes; fi
vnc=no
if [ -f "$bin/myxterm-vnc-engine.exe" ]; then vnc=yes; fi
echo "MSI $ver from $bin (RDP helper: $rdp, VNC helper: $vnc, X server: $xserver, Unix shell: $unix)"
obj=$(mktemp -d "$(cygpath -u "${RUNNER_TEMP:-/tmp}")/wix.XXXXXX")
"$wixbin/candle.exe" -nologo -wx -arch x64 -dVersion="$ver" -dRdpEngine="$rdp" -dVncEngine="$vnc" -dXServer="$xserver" -dUnixTools="$unix" -dBinDir="$(cygpath -w "$bin")" \
  -dRepoDir="$(cygpath -w "$repo")" -out "$(cygpath -w "$obj/myxterm.wixobj")" "$(cygpath -w "$repo/packaging/windows/myxterm.wxs")"
"$wixbin/light.exe" -nologo -wx -ext WixUIExtension -ext WixUtilExtension -sice:ICE61 -spdb -out "$(cygpath -w "$out")" "$(cygpath -w "$obj/myxterm.wixobj")"
rm -rf "$obj"
ls -l "$out"
