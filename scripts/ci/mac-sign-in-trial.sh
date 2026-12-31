#!/bin/bash
# Signs in to this Mac's own Screen Sharing with an account made here: `mac_sign_in` (crates/rfb) prints the exchange, then
# the real engine shows a few seconds of the screen. It makes accounts, opens port 5900 and prints a password: for a
# throw-away computer only.
#
# mac-sign-in-trial.sh <folder of the built programs>
set -uo pipefail
if [ "${GITHUB_ACTIONS:-}" != true ] || [ "${RUNNER_ENVIRONMENT:-}" != github-hosted ]; then
  echo "for a throw-away runner of GitHub only"
  exit 1
fi
bin=$1
word=$(openssl rand -hex 10)
at=127.0.0.1:5900
good=0
bad=0
pictures=0

try() { # what, user, password, expected exit code
  echo "--- $1"
  MAC_USER=$2 MAC_PASSWORD=$3 "$bin/examples/mac_sign_in" "$at"
  local code=$?
  if [ "$code" = "$4" ]; then echo "ok    $1"; else echo "WRONG $1: exit $code, not $4"; bad=$((bad + 1)); fi
  if [ "$code" = 0 ] && [ "$4" = 0 ]; then good=$((good + 1)); fi
  sleep 2
}

# The whole engine, against the account made here. A picture is reported, not demanded: on
# 2026-12-31 none came. The Mac ended the second connection half a second after the sign-in, before the engine had sent its
# first message; why isn't known (perhaps no permission to record the screen).
engine() {
  echo "--- the engine"
  local out="$RUNNER_TEMP/engine.txt"
  VNC_SNAPSHOT_USER=mxadmin MYXTERM_VNC_TEST_PASSWORD=$word \
    "$bin/examples/vnc_snapshot" "$bin/myxterm-vnc-engine" 127.0.0.1 5900 "$RUNNER_TEMP" 10 | tee "$out"
  if grep -q "update 1:" "$out"; then pictures=$((pictures + 1)); else echo "NO PICTURE came"; fi
}

open_port() { for _ in $(seq 20); do nc -z 127.0.0.1 5900 && return 0; sleep 1; done; return 1; }

sw_vers
echo "at the screen: $(stat -f %Su /dev/console)"
sudo sysadminctl -addUser mxadmin -fullName "Trial admin" -password "$word" -admin 2>&1 | grep -iE "error|creat" || true
sudo sysadminctl -addUser mxplain -fullName "Trial plain" -password "$word" 2>&1 | grep -iE "error|creat" || true
dscl . -authonly mxadmin "$word" && echo "the accounts work"

echo "=== Screen Sharing"
sudo dseditgroup -o create -q com.apple.access_screensharing 2>/dev/null || true
for u in mxadmin mxplain; do sudo dseditgroup -o edit -a "$u" -t user com.apple.access_screensharing; done
sudo launchctl enable system/com.apple.screensharing
sudo launchctl bootstrap system /System/Library/LaunchDaemons/com.apple.screensharing.plist 2>&1 || true
if open_port; then
  try "an administrator" mxadmin "$word" 0
  try "an ordinary account" mxplain "$word" 0
  try "a wrong password" mxadmin "${word}x" 2
  try "the right one after it" mxadmin "$word" 0
  engine
else
  echo "nothing listens on 5900"
fi

echo "=== Remote Management"
kick=/System/Library/CoreServices/RemoteManagement/ARDAgent.app/Contents/Resources/kickstart
sudo "$kick" -activate -configure -allowAccessFor -specifiedUsers 2>&1 | tail -3
sudo "$kick" -configure -access -on -users mxadmin,mxplain -privs -all -restart -agent 2>&1 | tail -3
sleep 3
if open_port; then
  try "an administrator, Remote Management" mxadmin "$word" 0
  try "an ordinary account, Remote Management" mxplain "$word" 0
  engine
else
  echo "nothing listens on 5900"
fi

echo "=== what the Mac wrote"
sudo log show --last 5m --style compact --predicate 'process == "screensharingd"' 2>/dev/null | tail -80
echo "$good let in, $bad wrong, $pictures of 2 with a picture"
[ "$good" -gt 0 ] && [ "$bad" -eq 0 ]
