"""Draws FramePulse's own icon (a pulse line in a cut-corner frame) into assets/icon/framepulse.ico."""
import pathlib, struct, zlib

BG, FRAME, PULSE = (10, 22, 36), (64, 156, 220), (170, 230, 255)
LINE = [(0.14, 0.55), (0.32, 0.55), (0.42, 0.27), (0.55, 0.76), (0.66, 0.43), (0.72, 0.55), (0.86, 0.55)]

def near(px, py, a, b):
    (ax, ay), (bx, by) = a, b
    dx, dy = bx - ax, by - ay
    t = max(0.0, min(1.0, ((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy)))
    return ((px - ax - t * dx) ** 2 + (py - ay - t * dy) ** 2) ** 0.5

def pixel(x, y, size):
    cut = 0.2
    inside = 0.02 < x < 0.98 and 0.02 < y < 0.98 and x + y > cut and (1 - x) + (1 - y) > cut
    if not inside:
        return (0, 0, 0, 0)
    edge = min(x - 0.02, 0.98 - x, y - 0.02, 0.98 - y, (x + y - cut) / 1.414, (2 - x - y - cut) / 1.414)
    if min(near(x, y, a, b) for a, b in zip(LINE, LINE[1:])) < max(0.045, 0.8 / size):
        return (*PULSE, 255)
    return (*FRAME, 255) if edge < max(0.04, 1.0 / size) else (*BG, 255)

def png(size, n=4):
    rows = bytearray()
    for j in range(size):
        rows.append(0)
        for i in range(size):
            s = [pixel((i + (u + 0.5) / n) / size, (j + (v + 0.5) / n) / size, size) for u in range(n) for v in range(n)]
            alpha = sum(p[3] for p in s)
            rows += bytes(round(sum(p[c] * p[3] for p in s) / alpha) if alpha else 0 for c in range(3))
            rows.append(round(alpha / len(s)))
    chunk = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(bytes(rows), 9)) + chunk(b"IEND", b"")

sizes = [16, 24, 32, 48, 64, 128, 256]
images = [png(s) for s in sizes]
head, offset = struct.pack("<HHH", 0, 1, len(sizes)), 6 + 16 * len(sizes)
for size, data in zip(sizes, images):
    head += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(data), offset)
    offset += len(data)
out = pathlib.Path(__file__).resolve().parent.parent / "assets/icon"
(out / "framepulse.ico").write_bytes(head + b"".join(images))
