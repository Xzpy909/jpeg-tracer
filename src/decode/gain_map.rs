//! Gain maps: a second JPEG after the main image that tells how much brighter
//! each part of the photo gets on an HDR screen.
//!
//! The Multi-Picture Format (MPF, CIPA DC-007) index in the main image says
//! where the other images are. The gain map's own metadata says how to use it,
//! in one of three forms: ISO 21496-1, Ultra HDR (Adobe's XMP properties) or
//! Apple's.

use super::bits::find_marker;
use super::{Decoder, Image, State};
use crate::error::Error;

/// Photos have two or three images. The limit keeps a made-up index from
/// having the same data read thousands of times.
const MAX_IMAGES: usize = 32;

/// The gain map of a photo. See [`Decoder::gain_map`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct GainMap {
    /// The map itself, often smaller than the photo. Gray, or RGB with one map
    /// per channel.
    pub image: Image,
    /// How to apply it.
    pub metadata: GainMapMetadata,
}

/// How to apply a gain map. Pixel values are linear light in both formulas,
/// with 1.0 for the white of a normal screen.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum GainMapMetadata {
    /// ISO 21496-1 or Ultra HDR.
    Iso(IsoGainMap),
    /// Apple's own form, from iPhones.
    ///
    /// `hdr = photo * (1 + (headroom - 1) * map)`, where `map` is the map's
    /// value made linear with the Rec. 709 transfer function.
    Apple {
        /// How many times brighter than normal white the photo gets. `None`
        /// when the file does not say.
        headroom: Option<f32>,
    },
}

/// Settings of an ISO 21496-1 or Ultra HDR gain map. Arrays are for red, green
/// and blue.
///
/// With `map` as the map's value from 0 to 1:
///
/// ```text
/// gain = min + (max - min) * map ^ (1 / gamma)
/// hdr = (photo + base_offset) * 2 ^ (gain * weight) - alternate_offset
/// ```
///
/// `weight` goes from 0 to 1 as the headroom of the screen, as a power of two,
/// goes from `base_headroom` to `alternate_headroom`.
///
/// When `base_headroom` is the larger one, the photo itself is HDR and the map
/// leads to the SDR version. `weight` then goes from 0 to -1.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct IsoGainMap {
    /// Headroom the photo was made for, as a power of two. 0 is SDR.
    pub base_headroom: f32,
    /// Headroom at which the map applies fully, as a power of two.
    pub alternate_headroom: f32,
    /// Gain where the map is 0, as a power of two.
    pub min: [f32; 3],
    /// Gain where the map is 1, as a power of two.
    pub max: [f32; 3],
    /// Gamma of the map's values.
    pub gamma: [f32; 3],
    /// Added to the photo before the gain.
    pub base_offset: [f32; 3],
    /// Subtracted after the gain.
    pub alternate_offset: [f32; 3],
    /// Whether to apply the map in the photo's color space. Otherwise it is
    /// the one of the map's own color profile.
    pub use_base_color_space: bool,
}

/// Finds and decodes the gain map that belongs to the file of `decoder`.
pub fn read(decoder: &Decoder) -> Result<Option<GainMap>, Error> {
    let mut main = State::new(decoder);
    main.read_segments(true)?;
    let data = decoder.data;

    let read_at = |at: usize| {
        let part = Decoder {
            data: data.get(at..)?,
            ..decoder.clone()
        };
        let mut state = State::new(&part);
        // An error matters only if this is the gain map, and then decoding it
        // gives the same one.
        let _ = state.read_segments(true);
        let metadata = metadata(&state, main.exif)?;
        Some(part.decode().map(|image| GainMap { image, metadata }))
    };
    let listed = main.mpf.map(|at| listed_images(data, at));
    listed
        .into_iter()
        .flatten()
        .find_map(read_at)
        // Editors that do not know MPF leave wrong positions behind.
        .or_else(|| read_at(next_image(data)?))
        .transpose()
}

