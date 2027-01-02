//! Encodes images and reads them back with the decoder, which in turn is
//! compared with libjpeg-turbo in `fixtures.rs`.

use jpeg_tracer::{Decoder, EncodeError, Encoder, Image, PixelFormat, Subsampling};

const FORMATS: [PixelFormat; 3] = [PixelFormat::Gray8, PixelFormat::Rgb8, PixelFormat::Cmyk8];
const SUBSAMPLINGS: [Subsampling; 4] = [
    Subsampling::Yuv444,
    Subsampling::Yuv422,
    Subsampling::Yuv440,
    Subsampling::Yuv420,
];

/// Waves with a hard edge and some noise.
fn picture(width: u32, height: u32, format: PixelFormat) -> Vec<u8> {
    let channels = format.bytes_per_pixel();
    let mut noise = 1u32;
    let mut pixels = Vec::new();
    for y in 0..height {
        for x in 0..width {
            for c in 0..channels {
                noise = noise.wrapping_mul(1_103_515_245).wrapping_add(12345);
                let wave = (x as f32 / (9 + c) as f32 + y as f32 / 13.0).sin() * 100.0;
                let edge = if x > width / 2 { 20.0 } else { 0.0 };
                pixels.push((120.0 + wave + edge + (noise >> 28) as f32) as u8);
            }
        }
    }
    pixels
}

fn read(jpeg: &[u8]) -> Image {
    Decoder::new(jpeg).strict(true).decode().unwrap()
}

/// Root of the mean squared difference.
fn error(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let square = |(&a, &b): (&u8, &u8)| f64::from(a.abs_diff(b)).powi(2);
    (a.iter().zip(b).map(square).sum::<f64>() / a.len() as f64).sqrt()
}

#[test]
fn every_kind_of_file_reads_back() {
    let sizes = [(1, 1), (8, 8), (17, 3), (3, 33), (35, 27), (64, 48)];
    for (width, height) in sizes {
        for format in FORMATS {
            let pixels = picture(width, height, format);
            for subsampling in SUBSAMPLINGS {
                for restart_rows in [0, 1, 2] {
                    let encoder = Encoder::new(width, height, format)
                        .subsampling(subsampling)
                        .restart_rows(restart_rows);
                    let progressive = read(&encoder.encode(&pixels).unwrap());
                    assert_eq!((progressive.width, progressive.height), (width, height));
                    assert_eq!(progressive.format, format);
                    let baseline = encoder.progressive(false).encode(&pixels).unwrap();
                    assert!(!Decoder::new(&baseline).info().unwrap().progressive);
                    // Both kinds hold the same coefficients.
                    assert!(progressive.data == read(&baseline).data);
                }
            }
        }
    }
}

#[test]
fn quality_sets_the_error() {
    for format in FORMATS {
        let pixels = picture(64, 48, format);
        let encoder = Encoder::new(64, 48, format).inverted_cmyk(true);
        let mut last = (usize::MAX, 0.0);
        for (quality, limit) in [(100, 1.0), (90, 4.5), (50, 25.0), (10, 35.0)] {
            let jpeg = encoder.clone().quality(quality).encode(&pixels).unwrap();
            let error = error(&read(&jpeg).data, &pixels);
            assert!(error < limit, "{format:?} {quality}: {error}");
            assert!(jpeg.len() < last.0 && error > last.1);
            last = (jpeg.len(), error);
        }
    }
}

/// No step of the quality makes files much larger than the one before.
#[test]
fn files_grow_evenly() {
    for format in FORMATS {
        let pixels = picture(200, 120, format);
        let encoder = Encoder::new(200, 120, format).subsampling(Subsampling::Yuv444);
        let sizes: Vec<f64> = (70..=99)
            .map(|quality| encoder.clone().quality(quality).encode(&pixels))
            .map(|jpeg| jpeg.unwrap().len() as f64)
            .collect();
        for (quality, sizes) in (71..).zip(sizes.windows(2)) {
            let growth = sizes[1] / sizes[0];
            assert!(growth >= 1.0, "{format:?} {quality}: {growth}");
            assert!(growth < 1.3, "{format:?} {quality}: {growth}");
        }
    }
}

#[test]
fn color_resolution_follows_quality() {
    let pixels = picture(48, 32, PixelFormat::Rgb8);
    let encoder = |quality| Encoder::new(48, 32, PixelFormat::Rgb8).quality(quality);
    for (quality, subsampling) in [(89, Subsampling::Yuv420), (90, Subsampling::Yuv444)] {
        let explicit = encoder(quality).subsampling(subsampling).encode(&pixels);
        assert_eq!(encoder(quality).encode(&pixels), explicit);
    }
}

/// Black and white noise at full quality has the largest coefficients.
#[test]
fn extreme_pixels() {
    let mut state = 1u32;
    let pixels: Vec<u8> = (0..64 * 64 * 3)
        .map(|_| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            if state >> 30 & 1 == 0 {
                0
            } else {
                255
            }
        })
        .collect();
    let stripes: Vec<u8> = (0..64 * 64 * 3)
        .map(|i| if (i / 3 % 64 + 2) / 2 % 4 < 2 { 0 } else { 255 })
        .collect();
    for pixels in [pixels, stripes] {
        for progressive in [false, true] {
            let encoder = Encoder::new(64, 64, PixelFormat::Rgb8);
            let encoder = encoder.quality(100).progressive(progressive);
            let image = read(&encoder.encode(&pixels).unwrap());
            assert!(error(&image.data, &pixels) < 1.5);
        }
    }
}

