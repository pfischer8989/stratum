#!/usr/bin/env python3
"""Generate ui/enclosure.jpg, the black and grey metal behind the Stratum faceplate.

The texture is procedural and original: seeded value noise built with Pillow,
no photos or third-party art. Rerunning the script gives the same image.

    python3 tools/enclosure_texture.py            # writes ui/enclosure.jpg

It needs only Pillow (`pip install pillow`). The faceplate is 1100 x 700
logical pixels; the texture is drawn at 2x so it stays crisp on HiDPI screens.

The look: a black bead-blasted chassis carrying machined plates of brushed
grey metal, one per section. Each plate has two chamfered corners, a bright
top-left edge, a dark gap around it and an engraved line under its title. The
rails down both sides carry hex screws and vent slots. Knobs, screens,
lettering and every red LED are drawn by the faceplate itself (ui/*.slint),
not baked in here.

PLATES mirrors the section positions in ui/main.slint. Move both together.
"""

import math
import os
import random
import sys

from PIL import Image, ImageChops, ImageDraw, ImageFilter

S = 2  # texture pixels per logical faceplate pixel
LW, LH = 1100, 700
W, H = LW * S, LH * S
SEED = 5  # strata
OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "ui", "enclosure.jpg")

# (x, y, width, height, brightness, has a title line), in logical pixels.
TOP_BAR = (16, 10, 1068, 46, 0.94, False)
PLATES = [
    TOP_BAR,
    # Oscillators A and B.
    (16, 64, 528, 196, 1.0, True),
    (556, 64, 528, 196, 1.0, True),
    # Grain.
    (16, 268, 528, 212, 1.0, True),
    # Filter 1, filter 2, envelopes, LFOs.
    (556, 268, 258, 102, 1.0, True),
    (826, 268, 258, 102, 1.0, True),
    (556, 378, 258, 102, 1.0, True),
    (826, 378, 258, 102, 1.0, True),
    # Mod matrix.
    (16, 488, 1068, 90, 0.86, True),
    # Reverb, delay, macros, master.
    (16, 586, 258, 104, 1.0, True),
    (286, 586, 258, 104, 1.0, True),
    (556, 586, 258, 104, 1.0, True),
    (826, 586, 258, 104, 1.0, True),
]
CHAMFER = 11  # the cut top-right and bottom-left corners
EASE = 3  # the other two corners
TITLE_LINE = 24  # engraved line, below the plate's top edge

# Screw rows on the side rails, and the vent slots between them.
RAIL_X = (8, LW - 8)
SCREWS_Y = (33, 264, 484, 638)


def stretch(img):
    """Stretch a grey image to the full 0 to 255 range."""
    lo, hi = img.getextrema()
    span = max(hi - lo, 1)
    return img.point(lambda v: int((v - lo) * 255 / span))


def noise(rng, cols, rows):
    """Value noise: random grey cells scaled up smoothly to W x H (mode L)."""
    small = Image.new("L", (cols, rows))
    small.putdata([rng.randrange(256) for _ in range(cols * rows)])
    return small.resize((W, H), Image.BICUBIC)


