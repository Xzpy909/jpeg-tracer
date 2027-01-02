"""Compares the encoder with Jpegli and libjpeg-turbo at equal quality.

Encodes every image of a folder at several settings and finds, by
interpolation, how large each encoder's file is at the same score. Prints the
size relative to Jpegli with the same chroma subsampling: 0.90 means 10 %
smaller. All files are decoded with libjpeg-turbo. Gray images stay gray.

Needs Pillow, NumPy, cjpeg from libjpeg-turbo, and a build of Jpegli
(https://github.com/google/jpegli) with this repository's tools/metrics.cc:

    cp tools/metrics.cc JPEGLI/tools/
    cat >> JPEGLI/tools/CMakeLists.txt <<END
    add_executable(metrics metrics.cc ssimulacra2.cc)
    target_link_libraries(metrics jpegli_gauss_blur jpegli_extras-internal
                          jpegli_threads jpegli_tool jpegli_cms)
    END
    cmake -S JPEGLI -B JPEGLI/build -DCMAKE_BUILD_TYPE=Release -DBUILD_TESTING=OFF
    cmake --build JPEGLI/build --target cjpegli metrics

Use images that were never JPEG files, or photos scaled down to half their size
or less.
Usage: python3 tools/compare_encoders.py IMAGES JPEGLI/build/tools
"""

import concurrent.futures
import os
import pathlib
import subprocess
import sys
import tempfile

import numpy as np
from PIL import Image

ROOT = pathlib.Path(__file__).parent.parent
# Many, because rounded quantization tables make some qualities better than their
# neighbors: with half as many, results are off by up to 2 %.
QUALITIES = (10, 20, 30, 38, 45, 52, 58, 64, 68, 72, 76, 80, 83, 86, 88, 90, 92, 94, 96, 98)
SAMPLINGS = {"420": "2x2", "444": "1x1"}
# Metric, column in the output of `metrics`, sign that makes larger better, and
# the scores to compare at, from low to high quality.
METRICS = {
    "SSIMULACRA 2": (0, 1, (50, 60, 70, 80, 85, 90)),
    "Butteraugli 3-norm": (1, -1, (3.0, 2.0, 1.5, 1.0, 0.7, 0.5)),
}


def encoders(jpegli):
    ours = ROOT / "target" / "release" / "examples" / "raw2jpeg"
    return {
        "libjpeg-turbo": lambda src, out, q, s: [
            "cjpeg", "-quality", q, "-sample", SAMPLINGS[s], "-progressive",
            "-outfile", out, src],
        "jpeg-tracer": lambda src, out, q, s: [ours, src, out, "-q", q, "-s", s],
        "Jpegli": lambda src, out, q, s: [
            jpegli / "cjpegli", src, out, "-q", q, f"--chroma_subsampling={s}",
            "--quiet"],
    }


def measure(path, jpegli):
    """Returns {(encoder, sampling): [(bytes, score, score, ...), ...]}."""
    curves = {}
    with tempfile.TemporaryDirectory(dir="/dev/shm" if os.path.isdir("/dev/shm") else None) as temp:
        temp = pathlib.Path(temp)
        source = temp / "source.ppm"
        with Image.open(path) as image:
            image.convert("L" if image.mode == "L" else "RGB").save(source)
        for name, command in encoders(jpegli).items():
            for sampling in SAMPLINGS:
                sizes, decoded = [], []
                for quality in QUALITIES:
                    jpeg = temp / "out.jpg"
                    subprocess.run(command(source, jpeg, str(quality), sampling),
                                   check=True, capture_output=True)
                    sizes.append(jpeg.stat().st_size)
                    decoded.append(temp / f"{quality}.ppm")
                    with Image.open(jpeg) as image:
                        image.save(decoded[-1])
                run = subprocess.run([jpegli / "metrics", source, *decoded],
                                     check=True, capture_output=True, text=True)
                scores = [[float(v) for v in line.split()] for line in run.stdout.splitlines()]
                curves[name, sampling] = [(n, *s) for n, s in zip(sizes, scores)]
    return curves


def size_at(curve, column, sign, target):
    """Size at a score, or None outside the measured range."""
    points = sorted((sign * p[column + 1], np.log(p[0])) for p in curve)
    scores, sizes = zip(*points)
    if not scores[0] <= sign * target <= scores[-1]:
        return None
    return np.exp(np.interp(sign * target, scores, sizes))


def main(folder, jpegli):
    subprocess.run(["cargo", "build", "--release", "--quiet", "--example", "raw2jpeg"],
                   cwd=ROOT, check=True)
    paths = [p for p in sorted(pathlib.Path(folder).iterdir()) if p.suffix in (".png", ".ppm", ".pgm")]
    jpegli = pathlib.Path(jpegli).resolve()
    with concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
        images = list(pool.map(lambda p: measure(p, jpegli), paths))
    names = list(images[0])
    for metric, (column, sign, targets) in METRICS.items():
        print(f"\n{metric} ({len(images)} images)")
        print(" " * 20 + "".join(f"{t:>12}" for t in targets))
        for name in names:
            cells = []
            for target in targets:
                ratios = []
                for curves in images:
                    size = size_at(curves[name], column, sign, target)
                    base = size_at(curves["Jpegli", name[1]], column, sign, target)
                    if size and base:
                        ratios.append(size / base)
                # The number of images that reach the score, if not all do.
                note = f" ({len(ratios)})" if len(ratios) < len(images) else ""
                cells.append(f"{np.exp(np.mean(np.log(ratios))):.3f}{note}" if ratios else "-")
            print(f"{' '.join(name):<20}" + "".join(f"{c:>12}" for c in cells))
        cells = []
        for target in targets:
            full, reduced = ([size_at(c["jpeg-tracer", s], column, sign, target) for c in images]
                             for s in ("444", "420"))
            pairs = [(a, b) for a, b in zip(full, reduced) if a and b]
            cells.append(f"{np.exp(np.mean([np.log(a / b) for a, b in pairs])):.3f}" if pairs else "-")
        print(f"{'ours 444 / 420':<20}" + "".join(f"{c:>12}" for c in cells))


if __name__ == "__main__":
    main(*sys.argv[1:])
