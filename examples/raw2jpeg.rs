//! Encodes a PAM image, as `jpeg2raw` writes it, or a binary PPM or PGM.
//!
//! `cargo run --release --example raw2jpeg -- photo.pam photo.jpg -q 90 -s 420 -b`
//!
//! `-q` is the quality, `-s` the subsampling (444, 422, 440 or 420), `-r` the
//! number of MCU rows between restart markers, `-b` asks for a baseline file.

use jpeg_tracer::{Encoder, PixelFormat, Subsampling};
use std::error::Error;

/// Splits a file into width, height, channels and pixels.
fn read_netpbm(data: &[u8]) -> Option<(u32, u32, u32, &[u8])> {
    let pam = data.starts_with(b"P7");
    let mut numbers = Vec::new();
    let mut pos = 2;
    loop {
        let length = data[pos..].iter().position(u8::is_ascii_whitespace)?;
        let word = std::str::from_utf8(&data[pos..pos + length]).ok()?;
        pos += length + 1;
        if let Ok(number) = word.parse() {
            numbers.push(number);
        }
        if word == "ENDHDR" || !pam && numbers.len() == 3 {
            break;
        }
    }
    let channels = match &data[..2] {
        b"P5" => 1,
        b"P6" => 3,
        b"P7" => *numbers.get(2)?,
        _ => return None,
    };
    Some((*numbers.first()?, *numbers.get(1)?, channels, &data[pos..]))
}

fn main() -> Result<(), Box<dyn Error>> {
    let usage = "usage: raw2jpeg INPUT.pam OUTPUT.jpg [-q QUALITY] [-s 420] [-r ROWS] [-b]";
    let mut args = std::env::args().skip(1);
    let (input, output) = args.next().zip(args.next()).ok_or(usage)?;
    let data = std::fs::read(input)?;
    let (width, height, channels, pixels) = read_netpbm(&data).ok_or("not a PAM, PPM or PGM")?;
    let format = match channels {
        1 => PixelFormat::Gray8,
        3 => PixelFormat::Rgb8,
        4 => PixelFormat::Cmyk8,
        _ => return Err("only gray, RGB and CMYK images work".into()),
    };
    let mut encoder = Encoder::new(width, height, format);
    while let Some(option) = args.next() {
        encoder = match option.as_str() {
            "-b" => encoder.progressive(false),
            "-q" => encoder.quality(args.next().ok_or(usage)?.parse()?),
            "-r" => encoder.restart_rows(args.next().ok_or(usage)?.parse()?),
            "-s" => encoder.subsampling(match args.next().as_deref() {
                Some("444") => Subsampling::Yuv444,
                Some("422") => Subsampling::Yuv422,
                Some("440") => Subsampling::Yuv440,
                Some("420") => Subsampling::Yuv420,
                _ => return Err(usage.into()),
            }),
            _ => return Err(usage.into()),
        };
    }
    std::fs::write(output, encoder.encode(pixels)?)?;
    Ok(())
}