def brushing(rng):
    """Horizontal brush streaks: every row random, smooth along it."""
    out = Image.blend(noise(rng, 9, H), noise(rng, 60, H), 0.45)
    out = Image.blend(out, noise(rng, 5, H // 5), 0.35)
    return stretch(out.filter(ImageFilter.GaussianBlur(0.5)))


def sheen():
    """Broad diagonal highlight bands, as on a brushed plate under a lamp."""
    small_w, small_h = 110, 70
    data = []
    for y in range(small_h):
        for x in range(small_w):
            t = x / (small_w - 1) - 0.55 * y / (small_h - 1)
            v = 0.0
            for centre, width, gain in ((0.12, 0.16, 1.0), (0.52, 0.24, 0.55), (0.86, 0.13, 0.8)):
                v += gain * math.exp(-(((t - centre) / width) ** 2))
            data.append(int(min(v, 1.0) * 255))
    small = Image.new("L", (small_w, small_h))
    small.putdata(data)
    return small.resize((W, H), Image.BICUBIC)


def colorize(gray, dark, light):
    """Map a grey image onto a two-colour ramp."""
    return Image.merge(
        "RGB",
        [gray.point([int(a + (b - a) * v / 255) for v in range(256)]) for a, b in zip(dark, light)],
    )


def outline(x, y, w, h, scale):
    """A plate's outline: chamfered top right and bottom left."""
    c, e = CHAMFER, EASE
    points = [
        (x + e, y),
        (x + w - c, y),
        (x + w, y + c),
        (x + w, y + h - e),
        (x + w - e, y + h),
        (x + c, y + h),
        (x, y + h - c),
        (x, y + e),
    ]
    return [(px * scale, py * scale) for px, py in points]


def plate_masks():
    """An antialiased mask of every plate, and each plate's light-to-dark shading."""
    over = 2
    mask = Image.new("L", (W * over, H * over), 0)
    draw = ImageDraw.Draw(mask)
    shade = Image.new("L", (W, H), 128)
    sdraw = ImageDraw.Draw(shade)
    for x, y, w, h, tone, _ in PLATES:
        draw.polygon(outline(x, y, w, h, S * over), fill=255)
        for row in range(h * S):
            fall = 1.14 - 0.30 * row / (h * S)
            sdraw.line((x * S, y * S + row, (x + w) * S, y * S + row), fill=min(255, int(128 * tone * fall)))
    return mask.resize((W, H), Image.LANCZOS), shade


def edges(mask, dx, dy):
    """The rim of `mask` on the side the offset moves away from."""
    return ImageChops.subtract(mask, ImageChops.offset(mask, dx, dy))


def darken(img, mask, alpha):
    return Image.composite(Image.new("RGB", (W, H), (0, 0, 0)), img, mask.point(lambda v: int(v * alpha)))


def lighten(img, mask, alpha):
    return Image.composite(Image.new("RGB", (W, H), (240, 240, 240)), img, mask.point(lambda v: int(v * alpha)))


def screw(img, cx, cy, r):
    """A small black hex-socket screw in a countersink, antialiased."""
    k = 8
    size = int((r + 3) * 2 * k)
    tile = img.crop((int(cx - r - 3), int(cy - r - 3), int(cx + r + 3), int(cy + r + 3))).resize((size, size))
    draw = ImageDraw.Draw(tile)
    m = size / 2
    draw.ellipse((m - (r + 2) * k, m - (r + 2) * k, m + (r + 2) * k, m + (r + 2) * k), fill=(4, 4, 4))
    for i in range(int(r * k)):
        v = 128 - 84 * i / (r * k)
        rr = r * k - i
        draw.ellipse((m - rr, m - rr - 1, m + rr, m + rr - 1), fill=(int(v),) * 3)
    hexagon = [
        (m + r * 0.5 * k * math.cos(math.radians(60 * i + 15)), m + r * 0.5 * k * math.sin(math.radians(60 * i + 15)))
        for i in range(6)
    ]
    draw.polygon(hexagon, fill=(5, 5, 5))
    small = tile.resize((int(size / k), int(size / k)), Image.LANCZOS)
    img.paste(small, (int(cx - r - 3), int(cy - r - 3)))


def main():
    rng = random.Random(SEED)

    # Black bead-blasted chassis.
    plate_streaks = brushing(rng)
    chassis = colorize(stretch(noise(rng, W // 3, H // 3)), (10, 10, 10), (22, 22, 22))

    # Brushed grey plates, one continuous sheen across all of them.
    metal = colorize(plate_streaks, (42, 42, 42), (78, 78, 78))
    metal = ImageChops.add(metal, colorize(sheen(), (0, 0, 0), (28, 28, 28)))
    mask, shade = plate_masks()
    metal = ImageChops.multiply(metal, Image.merge("RGB", [shade.point(lambda v: min(255, v * 2))] * 3))

    # A soft shadow and a crisp dark gap around each plate.
    img = darken(chassis, ImageChops.offset(mask, 0, 3 * S).filter(ImageFilter.GaussianBlur(4 * S)), 0.75)
    img = darken(img, mask.filter(ImageFilter.MaxFilter(5)), 0.9)
    img = Image.composite(metal, img, mask)

    # Machined bevel: lit top and left edges, dark bottom and right edges.
    img = lighten(img, edges(mask, S, S), 0.34)
    img = darken(img, edges(mask, -S, -S), 0.62)

    # Engraved title lines: a dark cut with a light lip under it.
    dark, light = Image.new("L", (W, H), 0), Image.new("L", (W, H), 0)
    ddraw, ldraw = ImageDraw.Draw(dark), ImageDraw.Draw(light)
    for x, y, w, _, _, titled in PLATES:
        if titled:
            y0 = (y + TITLE_LINE) * S
            ddraw.rectangle(((x + 12) * S, y0, (x + w - 12) * S, y0 + 1), fill=255)
            ldraw.rectangle(((x + 12) * S, y0 + 2, (x + w - 12) * S, y0 + 2), fill=255)

    # Slanted vent slots in the top bar, left of the describe-a-sound box.
    for i in range(11):
        vx, vy, vh = 432 + i * 9, TOP_BAR[1] + 13, 20
        slot = [(vx + 5, vy), (vx + 9, vy), (vx + 4, vy + vh), (vx, vy + vh)]
        ddraw.polygon([(px * S, py * S) for px, py in slot], fill=255)
        ldraw.line([((vx + 9) * S + 1, vy * S), ((vx + 4) * S + 1, (vy + vh) * S)], fill=200, width=1)

    # Vent slots down the side rails, between the screws.
    for rail in RAIL_X:
        for top, bottom in zip(SCREWS_Y, SCREWS_Y[1:]):
            mid = (top + bottom) // 2
            for i in range(-4, 5):
                y0 = (mid + i * 7) * S
                box = ((rail - 4) * S, y0, (rail + 4) * S, y0 + 2 * S)
                ddraw.rounded_rectangle(box, radius=S, fill=255)
                ldraw.line((box[0] + 2, box[3] + 1, box[2] - 2, box[3] + 1), fill=110, width=1)

    img = darken(img, dark, 0.88)
    img = lighten(img, light, 0.17)

    # Fine grain over everything, then a soft vignette.
    grain = Image.new("L", (W, H))
    grain.putdata([rng.randrange(256) for _ in range(W * H)])
    grain = colorize(grain.filter(ImageFilter.GaussianBlur(0.6)), (0, 0, 0), (255, 255, 255))
    img = ImageChops.overlay(img, Image.blend(Image.new("RGB", (W, H), (128, 128, 128)), grain, 0.10))
    vignette = Image.new("L", (110, 70))
    vignette.putdata(
        [
            255 - int(70 * max(abs(x / 54.5 - 1), abs(y / 34.5 - 1)) ** 4)
            for y in range(70)
            for x in range(110)
        ]
    )
    vignette = vignette.resize((W, H), Image.BICUBIC)
    img = ImageChops.multiply(img, Image.merge("RGB", [vignette] * 3))

    for rail in RAIL_X:
        for y in SCREWS_Y:
            screw(img, rail * S, y * S, 5 * S)

    # The folded rim of the box.
    draw = ImageDraw.Draw(img)
    draw.rectangle((0, 0, W - 1, H - 1), outline=(0, 0, 0), width=2 * S)
    draw.rectangle((2 * S, 2 * S, W - 1 - 2 * S, H - 1 - 2 * S), outline=(54, 54, 54), width=1)

    img.save(OUT, "JPEG", quality=84, optimize=True, progressive=True)
    print(f"wrote {os.path.normpath(OUT)} ({os.path.getsize(OUT) // 1024} KB)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
