#!/usr/bin/env bash
# Installs a MyXterm Linux package inside a fresh distribution container the way a user would, checks it, and removes
# it again. Run as root in the container by .github/workflows/package-install.yml:
#
#   install-test.sh deb <new.deb> [<old.deb>]        apt-get install; with an old package: upgrade from it
#   install-test.sh rpm <new.rpm> [<old.rpm>]        dnf install; with an old package: upgrade from it
#   install-test.sh appimage-fuse <new.AppImage>     runs mounted through FUSE (the container was given /dev/fuse)
#   install-test.sh appimage-nofuse <new.AppImage>   no FUSE at all: --appimage-extract-and-run
#
# Checks: the package manager resolves every dependency from the distribution's own repositories; `myxterm --version`
# is the package's version; `--paths` says installed mode; `--self-check` passes (starts itself and the RDP helper,
# writes and removes test files in the config and cache folders; no window, so no display is needed); no library is
# unresolved; the desktop file, AppStream file and the generated third-party notices are installed; a settings file
# written before the upgrade and the removal is byte-identical after each; removing the package removes the programs.
# A window is never opened here: a first-window check needs a GPU or lavapipe and is a separate, later test.
set -euo pipefail

kind=${1:?usage: install-test.sh deb|rpm|appimage-fuse|appimage-nofuse <new> [<old>]}
new=${2:?}
old=${3:-}
here=$(cd "$(dirname "$0")" && pwd)
export HOME=${HOME:-/root}
say() { echo; echo "=== $*"; }
fail() { echo "::error::$*"; exit 1; }

settings=""
settings_sum=""
write_settings() { # after a first start: the config folder comes from the program itself
  local dir
  dir=$("$@" --paths | sed -n 's/^config: //p' | head -n1)
  [ -n "$dir" ] || fail "--paths printed no config folder"
  mkdir -p "$dir"
  settings="$dir/settings.toml"
  printf '# install-test fixture: must survive upgrade and removal\n' > "$settings"
  settings_sum=$(sha256sum "$settings" | cut -d' ' -f1)
  echo "settings fixture: $settings"
}
settings_kept() { # <when>
  [ -f "$settings" ] || fail "$1: $settings is gone"
  [ "$(sha256sum "$settings" | cut -d' ' -f1)" = "$settings_sum" ] || fail "$1: $settings changed"
  echo "settings file kept ($1)"
}
check_program() { # <expected version> <command...>
  local want=$1; shift
  local out
  out=$("$@" --version)
  echo "--version: $out"
  grep -qF -- "$want" <<< "$out" || fail "--version does not say $want"
  out=$("$@" --paths)
  echo "$out"
  grep -qx 'mode: installed' <<< "$out" || fail "--paths does not say installed mode"
  "$@" --self-check || fail "--self-check failed"
}
check_installed_files() {
  for f in /usr/bin/myxterm /usr/bin/myxterm-rdp-engine /usr/bin/myxterm-vnc-engine; do
    test -x "$f" || fail "$f is missing"
    if ldd "$f" | grep "not found"; then fail "$f has unresolved libraries"; fi
  done
  test -f /usr/share/applications/org.myxterm.MyXterm.desktop || fail "no desktop file"
  test -f /usr/share/metainfo/org.myxterm.MyXterm.metainfo.xml || fail "no AppStream file"
  test -f /usr/share/polkit-1/actions/org.myxterm.unlock.policy || fail "no polkit action (Lock MyXterm)"
  test -f /usr/share/doc/myxterm/NOTICE || fail "no NOTICE"
  "$here/check-notices.sh" /usr/share/doc/myxterm/THIRD_PARTY_LICENSES.md
}
check_removed() {
  hash -r   # forget the remembered /usr/bin/myxterm
  if command -v myxterm > /dev/null 2>&1; then fail "myxterm is still on PATH after removal"; fi
  for f in /usr/bin/myxterm /usr/bin/myxterm-rdp-engine /usr/bin/myxterm-vnc-engine /usr/share/applications/org.myxterm.MyXterm.desktop /usr/share/polkit-1/actions/org.myxterm.unlock.policy /usr/share/doc/myxterm/THIRD_PARTY_LICENSES.md; do
    if [ -e "$f" ]; then fail "$f is left after removal"; fi
  done
  settings_kept "after removal"
}

. /etc/os-release 2> /dev/null || true
say "${PRETTY_NAME:-unknown distribution}: $kind $(basename "$new")${old:+ (upgrade from $(basename "$old"))}"