/// Positions of the images after the first in the MPF index at `start`.
fn listed_images(data: &[u8], start: usize) -> Vec<usize> {
    let positions = || {
        let tiff = Tiff::new(data.get(start..)?)?;
        let entry = tiff.entry(tiff.offset(4)?, 0xB002)?;
        let list = tiff.offset(entry + 8)?;
        let count = tiff.u32(entry + 4)? as usize / 16;
        let offsets = (0..count.min(MAX_IMAGES)).map_while(|i| tiff.u32(list + i * 16 + 8));
        // The offset of the main image is 0.
        Some(
            offsets
                .filter(|&offset| offset != 0)
                .map(|offset| start.saturating_add(offset as usize))
                .collect(),
        )
    };
    positions().unwrap_or_default()
}

/// Position of the first JPEG after the end of the main image.
fn next_image(data: &[u8]) -> Option<usize> {
    let mut pos = 2;
    loop {
        let (at, code) = find_marker(data, pos)?;
        pos = at + 2;
        match code {
            0xD9 => break,
            0x01..=0xBF | 0xD0..=0xD8 => {}
            _ => pos += usize::from(u16::from_be_bytes([*data.get(pos)?, *data.get(pos + 1)?])),
        }
    }
    let rest = data.get(pos..)?;
    let start = rest.windows(3).position(|w| w == [0xFF, 0xD8, 0xFF])?;
    Some(pos + start)
}

/// Reads the settings if the image is a gain map. `main_exif` is the Exif data
/// of the main image.
fn metadata(state: &State, main_exif: Option<&[u8]>) -> Option<GainMapMetadata> {
    if let Some(iso) = state.iso_gain_map.and_then(iso_metadata) {
        return Some(GainMapMetadata::Iso(iso));
    }
    let xmp = String::from_utf8_lossy(state.xmp?);
    if let Some(ultra_hdr) = ultra_hdr_metadata(&xmp) {
        return Some(GainMapMetadata::Iso(ultra_hdr));
    }
    if !xmp.contains("urn:com:apple:photo:2020:aux:hdrgainmap") {
        return None;
    }
    let headroom = xmp_numbers(&xmp, "HDRGainMap:HDRGainMapHeadroom")
        .and_then(|list| list.first().copied())
        .or_else(|| apple_headroom(main_exif?));
    Some(GainMapMetadata::Apple { headroom })
}

/// Parses the binary form of ISO 21496-1, which has every number as a fraction
/// of two 32-bit integers.
fn iso_metadata(bytes: &[u8]) -> Option<IsoGainMap> {
    let (head, mut rest) = bytes.split_first_chunk::<5>()?;
    // Oldest version of the format that a reader must know.
    if head[..2] != [0, 0] {
        return None;
    }
    let flags = head[4];
    let mut fraction = |signed: bool| {
        let (b, after) = rest.split_first_chunk::<8>()?;
        rest = after;
        let top = [b[0], b[1], b[2], b[3]];
        let top = if signed {
            f64::from(i32::from_be_bytes(top))
        } else {
            f64::from(u32::from_be_bytes(top))
        };
        let bottom = u32::from_be_bytes([b[4], b[5], b[6], b[7]]);
        (bottom != 0).then(|| (top / f64::from(bottom)) as f32)
    };
    let mut map = IsoGainMap {
        base_headroom: fraction(false)?,
        alternate_headroom: fraction(false)?,
        min: [0.0; 3],
        max: [0.0; 3],
        gamma: [0.0; 3],
        base_offset: [0.0; 3],
        alternate_offset: [0.0; 3],
        use_base_color_space: flags & 0x40 != 0,
    };
    let channels = if flags & 0x80 != 0 { 3 } else { 1 };
    for i in 0..channels {
        // One channel stands for all three.
        let range = if channels == 1 { 0..3 } else { i..i + 1 };
        map.min[range.clone()].fill(fraction(true)?);
        map.max[range.clone()].fill(fraction(true)?);
        map.gamma[range.clone()].fill(fraction(false)?);
        map.base_offset[range.clone()].fill(fraction(true)?);
        map.alternate_offset[range].fill(fraction(true)?);
    }
    usable(map)
}

