#!/usr/bin/env bash
# PROTO-004 step 7 (ADR-0014 delivery order): the VNC engine against real VNC servers on this runner, directly and
# through a real `ssh -W` tunnel, driven by the interop harness (crates/vnc/examples/vnc_snapshot.rs), which runs
# the same Session/Sequence checks and the same ssh runner and relay as the tab. Linux CI runner only.
#
#   scripts/ci/vnc-interop.sh <engine> <harness> <work-dir>
#
# Servers, all on loopback: TigerVNC Xvnc with None, VncAuth, X509Vnc (a self-signed certificate made here) and
# TLSVnc only (anonymous TLS, which MyXterm never uses); x11vnc with -rfbauth on an Xvfb display; an OpenSSH sshd on
# a high port with a host key, a user key and a known_hosts entry made here. The VNC password is random, made here,
# masked in the log and passed to the harness only in its environment. Every case checks the harness's last line
# (OUTCOME=<word>) and its exit status; failures are collected and the script fails at the end. Results go to the
# job summary; <work-dir>/cases (logs and PNGs) and <work-dir>/logs (server logs) are the artifact. Secrets stay in
# <work-dir>/secret, which is never uploaded.
set -euo pipefail

engine=$(realpath "$1")
harness=$(realpath "$2")
work=$3
secs=3
mkdir -p "$work/cases" "$work/logs" "$work/secret"
chmod 700 "$work/secret"
secret="$work/secret"
logs="$work/logs"
summary="$work/summary.md"
failures=0
pids=()

cleanup() {
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
  [ -f "$secret/sshd.pid" ] && kill "$(cat "$secret/sshd.pid")" 2>/dev/null || true
  pkill -f "x11vnc -display :20" 2>/dev/null || true
}
trap cleanup EXIT

wait_port() {
  for _ in $(seq 1 100); do
    [[ "$(ss -ltn)" == *"127.0.0.1:$1 "* ]] && return 0
    sleep 0.1
  done
  echo "nothing listens on 127.0.0.1:$1" >&2
  return 1
}

# --- secrets made here -----------------------------------------------------------------------------------------
# VNC passwords count 8 bytes: 8 hex characters. The wrong one starts with `x`, never a hex digit, so it differs.
pw=$(openssl rand -hex 4)
echo "::add-mask::$pw"
wrong="x${pw:1}"
echo "::add-mask::$wrong"
for tool in Xvnc x11vnc Xvfb xterm ssh ssh-keygen ss openssl /usr/sbin/sshd; do
  command -v "$tool" > /dev/null || { echo "::error::$tool is not installed" >&2; exit 1; }
done
vncpasswd=$(command -v tigervncpasswd || command -v vncpasswd) ||
  { echo "::error::neither tigervncpasswd nor vncpasswd is installed (package tigervnc-tools)" >&2; exit 1; }
printf '%s\n' "$pw" | "$vncpasswd" -f > "$secret/vncpasswd"
chmod 600 "$secret/vncpasswd"
test -s "$secret/vncpasswd"

# Self-signed server certificate for X509Vnc (the name the harness checks is the host argument, 127.0.0.1).
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=127.0.0.1" \
  -addext "subjectAltName=IP:127.0.0.1" -keyout "$secret/vnc-key.pem" -out "$secret/vnc-cert.pem" 2>/dev/null
chmod 600 "$secret/vnc-key.pem"
cert_sha=$(openssl x509 -in "$secret/vnc-cert.pem" -noout -fingerprint -sha256 | cut -d= -f2)
echo "X509Vnc certificate SHA-256 $cert_sha"

# --- VNC servers -----------------------------------------------------------------------------------------------
# One Xvnc per security setting: display :1N listens on 591N.
xvnc() {
  local display=$1 port=$2
  shift 2
  Xvnc ":$display" -rfbport "$port" -localhost -nolisten tcp -geometry 800x600 -depth 24 \
    -desktop "myxterm-ci-$display" "$@" > "$logs/xvnc-$display.log" 2>&1 &
  pids+=($!)
  wait_port "$port"
}
xvnc 11 5911 -SecurityTypes None
xvnc 12 5912 -SecurityTypes VncAuth -PasswordFile "$secret/vncpasswd"
xvnc 13 5913 -SecurityTypes X509Vnc -X509Cert "$secret/vnc-cert.pem" -X509Key "$secret/vnc-key.pem" \
  -PasswordFile "$secret/vncpasswd"
xvnc 14 5914 -SecurityTypes TLSVnc -PasswordFile "$secret/vncpasswd"
Xvnc -version 2>&1 | head -2 || true

