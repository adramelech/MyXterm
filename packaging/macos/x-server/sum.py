#!/usr/bin/env python3
"""The SHA-256 of a macOS program without its signature: sum.py <file>

The release signs the server after MyXterm was built with its sum, so the sum leaves out what signing changes: everything from
the signature on, and the four numbers that tell its place and size. MyXterm reckons it in the same way before every start
(crates/x-launch/src/macho.rs, which is stricter about the file's shape)."""
import hashlib
import struct
import sys

f = bytearray(open(sys.argv[1], "rb").read())
magic, count = struct.unpack_from("<I12xI", f)
if magic != 0xFEEDFACF:
    sys.exit("not a program for one 64-bit architecture")
at, end = 32, None
for _ in range(count):
    kind, size = struct.unpack_from("<II", f, at)
    if kind == 0x1D:  # LC_CODE_SIGNATURE
        end = struct.unpack_from("<I", f, at + 8)[0]
        f[at + 8 : at + 16] = bytes(8)
    if kind == 0x19 and f[at + 8 : at + 24] == b"__LINKEDIT\0\0\0\0\0\0":
        f[at + 32 : at + 40] = f[at + 48 : at + 56] = bytes(8)
    at += size
if end is None:
    sys.exit("not signed")
print(hashlib.sha256(f[:end]).hexdigest())
