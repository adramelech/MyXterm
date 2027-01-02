"""Writes zlib.bin for the test `streams_of_zlib_itself`: length of the text, length of the stream, the stream."""
import pathlib, struct, zlib

def text(n):
    return bytes(i % 17 for i in range(n))

out = b""
for n in (0, 16384, 32769, 70000):
    for level in range(10):
        for window in range(9, 16):
            for how in (zlib.Z_DEFAULT_STRATEGY, zlib.Z_FIXED, zlib.Z_HUFFMAN_ONLY):
                # Stored and Huffman-only streams are as large as the text: shorter texts for those.
                small = level == 0 or how == zlib.Z_HUFFMAN_ONLY
                t = text(n // 128 if small else n)
                c = zlib.compressobj(level, zlib.DEFLATED, window, 8, how)
                z = c.compress(t) + c.flush()
                out += struct.pack(">II", len(t), len(z)) + z
out += bytes(8)
pathlib.Path(__file__).with_name("zlib.bin").write_bytes(out)
