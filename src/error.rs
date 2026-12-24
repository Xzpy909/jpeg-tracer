use std::fmt;

/// Why a file could not be decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The data does not start with a JPEG start-of-image marker.
    NotJpeg,
    /// The file uses a part of JPEG this decoder does not support.
    Unsupported(&'static str),
    /// The file breaks the format in a way that leaves nothing to decode, or
    /// it is damaged and [`Decoder::strict`](crate::Decoder::strict) is on.
    Invalid(&'static str),
    /// The image has more pixels than
    /// [`Decoder::max_pixels`](crate::Decoder::max_pixels) allows.
    TooLarge {
        /// Width in the header.
        width: u32,
        /// Height in the header.
        height: u32,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotJpeg => f.write_str("not a JPEG file"),
            Error::Unsupported(what) => write!(f, "unsupported JPEG: {what}"),
            Error::Invalid(what) => write!(f, "invalid JPEG: {what}"),
            Error::TooLarge { width, height } => {
                write!(f, "image of {width}x{height} is over the pixel limit")
            }
        }
    }
}

impl std::error::Error for Error {}

/// Why an image could not be encoded.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncodeError {
    /// Width and height must be 1 to 65535.
    BadSize {
        /// Width asked for.
        width: u32,
        /// Height asked for.
        height: u32,
    },
    /// The pixel data does not have the length that the size and the format
    /// ask for.
    BadLength {
        /// Bytes needed.
        expected: usize,
        /// Bytes given.
        actual: usize,
    },
    /// The ICC profile or the Exif data is larger than a JPEG file can hold.
    MetadataTooLarge(&'static str),
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EncodeError::BadSize { width, height } => {
                write!(f, "a JPEG file cannot be {width}x{height}")
            }
            EncodeError::BadLength { expected, actual } => {
                write!(f, "expected {expected} bytes of pixels, got {actual}")
            }
            EncodeError::MetadataTooLarge(what) => write!(f, "{what} too large for a JPEG file"),
        }
    }
}

impl std::error::Error for EncodeError {}
