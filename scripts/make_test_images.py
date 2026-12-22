#!/usr/bin/env python3
"""Writes the small images of crates/readit-render/assets/test.

Needs Pillow. Each one is 16 x 16 pixels, with the left half in one color and
the right half in another; those of one bit are black on the left.
"""

import io
import struct
from pathlib import Path

from PIL import Image

OUT = Path(__file__).parent.parent / "crates/readit-render/assets/test"
SIZE = (16, 16)


def halves(mode, left, right):
    image = Image.new(mode, SIZE, right)
    image.paste(left, (0, 0, 8, 16))
    return image


def save(name, image, **options):
    image.save(OUT / name, **options)


def fax(image):
    """The data of `image` in CCITT group 4, taken out of a TIFF file."""
    file = io.BytesIO()
    image.save(file, "TIFF", compression="group4", tiffinfo={262: 0})
    tiff = Image.open(file)
    [start], [length] = tiff.tag_v2[273], tiff.tag_v2[279]
    return file.getvalue()[start : start + length]


def segment(number, kind, data):
    """A JBIG2 segment of page 1."""
    return struct.pack(">IBBBI", number, kind, 0, 1, len(data)) + data


def jbig2(mmr):
    """A page with one generic region, coded as a fax."""
    page = struct.pack(">IIIIBH", *SIZE, 0, 0, 0, 0)
    region = struct.pack(">IIIIB", *SIZE, 0, 0, 0) + b"\x01" + mmr
    return segment(0, 48, page) + segment(1, 38, region)


save("gray.jpg", halves("L", 50, 200), quality=95)
save("rgb.jpg", halves("RGB", (200, 50, 30), (30, 60, 200)), quality=95, subsampling=0)
save("cmyk.jpg", halves("CMYK", (200, 50, 30, 0), (30, 60, 200, 100)), quality=95)
save("rgb.jp2", halves("RGB", (200, 50, 30), (30, 60, 200)), irreversible=False)
save("rgba.jp2", halves("RGBA", (200, 50, 30, 255), (30, 60, 200, 51)), irreversible=False)
black_left = halves("1", 0, 255)
(OUT / "halves.fax").write_bytes(fax(black_left))
(OUT / "halves.jb2").write_bytes(jbig2(fax(black_left)))
