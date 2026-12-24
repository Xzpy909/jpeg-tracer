//! Decodes a JPEG file to a PAM image, which every pixel format fits in.
//!
//! `cargo run --release --example jpeg2raw -- photo.jpg photo.pam -16`
//!
//! `-p` decodes with high precision, `-16` does so with 16 bits per sample.

use jpeg_tracer::Decoder;
use std::error::Error;
use std::io::Write;

fn main() -> Result<(), Box<dyn Error>> {
    let usage = "usage: jpeg2raw INPUT.jpg OUTPUT.pam [-p | -16]";
    let mut args = std::env::args_os().skip(1);
    let (input, output) = args.next().zip(args.next()).ok_or(usage)?;
    let (mut precise, mut deep) = (false, false);
    for option in args {
        match option.to_str() {
            Some("-p") => precise = true,
            Some("-16") => deep = true,
            _ => return Err(usage.into()),
        }
    }

    let file = std::fs::read(input)?;
    let decoder = Decoder::new(&file).high_precision(precise);
    let (width, height, channels, max, data, damage) = if deep {
        let image = decoder.decode16()?;
        let data = image.data.iter().flat_map(|v| v.to_be_bytes()).collect();
        let channels = image.format.channels();
        (
            image.width,
            image.height,
            channels,
            65535,
            data,
            image.damage,
        )
    } else {
        let image = decoder.decode()?;
        let channels = image.format.bytes_per_pixel();
        (
            image.width,
            image.height,
            channels,
            255,
            image.data,
            image.damage,
        )
    };
    if let Some(damage) = damage {
        eprintln!("damaged: {damage}");
    }
    let kind = match channels {
        1 => "GRAYSCALE",
        3 => "RGB",
        _ => "CMYK",
    };
    let mut file = std::fs::File::create(output)?;
    write!(
        file,
        "P7\nWIDTH {width}\nHEIGHT {height}\nDEPTH {channels}\nMAXVAL {max}\nTUPLTYPE {kind}\nENDHDR\n",
    )?;
    file.write_all(&data)?;
    Ok(())
}
