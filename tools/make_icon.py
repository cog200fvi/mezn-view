"""Generate the app icon: a frosted-glass tile with an open-book motif."""
import math
import os

import numpy as np
from PIL import Image, ImageDraw, ImageFilter

S = 1024
OUT = os.path.join(os.path.dirname(__file__), "..", "assets")


def lerp(a, b, t):
    return tuple(int(a[i] + (b[i] - a[i]) * t) for i in range(len(a)))


def rounded_mask(size, box, radius):
    mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(mask).rounded_rectangle(box, radius=radius, fill=255)
    return mask


def gradient(size, stops):
    """Diagonal gradient through color stops [(pos, (r,g,b,a)), ...]."""
    y, x = np.mgrid[0:size, 0:size]
    t = (x * 0.65 + y * 0.35) / size
    img = np.zeros((size, size, 4), dtype=np.float32)
    for (p0, c0), (p1, c1) in zip(stops, stops[1:]):
        m = (t >= p0) & (t <= p1)
        local = np.clip((t - p0) / max(p1 - p0, 1e-6), 0, 1)
        for ch in range(4):
            img[..., ch] = np.where(m, c0[ch] + (c1[ch] - c0[ch]) * local, img[..., ch])
    img[t < stops[0][0]] = stops[0][1]
    img[t > stops[-1][0]] = stops[-1][1]
    return Image.fromarray(img.astype(np.uint8), "RGBA")


def make_icon():
    canvas = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    box = (72, 72, S - 72, S - 72)
    radius = 210

    # Soft drop shadow.
    shadow = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    ImageDraw.Draw(shadow).rounded_rectangle(
        (box[0], box[1] + 26, box[2], box[3] + 26), radius=radius, fill=(20, 30, 70, 110)
    )
    canvas.alpha_composite(shadow.filter(ImageFilter.GaussianBlur(36)))

    # Frosted tile: layered translucent gradients.
    tile = gradient(S, [
        (0.0, (125, 211, 252, 235)),
        (0.45, (96, 165, 250, 225)),
        (1.0, (139, 92, 246, 235)),
    ])
    # Blurred color blobs behind the glass for a frosted depth cue.
    blobs = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    bd = ImageDraw.Draw(blobs)
    bd.ellipse((-160, 520, 520, 1180), fill=(45, 212, 191, 120))
    bd.ellipse((560, -220, 1220, 440), fill=(244, 114, 182, 90))
    tile.alpha_composite(blobs.filter(ImageFilter.GaussianBlur(90)))
    # Top sheen.
    sheen = gradient(S, [(0.0, (255, 255, 255, 120)), (0.55, (255, 255, 255, 0))])
    tile.alpha_composite(sheen)
    # Diagonal shine band.
    shine = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    ImageDraw.Draw(shine).polygon(
        [(120, S), (520, 0), (760, 0), (360, S)], fill=(255, 255, 255, 42)
    )
    tile.alpha_composite(shine.filter(ImageFilter.GaussianBlur(28)))

    mask = rounded_mask(S, box, radius)
    canvas.paste(tile, (0, 0), mask)

    draw = ImageDraw.Draw(canvas)
    # Inner border highlight and outer rim.
    draw.rounded_rectangle(box, radius=radius, outline=(255, 255, 255, 170), width=5)
    inner = (box[0] + 14, box[1] + 14, box[2] - 14, box[3] - 14)
    draw.rounded_rectangle(inner, radius=radius - 14, outline=(255, 255, 255, 70), width=3)

    # Open book motif.
    cx, cy = S // 2, S // 2 + 18
    pw, ph = 272, 196  # half width, half height

    def page(side):
        pts = []
        for i in range(33):
            t = i / 32
            x = cx + side * pw * t
            top = cy - ph + 44 * math.sin(t * math.pi * 0.62)
            pts.append((x, top))
        for i in range(32, -1, -1):
            t = i / 32
            x = cx + side * pw * t
            bottom = cy + ph - 44 * math.sin(t * math.pi * 0.62)
            pts.append((x, bottom))
        return pts

    # Book shadow.
    book_shadow = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    sd = ImageDraw.Draw(book_shadow)
    sd.polygon([(x, y + 22) for x, y in page(-1)], fill=(30, 41, 99, 90))
    sd.polygon([(x, y + 22) for x, y in page(1)], fill=(30, 41, 99, 90))
    canvas.alpha_composite(book_shadow.filter(ImageFilter.GaussianBlur(18)))

    draw = ImageDraw.Draw(canvas)
    draw.polygon(page(-1), fill=(255, 255, 255, 242))
    draw.polygon(page(1), fill=(241, 245, 255, 242))
    # Spine.
    draw.line([(cx, cy - ph + 6), (cx, cy + ph - 6)], fill=(148, 163, 199, 255), width=10)
    # Text lines on each page.
    for side in (-1, 1):
        for row in range(4):
            y = cy - 104 + row * 62
            x0 = cx + side * 52
            x1 = cx + side * (pw - 58 - (row % 2) * 46)
            draw.line([(x0, y), (x1, y)], fill=(147, 178, 224, 255), width=22)
    return canvas


def main():
    os.makedirs(OUT, exist_ok=True)
    icon = make_icon()
    for size in (256, 128, 64, 48, 32, 16):
        icon.resize((size, size), Image.LANCZOS).save(
            os.path.join(OUT, f"icon-{size}.png")
        )
    icon.save(
        os.path.join(OUT, "icon.ico"),
        sizes=[(256, 256), (128, 128), (64, 64), (48, 48), (32, 32), (16, 16)],
    )
    print("icons written to", os.path.normpath(OUT))


if __name__ == "__main__":
    main()
