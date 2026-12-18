#!/usr/bin/env python3
"""Сборка Windows .ico из исходного PNG.

Только stdlib (resize делает системный sips). Размеры 16–48 записываются
как 32-битные DIB (BGRA снизу вверх + пустая AND-маска), 64 и больше —
встроенными PNG: такие записи понимает Windows Vista и новее.
"""
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path

SIZES = [16, 32, 48, 64, 128, 256]
DIB_MAX = 48  # размеры до 48 включительно пишем DIB, остальные — PNG


def resize(src: Path, size: int, out: Path) -> None:
    subprocess.run(
        ["sips", "-z", str(size), str(size), str(src), "--out", str(out)],
        check=True, capture_output=True,
    )


def read_png_rgba(path: Path):
    """Декодирует 8-bit RGBA PNG (какие печатает sips): (w, h, RGBA сверху вниз)."""
    data = path.read_bytes()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError(f"{path}: не PNG")
    pos = 8
    idat = bytearray()
    width = height = None
    while pos < len(data):
        (length,) = struct.unpack(">I", data[pos:pos + 4])
        tag = data[pos + 4:pos + 8]
        chunk = data[pos + 8:pos + 8 + length]
        pos += 12 + length
        if tag == b"IHDR":
            width, height, depth, ctype = struct.unpack(">IIBB", chunk[:10])
            if (depth, ctype) != (8, 6):
                raise ValueError(f"{path}: ожидался 8-bit RGBA, depth={depth} type={ctype}")
        elif tag == b"IDAT":
            idat += chunk
        elif tag == b"IEND":
            break
    raw = zlib.decompress(bytes(idat))
    bpp = 4
    stride = width * bpp
    out = bytearray(height * stride)
    prev = bytearray(stride)
    p = 0
    for y in range(height):
        filt = raw[p]
        p += 1
        line = bytearray(raw[p:p + stride])
        p += stride
        if filt == 1:  # Sub
            for i in range(bpp, stride):
                line[i] = (line[i] + line[i - bpp]) & 255
        elif filt == 2:  # Up
            for i in range(stride):
                line[i] = (line[i] + prev[i]) & 255
        elif filt == 3:  # Average
            for i in range(stride):
                left = line[i - bpp] if i >= bpp else 0
                line[i] = (line[i] + ((left + prev[i]) >> 1)) & 255
        elif filt == 4:  # Paeth
            for i in range(stride):
                left = line[i - bpp] if i >= bpp else 0
                upleft = prev[i - bpp] if i >= bpp else 0
                up = prev[i]
                pa, pb, pc = abs(up - upleft), abs(left - upleft), abs(left + up - 2 * upleft)
                pred = left if (pa <= pb and pa <= pc) else (up if pb <= pc else upleft)
                line[i] = (line[i] + pred) & 255
        out[y * stride:(y + 1) * stride] = line
        prev = line
    return width, height, bytes(out)


def dib_entry(width: int, height: int, rgba: bytes) -> bytes:
    """32-битный DIB для записи ICO: заголовок + BGRA снизу вверх + пустая маска."""
    xor = bytearray()
    for y in range(height - 1, -1, -1):
        row = rgba[y * width * 4:(y + 1) * width * 4]
        bgra = bytearray(width * 4)
        bgra[0::4] = row[2::4]  # каналы R и B меняются местами
        bgra[1::4] = row[1::4]
        bgra[2::4] = row[0::4]
        bgra[3::4] = row[3::4]  # альфа остаётся как есть
        xor += bgra
    mask_row = ((width + 31) // 32) * 4
    mask = bytes(mask_row * height)  # прозрачность берётся из альфы, маска пуста
    header = struct.pack(
        "<IiiHHIIiiII", 40, width, height * 2, 1, 32, 0, len(xor) + len(mask), 0, 0, 0, 0
    )
    return header + bytes(xor) + mask


def build(src: Path, out: Path) -> None:
    images = []  # (байт ширины, байт высоты, данные)
    with tempfile.TemporaryDirectory() as tmp:
        for size in SIZES:
            png_path = Path(tmp) / f"icon-{size}.png"
            resize(src, size, png_path)
            raw = png_path.read_bytes()
            if size <= DIB_MAX:
                w, h, rgba = read_png_rgba(png_path)
                images.append((size, size, dib_entry(w, h, rgba)))
            else:
                # в ICO байт 0 означает 256
                dim = 0 if size == 256 else size
                images.append((dim, dim, raw))
    header = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries = bytearray()
    blobs = bytearray()
    for w, h, data in images:
        entries += struct.pack("<BBBBHHII", w, h, 0, 0, 1, 32, len(data), offset)
        blobs += data
        offset += len(data)
    out.write_bytes(header + entries + blobs)


if __name__ == "__main__":
    src = Path(sys.argv[1]) if len(sys.argv) > 1 else Path("icon-source.png")
    out = Path(sys.argv[2]) if len(sys.argv) > 2 else Path("rupor.ico")
    build(src, out)
    print(f"{out}: размеры {SIZES}")