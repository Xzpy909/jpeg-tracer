<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/jpeg-tracer-logo-dark.svg">
    <img src="assets/jpeg-tracer-logo-light.svg" alt="jpeg-tracer" width="480">
  </picture>
</p>

# jpeg-tracer

A JPEG codec in Rust with no dependencies and no unsafe code.

```rust
let bytes = std::fs::read("photo.jpg")?;
let image = jpeg_tracer::decode(&bytes)?;
println!("{}x{} {:?}", image.width, image.height, image.format);
let rgb: Vec<u8> = image.to_rgb8();

let jpeg = jpeg_tracer::Encoder::new(image.width, image.height, PixelFormat::Rgb8)
    .quality(85)
    .encode(&rgb)?;
```

## What the decoder reads

- Baseline, extended sequential and progressive files, 8 bits per sample
- Grayscale, YCbCr, RGB, CMYK and YCCK
- All chroma subsampling ratios
- Restart markers, and files without Huffman tables (Motion JPEG frames)
- ICC profile and Exif data, returned as they are
- The gain map of HDR photos and its settings, from Android phones (Ultra HDR,
  ISO 21496-1) and iPhones, with `Decoder::gain_map`

It does not read arithmetic-coded, lossless, hierarchical or 12-bit files. It
does not apply gain maps, color profiles or the Exif orientation.

Damaged files decode as far as possible, and `Image::damage` says what was
wrong. `Decoder::strict` makes damage an error. `Decoder::max_pixels` limits
the image size.

## What the encoder writes

- Progressive (default) or baseline files, with Huffman tables made for each
  scan. Progressive files get the number of passes that makes them smallest
- Grayscale, YCbCr from RGB, and CMYK
- 4:4:4, 4:2:2, 4:4:0 and 4:2:0 chroma subsampling. The default is 4:2:0 below
  quality 90 and 4:4:4 from there on
- Restart markers, ICC profile and Exif data

Quality runs from 1 to 100, and the numbers mean about the same as those of
libjpeg. Colors and the DCT are computed in floating point and rounded only
once. The quantization tables are made for modern quality measures. Each
coefficient is chosen by weighing its error against the bits it takes, and
busy parts of the image may lose more than smooth ones.

## How good its files are

File size at the same score, relative to [Jpegli](https://github.com/google/jpegli)
with the same subsampling. Less is better. These are averages over 60 photos
that were not used to adjust the encoder. Each was scaled down to at most 1200
pixels, and the middle 448x448 pixels were encoded.

| SSIMULACRA 2 score | 60 | 70 | 80 | 85 | 90 |
|---|---|---|---|---|---|
| jpeg-tracer 4:2:0 | 0.92 | 0.93 | 0.93 | 0.91 | 0.90 |
| libjpeg-turbo 4:2:0 | 1.18 | 1.15 | 1.12 | 1.10 | 1.10 |
| jpeg-tracer 4:4:4 | 0.90 | 0.93 | 0.95 | 0.95 | 0.95 |
| libjpeg-turbo 4:4:4 | 1.21 | 1.21 | 1.18 | 1.14 | 1.06 |

| Butteraugli distance (3-norm) | 2.0 | 1.5 | 1.0 | 0.7 | 0.5 |
|---|---|---|---|---|---|
| jpeg-tracer 4:2:0 | 0.94 | 0.94 | 0.94 | 0.93 | 0.93 |
| libjpeg-turbo 4:2:0 | 1.15 | 1.15 | 1.16 | 1.17 | 1.13 |
| jpeg-tracer 4:4:4 | 0.93 | 0.95 | 0.97 | 0.99 | 0.99 |
| libjpeg-turbo 4:4:4 | 1.22 | 1.26 | 1.31 | 1.32 | 1.31 |

With 4:2:0 not every photo can reach the best scores: 30 reach 90 in
SSIMULACRA 2, and 39 reach 0.5 in Butteraugli. The other numbers are averages
over at least 50 photos.

Results differ from photo to photo. Averaged over the five scores, each of the
60 photos gets a smaller file than with Jpegli in SSIMULACRA 2. In Butteraugli
four get a larger one at 4:4:4, the worst by 6 %, and one at 4:2:0.

`tools/compare_encoders.py` repeats the measurement on your own images.

## How exact the decoder is

For undamaged files the pixels are meant to be identical to those of
libjpeg-turbo with its default settings. `tests/fixtures` checks this on small
generated files. To check it on your own photos:

```sh
pip install pillow numpy
python3 tools/compare.py path/to/photos
```

## Goal

Quality at least that of [Jpegli](https://github.com/google/jpegli): for
the encoder, image quality at the same file size; for the decoder, the
precision of its high-bit-depth output.

The decoder keeps the coefficients of the whole image apart from the step that
turns them into pixels (`src/decode/render.rs`), so that a more precise
renderer can be added next to the 8-bit one. The steps are tracked as
[milestones](https://github.com/Xzpy909/jpeg-tracer/milestones).

## Sources

Written from the specification, ITU-T T.81, with the color equations of ITU-T
T.871. Gain maps follow Google's Ultra HDR 1.1 description, Apple's article on
its HDR effect, and the layout of ISO 21496-1 metadata as Skia reads it. No
code was copied from other codecs. The precision of the inverse DCT and the
rounding of the chroma interpolation were chosen to give the same results as
libjpeg-turbo. The numbers behind the encoder's quantization were found by an
automatic search against SSIMULACRA 2 and Butteraugli.

## License

Either of [Apache License 2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your
option.
