"""Draws icon.ico: viewfinder corners around a record dot. Needs only Python."""
import math, struct, zlib
from pathlib import Path

PINE, YELLOW, RED = (18, 64, 63), (244, 190, 44), (229, 56, 59)


def covered(x, y):
    """Colour at a point of the unit square, or None outside the icon."""
    dx, dy = max(abs(x - 0.5) - 0.28, 0), max(abs(y - 0.5) - 0.28, 0)
    if math.hypot(dx, dy) > 0.22:
        return None
    if math.hypot(x - 0.5, y - 0.5) < 0.155:
        return RED
    a, b = abs(x - 0.5), abs(y - 0.5)
    if max(a, b) < 0.33 and max(a, b) > 0.25 and min(a, b) > 0.13:
        return YELLOW
    return PINE


def png(size, samples=4):
    rows = b""
    for row in range(size):
        rows += b"\0"
        for column in range(size):
            hits = [
                covered((column + (i + 0.5) / samples) / size, (row + (j + 0.5) / samples) / size)
                for i in range(samples)
                for j in range(samples)
            ]
            solid = [hit for hit in hits if hit]
            colour = [sum(c[k] for c in solid) // max(len(solid), 1) for k in range(3)]
            rows += bytes([*colour, 255 * len(solid) // len(hits)])
    chunk = lambda kind, data: (
        struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    )
    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(rows, 9))
        + chunk(b"IEND", b"")
    )


sizes = [16, 24, 32, 48, 64, 256]
images = [png(size) for size in sizes]
offset = 6 + 16 * len(sizes)
entries = b""
for size, image in zip(sizes, images):
    entries += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(image), offset)
    offset += len(image)
icon = struct.pack("<HHH", 0, 1, len(sizes)) + entries + b"".join(images)
Path(__file__).with_name("icon.ico").write_bytes(icon)
