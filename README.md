<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/jpeg-tracer-logo-dark.svg">
    <img src="assets/jpeg-tracer-logo-light.svg" alt="jpeg-tracer" width="480">
  </picture>
</p>

# jpeg-tracer

A JPEG codec in Rust with no dependencies and almost no unsafe code: three calls, all in
[`src/avx2.rs`](src/avx2.rs), which use faster instructions where the processor
has them. It needs Rust 1.87 or newer.

```rust
let bytes = std::fs::read("photo.jpg")?;
let image = jpeg_tracer::decode(&bytes)?;
println!("{}x{} {:?}", image.width, image.height, image.format);
let rgb: Vec<u8> = image.to_rgb8();

// Closer to the original image, with 16 bits per sample.
let precise = jpeg_tracer::Decoder::new(&bytes).decode16()?;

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

Quality runs from 1 to 100. From 50 to 90, photos look about as good as with
the same number in libjpeg. Above that, their files grow by about 8 % with the
first step and 20 % at 99.

Colors and the DCT are computed in floating point and rounded only once. The
quantization tables are made for modern quality measures. They depend on how
much detail the image has, and how much of that is lines on white paper. Each
coefficient is chosen by weighing its error against the bits it takes, and
busy parts of the image may lose more than smooth ones. In white paper, black
ink and strong colors, decoders cut off everything beyond the range of samples.
So the encoder chooses values there that take fewer bits.

## How good its files are

File size at the same score, relative to [Jpegli](https://github.com/google/jpegli)
with the same subsampling. Less is better. These are averages over 60 photos
that were not used to adjust the encoder. Each was scaled down to at most 1200
pixels, and the middle 448x448 pixels were encoded.

| SSIMULACRA 2 score | 60 | 70 | 80 | 85 | 90 |
|---|---|---|---|---|---|
| jpeg-tracer 4:2:0 | 0.92 | 0.91 | 0.89 | 0.85 | 0.88 |
| libjpeg-turbo 4:2:0 | 1.12 | 1.08 | 1.03 | 1.00 | 1.01 |
| jpeg-tracer 4:4:4 | 0.92 | 0.93 | 0.92 | 0.91 | 0.89 |
| libjpeg-turbo 4:4:4 | 1.10 | 1.08 | 1.05 | 1.04 | 0.99 |

| Butteraugli distance (3-norm) | 2.0 | 1.5 | 1.0 | 0.7 | 0.5 |
|---|---|---|---|---|---|
| jpeg-tracer 4:2:0 | 0.93 | 0.95 | 0.95 | 0.95 | 0.94 |
| libjpeg-turbo 4:2:0 | 1.08 | 1.11 | 1.11 | 1.10 | 1.08 |
| jpeg-tracer 4:4:4 | 0.94 | 0.96 | 0.98 | 0.98 | 0.98 |
| libjpeg-turbo 4:4:4 | 1.15 | 1.21 | 1.26 | 1.28 | 1.27 |

With 4:2:0 not every photo can reach the best scores: 27 reach 90 in
SSIMULACRA 2, and 49 reach 0.5 in Butteraugli. The other numbers are averages
over at least 53 photos.

Results differ from photo to photo. Averaged over the five scores, each of the
60 photos gets a smaller file than with Jpegli in SSIMULACRA 2. In Butteraugli
five get a larger one at 4:4:4, the worst by 4 %, and one at 4:2:0, by 2 %.

The same for 30 color drawings with 4:4:4 and 31 comic pages without color. The
automatic search for the encoder's settings did not use them, but the results
were checked on them.

| | SSIMULACRA 2: 70 | 80 | 90 | Butteraugli: 1.5 | 1.0 | 0.5 |
|---|---|---|---|---|---|---|
| Drawings, jpeg-tracer | 0.92 | 0.92 | 0.91 | 0.96 | 0.98 | 0.98 |
| Drawings, libjpeg-turbo | 1.18 | 1.16 | 1.06 | 1.27 | 1.31 | 1.31 |
| Comic pages, jpeg-tracer | 0.88 | 0.89 | 0.92 | 0.89 | 0.91 | 0.94 |
| Comic pages, libjpeg-turbo | 1.07 | 1.08 | 1.10 | 1.10 | 1.12 | 1.12 |

Each comic page gets a smaller file than with Jpegli in both measures. Three
drawings get a larger one in Butteraugli, by at most 1 %. Of the drawings, 28
reach 90 in SSIMULACRA 2, and 26 reach 0.5 in Butteraugli.

`tools/compare_encoders.py` repeats the measurement on your own images.

## How exact the decoder is

`Decoder::decode` is meant to give the same pixels as libjpeg-turbo with its
default settings for every undamaged file. `tests/fixtures` checks this on small
generated files. To check it on your own photos:

```sh
pip install pillow numpy
python3 tools/compare.py path/to/photos
```

`Decoder::decode16` comes closer to the original image. It computes in floating
point, estimates where in its rounding interval each coefficient was, and gives
16 bits per sample. `Decoder::high_precision` does the same for 8-bit output.

This is how much closer the results are to the original images than those of
Jpegli's decoder at 16 bits. More is better, and negative means farther away.

| PSNR in dB, at encoder quality | 30 | 50 | 70 | 80 | 90 | 97 |
|---|---|---|---|---|---|---|
| jpeg-tracer, 16 bits | +0.11 | +0.13 | +0.16 | +0.17 | +0.16 | +0.11 |
| Jpegli, 8 bits | -0.04 | -0.03 | -0.03 | -0.09 | -0.11 | -0.24 |
| jpeg-tracer, 8 bits, high precision | +0.06 | +0.10 | +0.12 | +0.08 | +0.05 | -0.14 |
| jpeg-tracer, 8 bits, default | -0.03 | -0.07 | -0.16 | -0.22 | -0.38 | -0.87 |

| SSIMULACRA 2 score | 30 | 50 | 70 | 80 | 90 | 97 |
|---|---|---|---|---|---|---|
| jpeg-tracer, 16 bits | +0.45 | +0.44 | +0.39 | +0.35 | +0.24 | +0.10 |
| Jpegli, 8 bits | -0.28 | -0.32 | -0.34 | -0.36 | -0.26 | -0.18 |
| jpeg-tracer, 8 bits, high precision | +0.14 | +0.09 | +0.01 | -0.05 | -0.05 | -0.09 |
| jpeg-tracer, 8 bits, default | -0.16 | -0.48 | -1.06 | -1.17 | -1.26 | -1.08 |

These are averages over 46 photos and drawings that were not used to choose the
method, prepared like those above, each encoded by libjpeg-turbo, Jpegli and
jpeg-tracer at 4:2:0 and 4:4:4. Single files differ: at 16 bits about one in
sixteen has a lower PSNR than with Jpegli, by at most 0.11 dB. In Butteraugli
the two are close, with a small lead for jpeg-tracer on average and a tie on
4:4:4 files from libjpeg-turbo.

`tools/compare_decoders.py` repeats the measurement on your own images.

## How fast it is

Milliseconds per megapixel on one thread of a 2.3 GHz server processor, without
reading and writing files. Less is better. These are averages over five photos
of 9 to 56 megapixels, with quality 85 and 4:2:0.

| | jpeg-tracer | libjpeg-turbo 2.1.5 | Jpegli |
|---|---|---|---|
| Decode baseline | 3.0 | 3.0 | 5.9 |
| Decode progressive | 7.0 | 8.1 | 11.2 |
| Decode baseline, 8 bits, high precision | 8.3 | | |
| Encode progressive | 14.0 | 13.2 | 12.4 |
| Encode baseline | 11.5 | 5.8 | 5.7 |

All three choose instructions for the processor they run on. jpeg-tracer does it
only for the slowest steps of normal decoding, on x86-64 processors with AVX2.
Without AVX2, a baseline file takes 4.3 and a progressive one 8.4.

Decoding the usual kind of baseline file takes little more memory than the
pixels. Progressive files take two to three times as much, with every decoder.

`cargo run --release --example speed -- photo.jpg` measures your own photos.

## Versions

[CHANGELOG.md](CHANGELOG.md) says what has changed, and what the numbers mean.

## Goal

Quality at least that of [Jpegli](https://github.com/google/jpegli): for
the encoder, image quality at the same file size; for the decoder, the
precision of its high-bit-depth output. Both are reached on average. What is
left is tracked as
[milestones](https://github.com/Xzpy909/jpeg-tracer/milestones).

## Sources

Written from the specification, ITU-T T.81, with the color equations of ITU-T
T.871. Gain maps follow Google's Ultra HDR 1.1 description, Apple's article on
its HDR effect, and the layout of ISO 21496-1 metadata as Skia reads it. No
code was copied from other codecs. The precision of the inverse DCT and the
rounding of the chroma interpolation were chosen to give the same results as
libjpeg-turbo. The estimate behind high precision builds on a paper about
dequantization bias (doi:10.1109/ITCC.2000.844179). The numbers behind the
encoder's quantization were found by an automatic search against SSIMULACRA 2
and Butteraugli.

## License

Copyright 2026 xzpy. Either of [Apache License 2.0](LICENSE-APACHE) or
[MIT](LICENSE-MIT), at your option. [NOTICE](NOTICE) names the project and its
sources.
