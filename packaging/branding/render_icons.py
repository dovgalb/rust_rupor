#!/usr/bin/env python3
"""Генератор иконок Rupor.

Чистый numpy + stdlib: SDF-фигуры, суперсэмплинг 2x для сглаживания,
запись PNG вручную (IHDR/IDAT/IEND + zlib). Без внешних зависимостей.

Концепции:
  A — речевой пузырь со звуковой волной (фиолетовый->синий на тёмном индиго)
  B — расходящиеся звуковые волны (коралловый круг + кольца)
  C — монограмма R (бирюзовый->циан на тёмном слейте)
"""
import struct
import zlib
from pathlib import Path

import numpy as np

SS = 2                 # фактор суперсэмплинга
OUT = 1024             # размер выходного PNG
N = OUT * SS           # размер рендера

# Координатная сетка в пикселях рендера (0..N)
_ys = (np.arange(N, dtype=np.float32) + 0.5)[:, None]
_xs = (np.arange(N, dtype=np.float32) + 0.5)[None, :]
X = np.broadcast_to(_xs, (N, N))
Y = np.broadcast_to(_ys, (N, N))


# ---------- SDF-примитивы (значения в пикселях рендера) ----------

def sd_rounded_box(cx, cy, hw, hh, r):
    qx = np.abs(X - cx) - (hw - r)
    qy = np.abs(Y - cy) - (hh - r)
    outside = np.hypot(np.maximum(qx, 0), np.maximum(qy, 0))
    inside = np.minimum(np.maximum(qx, qy), 0)
    return outside + inside - r


def sd_circle(cx, cy, r):
    return np.hypot(X - cx, Y - cy) - r


def sd_segment(ax, ay, bx, by, r):
    """Капсула: отрезок + радиус."""
    px, py = X - ax, Y - ay
    bax, bay = bx - ax, by - ay
    h = np.clip((px * bax + py * bay) / (bax * bax + bay * bay), 0, 1)
    return np.hypot(px - bax * h, py - bay * h) - r


def sd_ring(cx, cy, radius, width):
    return np.abs(np.hypot(X - cx, Y - cy) - radius) - width / 2


def coverage(d):
    """Покрытие пикселя: полоса сглаживания ~1 пиксель рендера."""
    return np.clip(0.5 - d, 0.0, 1.0)[..., None]


# ---------- Композиция ----------

def blank():
    return np.zeros((N, N, 4), dtype=np.float32)


def over(canvas, alpha, color):
    """Alpha-композиция 'over'. color: (H,W,3) float 0..1, alpha: (H,W,1)."""
    ca = canvas[..., 3:4]
    ao = alpha + ca * (1.0 - alpha)
    safe = np.where(ao > 0, ao, 1.0)
    rgb = (color * alpha + canvas[..., :3] * ca * (1.0 - alpha)) / safe
    return np.concatenate([rgb, ao], axis=-1)


def rgb(*c255):
    return np.array(c255, dtype=np.float32) / 255.0


def lerp(c0, c1, t):
    """Градиент между двумя цветами по t (H,W) 0..1 -> (H,W,3)."""
    a, b = rgb(*c0), rgb(*c1)
    t3 = t[..., None]
    return a + (b - a) * t3


def diag_t(x0, y0, x1, y1):
    """Нормированная проекция на диагональ bbox для градиентов."""
    return np.clip(((X - x0) + (Y - y0)) / ((x1 - x0) + (y1 - y0)), 0, 1)


def paint_shape(canvas, sdf, color, alpha_scale=1.0, t=None):
    cov = coverage(sdf) * alpha_scale
    if isinstance(color, tuple):
        if isinstance(color[0], tuple):
            color = lerp(color[0], color[1], t)  # градиент: пара (R,G,B) -> (R,G,B)
        else:
            color = rgb(*color)  # сплошной цвет
    return over(canvas, cov, color)


# ---------- Фон: скруглённый квадрат во весь канвас ----------

def draw_background(canvas, top, bottom):
    d = sd_rounded_box(N / 2, N / 2, N / 2, N / 2, 0.224 * N)
    t = np.clip(Y / N, 0, 1)
    return over(canvas, coverage(d), lerp(top, bottom, t))


# ---------- Концепция A: пузырь со звуковой волной ----------

