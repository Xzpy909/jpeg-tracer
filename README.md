# jpeg-tracer

A JPEG codec in Rust with no dependencies and no unsafe code. The decoder
works; the encoder is planned.

```rust
let bytes = std::fs::read("photo.jpg")?;
let image = jpeg_tracer::decode(&bytes)?;
println!("{}x{} {:?}", image.width, image.height, image.format);
let rgb: Vec<u8> = image.to_rgb8();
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

## How exact it is

For undamaged files the pixels are meant to be identical to those of
libjpeg-turbo with its default settings. `tests/fixtures` checks this on small
generated files. To check it on your own photos:

```sh
pip install pillow numpy
python3 tools/compare.py path/to/photos
```

## Goals

- **Encoder** in the same crate, sharing the tables and color conversion.
- **Quality at least that of [Jpegli](https://github.com/google/jpegli)**: for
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
code was copied from other decoders. The precision of the inverse DCT and the
rounding of the chroma interpolation were chosen to give the same results as
libjpeg-turbo.

## License

Either of [Apache License 2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your
option.