/// Reads the XMP properties of Ultra HDR.
fn ultra_hdr_metadata(xmp: &str) -> Option<IsoGainMap> {
    let channels = |name: &str, default: Option<f32>| match xmp_numbers(xmp, name) {
        Some(list) => match list[..] {
            [all] => Some([all; 3]),
            [r, g, b] => Some([r, g, b]),
            _ => None,
        },
        None => default.map(|value| [value; 3]),
    };
    let sdr_offset = channels("hdrgm:OffsetSDR", Some(1.0 / 64.0))?;
    let hdr_offset = channels("hdrgm:OffsetHDR", Some(1.0 / 64.0))?;
    let sdr_headroom = channels("hdrgm:HDRCapacityMin", Some(0.0))?[0];
    let hdr_headroom = channels("hdrgm:HDRCapacityMax", None)?[0];
    let mut map = IsoGainMap {
        base_headroom: sdr_headroom,
        alternate_headroom: hdr_headroom,
        min: channels("hdrgm:GainMapMin", Some(0.0))?,
        max: channels("hdrgm:GainMapMax", None)?,
        gamma: channels("hdrgm:Gamma", Some(1.0))?,
        base_offset: sdr_offset,
        alternate_offset: hdr_offset,
        use_base_color_space: true,
    };
    let base_is_hdr = xmp_value(xmp, "hdrgm:BaseRenditionIsHDR");
    if base_is_hdr.is_some_and(|value| value.trim().eq_ignore_ascii_case("true")) {
        std::mem::swap(&mut map.base_headroom, &mut map.alternate_headroom);
        std::mem::swap(&mut map.base_offset, &mut map.alternate_offset);
    }
    usable(map)
}

/// The gamma is divided by, so it cannot be 0.
fn usable(map: IsoGainMap) -> Option<IsoGainMap> {
    map.gamma.iter().all(|&g| g > 0.0).then_some(map)
}

/// The value of an XMP property, which is written either as an attribute or
/// as an element.
fn xmp_value<'x>(xmp: &'x str, name: &str) -> Option<&'x str> {
    xmp.match_indices(name).find_map(|(at, _)| {
        let rest = &xmp[at + name.len()..];
        if xmp[..at].ends_with('<') {
            if !rest.starts_with(|c: char| c == '>' || c.is_whitespace()) {
                return None;
            }
            let (_, content) = rest.split_once('>')?;
            return Some(content.split_once(&format!("</{name}"))?.0);
        }
        let value = rest.trim_start().strip_prefix('=')?.trim_start();
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        Some(value[1..].split_once(quote)?.0)
    })
}

/// The numbers of an XMP property: one, or a list with one per channel. Empty
/// when they are not numbers.
fn xmp_numbers(xmp: &str, name: &str) -> Option<Vec<f32>> {
    let value = xmp_value(xmp, name)?;
    // Drops the tags of a list.
    let texts = value
        .split('<')
        .map(|part| part.rsplit('>').next().unwrap_or(part).trim())
        .filter(|text| !text.is_empty());
    let numbers: Option<Vec<f32>> = texts
        .map(|text| text.parse().ok().filter(|v: &f32| v.is_finite()))
        .collect();
    Some(numbers.unwrap_or_default())
}

/// Older iPhone photos give the headroom only through two numbers in the maker
/// note. The formula is from Apple's article "Applying Apple HDR effect to
/// your photos".
fn apple_headroom(exif: &[u8]) -> Option<f32> {
    let tiff = Tiff::new(exif)?;
    let exif_ifd = tiff.offset(tiff.entry(tiff.offset(4)?, 0x8769)? + 8)?;
    let note = tiff.offset(tiff.entry(exif_ifd, 0x927C)? + 8)?;
    let note = exif.get(note..)?;
    if !note.starts_with(b"Apple iOS\0") {
        return None;
    }
    // The note has its own byte order and counts offsets from its start.
    let note = Tiff {
        data: note,
        big_endian: note.get(12..14)? == b"MM",
    };
    let number = |tag| {
        let at = note.offset(note.entry(14, tag)? + 8)?;
        let (top, bottom) = (note.u32(at)? as i32, note.u32(at + 4)? as i32);
        (bottom != 0).then(|| (f64::from(top) / f64::from(bottom)) as f32)
    };
    let (a, b) = (number(33)?, number(48)?);
    let stops = match (a < 1.0, b <= 0.01) {
        (true, true) => -20.0 * b + 1.8,
        (true, false) => -0.101 * b + 1.601,
        (false, true) => -70.0 * b + 3.0,
        (false, false) => -0.303 * b + 2.303,
    };
    Some(stops.max(0.0).exp2()).filter(|v| v.is_finite())
}

