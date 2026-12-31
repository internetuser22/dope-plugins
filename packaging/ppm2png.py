"""Turns minihost's pictures, <folder>/*.ppm, into PNG. Usage: ppm2png.py <folder>"""
import pathlib
import struct
import sys
import zlib


def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


for source in pathlib.Path(sys.argv[1]).glob("*.ppm"):
    # One whitespace byte ends the header; the pixels after it may look like whitespace too.
    header, pixels = source.read_bytes().split(b" 255\n", 1)
    width, height = map(int, header.split()[1:])
    row = width * 3
    lines = b"".join(b"\0" + pixels[y * row:(y + 1) * row] for y in range(height))
    source.with_suffix(".png").write_bytes(
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">2I5B", width, height, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(lines))
        + chunk(b"IEND", b""))
