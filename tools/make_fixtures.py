"""Writes the test images in tests/fixtures.

Every NAME.jpg gets a NAME.raw with the pixels libjpeg-turbo decodes from it.
The picture is generated, so there is nothing to license.

Needs Pillow, NumPy, and cjpeg and jpegtran from libjpeg-turbo.
Usage: python3 tools/make_fixtures.py
"""

import io
import pathlib
import subprocess

import numpy as np
from PIL import Image

from reference import decode

OUT = pathlib.Path(__file__).parent.parent / "tests" / "fixtures"


def picture(width, height, channels):
    """Smooth gradients, a hard edge and some noise."""
    y, x = np.mgrid[0:height, 0:width]
    rng = np.random.default_rng(1)
    layers = [
        127 + 120 * np.sin(x / (5 + 2 * c) + y / (9 - c)) for c in range(channels)
    ]
    image = np.stack(layers, axis=-1) + rng.normal(0, 12, (height, width, channels))
    image[(x - width / 2) ** 2 + (y - height / 2) ** 2 < (height / 4) ** 2] = 230
    image[height // 2 :, : width // 5, 0] = 5
    return Image.fromarray(np.clip(image, 0, 255).astype(np.uint8).squeeze(axis=2 if channels == 1 else ()),
                           {1: "L", 3: "RGB", 4: "CMYK"}[channels])


def run(*command, data):
    return subprocess.run(command, input=data, stdout=subprocess.PIPE, check=True).stdout


def cjpeg(image, *options):
    ppm = io.BytesIO()
    image.save(ppm, "PPM")
    return run("cjpeg", "-quality", "80", *options, data=ppm.getvalue())


def pillow(image, **options):
    out = io.BytesIO()
    image.save(out, "JPEG", quality=80, **options)
    return out.getvalue()


def without_segment(jpeg, marker):
    """Removes all segments with this marker that come before the first scan."""
    out, pos = jpeg[:2], 2
    while jpeg[pos + 1] != 0xDA:
        end = pos + 2 + int.from_bytes(jpeg[pos + 2 : pos + 4], "big")
        if jpeg[pos + 1] != marker:
            out += jpeg[pos:end]
        pos = end
    return out + jpeg[pos:]


def ycck(image):
    """A YCCK file: a CMYK file whose Adobe segment names the transform."""
    jpeg = pillow(image, subsampling=2)
    at = jpeg.index(b"Adobe") + 11
    assert jpeg[at] == 0
    return jpeg[:at] + b"\x02" + jpeg[at + 1 :]


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    gray, rgb, cmyk = (picture(35, 27, n) for n in (1, 3, 4))
    files = {
        "gray": cjpeg(gray, "-grayscale"),
        "gray_progressive": cjpeg(gray, "-grayscale", "-progressive"),
        "rgb": cjpeg(rgb, "-rgb"),
        "cmyk": pillow(cmyk),
        "cmyk_progressive": pillow(cmyk, progressive=True),
        "ycck": ycck(cmyk),
        "optimized": cjpeg(rgb, "-optimize"),
        "low_quality": cjpeg(rgb, "-quality", "3"),
        "top_quality": cjpeg(rgb, "-quality", "100", "-sample", "1x1"),
        "restart": cjpeg(rgb, "-restart", "1B"),
        "restart_progressive": cjpeg(rgb, "-restart", "2B", "-progressive"),
        "no_huffman_tables": without_segment(cjpeg(rgb), 0xC4),
        "tiny": cjpeg(picture(1, 1, 3)),
        "narrow": cjpeg(picture(3, 20, 3)),
        "flat": cjpeg(picture(20, 1, 3)),
    }
    for sampling in ("1x1", "2x1", "1x2", "2x2", "4x1", "4x2", "1x4"):
        for kind in ("baseline", "progressive"):
            files[f"sampling_{sampling}_{kind}"] = cjpeg(
                rgb, "-sample", sampling, f"-{kind}")
    # Chroma planes that differ from each other, and one scan per component.
    files["mixed_sampling"] = cjpeg(rgb, "-sample", "2x2,1x2,2x1")
    scans = OUT / "scans.txt"
    scans.write_text("0;\n1;\n2;\n")
    files["separate_scans"] = cjpeg(rgb, "-scans", str(scans))
    scans.unlink()

    for name, jpeg in files.items():
        path = OUT / f"{name}.jpg"
        path.write_bytes(jpeg)
        _, _, pixels = decode(path)
        path.with_suffix(".raw").write_bytes(pixels)
        print(name, len(jpeg), "bytes")


if __name__ == "__main__":
    main()