/// Progressive files send most of luma in one, two or three passes.
#[test]
fn every_number_of_passes_reads_back() {
    let pixels = picture(200, 120, PixelFormat::Rgb8);
    let mut seen = Vec::new();
    for quality in [80, 85, 90, 93, 96] {
        let encoder = Encoder::new(200, 120, PixelFormat::Rgb8).quality(quality);
        let jpeg = encoder.encode(&pixels).unwrap();
        let baseline = encoder.progressive(false).encode(&pixels).unwrap();
        assert!(read(&jpeg).data == read(&baseline).data);
        // Scans of the first component alone that start at coefficient 3.
        let is_pass = |w: &&[u8]| w[..6] == [0xFF, 0xDA, 0, 8, 1, 1] && w[7] == 3;
        seen.push(jpeg.windows(8).filter(is_pass).count());
    }
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen, [1, 2, 3]);
}

/// Many blocks without detail make the longest runs of a progressive file.
#[test]
fn large_flat_image() {
    let (width, height) = (2048, 1100);
    let mut pixels = vec![90; width * height];
    let last = pixels.len() - 1;
    pixels[last] = 255;
    let encoder = Encoder::new(width as u32, height as u32, PixelFormat::Gray8);
    let jpeg = encoder.quality(100).encode(&pixels).unwrap();
    // One bit per block for DC, and next to nothing for AC.
    assert!(jpeg.len() < width * height / 64 / 8 + 500);
    assert!(error(&read(&jpeg).data, &pixels) < 0.01);
}

#[test]
fn restart_markers_limit_damage() {
    let pixels = picture(64, 64, PixelFormat::Gray8);
    let encoder = Encoder::new(64, 64, PixelFormat::Gray8)
        .progressive(false)
        .restart_rows(2);
    let mut jpeg = encoder.encode(&pixels).unwrap();
    let whole = read(&jpeg);
    let marker = |code| jpeg.windows(2).position(|w| w == [0xFF, code]).unwrap();
    let (first, second) = (marker(0xD0), marker(0xD1));
    jpeg.drain(first + 2..second);
    let image = jpeg_tracer::decode(&jpeg).unwrap();
    assert!(image.damage.is_some());
    assert!(image.data[..64 * 16] == whole.data[..64 * 16]);
    assert!(image.data[64 * 16..64 * 32] != whole.data[64 * 16..64 * 32]);
    assert!(image.data[64 * 32..] == whole.data[64 * 32..]);
}

#[test]
fn metadata() {
    let profile: Vec<u8> = (0..150_000u32).map(|i| (i % 251) as u8).collect();
    let exif = b"MM\0*\0\0\0\x08";
    for format in FORMATS {
        let encoder = Encoder::new(5, 5, format).icc_profile(&profile).exif(exif);
        let pixels = picture(5, 5, format);
        let image = read(&encoder.encode(&pixels).unwrap());
        assert_eq!(image.icc_profile.as_deref(), Some(&profile[..]));
        assert_eq!(image.exif.as_deref(), Some(&exif[..]));
        assert_eq!(image.inverted_cmyk, format == PixelFormat::Cmyk8);
    }
    let plain = Encoder::new(5, 5, PixelFormat::Gray8).icc_profile(&[]);
    let image = read(&plain.encode(&[7; 25]).unwrap());
    assert_eq!(image.icc_profile, None);
}

#[test]
fn cmyk_files_are_always_inverted() {
    let pixels = picture(20, 20, PixelFormat::Cmyk8);
    let inverted: Vec<u8> = pixels.iter().map(|v| 255 - v).collect();
    let encoder = Encoder::new(20, 20, PixelFormat::Cmyk8).quality(100);
    let jpeg = encoder.encode(&pixels).unwrap();
    assert_eq!(encoder.inverted_cmyk(true).encode(&inverted).unwrap(), jpeg);
    let image = read(&jpeg);
    assert!(image.inverted_cmyk);
    assert!(error(&image.data, &inverted) < 1.0);
}

#[test]
fn refuses_what_a_file_cannot_hold() {
    let encode = |width, height, length| {
        Encoder::new(width, height, PixelFormat::Gray8).encode(&vec![0; length])
    };
    for (width, height) in [(0, 1), (1, 0), (65536, 1), (1, 65536)] {
        assert_eq!(
            encode(width, height, (width * height) as usize),
            Err(EncodeError::BadSize { width, height })
        );
    }
    let (expected, actual) = (12, 11);
    assert_eq!(
        encode(4, 3, 11),
        Err(EncodeError::BadLength { expected, actual })
    );
    for (width, height) in [(65535, 1), (1, 65535)] {
        let jpeg = encode(width, height, 65535).unwrap();
        assert_eq!(read(&jpeg).data.len(), 65535);
    }

    let encoder = Encoder::new(1, 1, PixelFormat::Gray8);
    let exif = vec![0; 65528];
    assert!(encoder.clone().exif(&exif[1..]).encode(&[0]).is_ok());
    let too_large = encoder.clone().exif(&exif).encode(&[0]);
    assert!(matches!(too_large, Err(EncodeError::MetadataTooLarge(_))));
    let profile = vec![0; 65519 * 255 + 1];
    assert!(encoder
        .clone()
        .icc_profile(&profile[1..])
        .encode(&[0])
        .is_ok());
    let too_large = encoder.icc_profile(&profile).encode(&[0]);
    assert!(matches!(too_large, Err(EncodeError::MetadataTooLarge(_))));
}
