#!/bin/bash
# Builds MyXterm's X server for Windows (SSH-018) from X.Org's own sources: build.sh <output folder>
#
# Runs as root in the Fedora container that release-build.yml pins by its digest. Takes the sources of sources.txt (each
# checked against its SHA-256), puts patches/ on them and links everything statically. The result: the program, the notices of
# everything that is in it, and SHA256SUMS. What MyXterm starts is decided by that sum: it is compiled into the app that is
# packaged with it (crates/x-launch). The keymaps are in the app already; here they are compiled again and must be the same.
# KEYMAPS=write puts new ones in their place (after another xkeyboard-config).
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
OUT=$(mkdir -p "$1" && cd "$1" && pwd)
W=${W:-/w}
SYS=$W/build/sys
T=x86_64-w64-mingw32ucrt
JOBS=${JOBS:-$(nproc)}
export SOURCE_DATE_EPOCH=1797552000 LC_ALL=C
mkdir -p "$W"/{src,build,log,tar} "$SYS"

echo "== tools"
dnf -q -y --setopt=install_weak_deps=False --setopt=tsflags= install ucrt64-gcc ucrt64-crt ucrt64-headers \
  ucrt64-winpthreads-static ucrt64-zlib-static gcc meson ninja-build make pkgconf-pkg-config flex bison python3 xz \
  diffutils patch file m4 xkbcomp xorg-x11-util-macros findutils tar curl > "$W/log/dnf.log" 2>&1 \
  || { tail -20 "$W/log/dnf.log"; exit 1; }
rpm -qa --qf '%{NAME} %{VERSION}-%{RELEASE}.%{ARCH} %{SIGPGP:pgpsig}\n' | sort > "$OUT/BUILD-PACKAGES.txt"
grep -E '^(ucrt64-|xkbcomp )' "$OUT/BUILD-PACKAGES.txt" | cut -d' ' -f1,2

