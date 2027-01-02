# Changes

Each version has a codename of its own. The middle number goes up with new features, and if something
that worked before needs a change. The last one goes up if there are only fixes, more speed or smaller
files. Encoded files can differ between any two versions.

A change that users would notice gets a line under "Unreleased". A new version is a commit of its own,
which puts a title above these lines, and changes the number and the codename in `Cargo.toml`.

## Unreleased

## 0.1.0 "Blue Jay" (2027-01-02)

The first version.

- Reads baseline and progressive files with 8 bits per sample: grayscale, YCbCr, RGB, CMYK and YCCK.
  The pixels are the same as those of libjpeg-turbo, and damaged files are read as far as possible
- Reads them more exactly if asked to, with 8 or 16 bits per sample (`Decoder::high_precision` and
  `Decoder::decode16`)
- Returns ICC profiles, Exif data, and the gain maps of HDR photos from Android phones and iPhones
- Writes progressive and baseline files from grayscale, RGB and CMYK pixels. At the same quality,
  files of photos are on average 2 to 15 % smaller than those of Jpegli
- Has no dependencies, and needs Rust 1.87 or newer

If you have used a commit from before this version:

- Files are smaller at the same SSIMULACRA 2 score: comic pages without color by about 9 %, photos and
  color drawings by 1 to 5 %. With Butteraugli, only comic pages gain
- The quality numbers have a new scale. Files no longer suddenly grow from 89 to 90 and from 95 to 96.
  Below 90, images without color and with 4:4:4 are larger and better than before. From 90 on, images
  with 4:2:0 are smaller. Anything else, such as the default, stays about the same