case "$kind" in
  deb)
    export DEBIAN_FRONTEND=noninteractive
    # Ubuntu's container images tell dpkg to leave out /usr/share/doc; a normal system installs it, and the licence
    # files live there. Install the way a normal system does.
    rm -f /etc/dpkg/dpkg.cfg.d/excludes
    apt-get update -qq
    # Recommended packages (a Vulkan driver) are left out: nothing here opens a window, and Mesa is large.
    inst() { apt-get install -y -qq --no-install-recommends --allow-downgrades "$1" > /dev/null; }
    new_ver=$(dpkg-deb -f "$new" Version)
    want=${new_ver//\~/-}
    if [ -n "$old" ]; then
      old_ver=$(dpkg-deb -f "$old" Version)
      say "install the previous package ($old_ver)"
      inst "$old"
      myxterm --version
      write_settings myxterm
      if dpkg --compare-versions "$new_ver" gt "$old_ver"; then
        say "upgrade to $new_ver"
      else
        say "replace with $new_ver"
        echo "::notice::deb: $new_ver does not sort above $old_ver (development builds are named after commits), so apt treats this step as a downgrade; a tagged version sorts above every preview"
      fi
      inst "$new"
      [ "$(dpkg-query -W -f '${Version}' myxterm)" = "$new_ver" ] || fail "the installed version is not $new_ver"
      settings_kept "after the upgrade"
    else
      say "install $new_ver"
      inst "$new"
      write_settings myxterm
    fi
    check_program "$want" myxterm
    check_installed_files
    say "remove"
    apt-get remove -y -qq myxterm > /dev/null
    check_removed
    ;;
  rpm)
    # Container images install packages without documentation (tsflags=nodocs); a normal system installs it, and the
    # licence files are documentation. Install the way a normal system does.
    dnf() { command dnf --setopt=tsflags= "$@"; }
    new_ver=$(rpm -qp --qf '%{VERSION}' "$new")
    want=${new_ver//\~/-}
    if [ -n "$old" ]; then
      old_ver=$(rpm -qp --qf '%{VERSION}' "$old")
      say "install the previous package ($old_ver)"
      dnf -y -q install "$old"
      myxterm --version
      write_settings myxterm
      say "upgrade to $new_ver"
      dnf -y -q install "$new" || true
      if [ "$(rpm -q --qf '%{VERSION}' myxterm)" != "$new_ver" ]; then
        echo "::notice::rpm: $new_ver does not sort above $old_ver (development builds are named after commits), so this step uses rpm --oldpackage; a tagged version sorts above every preview"
        rpm -U --oldpackage --includedocs "$new"
      fi
      [ "$(rpm -q --qf '%{VERSION}' myxterm)" = "$new_ver" ] || fail "the installed version is not $new_ver"
      settings_kept "after the upgrade"
    else
      say "install $new_ver"
      dnf -y -q install "$new"
      write_settings myxterm
    fi
    check_program "$want" myxterm
    check_installed_files
    say "remove"
    dnf -y -q remove myxterm
    check_removed
    ;;
  appimage-fuse | appimage-nofuse)
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    # What a stock Ubuntu desktop already has (the AppImage brings libxkbcommon, libxkbcommon-x11 and libxcb-xkb itself, one matching set: BUG-018).
    pkgs="libxkbcommon0 libxcb1 libx11-xcb1 libfontconfig1 libfreetype6 libwayland-client0 libvulkan1"
    if [ "$kind" = appimage-fuse ]; then pkgs="$pkgs fuse3"; fi
    # shellcheck disable=SC2086
    apt-get install -y -qq --no-install-recommends $pkgs > /dev/null
    app=/tmp/MyXterm.AppImage
    cp "$new" "$app" && chmod +x "$app"
    want=$(basename "$new" | sed -E 's/^MyXterm-(.*)-(x86_64|aarch64)\.AppImage$/\1/')
    if [ "$kind" = appimage-fuse ]; then
      test -e /dev/fuse || fail "this container has no /dev/fuse: the FUSE case cannot be tested here"
      say "mounted through FUSE"
      "$app" --appimage-mount > /tmp/mount.txt &
      mounter=$!
      for _ in $(seq 1 50); do [ -s /tmp/mount.txt ] && break; sleep 0.2; done
      mnt=$(head -n1 /tmp/mount.txt)
      [ -n "$mnt" ] && [ -x "$mnt/AppRun" ] || fail "the AppImage did not mount through FUSE"
      echo "mounted at $mnt"
      "$here/check-notices.sh" "$mnt/usr/share/doc/myxterm/THIRD_PARTY_LICENSES.md"
      kill "$mounter"; wait "$mounter" 2> /dev/null || true
      unset APPIMAGE_EXTRACT_AND_RUN
      run=("$app")
    else
      if [ -e /dev/fuse ]; then fail "this container has /dev/fuse: the no-FUSE case cannot be tested here"; fi
      say "no FUSE: a plain start must fail with the runtime's hint, --appimage-extract-and-run must work"
      if "$app" --version; then fail "the AppImage started without FUSE and without extracting: unexpected"; fi
      run=("$app" --appimage-extract-and-run)
      (cd /tmp && "$app" --appimage-extract usr/share/doc/myxterm/THIRD_PARTY_LICENSES.md > /dev/null)
      "$here/check-notices.sh" /tmp/squashfs-root/usr/share/doc/myxterm/THIRD_PARTY_LICENSES.md
    fi
    write_settings "${run[@]}"
    check_program "$want" "${run[@]}"
    settings_kept "after running the AppImage"
    ;;
  *) fail "unknown kind $kind" ;;
esac
say "passed: $kind on ${PRETTY_NAME:-unknown distribution}"
