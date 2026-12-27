#!/usr/bin/env python3
"""Writes build.ninja for the X server without a screen: ninja.py <server source> <libraries> <build folder> <files.txt>

X.Org builds with Meson, which a Mac doesn't have. The names of the source files come from the lists in X.Org's own meson.build
files. files.txt beside this script is the result that was reviewed: when the pinned source gives another list, this stops and
shows the difference. WRITE=1 writes a new files.txt instead (after another xorg-server), to be read before it goes in."""
import difflib, os, re, sys
S, SYS, B, LIST = sys.argv[1:5]
ROOT, ARCH = os.environ["PREFIX_MAP"], os.environ["ARCH"]
os.makedirs(B + "/include", exist_ok=True)
def lst(path, *names):
    t = open(path).read(); t = re.sub(r"#.*", "", t); out = []
    for n in names:
        m = re.search(r"\b" + n + r"\s*=\s*(?:files\()?\[?([^\])]*)[\])]", t)
        if not m: sys.exit(f"{path}: no {n}")
        out += re.findall(r"'([^']+\.(?:c|m|S))'", m.group(1))
    return out
on = """MONOTONIC_CLOCK _XSERVER64 _GNU_SOURCE HAVE_PTHREAD_SETNAME_NP_WITHOUT_TID HAVE_DLFCN_H HAVE_EXECINFO_H HAVE_FNMATCH_H
HAVE_STRINGS_H HAVE_SYS_UCRED_H HAVE_SYS_UN_H HAVE_SYS_UTSNAME_H HAVE_ARC4RANDOM_BUF HAVE_BACKTRACE HAVE_CBRT HAVE_GETUID HAVE_GETEUID
HAVE_ISSETUGID HAVE_GETADDRINFO HAVE_GETIFADDRS HAVE_GETPEEREID HAVE_GETPROGNAME HAVE_INET_NTOP HAVE_MKOSTEMP HAVE_MMAP HAVE_POLL
HAVE_SETEUID HAVE_SETITIMER HAVE_SIGACTION HAVE_SIGPROCMASK HAVE_SOCKLEN_T HAVE_STRCASECMP HAVE_STRCASESTR HAVE_STRLCAT HAVE_STRLCPY
HAVE_STRNCASECMP HAVE_STRNDUP HAVE_STRUCT_SOCKADDR_STORAGE HAVE_VASPRINTF HAVE_VSNPRINTF BUSFAULT _XTYPEDEF_POINTER _XITYPEDEF_POINTER
XTRANS_SEND_FDS BSD44SOCKETS TCPCONN UNIXCONN COMPOSITE DAMAGE DBE PRESENT RANDR RENDER SCREENSAVER SHAPE XACE XCMISC XCSECURITY
XF86VIDMODE XFIXES XINPUT XSYNC XTEST X_REGISTRY_REQUEST HAVE_SHA1_IN_COMMONCRYPTO CSRG_BASED PANORAMIX XINERAMA""".split()
q = dict(SERVER_MISC_CONFIG_PATH="/nonexistent", PROJECTROOT="/nonexistent", SYSCONFDIR="/nonexistent", SUID_WRAPPER_DIR="/nonexistent",
  COMPILEDDEFAULTFONTPATH="built-ins", XVENDORNAME="MyXterm", XVENDORNAMESHORT="MyXterm", __VENDORDWEBSUPPORT__="", BUILDERADDR="", BUILDERSTRING="",
  XKB_DFLT_RULES="evdev", XCONFIGFILE="none", __XSERVERNAME__="myxterm-xserver")
with open(B + "/include/dix-config.h", "w") as f:
    f.write("#ifndef _DIX_CONFIG_H_\n#define _DIX_CONFIG_H_ 1\n")
    f.writelines(f"#define {n} 1\n" for n in on)
    f.writelines(f'#define {k} "{v}"\n' for k, v in q.items())
    f.write("#define X_BYTE_ORDER X_LITTLE_ENDIAN\n#define XORG_VERSION_CURRENT 12601000\n")
    f.write("#define LISTEN_TCP FALSE\n#define LISTEN_UNIX FALSE\n#define LISTEN_LOCAL FALSE\n#endif\n")
