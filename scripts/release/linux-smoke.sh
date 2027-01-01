#!/usr/bin/env bash
# Starts one Linux package of MyXterm on a virtual X display and checks that its first window appears and the
# program keeps running (BUG-018 / REG-084: the portable packages crashed in libxkbcommon-x11 before any window).
#
#   linux-smoke.sh tar      <myxterm-linux-{x86_64,aarch64}-….tar.gz>
#   linux-smoke.sh appimage <MyXterm-….AppImage>
#   linux-smoke.sh deb      <myxterm_…_{amd64,arm64}.deb>
#
# Architecture-neutral: run it in a container of the package's own architecture (x86_64 or aarch64 runner).
#
# Meant for a throw-away Debian/Ubuntu container run as root (the release workflow starts it with `docker run`): it
# installs what a desktop has (X server, Mesa software drivers, the libraries the package documents as needed) with
# apt, then runs the program as an unprivileged user with its own HOME. For `tar` and `appimage` it deliberately does
# NOT install libxkbcommon-x11-0 / libxcb-xkb1: a stock Ubuntu desktop has neither, so the package's own copies are
# what gets loaded. `--version` and `--self-check` (run first) are no substitute for the window: they exit before the
# X11 keyboard code runs.
#
# Environment: SMOKE_WAIT (seconds to wait for the window, default 60), SMOKE_HOLD (seconds it must stay up after
# the window appeared, default 5), SMOKE_GDB=1 (after a crash, run once more under gdb and print the backtrace),
# SMOKE_EXTRA_PACKAGES (more apt packages to install first, for trying a package against the system's own keyboard
# libraries; it turns the "stock desktop" check off).
set -euo pipefail

kind=${1:?usage: linux-smoke.sh tar|appimage|deb <file>}
file=$(readlink -f "${2:?usage: linux-smoke.sh tar|appimage|deb <file>}")
wait_s=${SMOKE_WAIT:-60}
hold_s=${SMOKE_HOLD:-5}

[ "$(id -u)" = 0 ] || { echo "linux-smoke: run as root in a throw-away container" >&2; exit 2; }
. /etc/os-release
echo "== $PRETTY_NAME, package kind: $kind, file: $(basename "$file")"

export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
# What a desktop session has before MyXterm is installed. Mesa brings the software Vulkan and GL drivers (no GPU here).
apt-get install -y -qq --no-install-recommends \
  xvfb x11-utils xkb-data mesa-vulkan-drivers libgl1-mesa-dri libegl1 libgl1 \
  libxkbcommon0 libxcb1 libx11-xcb1 libfontconfig1 libfreetype6 libgtk-3-0t64 libwayland-client0 libvulkan1 \
  fonts-dejavu-core ca-certificates > /dev/null
if [ "${SMOKE_GDB:-0}" = 1 ]; then apt-get install -y -qq --no-install-recommends gdb > /dev/null; fi
extra=${SMOKE_EXTRA_PACKAGES:-}
# shellcheck disable=SC2086
if [ -n "$extra" ]; then apt-get install -y -qq --no-install-recommends $extra > /dev/null; fi
stock_desktop() {
  [ -n "$extra" ] && return 0
  if dpkg -s libxkbcommon-x11-0 >/dev/null 2>&1; then
    echo "linux-smoke: libxkbcommon-x11-0 is installed; this is not a stock desktop" >&2; exit 2
  fi
}

id smoke >/dev/null 2>&1 || useradd -m smoke
work=$(mktemp -d /tmp/myxterm-smoke.XXXXXX)
chmod 755 "$work"

