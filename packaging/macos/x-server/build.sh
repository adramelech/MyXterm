#!/bin/bash
# Builds MyXterm's X server without a screen for macOS (SSH-018, experimental) from X.Org's own sources: build.sh <output folder>
#
# Runs as an ordinary user with Apple's command line tools, ninja and pkg-config. The sources and most patches are those of the
# Windows server (../../windows/x-server); patches/ here has the ones only this server needs. Two libraries that X.Org builds
# with Meson only (pixman, libxkbfile) and the server itself are built from X.Org's own lists of source files; ninja.py stops
# when the server's list differs from the reviewed files.txt. W=<work folder>, ARCH=arm64|x86_64.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
WIN=$(cd "$HERE/../../windows/x-server" && pwd)
OUT=$(mkdir -p "$1" && cd "$1" && pwd)
W=${W:?a work folder}
ARCH=${ARCH:-arm64}
JOBS=${JOBS:-2}
SYS=$W/build/sys
export MACOSX_DEPLOYMENT_TARGET=11.0 LC_ALL=C SOURCE_DATE_EPOCH=1797552000 ZERO_AR_DATE=1
mkdir -p "$W"/{src,log,tar} "$SYS"/{lib/pkgconfig,include/pixman-1} "$W/build/libs"

echo "== sources"
grep -v '^#' "$WIN/sources.txt" | while read -r sum url other; do
  f=$W/tar/$(basename "$url")
  [ -f "$f" ] || curl -fsSL --proto '=https' --connect-timeout 20 --max-time 300 -o "$f" "$url" \
    || curl -fsSL --proto '=https' --connect-timeout 20 --max-time 300 -o "$f" "$other"
  echo "$sum  $f" | shasum -a 256 --check --quiet
  tar -xJf "$f" -C "$W/src" --no-same-owner
