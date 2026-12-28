#!/usr/bin/env bash
# x-server-hostile-macos.sh <folder>: hostile remote programs and weakened cages against the X server in that folder
# (crates/x-launch/tests/mac_hostile.rs). On a runner of the server's own architecture.
set -euo pipefail
XMAC_SERVER=$(cd "${1:?usage: x-server-hostile-macos.sh <folder>}" && pwd)
export XMAC_SERVER
[ -f "$XMAC_SERVER/myxterm-xserver" ] || { echo "::error::no X server in $XMAC_SERVER"; exit 1; }
log=$(mktemp)
cd "$(dirname "$0")/../.."
cargo test -p myxterm-x-launch --features lab,mac --test mac_hostile --locked -- --ignored --test-threads=1 --nocapture 2>&1 | tee "$log"
# A filter or a feature that matches nothing would pass silently.
grep -Eq 'test result: ok\. (2[2-9]|[3-9][0-9]) passed; 0 failed' "$log" || { echo "::error::fewer hostile tests than there are"; exit 1; }
