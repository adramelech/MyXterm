#!/usr/bin/env python3
"""The notices of what the linker put into the macOS X server: notices.py <sources> <server build folder> <out file>

Stops with 1 when a linked library or source file has no licence text here, or one that may not be in it. The same rules as
../../windows/x-server/notices.py; zlib and the C library are the system's own and aren't shipped."""
import glob
import os
import re
import sys

SRC, BUILD, OUT = sys.argv[1:4]
LIBS = {
    "libXfont2.a": ('libXfont2 2.0.10 (with the built-in fonts "fixed" and "cursor")', "libXfont2-2.0.10"),
    "libfontenc.a": ("libfontenc 1.1.10", "libfontenc-1.1.10"),
    "libxkbfile.a": ("libxkbfile 1.2.0", "libxkbfile-1.2.0"),
    "libpixman-1.a": ("pixman 0.46.4", "pixman-0.46.4"),
    "libX11.a": ("libX11 1.8.14", "libX11-1.8.14"),
    "libxcb.a": ("libxcb 1.17.0", "libxcb-1.17.0"),
    "libXau.a": ("libXau 1.0.12", "libXau-1.0.12"),
}
ALWAYS = [
    ("libX11 1.8.14, headers", ["libX11-1.8.14/COPYING"]),
    ("xorgproto 2026.1, headers", sorted(os.path.relpath(p, SRC) for p in glob.glob(SRC + "/xorgproto-2026.1/COPYING-*"))),
    ("xtrans 1.6.0, its code is compiled into the server", ["xtrans-1.6.0/COPYING"]),
    ("xkeyboard-config 2.48, the data behind the compiled keymaps in MyXterm", ["xkeyboard-config-2.48/COPYING"]),
]
bad = []

# `[ 12] o/dix_main.c.o` and `[ 13] /…/libpixman-1.a[4](pixman.c.o)`, older linkers without the [4].
listed = re.search(r"^# Object files:\n(.*?)^# Sections:", open(BUILD + "/myxterm-xserver.map", errors="replace").read(), re.S | re.M)
objects, libs, fonts = set(), set(), set()
for line in listed[1].splitlines():
    path = re.sub(r"^\[\s*\d+\]\s*", "", line).strip()
    m = re.match(r"(.*\.a)(?:\[\d+\])?\((.*)\)$", path)
    if m:
        lib = os.path.basename(m[1])
        if "libclang_rt" in lib:
            bad.append("the compiler's runtime is in it: " + path)
        libs.add(lib)
        if lib == "libXfont2.a":
            fonts.add(m[2])
    elif path.endswith(".o"):
        objects.add("o/" + os.path.basename(path))
    elif path != "linker synthesized" and not path.endswith((".tbd", ".dylib")):
        bad.append("unknown part: " + path)
source = dict(re.findall(r"^build (o/\S+): cc (\S+)$", open(BUILD + "/build.ninja").read(), re.M))
files = []
for o in sorted(objects):
    files += [source[o]] if o in source else bad.append("no source file for " + o) or []
for o in sorted(fonts):
    name = re.sub(r"^lib\w+_la-|\.o$", "", o)
    found = glob.glob(f"{SRC}/libXfont2-2.0.10/src/**/{name}.c", recursive=True)
    files += found or bad.append("no source file for " + o) or []
if len(objects) < 200 or not fonts:
    bad.append(f"only {len(objects)} files of the server and {len(fonts)} of libXfont2 in the map")


def clean(comment):
    lines = (re.sub(r"^\s*(/\*+|\*+/|\*)?\s?|\s*\*+/\s*$", "", x).rstrip() for x in comment.split("\n"))
    return "\n".join(lines).strip()


seen, none = {}, []
for path in files:
    text = open(path, errors="replace").read()
    own = [c for c in re.findall(r"/\*.*?\*/", text, re.S) if len(c) > 60 and re.search(r"copyright|permission is hereby|public domain", c, re.I)]
    if not own:
        none.append(os.path.relpath(path, SRC))
    for c in map(clean, own):
        key = re.sub(r"\W+", " ", c).lower()
        seen.setdefault(key, c)
        where = os.path.relpath(path, SRC)
        if "advertising materials" in key:
            bad.append("advertising clause in " + where)
        if re.search(r"gnu (lesser |library )?general public", key) and "special exception" not in key:
            bad.append("GNU licence in " + where)
parts = [("X.Org X server 26.1.0", ["xorg-server-26.1.0/COPYING"])]
for lib in sorted(libs):
    if lib in LIBS:
        parts.append((LIBS[lib][0], [LIBS[lib][1] + "/COPYING"]))
    else:
        bad.append("no licence known for " + lib)
line = "=" * 100
with open(OUT, "w") as o:
    o.write("myxterm-xserver: the parts of this program, taken from the linker's map file\n\n")
    o.write("X.Org X server 26.1.0 (hw/vfb), changed; the changes are published beside its build script.\n")
    o.writelines(name + "\n" for name, _ in parts[1:] + ALWAYS)
    for name, texts in parts + ALWAYS:
        o.write(f"\n{line}\n{name}\n{line}\n")
        for t in texts:
            text = open(f"{SRC}/{t}", errors="replace").read().strip()
            if len(text) < 50:
                bad.append("no licence text in " + t)
            o.write("\n" + text + "\n")
    o.write(f"\n{line}\nNotices in the source files that were compiled in (X.Org X server and libXfont2), each once\n{line}\n")
    o.writelines("\n" + c + "\n" + "-" * 40 + "\n" for c in seen.values())
print(f"{len(libs)} libraries, {len(files)} source files, {len(seen)} different notices in them, {len(none)} files without any: {' '.join(none[:12])}")
for b in bad:
    print("FAIL", b)
sys.exit(bool(bad))