done
S=$W/src/xorg-server-26.1.0
for p in "$WIN"/patches/{09,10,11,15,17,22}-*.patch "$HERE"/patches/*.patch; do
  tree=$(sed -n 's/^For: //p' "$p")
  patch -s -p1 --fuzz=0 -d "$W/src/${tree:?}" -i "$p"
done

PC=$(command -v pkg-config)
export PATH=/usr/bin:/bin:/usr/sbin:/sbin:$(dirname "$(command -v ninja)") ACLOCAL=true
export PKG_CONFIG="$PC --static" PKG_CONFIG_LIBDIR=$SYS/lib/pkgconfig:$SYS/share/pkgconfig
CF="-arch $ARCH -O2 -g1 -std=gnu17 -fstack-protector-strong -D_FORTIFY_SOURCE=2 -ffile-prefix-map=$W=/w"
export CFLAGS="$CF" CPPFLAGS="-I$SYS/include" LDFLAGS="-arch $ARCH -L$SYS/lib"
printf 'Name: zlib\nDescription: from macOS\nVersion: 1.2.12\nLibs: -lz\nCflags:\n' > "$SYS/lib/pkgconfig/zlib.pc"
ac() {
  local n=$1; shift
  echo "== $n"
  mkdir -p "$W/build/libs/$n"
  (cd "$W/build/libs/$n" && "$W/src/$n/configure" --host=$([ "$ARCH" = arm64 ] && echo aarch64 || echo x86_64)-apple-darwin \
    --prefix="$SYS" --disable-shared --enable-static "$@" && make "-j$JOBS" && make install) > "$W/log/$n.log" 2>&1 \
    || { tail -25 "$W/log/$n.log"; exit 1; }
}
ac xorgproto-2026.1
ac xtrans-1.6.0
ac libXau-1.0.12
ac xcb-proto-1.17.0
ac libpthread-stubs-0.5
ac libxcb-1.17.0 --disable-build-docs --without-doxygen
ac libX11-1.8.14 --with-keysymdefdir="$SYS/include/X11" --disable-specs --without-xmlto --without-fop --disable-xf86bigfont --disable-ipv6
ac font-util-1.4.2
ac libfontenc-1.1.10
ac libXfont2-2.0.10 --disable-ipv6 --disable-freetype --disable-fc --without-bzip2 --disable-devel-docs --disable-bdfformat

echo "== pixman"
P=$W/src/pixman-0.46.4/pixman; O=$W/build/libs/pixman; mkdir -p "$O"
sed -e 's/@PIXMAN_VERSION_MAJOR@/0/;s/@PIXMAN_VERSION_MINOR@/46/;s/@PIXMAN_VERSION_MICRO@/4/' "$P/pixman-version.h.in" > "$O/pixman-version.h"
own=(HAVE_GCC_VECTOR_EXTENSIONS)
more=()
if [ "$ARCH" = arm64 ]; then
  own+=(USE_ARM_A64_NEON USE_GCC_INLINE_ASM ASM_LEADING_UNDERSCORE)
  more=(pixman-arm-neon.c pixman-arma64-neon-asm.S pixman-arma64-neon-asm-bilinear.S)
else
  own+=(USE_SSE2)
  more=(pixman-sse2.c)
fi
{
  for d in "${own[@]}" HAVE_PTHREADS HAVE_MMAP HAVE_MPROTECT HAVE_GETPAGESIZE HAVE_GETTIMEOFDAY HAVE_POSIX_MEMALIGN HAVE_SIGACTION \
    HAVE_SYS_MMAN_H HAVE_UNISTD_H HAVE_FENV_H TOOLCHAIN_SUPPORTS_ATTRIBUTE_CONSTRUCTOR TOOLCHAIN_SUPPORTS_ATTRIBUTE_DESTRUCTOR \
    HAVE_BUILTIN_CLZ; do echo "#define $d 1"; done
  printf '#define TLS __thread\n#define SIZEOF_LONG 8\n#define PACKAGE "pixman"\n'
} > "$O/pixman-config.h"
for f in $(sed -n '/pixman_files = files(/,/^)/p' "$P/meson.build" | grep -o 'pixman[a-z0-9-]*\.c') "${more[@]}"; do
  clang $CF -DHAVE_CONFIG_H -I"$O" -I"$P" -Wno-unused -c "$P/$f" -o "$O/$f.o"
done
ar rcs "$SYS/lib/libpixman-1.a" "$O"/*.o
cp "$P/pixman.h" "$O/pixman-version.h" "$SYS/include/pixman-1/"

echo "== libxkbfile"
P=$W/src/libxkbfile-1.2.0; O=$W/build/libs/xkbfile; mkdir -p "$O"
printf '#define HAVE_REALLOCF 1\n#define HAVE_STRNDUP 1\n#define HAVE_UNLOCKED_STDIO 1\n' > "$O/config.h"
for f in $(grep -oE '\b[a-z]+\.c\b' "$P/src/meson.build" | sort -u); do
  clang $CF -DHAVE_CONFIG_H -I"$O" -I"$P" -I"$P/include" -I"$P/include/X11/extensions" -I"$SYS/include" -c "$P/src/$f" -o "$O/$f.o"
done
ar rcs "$SYS/lib/libxkbfile.a" "$O"/*.o
cp "$P"/include/X11/extensions/*.h "$SYS/include/X11/extensions/"

echo "== server"
PREFIX_MAP=$W ARCH=$ARCH python3 -I "$HERE/ninja.py" "$S" "$SYS" "$W/build/server" "$HERE/files.txt"
ninja "-j$JOBS" -C "$W/build/server" > "$W/log/server.log" 2>&1 || { tail -30 "$W/log/server.log"; exit 1; }
python3 -I "$HERE/notices.py" "$W/src" "$W/build/server" "$OUT/X-SERVER-NOTICES.txt"
strip -x -o "$OUT/myxterm-xserver" "$W/build/server/myxterm-xserver"
# For tests. The release signs it again, with the hardened runtime as here and without entitlements: the server refuses to run
# without that. SUM is what MyXterm is built with (MYXTERM_X_SERVER_SHA256); it doesn't change with the signature.
codesign -f -s - -o runtime -i org.myxterm.xserver "$OUT/myxterm-xserver"
python3 -I "$HERE/sum.py" "$OUT/myxterm-xserver" > "$OUT/SUM"
# handed.c counts the memory, so nothing may come past it: neither the system's functions nor others that hand out pieces.
if nm -u "$W/build/server/myxterm-xserver" | grep -E '^_(malloc|calloc|realloc|reallocf|free|valloc|posix_memalign|aligned_alloc|strdup|strndup|v?asprintf|getline|getdelim|getwline|open_memstream|realpath|getcwd|scandir|malloc_zone_(memalign|valloc|batch_malloc)|vm_allocate|mach_vm_(allocate|map))(\$.*)?$'; then
  echo "memory that handed.c doesn't count"; exit 1
fi
# mmap hands out memory too. Two sources may name it: this one maps only files that programs share, which are not built in,
# and this one belongs to a part of libX11 that isn't linked. A third stops the build.
maps=$(find "$W/build" -name '*.o' | while read -r o; do nm -u "$o" 2>/dev/null | grep -Eq '^_mmap(\$.*)?$' && basename "$o"; done | sort | tr '\n' ' ' || true)
[ "$maps" = "imLcIm.o os_busfault.c.o " ] || { echo "mmap in other files than the reviewed ones: $maps"; exit 1; }
# What is in it: nothing but the system's C library and zlib may be linked, and no window or network framework.
otool -L "$OUT/myxterm-xserver" | sed 1d | awk '{print $1}' | sort > "$OUT/LINKED.txt"
printf '/usr/lib/libSystem.B.dylib\n/usr/lib/libz.1.dylib\n' | diff - "$OUT/LINKED.txt"
(cd "$OUT" && shasum -a 256 myxterm-xserver > SHA256SUMS && cat SHA256SUMS)
