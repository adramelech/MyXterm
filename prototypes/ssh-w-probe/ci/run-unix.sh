#!/usr/bin/env bash
# Linux / macOS: a throw-away sshd as the runner user (no root) on 127.0.0.1:2222-2224, then the probe.
# Usage: ci/run-unix.sh <probe binary> <os label> <output dir>
set -euo pipefail
PROBE="$1"; LABEL="$2"; OUT="$3"
W="$RUNNER_TEMP/sshw"
rm -rf "$W"; mkdir -p "$W" "$OUT"; chmod 700 "$W"

if [ ! -x /usr/sbin/sshd ]; then
  echo "no /usr/sbin/sshd: installing openssh-server"
  sudo apt-get update -qq && sudo apt-get install -y -qq --no-install-recommends openssh-server
fi

"$PROBE" setup "$W" unix
cat "$W/sshd_config"
/usr/sbin/sshd -t -f "$W/sshd_config"
/usr/sbin/sshd -D -f "$W/sshd_config" -E "$W/sshd.log" &
SSHD_PID=$!
trap 'kill "$SSHD_PID" 2>/dev/null || true; cp "$W/sshd.log" "$OUT/sshd.log" 2>/dev/null || true' EXIT

status=0
PROBE_SSH=/usr/bin/ssh PROBE_SSHD=/usr/sbin/sshd PROBE_WORK="$W" PROBE_OS_LABEL="$LABEL" \
  PROBE_HOSTKEY_PUB_FILE="$W/host_key.pub" PROBE_REPORT="$OUT/report-$LABEL.md" \
  "$PROBE" run > "$OUT/stdout.txt" 2>&1 || status=$?
cat "$OUT/stdout.txt"
exit "$status"
