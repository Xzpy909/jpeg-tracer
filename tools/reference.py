"""Decodes JPEG files with libjpeg-turbo, through Pillow."""

from PIL import Image, ImageChops


def decode(path):
    """Returns (mode, size, pixels) with CMYK values as stored in the file."""
    with Image.open(path) as image:
        image.load()
        if image.mode == "CMYK" and "adobe" in image.info:
            image = ImageChops.invert(image)  # Pillow inverts these files.
        return image.mode, image.size, image.tobytes()