open(B + "/include/version-config.h", "w").write('#define VENDOR_RELEASE 12601000\n#define VENDOR_NAME "MyXterm"\n#define VENDOR_NAME_SHORT "MyXterm"\n#define VENDOR_WEB ""\n#define VENDOR_MAN_VERSION "26.1.0"\n')
open(B + "/include/xkb-config.h", "w").write('#define XKB_BIN_DIRECTORY "/nonexistent"\n#define XKB_BASE_DIRECTORY "/nonexistent"\n#define XKB_DFLT_RULES "evdev"\n#define XKB_DFLT_MODEL "pc105"\n#define XKB_DFLT_LAYOUT "us"\n#define XKB_DFLT_VARIANT ""\n#define XKB_DFLT_OPTIONS ""\n#define XKM_OUTPUT_DIR "/nonexistent/"\n')
parts = {"dix": ["srcs_dix"], "fb": ["srcs_fb"], "mi": ["srcs_mi"], "os": ["srcs_os"], "composite": ["srcs_composite"], "damageext": ["srcs_damageext"],
  "dbe": ["srcs_dbe"], "miext/damage": ["srcs_miext_damage"], "miext/sync": ["srcs_miext_sync"], "present": ["srcs_present"], "randr": ["srcs_randr"],
  "render": ["srcs_render"], "xfixes": ["srcs_xfixes"], "xkb": ["srcs_xkb", "srcs_xkb_stubs"], "Xext": ["srcs_xext"],
  "Xi": ["srcs_xi", "srcs_xi_stubs"], "config": ["srcs_config"]}
extra = {"Xext": ["saver.c", "xace.c", "panoramiX.c", "panoramiXprocs.c", "panoramiXSwap.c", "security.c", "vidmode.c"], "randr": ["rrxinerama.c"],
  "os": ["reallocarray.c", "timingsafe_memcmp.c", "busfault.c"], "dix": ["stubmain.c"]}
files = []
for d in dict.fromkeys(list(parts) + list(extra)):
    files += [f"{d}/{f}" for f in dict.fromkeys((lst(f"{S}/{d}/meson.build", *parts[d]) if d in parts else []) + extra.get(d, []))]
files += ["hw/vfb/InitInput.c", "hw/vfb/InitOutput.c", "mi/miinitext.c"]
files += ["os/handed.c"]
missing = [f for f in files if not os.path.exists(f"{S}/{f}")]
if missing: sys.exit(f"not in the source: {missing}")
new = "".join(f + "\n" for f in sorted(files))
if os.environ.get("WRITE"):
    open(LIST, "w").write(new)
old = open(LIST).read()
if old != new:
    sys.stdout.writelines(difflib.unified_diff(old.splitlines(True), new.splitlines(True), "files.txt", "from the source"))
    sys.exit("the list of source files changed: read it, then WRITE=1")
inc = " ".join(f"-I{S}/{i}" for i in [".","Xext","Xi","composite","damageext","exa","fb","glamor","mi","miext/damage","miext/shadow","miext/sync","dbe","dri3","include","present","randr","render","xfixes"])
libs = [f"{SYS}/lib/{l}" for l in ["libXfont2.a","libfontenc.a","libxkbfile.a","libpixman-1.a"] + ["libX11.a","libxcb.a","libXau.a"]]
libs = " ".join(libs) + " -lz -lm"
with open(B + "/build.ninja", "w") as f:
    w = f.write
    w(f"cflags = -DHAVE_DIX_CONFIG_H -O2 -g1 -fno-strict-aliasing -fvisibility=hidden -fstack-protector-strong -D_FORTIFY_SOURCE=2 -arch {ARCH} -mmacosx-version-min=11.0 -ffile-prefix-map={ROOT}=/w -Wno-deprecated-declarations -Werror=implicit -Werror=int-conversion -I{B}/include {inc} -I{SYS}/include -I{SYS}/include/pixman-1 -I{SYS}/include/X11/extensions\n")
    w("rule cc\n  command = nice -n 20 clang $std $cflags -MD -MF $out.d -c $in -o $out\n  depfile = $out.d\n  deps = gcc\n  description = CC $in\n")
    w(f"rule link\n  command = clang -arch {ARCH} -mmacosx-version-min=11.0 -o $out $in {libs} -Wl,-map,$out.map -Wl,-dead_strip -Wl,-oso_prefix,{ROOT}/\n  description = LINK $out\n")
    objs = []
    for s in files:
        o = "o/" + s.replace("/", "_") + ".o"; objs.append(o)
        w(f"build {o}: cc {S}/{s}\n  std = -std=gnu17\n")
    w(f"build myxterm-xserver: link {' '.join(objs)}\ndefault myxterm-xserver\n")
print(len(files), "files")
