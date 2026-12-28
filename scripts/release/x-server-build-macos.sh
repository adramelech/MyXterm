#!/usr/bin/env bash
# x-server-build-macos.sh <out> <arch>...: MyXterm's X server for macOS, built in CI into <out>/<arch>, with its sum
# (packaging/macos/x-server/build.sh). Used by release-build.yml and x-server-mac.yml, so both build the same way.
set -euo pipefail
out=${1:?usage: x-server-build-macos.sh <out> <arch>...}; shift
from=$(cd "$(dirname "$0")/../../packaging/macos/x-server" && pwd)
for tool in ninja pkg-config; do
  command -v "$tool" > /dev/null || HOMEBREW_NO_AUTO_UPDATE=1 brew install "${tool/pkg-config/pkgconf}"
done
clang --version | head -n1
for arch in "$@"; do
  W="${RUNNER_TEMP:?}/x-server-$arch" ARCH=$arch JOBS=3 "$from/build.sh" "$out/$arch"
  sum=$(cat "$out/$arch/SUM")
  [[ "$sum" =~ ^[0-9a-f]{64}$ ]] || { echo "::error::no sum of the X server"; exit 1; }
  echo "$arch=$sum" >> "${GITHUB_OUTPUT:-/dev/null}"
  echo "- X server for macOS ($arch): $(stat -f %z "$out/$arch/myxterm-xserver") bytes" >> "${GITHUB_STEP_SUMMARY:-/dev/null}"
done
