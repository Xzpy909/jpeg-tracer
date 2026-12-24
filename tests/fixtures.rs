//! Compares decoded pixels with those of libjpeg-turbo. The files come from
//! `tools/make_fixtures.py`.

use jpeg_tracer::{decode, Decoder, Error, PixelFormat};
use std::fs;
use std::path::PathBuf;

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    fs::read(path.join(name)).unwrap()
}

fn all_fixtures() -> Vec<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut names: Vec<String> = fs::read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter_map(|name| name.strip_suffix(".jpg").map(String::from))
        .collect();
    names.sort();
    assert!(names.len() > 20);
    names
}

/// Inserts bytes right after the start-of-image marker.
fn with_segment(jpeg: &[u8], segment: &[u8]) -> Vec<u8> {
    [&jpeg[..2], segment, &jpeg[2..]].concat()
}

/// Where the marker with this code is.
fn marker(jpeg: &[u8], code: u8) -> usize {
    jpeg.windows(2).position(|w| w == [0xFF, code]).unwrap()
}

#[test]
fn same_pixels_as_libjpeg_turbo() {
    for name in all_fixtures() {
        let jpeg = fixture(&format!("{name}.jpg"));
        let image = Decoder::new(&jpeg).strict(true).decode().expect(&name);
        assert!(
            image.data == fixture(&format!("{name}.raw")),
            "{name} differs"
        );
        let info = Decoder::new(&jpeg).info().unwrap();
        assert_eq!(
            (info.width, info.height, info.format),
            (image.width, image.height, image.format)
        );
        assert_eq!(info.progressive, name.contains("progressive"), "{name}");
        assert_eq!(
            image.to_rgb8().len(),
            (image.width * image.height * 3) as usize
        );
    }
}

#[test]
fn formats() {
    assert_eq!(
        decode(&fixture("gray.jpg")).unwrap().format,
        PixelFormat::Gray8
    );
    assert_eq!(
        decode(&fixture("rgb.jpg")).unwrap().format,
        PixelFormat::Rgb8
    );
    let cmyk = decode(&fixture("cmyk.jpg")).unwrap();
    assert_eq!(cmyk.format, PixelFormat::Cmyk8);
    assert!(cmyk.inverted_cmyk);
}

#[test]
fn metadata() {
    let jpeg = fixture("gray.jpg");
    // Two ICC chunks in the wrong order.
    let jpeg = with_segment(&jpeg, b"\xFF\xE2\x00\x12ICC_PROFILE\0\x01\x02ab");
    let jpeg = with_segment(&jpeg, b"\xFF\xE2\x00\x12ICC_PROFILE\0\x02\x02cd");
    let jpeg = with_segment(&jpeg, b"\xFF\xE1\x00\x0CExif\0\0MM\0*");
    let image = decode(&jpeg).unwrap();
    assert_eq!(image.icc_profile.as_deref(), Some(&b"abcd"[..]));
    assert_eq!(image.exif.as_deref(), Some(&b"MM\0*"[..]));
    assert_eq!(image.damage, None);
}

#[test]
fn height_after_the_scan() {
    let mut jpeg = fixture("gray.jpg");
    let frame = marker(&jpeg, 0xC0);
    let height = [jpeg[frame + 5], jpeg[frame + 6]];
    jpeg[frame + 5..frame + 7].fill(0);
    assert_eq!(decode(&jpeg), Err(Error::Invalid("image has no size")));
    let end = jpeg.len() - 2;
    jpeg.splice(end..end, [0xFF, 0xDC, 0, 4, height[0], height[1]]);
    let image = Decoder::new(&jpeg).strict(true).decode().unwrap();
    assert_eq!(image.data, fixture("gray.raw"));
}

#[test]
fn refuses_what_it_cannot_decode() {
    assert_eq!(decode(b""), Err(Error::NotJpeg));
    assert_eq!(decode(b"\x89PNG\r\n\x1a\n"), Err(Error::NotJpeg));

    let jpeg = fixture("gray.jpg");
    let limited = Decoder::new(&jpeg).max_pixels(35 * 27 - 1).decode();
    let (width, height) = (35, 27);
    assert_eq!(limited, Err(Error::TooLarge { width, height }));
    assert!(Decoder::new(&jpeg).max_pixels(35 * 27).decode().is_ok());

    let frame = marker(&jpeg, 0xC0);
    for code in [0xC3, 0xC5, 0xC9] {
        let mut other = jpeg.clone();
        other[frame + 1] = code;
        assert!(matches!(decode(&other), Err(Error::Unsupported(_))));
    }
}

#[test]
fn truncated_file_keeps_its_first_part() {
    let jpeg = fixture("sampling_1x1_baseline.jpg");
    let want = fixture("sampling_1x1_baseline.raw");
    let scan = marker(&jpeg, 0xDA);
    let cut = &jpeg[..scan + (jpeg.len() - scan) * 3 / 4];
    let image = decode(cut).unwrap();
    assert!(image.damage.is_some());
    let first_rows = 8 * 35 * 3;
    assert_eq!(image.data[..first_rows], want[..first_rows]);
    assert!(Decoder::new(cut).strict(true).decode().is_err());
}

#[test]
fn damage_ends_at_the_next_restart_marker() {
    // One restart marker per MCU: 16x16 pixels, three to a row.
    let jpeg = fixture("restart.jpg");
    let want = fixture("restart.raw");
    let first = marker(&jpeg, 0xD0);
    let second = marker(&jpeg, 0xD1);

    // Without the second MCU and its marker, only that MCU may change.
    let lost = [&jpeg[..first], &jpeg[second..]].concat();
    let image = decode(&lost).unwrap();
    assert!(image.damage.is_some());
    // Interpolated color reaches one pixel into the neighbors.
    let far = |i: usize| i / 3 / 35 > 16 || i / 3 % 35 < 15;
    for (i, (got, want)) in image.data.iter().zip(&want).enumerate() {
        assert!(!far(i) || got == want, "value {i}");
    }
    assert_ne!(image.data, want);
}

/// Decoding damaged files may fail, but must not panic, and an image must
/// have the right amount of data.
#[test]
fn damaged_files_never_panic() {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut random = move |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 16) as usize % below
    };
    let check = |jpeg: &[u8]| {
        if let Ok(image) = Decoder::new(jpeg).max_pixels(1 << 16).decode() {
            let pixels = image.width as usize * image.height as usize;
            assert_eq!(image.data.len(), pixels * image.format.bytes_per_pixel());
        }
    };
    for name in all_fixtures() {
        let jpeg = fixture(&format!("{name}.jpg"));
        for length in (0..jpeg.len()).step_by(7) {
            check(&jpeg[..length]);
        }
        for _ in 0..300 {
            let mut bad = jpeg.clone();
            for _ in 0..random(4) + 1 {
                let at = random(bad.len());
                match random(4) {
                    0 => bad[at] = random(256) as u8,
                    1 => bad[at] ^= 1 << random(8),
                    2 => bad[at] = 0xFF,
                    _ => {
                        let end = (at + random(40)).min(bad.len());
                        bad.drain(at..end);
                    }
                }
            }
            check(&bad);
        }
    }
}
