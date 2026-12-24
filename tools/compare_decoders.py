"""Compares the 16-bit output of the decoder with that of Jpegli.

Encodes every image of a folder with three encoders at several qualities,
decodes the files with both decoders, and measures how far the results are from
the original: as PSNR, SSIMULACRA 2 score and Butteraugli distance (3-norm).
Prints the average for Jpegli's decoder, then the average difference to it,
turned so that more is better, then the share of files that are not worse and
the largest loss. 8-bit output is measured as well.

Needs what tools/compare_encoders.py needs, plus Jpegli's `djpegli`. The same
images are suitable.
Usage: python3 tools/compare_decoders.py IMAGES JPEGLI/build/tools
"""

import concurrent.futures
import os
import pathlib
import subprocess
import sys
import tempfile

import numpy as np
from PIL import Image

from compare_encoders import ROOT, SAMPLINGS, encoders

QUALITIES = (30, 50, 70, 80, 90, 97)
# Name, and the sign that makes larger better.
METRICS = (("PSNR", 1), ("SSIMULACRA 2", 1), ("Butteraugli 3-norm", -1))


def decoders(jpegli):
    ours = ROOT / "target" / "release" / "examples" / "jpeg2raw"
    return {
        "Jpegli, 16 bits": [jpegli / "djpegli", "--quiet", "--bitdepth=16"],
        "jpeg-tracer, 16 bits": [ours, "-16"],
        "Jpegli, 8 bits": [jpegli / "djpegli", "--quiet", "--bitdepth=8"],
        "jpeg-tracer, 8 bits, high precision": [ours, "-p"],
        "jpeg-tracer, 8 bits, default": [ours],
    }


def read_rgb(path, shape):
    """Reads a PPM or PAM file of a known size on a scale of 0 to 255."""
    data = path.read_bytes()
    count = shape[0] * shape[1] * shape[2]
    if len(data) > count * 2:
        return np.frombuffer(data[-count * 2 :], ">u2").reshape(shape) / 257
    return np.frombuffer(data[-count:], np.uint8).reshape(shape).astype(float)


def write_ppm(path, pixels):
    """Writes 16 bits, which holds the 8-bit results exactly too."""
    head = f"P6\n{pixels.shape[1]} {pixels.shape[0]}\n65535\n".encode()
    path.write_bytes(head + np.round(pixels * 257).astype(">u2").tobytes())


def measure(path, jpegli):
    """Returns {(encoder, sampling, quality): scores by decoder and metric}."""
    results = {}
    with tempfile.TemporaryDirectory(dir="/dev/shm" if os.path.isdir("/dev/shm") else None) as temp:
        temp = pathlib.Path(temp)
        source, jpeg, raw = temp / "source.ppm", temp / "file.jpg", temp / "out.ppm"
        with Image.open(path) as image:
            image.convert("RGB").save(source)
            original = np.asarray(image.convert("RGB")).astype(float)
        for encoder, command in encoders(jpegli).items():
            for sampling in SAMPLINGS:
                for quality in QUALITIES:
                    subprocess.run(command(source, jpeg, str(quality), sampling),
                                   check=True, capture_output=True)
                    psnr, files = [], []
                    for tool, *options in decoders(jpegli).values():
                        subprocess.run([tool, jpeg, raw, *options],
                                       check=True, capture_output=True)
                        pixels = read_rgb(raw, original.shape)
                        error = np.mean((pixels - original) ** 2)
                        psnr.append(10 * np.log10(255**2 / max(error, 1e-9)))
                        files.append(temp / f"{len(files)}.ppm")
                        write_ppm(files[-1], pixels)
                    run = subprocess.run([jpegli / "metrics", source, *files],
                                         check=True, capture_output=True, text=True)
                    scores = [[float(v) for v in line.split()[:2]]
                              for line in run.stdout.splitlines()]
                    results[encoder, sampling, quality] = np.column_stack([psnr, scores])
    return results


def main(folder, jpegli):
    subprocess.run(["cargo", "build", "--release", "--quiet", "--examples"],
                   cwd=ROOT, check=True)
    paths = [p for p in sorted(pathlib.Path(folder).iterdir()) if p.suffix in (".png", ".ppm")]
    jpegli = pathlib.Path(jpegli).resolve()
    with concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
        images = list(pool.map(lambda p: measure(p, jpegli), paths))
    names = list(decoders(jpegli))
    print(f"{len(images)} images, qualities {QUALITIES}")
    for column, (metric, sign) in enumerate(METRICS):
        for encoder in encoders(jpegli):
            for sampling in SAMPLINGS:
                # Image, quality, decoder.
                scores = np.array([[result[encoder, sampling, q][:, column] for q in QUALITIES]
                                   for result in images])
                print(f"\n{metric}, files from {encoder} {sampling}")
                for i, name in enumerate(names):
                    if i == 0:
                        values, note = scores[:, :, 0], ""
                        cells = [f"{v:9.3f}" for v in values.mean(0)]
                    else:
                        values = sign * (scores[:, :, i] - scores[:, :, 0])
                        cells = [f"{v:+9.3f}" for v in values.mean(0)]
                        note = f"   {np.mean(values >= 0):4.0%}   {min(values.min(), 0):+.3f}"
                    print(f"  {name:<36}{''.join(cells)}{note}")


if __name__ == "__main__":
    main(*sys.argv[1:])
