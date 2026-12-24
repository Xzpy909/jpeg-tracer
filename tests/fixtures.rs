//! Compares decoded pixels with those of libjpeg-turbo. The files come from
//! `tools/make_fixtures.py`.

use jpeg_tracer::{decode, Decoder, Error, GainMapMetadata, PixelFormat, PixelFormat16};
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
fn same_pixels_in_one_go_and_in_two_steps() {
    // Files whose only scan is followed by the end of the image are decoded a
    // few rows at a time. A comment in between prevents that.
    for name in all_fixtures() {
        let jpeg = fixture(&format!("{name}.jpg"));
        let (rest, end) = jpeg.split_at(jpeg.len() - 2);
        assert_eq!(end, [0xFF, 0xD9]);
        let longer = [rest, &segment(0xFE, b"comment"), end].concat();
        assert_eq!(decode(&jpeg).unwrap(), decode(&longer).unwrap(), "{name}");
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

    let decode16 = |name| Decoder::new(&fixture(name)).decode16().unwrap();
    assert_eq!(decode16("gray.jpg").format, PixelFormat16::Gray16);
    assert_eq!(decode16("rgb.jpg").format, PixelFormat16::Rgb16);
    let deep = decode16("cmyk.jpg");
    assert_eq!(deep.format, PixelFormat16::Cmyk16);
    assert!(deep.inverted_cmyk);
    let mut squares = 0.0;
    let small = cmyk.to_rgb8();
    for (&deep, &small) in deep.to_rgb16().iter().zip(&small) {
        squares += (f64::from(deep) / 257.0 - f64::from(small)).powi(2);
    }
    assert!((squares / small.len() as f64).sqrt() < 6.0);
}

/// High precision may differ from the reference, but not by much, and the two
/// depths must agree.
#[test]
fn high_precision_stays_close() {
    for name in all_fixtures() {
        // Coarse quantization leaves the most room for other choices, and
        // color at a quarter of the resolution is interpolated here only.
        let limit = match name.as_str() {
            "low_quality" => 30.0,
            _ if name.contains("x4") || name.contains("_4x") => 10.0,
            _ => 6.0,
        };
        let jpeg = fixture(&format!("{name}.jpg"));
        let deep = Decoder::new(&jpeg).strict(true).decode16().unwrap();
        let precise = Decoder::new(&jpeg).high_precision(true).decode().unwrap();
        let want = fixture(&format!("{name}.raw"));
        assert_eq!(deep.data.len(), want.len());
        assert_eq!(precise.data.len(), want.len());

        let mut squares = 0.0;
        for ((&deep, &precise), &want) in deep.data.iter().zip(&precise.data).zip(&want) {
            let value = f64::from(deep) / 257.0;
            assert!((value - f64::from(precise)).abs() < 0.51, "{name}");
            squares += (value - f64::from(want)).powi(2);
        }
        let error = (squares / want.len() as f64).sqrt();
        assert!(error < limit, "{name}: {error}");
    }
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

fn segment(code: u8, content: &[u8]) -> Vec<u8> {
    let length = (content.len() as u16 + 2).to_be_bytes();
    [&[0xFF, code], &length[..], content].concat()
}

fn with_xmp(jpeg: &[u8], xmp: &str) -> Vec<u8> {
    let content = format!("http://ns.adobe.com/xap/1.0/\0{xmp}");
    with_segment(jpeg, &segment(0xE1, content.as_bytes()))
}

/// Puts `extra` after `jpeg` and lists both in an MPF index. The index is wrong
/// by `error` bytes.
fn with_mpf(jpeg: &[u8], extra: &[u8], error: u32) -> Vec<u8> {
    let mut mpf = b"MPF\0II*\0\x08\0\0\0".to_vec();
    mpf.extend(b"\x01\0\x02\xB0\x07\0\x20\0\0\0\x1A\0\0\0\0\0\0\0");
    mpf.extend([0; 16]);
    // The segment starts at byte 2 and the offset counts from 8 bytes in.
    let offset = (jpeg.len() + 4 + mpf.len() + 16 - 10) as u32 + error;
    mpf.extend([[0; 4], [0; 4], offset.to_le_bytes(), [0; 4]].concat());
    [&with_segment(jpeg, &segment(0xE2, &mpf)), extra].concat()
}

const ULTRA_HDR: &str = "<rdf:Description hdrgm:Version=\"1.0\" hdrgm:GainMapMax=\"2.5\" \
    hdrgm:GainMapMin=\"-0.5\" hdrgm:HDRCapacityMax=\"3\" hdrgm:OffsetHDR=\"0\"/>";

#[test]
fn gain_map_ultra_hdr() {
    let photo = fixture("rgb.jpg");
    let preview = fixture("tiny.jpg");
    let map = with_xmp(&fixture("gray.jpg"), ULTRA_HDR);
    let files = [
        with_mpf(&photo, &map, 0),
        // A wrong index, and none.
        with_mpf(&photo, &map, 1),
        [&photo[..], &[0; 5], &map].concat(),
    ];
    for file in files {
        // The photo is the same with a map behind it.
        let image = Decoder::new(&file).strict(true).decode().unwrap();
        assert_eq!(image.data, fixture("rgb.raw"));
        let map = Decoder::new(&file).gain_map().unwrap().unwrap();
        assert_eq!(map.image.data, fixture("gray.raw"));
        let GainMapMetadata::Iso(iso) = map.metadata else {
            panic!("{:?}", map.metadata);
        };
        assert_eq!((iso.base_headroom, iso.alternate_headroom), (0.0, 3.0));
        assert_eq!((iso.min, iso.max), ([-0.5; 3], [2.5; 3]));
        assert_eq!(iso.gamma, [1.0; 3]);
        assert_eq!(iso.base_offset, [1.0 / 64.0; 3]);
        assert_eq!(iso.alternate_offset, [0.0; 3]);
        assert!(iso.use_base_color_space);
    }
    for file in [photo.clone(), with_mpf(&photo, &preview, 0)] {
        assert_eq!(Decoder::new(&file).gain_map(), Ok(None));
    }
    // A map that cannot be decoded is an error, not a photo without one.
    let mut lossless = map.clone();
    let frame = marker(&lossless, 0xC0);
    lossless[frame + 1] = 0xC3;
    assert_eq!(
        Decoder::new(&with_mpf(&photo, &lossless, 0)).gain_map(),
        Err(Error::Unsupported("lossless"))
    );
}

#[test]
fn gain_map_with_hdr_photo() {
    let xmp = ULTRA_HDR.replace("/>", " hdrgm:BaseRenditionIsHDR=\"True\"/>");
    let map = with_xmp(&fixture("gray.jpg"), &xmp);
    let file = with_mpf(&fixture("rgb.jpg"), &map, 0);
    let map = Decoder::new(&file).gain_map().unwrap().unwrap();
    let GainMapMetadata::Iso(iso) = map.metadata else {
        panic!("{:?}", map.metadata);
    };
    assert_eq!((iso.base_headroom, iso.alternate_headroom), (3.0, 0.0));
    assert_eq!(iso.base_offset, [0.0; 3]);
    assert_eq!(iso.alternate_offset, [1.0 / 64.0; 3]);
}

#[test]
fn gain_map_iso() {
    // Three channels, in the color space of the map.
    let mut content = b"urn:iso:std:iso:ts:21496:-1\0\0\0\0\0\x80".to_vec();
    let numbers = [0, 6]
        .into_iter()
        .chain((0..3).flat_map(|c| [-c, 4 + c, 2, 1, -1]));
    for number in numbers {
        content.extend(i32::to_be_bytes(number));
        content.extend(2u32.to_be_bytes());
    }
    // ISO metadata wins over XMP.
    let map = with_xmp(&fixture("gray.jpg"), ULTRA_HDR);
    let gain_map = |content: &[u8]| {
        let map = with_segment(&map, &segment(0xE2, content));
        let file = with_mpf(&fixture("rgb.jpg"), &map, 0);
        let map = Decoder::new(&file).gain_map().unwrap().unwrap();
        match map.metadata {
            GainMapMetadata::Iso(iso) => iso,
            other => panic!("{other:?}"),
        }
    };
    let iso = gain_map(&content);
    assert_eq!((iso.base_headroom, iso.alternate_headroom), (0.0, 3.0));
    assert_eq!(iso.min, [0.0, -0.5, -1.0]);
    assert_eq!(iso.max, [2.0, 2.5, 3.0]);
    assert_eq!(iso.gamma, [1.0; 3]);
    assert_eq!(iso.base_offset, [0.5; 3]);
    assert_eq!(iso.alternate_offset, [-0.5; 3]);
    assert!(!iso.use_base_color_space);
    // Cut short, it is passed over.
    let iso = gain_map(&content[..content.len() - 1]);
    assert_eq!(iso.max, [2.5; 3]);
}

#[test]
fn gain_map_apple() {
    let kind = "<a>urn:com:apple:photo:2020:aux:hdrgainmap</a>";
    let headroom = "<HDRGainMap:HDRGainMapHeadroom>4.25</HDRGainMap:HDRGainMapHeadroom>";
    for (xmp, headroom) in [
        (kind.to_string(), None),
        (format!("{kind}{headroom}"), Some(4.25)),
    ] {
        let map = with_xmp(&fixture("gray.jpg"), &xmp);
        let file = with_mpf(&fixture("rgb.jpg"), &map, 0);
        let map = Decoder::new(&file).gain_map().unwrap().unwrap();
        assert_eq!(map.metadata, GainMapMetadata::Apple { headroom });
    }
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
            let deep = Decoder::new(jpeg).decode16().unwrap();
            assert_eq!(deep.data.len(), image.data.len());
        }
        let _ = Decoder::new(jpeg).max_pixels(1 << 16).gain_map();
    };
    let map = with_xmp(&fixture("tiny.jpg"), ULTRA_HDR);
    let with_map = with_mpf(&fixture("tiny.jpg"), &map, 0);
    let fixtures = all_fixtures().into_iter();
    let fixtures = fixtures.map(|name| fixture(&format!("{name}.jpg")));
    for jpeg in fixtures.chain([with_map]) {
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
