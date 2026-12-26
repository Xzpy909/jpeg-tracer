//! A JPEG codec with no dependencies, written from ITU-T T.81.
//!
//! The decoder reads baseline, extended sequential and progressive
//! Huffman-coded files with 8 bits per sample: grayscale, YCbCr, RGB, CMYK and
//! YCCK.
//!
//! ```no_run
//! let bytes = std::fs::read("photo.jpg")?;
//! let image = jpeg_tracer::decode(&bytes)?;
//! println!("{}x{} {:?}", image.width, image.height, image.format);
//! let rgb: Vec<u8> = image.to_rgb8();
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! [`Encoder`] writes baseline and progressive files in grayscale, YCbCr and
//! CMYK.
//!
//! # Precision
//!
//! [`Decoder::decode`] gives the same pixels as libjpeg-turbo.
//! [`Decoder::high_precision`] and, with 16 bits per sample,
//! [`Decoder::decode16`] come closer to the original image.
//!
//! # HDR photos
//!
//! Phones store HDR photos as a normal photo plus a gain map.
//! [`Decoder::gain_map`] returns the map and its settings. Applying it is up to
//! the caller.
//!
//! # Damaged files
//!
//! A truncated or corrupt file still gives an image whenever its header is
//! usable. What could not be read is filled with gray, and
//! [`Image::damage`] says what went wrong first. [`Decoder::strict`] turns
//! that into an error instead.

#[cfg(target_arch = "x86_64")]
mod avx2;
mod color;
mod decode;
mod encode;
mod error;
mod frame;
mod lanes;
mod tables;

pub use decode::{
    Decoder, GainMap, GainMapMetadata, Image, Image16, Info, IsoGainMap, PixelFormat, PixelFormat16,
};
pub use encode::{Encoder, Subsampling};
pub use error::{EncodeError, Error};

/// Decodes a JPEG file with the default settings.
///
/// Shorthand for `Decoder::new(data).decode()`.
pub fn decode(data: &[u8]) -> Result<Image, Error> {
    Decoder::new(data).decode()
}