Xvfb :20 -screen 0 800x600x24 -nolisten tcp > "$logs/xvfb-20.log" 2>&1 &
pids+=($!)
for _ in $(seq 1 50); do [ -S /tmp/.X11-unix/X20 ] && break; sleep 0.1; done
x11vnc -display :20 -rfbport 5920 -localhost -rfbauth "$secret/vncpasswd" -forever -shared -bg \
  -o "$logs/x11vnc.log" > /dev/null 2>&1
wait_port 5920

# --- sshd for the tunnel: high loopback port, key only, its own host key -----------------------------------------
ssh-keygen -q -t ed25519 -N '' -f "$secret/ssh-host"
ssh-keygen -q -t ed25519 -N '' -f "$secret/ssh-client"
cp "$secret/ssh-client.pub" "$secret/authorized_keys"
chmod 600 "$secret/authorized_keys"
cat > "$secret/sshd_config" <<CFG
Port 22022
ListenAddress 127.0.0.1
HostKey $secret/ssh-host
AuthorizedKeysFile $secret/authorized_keys
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
StrictModes no
AllowTcpForwarding yes
PidFile $secret/sshd.pid
CFG
sudo mkdir -p /run/sshd
/usr/sbin/sshd -t -f "$secret/sshd_config"
/usr/sbin/sshd -f "$secret/sshd_config" -E "$logs/sshd.log"
wait_port 22022
echo "[127.0.0.1]:22022 $(cut -d' ' -f1,2 "$secret/ssh-host.pub")" > "$secret/known_hosts"
: > "$secret/known_hosts.empty"
via="$(whoami)@127.0.0.1:22022"

# --- cases -----------------------------------------------------------------------------------------------------
{
  echo "| case | route | server | expected | got | exit | time |"
  echo "|---|---|---|---|---|---|---|"
} > "$summary"

