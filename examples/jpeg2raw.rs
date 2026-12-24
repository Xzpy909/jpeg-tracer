//! Decodes a JPEG file to a PAM image, which every pixel format fits in.
//!
//! `cargo run --release --example jpeg2raw -- photo.jpg photo.pam`

use jpeg_tracer::PixelFormat;
use std::error::Error;
use std::io::Write;

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let (Some(input), Some(output)) = (args.next(), args.next()) else {
        return Err("usage: jpeg2raw INPUT.jpg OUTPUT.pam".into());
    };
    let image = jpeg_tracer::decode(&std::fs::read(input)?)?;
    if let Some(damage) = image.damage {
        eprintln!("damaged: {damage}");
    }
    let kind = match image.format {
        PixelFormat::Gray8 => "GRAYSCALE",
        PixelFormat::Rgb8 => "RGB",
        _ => "CMYK",
    };
    let mut file = std::fs::File::create(output)?;
    write!(
        file,
        "P7\nWIDTH {}\nHEIGHT {}\nDEPTH {}\nMAXVAL 255\nTUPLTYPE {kind}\nENDHDR\n",
        image.width,
        image.height,
        image.format.bytes_per_pixel(),
    )?;
    file.write_all(&image.data)?;
    Ok(())
}