case "$kind" in
  tar)
    stock_desktop
    tar -xzf "$file" -C "$work"
    exe=$(echo "$work"/*/myxterm) ;;
  appimage)
    stock_desktop
    # No FUSE in a container: unpack and start AppRun, which is what the runtime does after mounting.
    cp "$file" "$work/app.AppImage" && chmod +x "$work/app.AppImage"
    (cd "$work" && ./app.AppImage --appimage-extract > /dev/null)
    exe="$work/squashfs-root/AppRun" ;;
  deb)
    apt-get install -y -qq --no-install-recommends "$file" > /dev/null
    exe=/usr/bin/myxterm ;;
  *) echo "linux-smoke: unknown kind '$kind'" >&2; exit 2 ;;
esac
chown -R smoke:smoke "$work"
test -x "$exe" || { echo "linux-smoke: $exe is missing or not executable" >&2; exit 1; }

echo "== keyboard libraries on this system"
dpkg-query -W -f '${Package} ${Version}\n' libxkbcommon0 libxkbcommon-x11-0 libxcb-xkb1 xkb-data 2>/dev/null || true
echo "== what the program loads"
real=$(readlink -f "$exe")
ldd "$real" | grep -E 'xkb|xcb|not found' || true
if ldd "$real" | grep -c 'not found' > /dev/null; then echo "linux-smoke: unresolved libraries" >&2; exit 1; fi

export DISPLAY=:99
Xvfb "$DISPLAY" -screen 0 1280x800x24 -nolisten tcp > "$work/xvfb.log" 2>&1 &
xvfb=$!
trap 'kill "$xvfb" 2>/dev/null || true' EXIT
for _ in $(seq 50); do [ -S /tmp/.X11-unix/X99 ] && break; sleep 0.2; done
[ -S /tmp/.X11-unix/X99 ] || { echo "linux-smoke: Xvfb did not start" >&2; cat "$work/xvfb.log" >&2; exit 2; }

# The program as the desktop user would start it: own HOME, X11 only (no Wayland socket), no session bus.
run_as_user() {
  runuser -u smoke -- env -i HOME=/home/smoke USER=smoke PATH=/usr/bin:/bin DISPLAY="$DISPLAY" \
    XDG_RUNTIME_DIR="$work/run" LANG=C.UTF-8 "$@"
}
install -d -o smoke -g smoke -m 700 "$work/run"

echo "== --self-check (no window: paths, helpers, config folders)"
run_as_user "$exe" --self-check || { echo "linux-smoke: FAIL: --self-check" >&2; exit 1; }

log="$work/app.log"
run_as_user "$exe" > "$log" 2>&1 &
app=$!

window=""
for _ in $(seq "$wait_s"); do
  if ! kill -0 "$app" 2>/dev/null; then break; fi
  # Every window of the program names it in its title or class.
  window=$(xwininfo -root -tree 2>/dev/null | grep -i 'myxterm' | head -n1 || true)
  [ -n "$window" ] && break
  sleep 1
done

status=0
if [ -n "$window" ]; then
  echo "== window: $window"
  sleep "$hold_s"
  if kill -0 "$app" 2>/dev/null; then
    echo "== PASS: the window is up and the program still runs after ${hold_s}s"
  else
    wait "$app" && code=0 || code=$?
    echo "linux-smoke: FAIL: the program exited with status $code after showing its window" >&2
    status=1
  fi
elif kill -0 "$app" 2>/dev/null; then
  echo "linux-smoke: FAIL: no MyXterm window after ${wait_s}s (the program is still running)" >&2
  xwininfo -root -tree >&2 || true
  status=1
else
  wait "$app" && code=0 || code=$?
  echo "linux-smoke: FAIL: the program exited with status $code before showing a window$([ "$code" = 139 ] && echo ' (139 = SIGSEGV)')" >&2
  status=1
fi
kill "$app" 2>/dev/null || true
wait "$app" 2>/dev/null || true

echo "== program output (last 40 lines)"
tail -n 40 "$log" || true

if [ "$status" != 0 ] && [ "${SMOKE_GDB:-0}" = 1 ]; then
  echo "== backtrace (second run, under gdb)"
  run_as_user timeout 60 gdb -q -batch -ex run -ex 'bt 25' -ex 'info sharedlibrary xkb' --args "$real" 2>&1 | tail -n 60 || true
fi
exit "$status"
