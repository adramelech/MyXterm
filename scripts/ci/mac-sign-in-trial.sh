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
engines=0
stayed=0

try() { # what, user, password, expected exit code
  echo "--- $1"
  MAC_USER=$2 MAC_PASSWORD=$3 "$bin/examples/mac_sign_in" "$at"
  local code=$?
  if [ "$code" = "$4" ]; then echo "ok    $1"; else echo "WRONG $1: exit $code, not $4"; bad=$((bad + 1)); fi
  if [ "$code" = 0 ] && [ "$4" = 0 ]; then good=$((good + 1)); fi
  sleep 2
}

# The whole engine. A picture is reported, not demanded. What the trials showed:
# - 2026-12-31 and 2027-01-02: the Mac ended every connection within seconds, whether we said nothing, asked at once or had the
#   whole screen already, with permission to record the screen and without. So neither our silence nor that permission is it.
# - The one connection its log covers ended with "MenuXPCConnectionDied", then "DisconnectViewersSilently": a program of the
#   Mac's own, in the session it had opened for an account that isn't the one at the screen ("off console 1").
# So the account at the screen and the ordinary VNC password are tried as well: if they stay, it is those sessions.
engine() { # what, user (empty: the VNC password), password
  echo "--- the engine: $1"
  local out="$RUNNER_TEMP/engine.txt"
  if [ -n "$2" ]; then export VNC_SNAPSHOT_USER=$2; else unset VNC_SNAPSHOT_USER; fi
  MYXTERM_VNC_TEST_PASSWORD=$3 \
    "$bin/examples/vnc_snapshot" "$bin/myxterm-vnc-engine" 127.0.0.1 5900 "$RUNNER_TEMP" 20 | tee "$out"
  engines=$((engines + 1))
  if has_picture "$out"; then pictures=$((pictures + 1)); else echo "NO PICTURE came"; fi
  if grep -q "Closed:" "$out"; then echo "THE MAC HUNG UP"; elif grep -q "connected true" "$out"; then stayed=$((stayed + 1)); fi
  mkdir -p "$RUNNER_TEMP/pictures"
  [ -f "$RUNNER_TEMP/vnc_last.ppm" ] && mv "$RUNNER_TEMP/vnc_last.ppm" "$RUNNER_TEMP/pictures/$engines.ppm"
}

# An update with pixels in it. The first one the tool prints is the empty desktop.
has_picture() { grep -qE "update [0-9]+: .* [1-9][0-9]* px," "$1"; }

# What the Mac does after the sign-in: when we say nothing, and when we ask for the screen at once.
after() { # user
  for how in wait ask; do
    echo "--- after the sign-in of $1: $how"
    MAC_AFTER=$how MAC_USER=$1 MAC_PASSWORD=$word "$bin/examples/mac_sign_in" "$at" | grep -v "^sent \|^received \|^entropy "
  done
}

# Lets the Mac's own screen sharing record the screen and send input, as a person would in System Settings. Needs a runner
# without System Integrity Protection, as GitHub's are.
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
  # Before anybody else signs in: after that another account can be at the screen.
  me=$(stat -f %Su /dev/console)
  echo "=== the account at the screen: $me"
  sudo dscl . -passwd "/Users/$me" "$word"
  sudo dseditgroup -o edit -a "$me" -t user com.apple.access_screensharing
  if dscl . -authonly "$me" "$word"; then
    permit
    after "$me"
    engine "the account at the screen" "$me" "$word"
  else
    echo "its password can't be set: not tried"
  fi
  try "an administrator" mxadmin "$word" 0
  try "an ordinary account" mxplain "$word" 0
  try "a wrong password" mxadmin "${word}x" 2
  try "the right one after it" mxadmin "$word" 0
  engine "an administrator" mxadmin "$word"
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
  engine "an administrator" mxadmin "$word"
  after mxadmin
  echo "=== the ordinary VNC password, for comparison"
  sudo "$kick" -configure -clientopts -setvnclegacy -vnclegacy yes -setvncpw -vncpw "${word:0:8}" 2>&1 | tail -1
  engine "the VNC password" "" "${word:0:8}"
else
  echo "nothing listens on 5900"
fi

echo "=== what the Mac wrote"
sudo log show --last 20m --style compact --predicate \
  'process == "screensharingd" OR process == "ScreensharingAgent" OR (process == "tccd" AND eventMessage CONTAINS "screensharing")' \
  2>/dev/null | grep -E \
  "good authentication|off console|set encodings|closing connection|MenuXPC|DisconnectViewers|fatal|login window|Operation not permitted|denied" | tail -200
echo "$good let in, $bad wrong, $pictures of $engines with a picture, $stayed of $engines stayed"
[ "$good" -gt 0 ] && [ "$bad" -eq 0 ]
