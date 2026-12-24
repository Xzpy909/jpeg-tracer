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
  scan
- Grayscale, YCbCr from RGB, and CMYK
- 4:4:4, 4:2:2, 4:4:0 and 4:2:0 chroma subsampling. The default is 4:2:0 below
  quality 90 and 4:4:4 from there on
- Restart markers, ICC profile and Exif data

Quality runs from 1 to 100 on the scale of libjpeg, with the same quantization
tables. Colors and the DCT are computed in floating point and rounded only
once.

## How good its files are

File size at the same score, relative to libjpeg-turbo (progressive) with the
same subsampling. Less is better. Averages over 12 photos scaled down to about
0.8 megapixels, each over those photos that reach the score:

| SSIMULACRA 2 score | 60 | 70 | 80 | 85 | 90 |
|---|---|---|---|---|---|
| jpeg-tracer 4:2:0 | 0.99 | 0.98 | 0.99 | 1.00 | 1.01 |
| Jpegli 4:2:0 | 0.77 | 0.81 | 0.84 | 0.85 | 0.87 |
| jpeg-tracer 4:4:4 | 0.99 | 0.99 | 0.99 | 1.00 | 1.01 |
| Jpegli 4:4:4 | 0.73 | 0.78 | 0.81 | 0.86 | 0.96 |

So the encoder is level with libjpeg-turbo, and Jpegli is still clearly ahead.
Butteraugli gives the same picture. `tools/compare_encoders.py` repeats the
measurement on your own images.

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
libjpeg-turbo.

## License

Either of [Apache License 2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your
option.
