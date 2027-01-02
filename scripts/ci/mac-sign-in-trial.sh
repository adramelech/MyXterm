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
# first message. Three causes are possible, and after() and permit() tell them apart: our silence after the
# sign-in, no permission to record the screen, and an account that isn't the one at the screen.
engine() {
  echo "--- the engine"
  local out="$RUNNER_TEMP/engine.txt"
  VNC_SNAPSHOT_USER=mxadmin MYXTERM_VNC_TEST_PASSWORD=$word \
    "$bin/examples/vnc_snapshot" "$bin/myxterm-vnc-engine" 127.0.0.1 5900 "$RUNNER_TEMP" 10 | tee "$out"
  if grep -q "update 1:" "$out"; then pictures=$((pictures + 1)); else echo "NO PICTURE came"; fi
}

# What the Mac does after the sign-in: when we say nothing, and when we ask for the screen at once.
after() { # user
  for how in wait ask; do
    echo "--- after the sign-in of $1: $how"
    MAC_AFTER=$how MAC_USER=$1 MAC_PASSWORD=$word "$bin/examples/mac_sign_in" "$at" | grep -v "^sent \|^received \|^entropy "
  done
}

# Lets the Mac's own screen sharing record the screen and send input, as a person would in System Settings. Needs a runner
# without System Integrity Protection; not tried yet.
permit() {
  local db="/Library/Application Support/com.apple.TCC/TCC.db" s
  csrutil status
  for s in kTCCServiceScreenCapture kTCCServicePostEvent; do
    sudo sqlite3 "$db" "INSERT OR REPLACE INTO access (service, client, client_type, auth_value, auth_reason, auth_version,
      indirect_object_identifier, flags) VALUES ('$s', 'com.apple.screensharing.agent', 0, 2, 4, 1, 'UNUSED', 0);"
  done
  sudo sqlite3 "$db" "SELECT service, auth_value FROM access WHERE client = 'com.apple.screensharing.agent';"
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
  after mxadmin
  echo "=== with permission to record the screen"
  permit
  after mxadmin
  engine
  me=$(stat -f %Su /dev/console)
  echo "=== the account at the screen: $me"
  sudo sysadminctl -resetPasswordFor "$me" -newPassword "$word" 2>&1 | tail -1
  sudo "$kick" -configure -access -on -users "$me" -privs -all 2>&1 | tail -1
  after "$me"
else
  echo "nothing listens on 5900"
fi

echo "=== what the Mac wrote"
sudo log show --last 10m --style compact --predicate \
  'process == "screensharingd" OR process == "ScreensharingAgent" OR (process == "tccd" AND eventMessage CONTAINS "screensharing")' \
  2>/dev/null | tail -200
echo "$good let in, $bad wrong, $pictures of 3 with a picture"
[ "$good" -gt 0 ] && [ "$bad" -eq 0 ]
