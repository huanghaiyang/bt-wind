"""生成 BT Wind 应用图标（assets/icon.png、assets/icon.ico、assets/icon_128.rgba）。

图标：蓝色渐变圆角方块 + 白色风线。运行方式：
    python scripts/gen_icon.py
"""

from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"

WIND_STROKES = [
    [(3.0, 7.6), (13.5, 7.6), (16.2, 7.3), (18.2, 5.8), (18.6, 4.2)],
    [(3.0, 12.2), (17.5, 12.2), (20.1, 13.2), (21.0, 15.2), (20.2, 17.2), (18.4, 18.0)],
    [(3.0, 16.8), (10.5, 16.8), (12.6, 17.6), (13.3, 19.2)],
]


def gradient(size: int) -> Image.Image:
    top = (64, 134, 255)
    bottom = (30, 82, 214)
    img = Image.new("RGB", (size, size))
    px = img.load()
    for y in range(size):
        t = y / max(1, size - 1)
        r = round(top[0] + (bottom[0] - top[0]) * t)
        g = round(top[1] + (bottom[1] - top[1]) * t)
        b = round(top[2] + (bottom[2] - top[2]) * t)
        for x in range(size):
            px[x, y] = (r, g, b)
    return img


def build() -> Image.Image:
    s = 1024  # 超采样
    canvas = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    radius = int(s * 0.235)

    # 圆角蒙版
    mask = Image.new("L", (s, s), 0)
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, s - 1, s - 1], radius=radius, fill=255)

    base = gradient(s).convert("RGBA")

    # 左上柔光高光
    highlight = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    hd = ImageDraw.Draw(highlight)
    hd.ellipse([-int(s * 0.35), -int(s * 0.55), int(s * 0.85), int(s * 0.35)], fill=(255, 255, 255, 34))
    highlight = highlight.filter(ImageFilter.GaussianBlur(60))
    base = Image.alpha_composite(base, highlight)

    # 风线 + 下载箭头意象：沿用界面图标 Wind 的 24 栅格路径
    layer = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    ld = ImageDraw.Draw(layer)
    scale = s / 24.0 * 0.72
    offset = (s - 24.0 * scale) / 2.0 + s * 0.005
    width = max(2, int(2.25 * scale))
    white = (255, 255, 255, 255)
    for stroke in WIND_STROKES:
        pts = [(offset + x * scale, offset + y * scale) for x, y in stroke]
        ld.line(pts, fill=white, width=width, joint="curve")
        # 圆头端点
        r = width / 2.0
        for px, py in (pts[0], pts[-1]):
            ld.ellipse([px - r, py - r, px + r, py + r], fill=white)
    base = Image.alpha_composite(base, layer)

    # 底部轻微压暗，增强层次
    shade = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    sd = ImageDraw.Draw(shade)
    sd.ellipse([int(s * 0.05), int(s * 0.7), int(s * 1.05), int(s * 1.45)], fill=(10, 30, 90, 46))
    shade = shade.filter(ImageFilter.GaussianBlur(70))
    base = Image.alpha_composite(base, shade)

    base.putalpha(mask)
    canvas = Image.alpha_composite(canvas, base)
    return canvas.resize((512, 512), Image.LANCZOS)


def main() -> None:
    ASSETS.mkdir(parents=True, exist_ok=True)
    icon = build()
    icon.save(ASSETS / "icon.png")
    icon.save(ASSETS / "icon.ico", sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
    small = icon.resize((128, 128), Image.LANCZOS).convert("RGBA")
    (ASSETS / "icon_128.rgba").write_bytes(small.tobytes())
    print("icon generated:", ASSETS)


if __name__ == "__main__":
    main()