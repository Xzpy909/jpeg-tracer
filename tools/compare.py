"""Compares jpeg-tracer with libjpeg-turbo on every JPEG file in a folder.

Needs Pillow and NumPy.
Usage: python3 tools/compare.py FOLDER
"""

import pathlib
import re
import subprocess
import sys
import tempfile

import numpy as np

from reference import decode

ROOT = pathlib.Path(__file__).parent.parent


def main(folder):
    subprocess.run(["cargo", "build", "--release", "--quiet", "--example", "jpeg2raw"],
                   cwd=ROOT, check=True)
    tool = ROOT / "target" / "release" / "examples" / "jpeg2raw"
    counts = {"same": 0, "different": 0, "failed": 0, "both failed": 0}
    files = [p for p in sorted(pathlib.Path(folder).rglob("*"))
             if p.is_file() and p.read_bytes()[:2] == b"\xff\xd8"]
    with tempfile.TemporaryDirectory() as temp:
        out = pathlib.Path(temp) / "out.pam"
        for path in files:
            run = subprocess.run([tool, path, out], capture_output=True, text=True)
            try:
                _, size, want = decode(path)
            except (OSError, SyntaxError, ValueError) as error:
                want = error
            note = run.stderr.strip()
            if run.returncode != 0:
                result = "both failed" if isinstance(want, Exception) else "failed"
            elif isinstance(want, Exception):
                result, note = "different", f"only the reference fails: {want}"
            else:
                pam = out.read_bytes()
                head, got = re.split(rb"(?<=ENDHDR\n)", pam, maxsplit=1)
                if size != tuple(int(v) for v in head.split()[2:5:2]):
                    result, note = "different", "size"
                elif got == want:
                    result = "same"
                else:
                    result = "different"
                    if len(got) == len(want):
                        a = np.frombuffer(got, np.uint8).astype(np.int16)
                        delta = np.abs(a - np.frombuffer(want, np.uint8))
                        note += f" largest {delta.max()}, {np.mean(delta > 0):.2%} of values"
            counts[result] += 1
            if result != "same" or note:
                print(f"{result}: {path.name}: {note}")
    print(", ".join(f"{n} {k}" for k, n in counts.items()))


if __name__ == "__main__":
    main(sys.argv[1])