/// The TIFF structure that Exif and MPF share.
struct Tiff<'a> {
    data: &'a [u8],
    big_endian: bool,
}

impl<'a> Tiff<'a> {
    fn new(data: &'a [u8]) -> Option<Self> {
        let big_endian = match data.get(..4)? {
            b"MM\0*" => true,
            b"II*\0" => false,
            _ => return None,
        };
        Some(Tiff { data, big_endian })
    }

    fn u16(&self, at: usize) -> Option<u16> {
        let bytes = self.data.get(at..)?.first_chunk()?;
        Some(if self.big_endian {
            u16::from_be_bytes(*bytes)
        } else {
            u16::from_le_bytes(*bytes)
        })
    }

    fn u32(&self, at: usize) -> Option<u32> {
        let bytes = self.data.get(at..)?.first_chunk()?;
        Some(if self.big_endian {
            u32::from_be_bytes(*bytes)
        } else {
            u32::from_le_bytes(*bytes)
        })
    }

    /// Reads a position, which must be inside the data.
    fn offset(&self, at: usize) -> Option<usize> {
        let offset = self.u32(at)? as usize;
        (offset < self.data.len()).then_some(offset)
    }

    /// Position of the entry with this tag in the directory at `ifd`. Its
    /// count is 4 bytes in, its value or offset 8 bytes in.
    fn entry(&self, ifd: usize, tag: u16) -> Option<usize> {
        let count = usize::from(self.u16(ifd)?);
        (0..count)
            .map(|i| ifd + 2 + i * 12)
            .find(|&at| self.u16(at) == Some(tag))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xmp_attributes_and_elements() {
        let xmp = "<a hdrgm:Gamma = '1.5' hdrgm:GainMapMax=\"2\">\
            <hdrgm:GainMapMin><rdf:Seq> <rdf:li>-1</rdf:li> <rdf:li>0</rdf:li>\
            <rdf:li>.5</rdf:li></rdf:Seq></hdrgm:GainMapMin>\
            <hdrgm:OffsetSDR>NaN</hdrgm:OffsetSDR>";
        assert_eq!(xmp_numbers(xmp, "hdrgm:Gamma"), Some(vec![1.5]));
        assert_eq!(xmp_numbers(xmp, "hdrgm:GainMapMax"), Some(vec![2.0]));
        assert_eq!(
            xmp_numbers(xmp, "hdrgm:GainMapMin"),
            Some(vec![-1.0, 0.0, 0.5])
        );
        assert_eq!(xmp_numbers(xmp, "hdrgm:OffsetSDR"), Some(vec![]));
        assert_eq!(xmp_numbers(xmp, "hdrgm:OffsetHDR"), None);
    }

    #[test]
    fn headroom_from_the_maker_note() {
        let entry = |tag: u16, value: u32| {
            [
                &tag.to_be_bytes()[..],
                &[0, 10, 0, 0, 0, 1],
                &value.to_be_bytes(),
            ]
            .concat()
        };
        let exif = |a: i32, b: i32| {
            [
                b"MM\0*\0\0\0\x08",
                // Main directory at 8, Exif directory at 26, note at 44.
                &[0, 1][..],
                &entry(0x8769, 26),
                &[0; 4],
                &[0, 1],
                &entry(0x927C, 44),
                &[0; 4],
                b"Apple iOS\0\0\x01MM",
                &[0, 2],
                &entry(33, 40),
                &entry(48, 48),
                &a.to_be_bytes(),
                &100i32.to_be_bytes(),
                &b.to_be_bytes(),
                &100i32.to_be_bytes(),
            ]
            .concat()
        };
        let stops = |a, b| apple_headroom(&exif(a, b)).unwrap().log2();
        assert!((stops(50, 0) - 1.8).abs() < 1e-5);
        assert!((stops(50, 100) - 1.5).abs() < 1e-5);
        assert!((stops(100, 1) - 2.3).abs() < 1e-5);
        assert!((stops(100, 100) - 2.0).abs() < 1e-5);
        assert_eq!(stops(100, 10_000), 0.0);
        let whole = exif(100, 100);
        for end in 0..whole.len() {
            assert_eq!(apple_headroom(&whole[..end]), None);
        }
    }
}