echo "== sources"
# x.org's own server is sometimes down for hours, or doesn't answer GitHub's machines: then X.Org's archive at freedesktop.org,
# then another archive's copy. The checksum decides for all of them. A server that didn't answer isn't asked for the next file.
SILENT=" "
get() {   # get <sha256> <file> <address>...
  local sum=$1 f=$2 url host
  shift 2
  for url in "$@"; do
    host=${url#https://}; host=${host%%/*}
    [[ $SILENT != *" $host "* ]] || continue
    if curl -fsSL --proto '=https' --connect-timeout 20 --retry 1 --retry-all-errors --max-time 300 -o "$f.part" "$url"; then
      if echo "$sum  $f.part" | sha256sum --check --quiet; then mv "$f.part" "$f"; return 0; fi
      echo "$url: another file than expected"
    else
      echo "$url: no answer"
      SILENT+="$host "
    fi
  done
  echo "::error::no address has $(basename "$f")"
  return 1
}
while read -r sum url other; do
  f=$W/tar/$(basename "$url")
  [ -f "$f" ] || get "$sum" "$f" "$url" "${url/#https:\/\/www.x.org\/releases\//https://xorg.freedesktop.org/archive/}" "$other" \
    "${other/#https:\/\/mirrors.slackware.com\//https://slackware.uk/}"
  echo "$sum  $f" | sha256sum --check --quiet
  tar -xJf "$f" -C "$W/src" --no-same-owner
done < <(grep -v '^#' "$HERE/sources.txt")
for p in "$HERE"/patches/*.patch; do
  tree=$(sed -n 's/^For: //p' "$p")
  patch -s -p1 --fuzz=0 -d "$W/src/${tree:?}" -i "$p"
done

export PKG_CONFIG_LIBDIR=$SYS/lib/pkgconfig:$SYS/share/pkgconfig:/usr/$T/sys-root/mingw/lib/pkgconfig
export PKG_CONFIG="pkg-config --static" CC_FOR_BUILD=gcc CFLAGS_FOR_BUILD="-O1 -std=gnu17"
export ACLOCAL=true xorg_cv_malloc0_returns_null=yes
# The folder's name must not get into the program: the same sources give the same bytes anywhere.
CF="-O2 -g1 -std=gnu17 -fstack-protector-strong -D_FORTIFY_SOURCE=2 -ffile-prefix-map=$W=/w -I$SYS/include"
export CFLAGS="$CF" CPPFLAGS="-I$SYS/include" LDFLAGS="-L$SYS/lib -static"

ac() {
  local n=$1; shift
  echo "== $n"
  mkdir -p "$W/build/libs/$n"
  (cd "$W/build/libs/$n" && "$W/src/$n/configure" --host=$T --build=x86_64-redhat-linux --prefix="$SYS" \
    --disable-shared --enable-static "$@" && make "-j$JOBS" && make install) > "$W/log/$n.log" 2>&1 \
    || { tail -25 "$W/log/$n.log"; exit 1; }
}
me() {
  local n=$1; shift
  echo "== $n"
  (meson setup --wrap-mode=nodownload "$W/build/libs/$n" "$W/src/$n" --cross-file "$W/build/cross.txt" --prefix "$SYS" --libdir lib \
    --default-library static "$@" && ninja "-j$JOBS" -C "$W/build/libs/$n" install) > "$W/log/$n.log" 2>&1 \
    || { tail -30 "$W/log/$n.log"; exit 1; }
}
cat > "$W/build/cross.txt" <<X
[binaries]
c = '$T-gcc'
cpp = '$T-g++'
ar = '$T-ar'
strip = '$T-strip'
pkg-config = 'pkg-config'
windres = '$T-windres'
[properties]
needs_exe_wrapper = true
pkg_config_libdir = '$PKG_CONFIG_LIBDIR'
[host_machine]
system = 'windows'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'
X

casts="-Wno-error=pointer-to-int-cast -Wno-error=int-to-pointer-cast"
ac xorgproto-2026.1
ac xtrans-1.6.0
ac libXau-1.0.12
ac xcb-proto-1.17.0
ac libpthread-stubs-0.5
CFLAGS="$CF -Wno-error=incompatible-pointer-types" ac libxcb-1.17.0 --disable-build-docs --without-doxygen
CFLAGS="$CF $casts -Wno-error=incompatible-pointer-types" ac libX11-1.8.14 --with-keysymdefdir="$SYS/include/X11" \
  --disable-specs --without-xmlto --without-fop --disable-xf86bigfont --disable-ipv6 \
  ac_cv_type_socklen_t=no ac_cv_func_getaddrinfo=no
me libxkbfile-1.2.0 --buildtype plain
ac font-util-1.4.2
ac libfontenc-1.1.10
CFLAGS="$CF $casts" ac libXfont2-2.0.10 --disable-ipv6 --disable-freetype --disable-fc --without-bzip2 \
  --disable-devel-docs --disable-bdfformat
ac libXfixes-6.0.2
ac xcb-util-0.4.1
ac xcb-util-image-0.4.1
ac xcb-util-wm-0.4.2
me pixman-0.46.4 --buildtype release -Dtests=disabled -Ddemos=disabled -Dopenmp=disabled -Dgtk=disabled -Dlibpng=disabled

echo "== server"
# The same workaround as in X.Org's own build for Windows.
sed -i 's#winsock2#X11/Xwinsock#' "$SYS/include/xcb/xcb_windefs.h"
B=$W/build/server
off=(xorg xephyr xnest xvfb xquartz glx glamor xdmcp xdm-auth-1 ipv6 listen_tcp listen_unix listen_local pciaccess udev
  udev_kms dri1 dri2 dri3 drm xres xv xvmc xf86bigfont mitshm xselinux linux_apm linux_acpi hal systemd_logind
  systemd_notify libunwind dpms vgahw int10 agp dga docs devel-docs)
off=("${off[@]/#/-D}")
off=("${off[@]/%/=false}")
(unset CFLAGS CPPFLAGS LDFLAGS
  meson setup --wrap-mode=nodownload "$B" "$W/src/xorg-server-26.1.0" --cross-file "$W/build/cross.txt" --prefix /xs \
    --buildtype debugoptimized --prefer-static -Dxwin=true -Dxcsecurity=true -Dsha1=CryptoAPI "${off[@]}" \
    -Dc_args="$CF -DFD_SETSIZE=512" \
    -Dc_link_args="-static -static-libgcc -L$SYS/lib -Wl,--no-insert-timestamp -Wl,-Map=$B/server.map" \
    && ninja "-j$JOBS" -C "$B") > "$W/log/server.log" 2>&1 \
  || { grep -E 'rror|undefined' "$W/log/server.log" | head -30; tail -15 "$W/log/server.log"; exit 1; }

echo "== result"
exe=$OUT/myxterm-xserver.exe
$T-strip -o "$exe" "$B/hw/xwin/myxterm-xserver.exe"
bash "$HERE/check-binary.sh" "$B/server.map" "$exe"
python3 -I "$HERE/notices.py" "$W" "$B/server.map" "$B/compile_commands.json" "$OUT/X-SERVER-NOTICES.txt"

echo "== keymaps"
kept=$HERE/../../../crates/x-launch/keymaps
meson setup --wrap-mode=nodownload "$W/build/xkb" "$W/src/xkeyboard-config-2.48" --prefix "$W/build/xkbdata" > "$W/log/xkb.log" 2>&1 \
  && ninja -C "$W/build/xkb" install >> "$W/log/xkb.log" 2>&1 || { tail -20 "$W/log/xkb.log"; exit 1; }
# "xfree86", not "evdev": XWin numbers the keys the old way (hw/xwin/winkeynames.h). With evdev's numbers the letters are right,
# but the arrows, Home to Delete, the right Ctrl and Alt and the keypad's Enter are other keys.
for l in us gb de fr; do
  echo "xkb_keymap { xkb_keycodes { include \"xfree86+aliases(qwerty)\" }; xkb_types { include \"complete\" };
    xkb_compatibility { include \"complete\" }; xkb_symbols { include \"pc+$l\" }; };" \
    | xkbcomp -w0 "-I$W/build/xkbdata/share/X11/xkb" -xkm - "$W/build/$l.xkm"
  if [ "${KEYMAPS:-}" = write ]; then cp "$W/build/$l.xkm" "$kept/"; fi
  cmp "$W/build/$l.xkm" "$kept/$l.xkm" || { echo "$l.xkm in crates/x-launch isn't what the sources give"; exit 1; }
done
cd "$OUT"
sha256sum myxterm-xserver.exe X-SERVER-NOTICES.txt | tee SHA256SUMS