# expect <case> <route> <server label> <outcome> <host> <port> [NAME=value ...]
# Runs the harness with the assignments in its environment only (never on a command line) and checks its last line
# and exit status: 0 exactly for `connected`, which must also have written vnc_last.png.
expect() {
  local name=$1 route=$2 label=$3 want=$4 host=$5 port=$6
  shift 6
  local dir="$work/cases/$name" rc=0 start=$SECONDS
  mkdir -p "$dir"
  (
    for kv in "$@"; do export "${kv?}"; done
    exec "$harness" "$engine" "$host" "$port" "$dir" "$secs"
  ) > "$dir/log.txt" 2>&1 || rc=$?
  local took=$((SECONDS - start))
  echo "::group::$name: expect $want (exit $rc, ${took} s)"
  cat "$dir/log.txt"
  echo "::endgroup::"
  local got
  got=$(tail -n 1 "$dir/log.txt")
  got=${got#OUTCOME=}
  local ok=1
  [ "$got" = "$want" ] || ok=0
  if [ "$want" = connected ]; then
    [ "$rc" -eq 0 ] && [ -s "$dir/vnc_last.png" ] || ok=0
  else
    [ "$rc" -ne 0 ] || ok=0
  fi
  if [ "$ok" = 1 ]; then
    echo "| $name | $route | $label | \`$want\` | \`$got\` | $rc | ${took} s |" >> "$summary"
  else
    echo "::error::$name: expected OUTCOME=$want, got '$got' (exit $rc)"
    echo "| $name | $route | $label | \`$want\` | **\`$got\`** | $rc | ${took} s |" >> "$summary"
    failures=$((failures + 1))
  fi
  last_log="$dir/log.txt"
  last_took=$took
}

# check <case> <description> <command...>: an extra assertion on the case just run.
check() {
  local name=$1 what=$2
  shift 2
  if "$@"; then
    echo "| $name | | | $what | yes | | |" >> "$summary"
  else
    echo "::error::$name: $what"
    echo "| $name | | | $what | **no** | | |" >> "$summary"
    failures=$((failures + 1))
  fi
}

PW="MYXTERM_VNC_TEST_PASSWORD=$pw"

# Direct.
expect none direct "Xvnc None" connected 127.0.0.1 5911
expect vncauth direct "Xvnc VncAuth" connected 127.0.0.1 5912 "$PW"
expect vncauth-wrong direct "Xvnc VncAuth" auth-failed 127.0.0.1 5912 "MYXTERM_VNC_TEST_PASSWORD=$wrong"
expect vncauth-no-password direct "Xvnc VncAuth" password-needed 127.0.0.1 5912
expect x509-untrusted direct "Xvnc X509Vnc" cert-untrusted 127.0.0.1 5913 "$PW"
check x509-untrusted "the shown SHA-256 is the server certificate's" grep -qF "SHA-256 $cert_sha" "$last_log"
expect x509-trusted direct "Xvnc X509Vnc" connected 127.0.0.1 5913 "$PW" VNC_SNAPSHOT_TRUST=1
check x509-trusted "TLS verified with the pinned certificate" grep -qF "TLS verified, SHA-256 $cert_sha" "$last_log"
expect x509-require-tls direct "Xvnc X509Vnc" connected 127.0.0.1 5913 "$PW" VNC_SNAPSHOT_TRUST=1 \
  VNC_SNAPSHOT_ALLOWED=tls
expect require-tls-vs-none direct "Xvnc None" refused-no-allowed-type 127.0.0.1 5911 VNC_SNAPSHOT_ALLOWED=tls
# Refused before anything is sent: nothing went up but the 12-byte RFB version line.
check require-tls-vs-none "nothing sent after the version line" grep -qE "BYTES_UP=12(,|$)" "$last_log"
expect tlsvnc-only direct "Xvnc TLSVnc" refused-vencrypt-no-x509 127.0.0.1 5914 "$PW"
check tlsvnc-only "no password was asked for" bash -c '! grep -q "asks for a password" "$1"' _ "$last_log"
expect x11vnc direct "x11vnc -rfbauth" connected 127.0.0.1 5920 "$PW"

# Typing: an xterm on the None display, under the pointer the harness moves (no window manager: focus follows the
# pointer), writes the first line it reads to a file.
typed="$work/cases/typed.txt"
text="vnc$(openssl rand -hex 6)"
DISPLAY=:11 xterm -geometry 60x10+0+0 -T myxterm-type-target -e sh -c 'head -n 1 > "$1"' sh "$typed" \
  > "$logs/xterm.log" 2>&1 &
pids+=($!)
for _ in $(seq 1 50); do
  DISPLAY=:11 xwininfo -name myxterm-type-target > /dev/null 2>&1 && break
  sleep 0.1
done
secs=5 expect type none-typing "Xvnc None + xterm" connected 127.0.0.1 5911 "VNC_SNAPSHOT_TYPE=$text" \
  VNC_SNAPSHOT_POINT=100,60
for _ in $(seq 1 50); do [ -s "$typed" ] && break; sleep 0.1; done
check type "the xterm read exactly the typed line" bash -c '[ "$(cat "$1" 2>/dev/null)" = "$2" ]' _ "$typed" "$text"

# Through ssh -W (the tab's runner and relay; the target is the VNC server as the SSH server sees it).
T=("VNC_SNAPSHOT_VIA=$via" "VNC_SNAPSHOT_VIA_IDENTITY=$secret/ssh-client" \
  "VNC_SNAPSHOT_VIA_KNOWN_HOSTS=$secret/known_hosts")
expect tunnel-none ssh "Xvnc None" connected 127.0.0.1 5911 "${T[@]}"
expect tunnel-vncauth ssh "Xvnc VncAuth" connected 127.0.0.1 5912 "${T[@]}" "$PW"
expect tunnel-x509-trusted ssh "Xvnc X509Vnc" connected 127.0.0.1 5913 "${T[@]}" "$PW" VNC_SNAPSHOT_TRUST=1
# Nothing listens on 5999: "The tunnel reached no VNC server", well before the 30 s first-byte timer.
expect tunnel-no-server ssh "(nothing on 5999)" tunnel-no-server 127.0.0.1 5999 "${T[@]}"
check tunnel-no-server "the card is \"The tunnel reached no VNC server\"" grep -qF "The tunnel reached no VNC server" \
  "$last_log"
check tunnel-no-server "decided within the 30 s timer (${last_took} s)" test "$last_took" -lt 30
expect tunnel-unknown-host-key ssh "Xvnc None" tunnel-host-key-unknown 127.0.0.1 5911 "VNC_SNAPSHOT_VIA=$via" \
  "VNC_SNAPSHOT_VIA_IDENTITY=$secret/ssh-client" "VNC_SNAPSHOT_VIA_KNOWN_HOSTS=$secret/known_hosts.empty"

{
  echo "## VNC interop (TigerVNC $(Xvnc -version 2>&1 | grep -oE 'TigerVNC [^ ]+ [0-9.]+' | head -1 || true), x11vnc, OpenSSH)"
  echo
  cat "$summary"
} >> "${GITHUB_STEP_SUMMARY:-/dev/null}"
cat "$summary"

if [ "$failures" -gt 0 ]; then
  echo "$failures check(s) failed"
  exit 1
fi
echo "all VNC interop checks passed"
