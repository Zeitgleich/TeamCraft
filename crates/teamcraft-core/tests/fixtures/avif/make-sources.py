# Source pictures for make.sh (see there). Plain Python, no imaging library.
import struct
import zlib


def png(path, w, h, px, rgba=False, depth=8):
    ct = 6 if rgba else 2
    ch = 4 if rgba else 3
    raw = b''
    for y in range(h):
        raw += b'\0'
        for x in range(w):
            for v in px(x, y)[:ch]:
                raw += struct.pack('>H', v) if depth == 16 else bytes([v])
    def chunk(t, d): return struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d) & 0xffffffff)
    header = chunk(b'IHDR', struct.pack('>IIBBBBB', w, h, depth, ct, 0, 0, 0))
    with open(path, 'wb') as out:
        out.write(b'\x89PNG\r\n\x1a\n' + header + chunk(b'IDAT', zlib.compress(raw, 9)) + chunk(b'IEND', b''))
W, H = 64, 48
# Left half red, right half blue, top-left 8x8 white marker: shows turns and mirrors.
def colors(x, y):
    if x < 8 and y < 8: return (255, 255, 255, 255)
    return (220, 30, 30, 255) if x < W // 2 else (30, 30, 220, 255)
png('colors.png', W, H, colors)
png('alpha.png', W, H, lambda x, y: (220, 30, 30, 0) if x < W // 2 else (30, 30, 220, 255), rgba=True)
png('deep.png', W, H, lambda x, y: tuple(c * 257 for c in colors(x, y)), depth=16)
png('big.png', 128, 128, colors)