def variant_a():
    c = blank()
    c = draw_background(c, (30, 27, 75), (15, 23, 42))  # индиго -> тёмный синий

    bcx, bcy = 0.50 * N, 0.47 * N
    hw, hh, r = 0.31 * N, 0.23 * N, 0.13 * N
    d = sd_rounded_box(bcx, bcy, hw, hh, r)
    t = diag_t(bcx - hw, bcy - hh, bcx + hw, bcy + hh)
    c = paint_shape(c, d, ((139, 92, 246), (59, 130, 246)), t=t)  # фиолетовый -> синий

    white = rgb(255, 255, 255)
    bar_r = 0.0225 * N
    step = 0.085 * N
    heights = [0.12, 0.19, 0.26, 0.19, 0.12]
    for i, h in enumerate(heights):
        x = bcx + (i - 2) * step
        half = h * N / 2 - bar_r
        c = paint_shape(c, sd_segment(x, bcy - half, x, bcy + half, bar_r), white)
    return c


# ---------- Концепция B: расходящиеся волны ----------

def variant_b():
    c = blank()
    c = draw_background(c, (16, 26, 51), (11, 17, 32))  # тёмно-синий

    cx, cy = 0.5 * N, 0.5 * N
    coral, orange = (251, 113, 133), (249, 115, 22)

    # Кольца сплошным цветом: полупрозрачность на тёмном фоне даёт грязь
    c = paint_shape(c, sd_ring(cx, cy, 0.35 * N, 0.035 * N), orange)
    c = paint_shape(c, sd_ring(cx, cy, 0.24 * N, 0.035 * N), coral)

    # Центральный круг с градиентом
    r = 0.13 * N
    t = diag_t(cx - r, cy - r, cx + r, cy + r)
    c = paint_shape(c, sd_circle(cx, cy, r), (coral, orange), t=t)
    return c


# ---------- Концепция C: монограмма R ----------

def variant_c():
    c = blank()
    c = draw_background(c, (15, 23, 42), (30, 41, 59))  # слейт

    teal, cyan = (45, 212, 191), (56, 189, 248)
    t = diag_t(0.30 * N, 0.20 * N, 0.70 * N, 0.80 * N)
    color = lerp(teal, cyan, t)

    # Буква собирается из штрихов одной толщины, чтобы «чашка» имела
    # заметное светлое отверстие, а не щель
    r = 0.05 * N
    sx = 0.38 * N            # ось столба
    top, bot = 0.24 * N, 0.76 * N   # визуальные границы буквы
    bx = 0.56 * N            # правая граница чаши
    mid = 0.52 * N           # середина: чаша смыкается, отсюда ножка
    # Столб
    c = paint_shape(c, sd_segment(sx, top + r, sx, bot - r, r), color)
    # Чаша: замкнутая петля (верх, правая стенка, середина) — как у буквы P
    c = paint_shape(c, sd_segment(sx, top + r, bx, top + r, r), color)
    c = paint_shape(c, sd_segment(bx, top + r, bx, mid, r), color)
    c = paint_shape(c, sd_segment(bx, mid, sx, mid, r), color)
    # Ножка: диагональ от среднего стыка к правому нижнему углу
    c = paint_shape(c, sd_segment(sx + 0.03 * N, mid - 0.01 * N, 0.60 * N, bot - r, r), color)
    return c


# ---------- Вывод ----------

def downscale(canvas):
    return canvas.reshape(OUT, SS, OUT, SS, 4).mean(axis=(1, 3))


def png_chunk(tag, data):
    return (struct.pack(">I", len(data)) + tag + data
            + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF))


def write_png(path, small):
    img = (np.clip(small, 0, 1) * 255 + 0.5).astype(np.uint8)
    img = np.ascontiguousarray(img)
    h, w = img.shape[:2]
    raw = b"".join(b"\x00" + img[y].tobytes() for y in range(h))
    ihdr = struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)  # 8-bit RGBA
    data = (b"\x89PNG\r\n\x1a\n"
            + png_chunk(b"IHDR", ihdr)
            + png_chunk(b"IDAT", zlib.compress(raw, 9))
            + png_chunk(b"IEND", b""))
    Path(path).write_bytes(data)


def main():
    out_dir = Path(__file__).parent
    for name, fn in [("icon-a", variant_a), ("icon-b", variant_b), ("icon-c", variant_c)]:
        write_png(out_dir / f"{name}.png", downscale(fn()))
        print(f"готово: {out_dir / (name + '.png')}")


if __name__ == "__main__":
    main()