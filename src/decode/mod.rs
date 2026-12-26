//! The decoder: reads the marker segments (T.81, Annex B) and ties the other
//! steps together.

mod bits;
mod gain_map;
mod huffman;
pub(crate) mod idct;
mod precise;
mod render;
mod scan;
mod upsample;

use crate::color::{cmyk_to_rgb, ColorModel};
use crate::error::Error;
use crate::frame::{Component, Frame};
use crate::tables::{HuffmanSpec, STANDARD_AC, STANDARD_DC, ZIGZAG};
use bits::find_marker;
pub use gain_map::{GainMap, GainMapMetadata, IsoGainMap};
use huffman::HuffmanTable;
use render::Renderer;
use scan::{HuffmanTables, ScanComponent, ScanDecoder, ScanHeader};

/// Pixel limit when [`Decoder::max_pixels`] is not called: 2^28, enough for
/// 200-megapixel photos.
const DEFAULT_MAX_PIXELS: u64 = 1 << 28;

/// Real progressive files have about ten scans. A small file with thousands
/// over a large image would keep the decoder busy for minutes.
const MAX_SCANS: usize = 500;

/// How the segments with XMP and with ISO 21496-1 metadata start.
const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const ISO_GAIN_MAP: &[u8] = b"urn:iso:std:iso:ts:21496:-1\0";

/// Layout of the pixels in [`Image::data`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PixelFormat {
    /// One byte per pixel.
    Gray8,
    /// Red, green, blue, one byte each.
    Rgb8,
    /// Cyan, magenta, yellow, black, one byte each, as stored in the file. See
    /// [`Image::inverted_cmyk`].
    Cmyk8,
}

impl PixelFormat {
    /// Bytes per pixel.
    pub fn bytes_per_pixel(self) -> usize {
        match self {
            PixelFormat::Gray8 => 1,
            PixelFormat::Rgb8 => 3,
            PixelFormat::Cmyk8 => 4,
        }
    }
}

/// What the header says about an image.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Info {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Format that decoding gives.
    pub format: PixelFormat,
    /// Whether the file is progressive.
    pub progressive: bool,
}

/// A decoded image.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Image {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Layout of `data`.
    pub format: PixelFormat,
    /// Pixels row by row from the top left, without padding.
    pub data: Vec<u8>,
    /// Whether 255 means no ink in [`PixelFormat::Cmyk8`] data. Adobe software
    /// writes CMYK that way. Always false for other formats.
    pub inverted_cmyk: bool,
    /// Embedded ICC color profile. Pixels are not converted with it.
    pub icc_profile: Option<Vec<u8>>,
    /// Exif data, starting at its TIFF header. An orientation in it is not
    /// applied to the pixels.
    pub exif: Option<Vec<u8>>,
    /// The first problem met when the file is damaged. The image may then
    /// have wrong or gray areas.
    pub damage: Option<&'static str>,
}

impl Image {
    /// The pixels as 8-bit RGB. CMYK is converted with a simple formula, not
    /// with the color profile.
    pub fn to_rgb8(&self) -> Vec<u8> {
        match self.format {
            PixelFormat::Rgb8 => self.data.clone(),
            PixelFormat::Gray8 => self.data.iter().flat_map(|&v| [v; 3]).collect(),
            PixelFormat::Cmyk8 => self
                .data
                .chunks_exact(4)
                .flat_map(|p| {
                    let cmyk = [p[0], p[1], p[2], p[3]].map(u32::from);
                    cmyk_to_rgb(cmyk, 255, self.inverted_cmyk).map(|v| v as u8)
                })
                .collect(),
        }
    }
}

/// Layout of the pixels in [`Image16::data`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PixelFormat16 {
    /// One value per pixel.
    Gray16,
    /// Red, green, blue.
    Rgb16,
    /// Cyan, magenta, yellow, black, as stored in the file. See
    /// [`Image16::inverted_cmyk`].
    Cmyk16,
}

impl PixelFormat16 {
    /// Values per pixel.
    pub fn channels(self) -> usize {
        match self {
            PixelFormat16::Gray16 => 1,
            PixelFormat16::Rgb16 => 3,
            PixelFormat16::Cmyk16 => 4,
        }
    }
}

/// A decoded image with 16 bits per sample, from [`Decoder::decode16`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Image16 {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Layout of `data`.
    pub format: PixelFormat16,
    /// Pixels row by row from the top left, without padding. 65535 stands for
    /// what is 255 in 8 bits.
    pub data: Vec<u16>,
    /// Whether 65535 means no ink in [`PixelFormat16::Cmyk16`] data. See
    /// [`Image::inverted_cmyk`].
    pub inverted_cmyk: bool,
    /// See [`Image::icc_profile`].
    pub icc_profile: Option<Vec<u8>>,
    /// See [`Image::exif`].
    pub exif: Option<Vec<u8>>,
    /// See [`Image::damage`].
    pub damage: Option<&'static str>,
}

impl Image16 {
    /// The pixels as 16-bit RGB. CMYK is converted with a simple formula, not
    /// with the color profile.
    pub fn to_rgb16(&self) -> Vec<u16> {
        match self.format {
            PixelFormat16::Rgb16 => self.data.clone(),
            PixelFormat16::Gray16 => self.data.iter().flat_map(|&v| [v; 3]).collect(),
            PixelFormat16::Cmyk16 => self
                .data
                .chunks_exact(4)
                .flat_map(|p| {
                    let cmyk = [p[0], p[1], p[2], p[3]].map(u32::from);
                    cmyk_to_rgb(cmyk, 65535, self.inverted_cmyk).map(|v| v as u16)
                })
                .collect(),
        }
    }
}

/// What comes with the pixels of either depth. The fields are those of
/// [`Image`].
struct About {
    /// The pixels, if they were made while reading.
    pixels: Option<Vec<u8>>,
    inverted_cmyk: bool,
    icc_profile: Option<Vec<u8>>,
    exif: Option<Vec<u8>>,
    damage: Option<&'static str>,
}

/// Decodes one JPEG file.
#[derive(Debug, Clone)]
pub struct Decoder<'a> {
    data: &'a [u8],
    max_pixels: u64,
    strict: bool,
    high_precision: bool,
}

impl<'a> Decoder<'a> {
    /// A decoder for the bytes of a file, with default settings.
    pub fn new(data: &'a [u8]) -> Self {
        Decoder {
            data,
            max_pixels: DEFAULT_MAX_PIXELS,
            strict: false,
            high_precision: false,
        }
    }

    /// Refuses images with more pixels than this. The default is 2^28.
    ///
    /// Decoding takes up to about 10 bytes of memory per pixel, 13 for CMYK.
    /// With 16 bits per sample it is up to 13 and 17. Baseline files with all
    /// colors in one scan, the usual kind, take little more than the pixels
    /// themselves, unless they are decoded with high precision.
    pub fn max_pixels(mut self, pixels: u64) -> Self {
        self.max_pixels = pixels;
        self
    }

    /// Whether any damage is an error. Off by default.
    pub fn strict(mut self, strict: bool) -> Self {
        self.strict = strict;
        self
    }

    /// Whether [`Decoder::decode`] computes in floating point and rounds only
    /// the result. Off by default.
    ///
    /// It takes longer. The pixels are on average closer to the original image,
    /// but no longer identical to those of libjpeg-turbo.
    pub fn high_precision(mut self, high_precision: bool) -> Self {
        self.high_precision = high_precision;
        self
    }

    /// Reads the header without decoding the image.
    pub fn info(&self) -> Result<Info, Error> {
        let mut state = State::new(self);
        state.read_segments(true)?;
        let (frame, model) = state.frame()?;
        Ok(Info {
            width: frame.width as u32,
            height: frame.height as u32,
            format: pixel_format(model),
            progressive: frame.progressive,
        })
    }

    /// Decodes the image to 8 bits per sample.
    pub fn decode(&self) -> Result<Image, Error> {
        let (frame, model, about) = self.read(!self.high_precision)?;
        Ok(Image {
            width: frame.width as u32,
            height: frame.height as u32,
            format: pixel_format(model),
            inverted_cmyk: about.inverted_cmyk,
            icc_profile: about.icc_profile,
            exif: about.exif,
            damage: about.damage,
            data: match about.pixels {
                Some(pixels) => pixels,
                None if self.high_precision => precise::render(&frame, model, precise::to_u8),
                None => render::render(&frame, model),
            },
        })
    }

    /// Decodes the image to 16 bits per sample, always with high precision.
    ///
    /// JPEG files hold more than 8 bits of precision, above all in smooth
    /// areas. This is for images that are edited further, shown on a screen
    /// with more than 8 bits, or stretched by an HDR gain map.
    pub fn decode16(&self) -> Result<Image16, Error> {
        let (frame, model, about) = self.read(false)?;
        Ok(Image16 {
            width: frame.width as u32,
            height: frame.height as u32,
            format: match pixel_format(model) {
                PixelFormat::Gray8 => PixelFormat16::Gray16,
                PixelFormat::Rgb8 => PixelFormat16::Rgb16,
                PixelFormat::Cmyk8 => PixelFormat16::Cmyk16,
            },
            inverted_cmyk: about.inverted_cmyk,
            icc_profile: about.icc_profile,
            exif: about.exif,
            damage: about.damage,
            data: precise::render(&frame, model, precise::to_u16),
        })
    }

    /// Reads the whole file, up to the step that makes pixels. With `render`,
    /// that step may be done as well, and then the frame has no coefficients.
    fn read(&self, render: bool) -> Result<(Frame, ColorModel, About), Error> {
        let mut state = State::new(self);
        state.render = render;
        if let Err(error) = state.read_segments(false) {
            // What was decoded before the error is still worth showing.
            match error {
                Error::Invalid(what) if state.scans > 0 => state.note_damage(what),
                _ => return Err(error),
            }
        }
        state.frame()?;
        if state.scans == 0 {
            return Err(Error::Invalid("no image data"));
        }
        state.check_complete();
        if let (true, Some(damage)) = (self.strict, state.damage) {
            return Err(Error::Invalid(damage));
        }

        let model = state.frame()?.1;
        let about = About {
            pixels: state.pixels.take(),
            inverted_cmyk: pixel_format(model) == PixelFormat::Cmyk8
                && state.adobe_transform.is_some(),
            icc_profile: state.icc_profile(),
            exif: state.exif.map(<[u8]>::to_vec),
            damage: state.damage,
        };
        let frame = state.frame.take().expect("checked above");
        Ok((frame, model, about))
    }

    /// Decodes the gain map, the extra image that phones store after the photo
    /// for HDR screens. `None` when the file has none.
    ///
    /// The photo is not decoded, and [`Decoder::decode`] does not apply the
    /// map. An Exif orientation of the photo holds for the map too.
    pub fn gain_map(&self) -> Result<Option<GainMap>, Error> {
        gain_map::read(self)
    }
}

fn pixel_format(model: ColorModel) -> PixelFormat {
    match model {
        ColorModel::Gray => PixelFormat::Gray8,
        ColorModel::YCbCr | ColorModel::Rgb => PixelFormat::Rgb8,
        ColorModel::Cmyk | ColorModel::Ycck => PixelFormat::Cmyk8,
    }
}

/// Everything read from the file so far.
struct State<'a> {
    data: &'a [u8],
    max_pixels: u64,
    quant: [Option<[u16; 64]>; 4],
    huffman: HuffmanTables,
    restart_interval: usize,
    frame: Option<Frame>,
    /// Whether to make 8-bit pixels while reading, if the file allows it.
    render: bool,
    pixels: Option<Vec<u8>>,
    jfif: bool,
    /// Color transform from the Adobe segment.
    adobe_transform: Option<u8>,
    /// ICC chunks with their sequence numbers.
    icc_chunks: Vec<(u8, &'a [u8])>,
    exif: Option<&'a [u8]>,
    xmp: Option<&'a [u8]>,
    /// Gain map settings in the form of ISO 21496-1.
    iso_gain_map: Option<&'a [u8]>,
    /// Where the index of the Multi-Picture Format is.
    mpf: Option<usize>,
    scans: usize,
    damage: Option<&'static str>,
}

impl<'a> State<'a> {
    fn new(decoder: &Decoder<'a>) -> Self {
        // Motion JPEG frames leave out the Huffman tables and mean these.
        let standard = |specs: &[HuffmanSpec; 2]| {
            let [luma, chroma] = specs.each_ref().map(|spec| {
                Some(HuffmanTable::new(&spec.counts, spec.symbols).expect("valid by the spec"))
            });
            [luma, chroma, None, None]
        };
        State {
            data: decoder.data,
            max_pixels: decoder.max_pixels,
            quant: [None; 4],
            huffman: HuffmanTables {
                dc: standard(&STANDARD_DC),
                ac: standard(&STANDARD_AC),
            },
            restart_interval: 0,
            frame: None,
            render: false,
            pixels: None,
            jfif: false,
            adobe_transform: None,
            icc_chunks: Vec::new(),
            exif: None,
            xmp: None,
            iso_gain_map: None,
            mpf: None,
            scans: 0,
            damage: None,
        }
    }

    fn note_damage(&mut self, what: &'static str) {
        self.damage.get_or_insert(what);
    }

    fn frame(&self) -> Result<(&Frame, ColorModel), Error> {
        let frame = self
            .frame
            .as_ref()
            .ok_or(Error::Invalid("no frame header"))?;
        Ok((frame, self.color_model(frame)))
    }

    /// Reads segments and scans up to the end of the image. With
    /// `header_only`, stops at the first scan.
    fn read_segments(&mut self, header_only: bool) -> Result<(), Error> {
        if !self.data.starts_with(&[0xFF, 0xD8]) {
            return Err(Error::NotJpeg);
        }
        let mut pos = 2;
        loop {
            let Some((at, code)) = find_marker(self.data, pos) else {
                return Err(Error::Invalid("file ends early"));
            };
            pos = at + 2;
            match code {
                // End of image.
                0xD9 => return Ok(()),
                // Markers without a segment, stray ones here.
                0x01 | 0xD0..=0xD8 => continue,
                _ => {}
            }
            let segment = self
                .data
                .get(pos..pos + 2)
                .map(|b| usize::from(b[0]) << 8 | usize::from(b[1]))
                .filter(|&length| length >= 2)
                .and_then(|length| self.data.get(pos + 2..pos + length));
            let Some(segment) = segment else {
                return Err(Error::Invalid("segment ends early"));
            };
            pos += 2 + segment.len();
            match code {
                0xC0..=0xC2 => self.read_frame_header(segment, code == 0xC2, pos)?,
                0xC3 => return Err(Error::Unsupported("lossless")),
                0xC4 => self.read_huffman_tables(segment)?,
                0xC5..=0xC7 | 0xDE => return Err(Error::Unsupported("hierarchical")),
                0xC8..=0xCF => return Err(Error::Unsupported("arithmetic coding")),
                0xDA => {
                    if header_only {
                        return Ok(());
                    }
                    pos = self.read_scan(segment, pos)?;
                }
                0xDB => self.read_quant_tables(segment)?,
                0xDD => {
                    let [high, low] = segment else {
                        return Err(Error::Invalid("bad restart interval"));
                    };
                    self.restart_interval = usize::from(*high) << 8 | usize::from(*low);
                }
                0xE0 if segment.starts_with(b"JFIF\0") => self.jfif = true,
                0xE1 if segment.starts_with(b"Exif\0") && segment.len() > 6 => {
                    self.exif.get_or_insert(&segment[6..]);
                }
                0xE2 if segment.starts_with(b"ICC_PROFILE\0") && segment.len() > 14 => {
                    self.icc_chunks.push((segment[12], &segment[14..]));
                }
                0xE1 if segment.starts_with(XMP) => {
                    self.xmp.get_or_insert(&segment[XMP.len()..]);
                }
                0xE2 if segment.starts_with(ISO_GAIN_MAP) => {
                    self.iso_gain_map
                        .get_or_insert(&segment[ISO_GAIN_MAP.len()..]);
                }
                0xE2 if segment.starts_with(b"MPF\0") => {
                    self.mpf.get_or_insert(pos - segment.len() + 4);
                }
                0xEE if segment.starts_with(b"Adobe") && segment.len() >= 12 => {
                    self.adobe_transform = Some(segment[11]);
                }
                _ => {}
            }
        }
    }

    fn read_quant_tables(&mut self, mut segment: &[u8]) -> Result<(), Error> {
        const BAD: Error = Error::Invalid("bad quantization table");
        while let [head, rest @ ..] = segment {
            let (wide, slot) = (head >> 4, usize::from(head & 15));
            let bytes = if wide == 0 { 64 } else { 128 };
            if wide > 1 || slot > 3 || rest.len() < bytes {
                return Err(BAD);
            }
            let (values, rest) = rest.split_at(bytes);
            let mut table = [0; 64];
            for (i, &natural) in ZIGZAG.iter().enumerate() {
                table[usize::from(natural)] = if wide == 0 {
                    u16::from(values[i])
                } else {
                    u16::from_be_bytes([values[2 * i], values[2 * i + 1]])
                };
            }
            self.quant[slot] = Some(table);
            segment = rest;
        }
        Ok(())
    }

    fn read_huffman_tables(&mut self, mut segment: &[u8]) -> Result<(), Error> {
        const BAD: Error = Error::Invalid("bad Huffman table");
        while let [head, rest @ ..] = segment {
            let (class, slot) = (head >> 4, usize::from(head & 15));
            let (counts, rest) = rest.split_first_chunk::<16>().ok_or(BAD)?;
            let total: usize = counts.iter().map(|&n| usize::from(n)).sum();
            if class > 1 || slot > 3 || total > 256 || rest.len() < total {
                return Err(BAD);
            }
            let (symbols, rest) = rest.split_at(total);
            let table = Some(HuffmanTable::new(counts, symbols)?);
            if class == 0 {
                self.huffman.dc[slot] = table;
            } else {
                self.huffman.ac[slot] = table;
            }
            segment = rest;
        }
        Ok(())
    }

    /// Reads a frame header. `after` is where the segments go on.
    fn read_frame_header(
        &mut self,
        segment: &[u8],
        progressive: bool,
        after: usize,
    ) -> Result<(), Error> {
        const BAD: Error = Error::Invalid("bad frame header");
        if self.frame.is_some() {
            return Err(Error::Invalid("more than one frame"));
        }
        let (head, list) = segment.split_first_chunk::<6>().ok_or(BAD)?;
        let mut height = usize::from(head[1]) << 8 | usize::from(head[2]);
        let width = usize::from(head[3]) << 8 | usize::from(head[4]);
        let count = usize::from(head[5]);
        if head[0] != 8 {
            return Err(Error::Unsupported("more than 8 bits per sample"));
        }
        if list.len() < count * 3 {
            return Err(BAD);
        }
        if !matches!(count, 1 | 3 | 4) {
            return Err(Error::Unsupported("number of components"));
        }
        if height == 0 {
            height = height_after_first_scan(self.data, after).unwrap_or(0);
        }
        if width == 0 || height == 0 {
            return Err(Error::Invalid("image has no size"));
        }
        if width as u64 * height as u64 > self.max_pixels {
            return Err(Error::TooLarge {
                width: width as u32,
                height: height as u32,
            });
        }

        let mut components = Vec::with_capacity(count);
        for c in list.chunks_exact(3).take(count) {
            let (h, v) = (usize::from(c[1] >> 4), usize::from(c[1] & 15));
            if !(1..=4).contains(&h) || !(1..=4).contains(&v) || c[2] > 3 {
                return Err(BAD);
            }
            components.push(Component {
                id: c[0],
                h,
                v,
                quant_index: usize::from(c[2]),
                quant: None,
                width: 0,
                height: 0,
                blocks_x: 0,
                coefs: Vec::new(),
                nonzero: Vec::new(),
                larger: Vec::new(),
            });
        }
        self.frame = Some(Frame {
            progressive,
            width,
            height,
            h_max: components.iter().map(|c| c.h).max().unwrap_or(1),
            v_max: components.iter().map(|c| c.v).max().unwrap_or(1),
            mcus_x: 0,
            mcus_y: 0,
            components,
        });
        Ok(())
    }

    /// Reads a scan header and decodes the data after it. Returns where the
    /// data ends.
    fn read_scan(&mut self, segment: &[u8], pos: usize) -> Result<usize, Error> {
        const BAD: Error = Error::Invalid("bad scan header");
        const NO_FRAME: Error = Error::Invalid("scan before the frame header");
        let model = self.frame().map_err(|_| NO_FRAME)?.1;
        let frame = self.frame.as_mut().ok_or(NO_FRAME)?;
        if self.scans == MAX_SCANS {
            return Err(Error::Invalid("too many scans"));
        }

        let (&count, rest) = segment.split_first().ok_or(BAD)?;
        let count = usize::from(count);
        if count == 0 || count > frame.components.len() || rest.len() < count * 2 + 3 {
            return Err(BAD);
        }
        let (list, params) = rest.split_at(count * 2);
        let mut components: Vec<ScanComponent> = Vec::with_capacity(count);
        for c in list.chunks_exact(2) {
            // Identifiers should be unique, but some files repeat them.
            let index = (0..frame.components.len())
                .filter(|i| components.iter().all(|used| used.index != *i))
                .find(|&i| frame.components[i].id == c[0])
                .ok_or(BAD)?;
            let (dc_table, ac_table) = (usize::from(c[1] >> 4), usize::from(c[1] & 15));
            if dc_table > 3 || ac_table > 3 {
                return Err(BAD);
            }
            components.push(ScanComponent {
                index,
                dc_table,
                ac_table,
            });
        }
        let header = ScanHeader {
            components,
            start: usize::from(params[0]),
            end: usize::from(params[1]),
            high: u32::from(params[2] >> 4),
            low: u32::from(params[2] & 15),
        };
        if frame.progressive {
            let band_ok = if header.start == 0 {
                header.end == 0
            } else {
                header.start <= header.end && header.end < 64 && count == 1
            };
            if !band_ok || header.low > 13 || header.high > 13 {
                return Err(BAD);
            }
        }

        for c in &header.components {
            let component = &mut frame.components[c.index];
            if component.quant.is_none() {
                let table = self.quant[component.quant_index];
                component.quant = Some(table.ok_or(Error::Invalid("missing quantization table"))?);
            }
        }
        // When nothing but the end of the image follows, each part of it can be
        // finished right away. That is much easier on memory.
        let at_once = self.render
            && self.scans == 0
            && !frame.progressive
            && count == frame.components.len()
            && is_last_scan(self.data, pos);
        if self.scans == 0 {
            frame.set_sizes();
            frame.allocate(if at_once { 1 } else { frame.mcus_y });
        }
        for c in &header.components {
            if let Some(table) = &mut self.huffman.ac[c.ac_table] {
                table.prepare_coefficients();
            }
        }
        let mut scan = ScanDecoder::new(
            self.data,
            pos,
            frame,
            &header,
            &self.huffman,
            self.restart_interval,
        )?;
        if at_once {
            let mut renderer = Renderer::new(frame, model);
            for mcu_y in 0..frame.mcus_y {
                scan.decode_rows(frame, mcu_y, mcu_y + 1);
                renderer.render_row(frame, mcu_y, mcu_y);
                for component in &mut frame.components {
                    component.coefs.as_flattened_mut().fill(0);
                    component.nonzero.fill(0);
                }
            }
            self.pixels = Some(renderer.finish());
        } else {
            scan.decode_rows(frame, 0, frame.mcus_y);
        }
        let end = scan.finish();
        self.scans += 1;
        if let Some(damage) = end.damage {
            self.note_damage(damage);
        }
        Ok(end.pos)
    }

    fn check_complete(&mut self) {
        let missing = |frame: &Frame| frame.components.iter().any(|c| c.quant.is_none());
        if self.frame.as_ref().is_some_and(missing) {
            self.note_damage("color component missing");
        }
    }

    /// Works out what the components mean. JFIF allows only gray and YCbCr.
    /// Adobe's segment names the transform. Without either, component
    /// identifiers "R", "G", "B" mean RGB.
    fn color_model(&self, frame: &Frame) -> ColorModel {
        match frame.components.as_slice() {
            [_] => ColorModel::Gray,
            [_, _, _, _] => match self.adobe_transform {
                None | Some(0) => ColorModel::Cmyk,
                Some(_) => ColorModel::Ycck,
            },
            _ if self.jfif => ColorModel::YCbCr,
            components => match self.adobe_transform {
                Some(0) => ColorModel::Rgb,
                Some(_) => ColorModel::YCbCr,
                None if components.iter().map(|c| c.id).eq(*b"RGB") => ColorModel::Rgb,
                None => ColorModel::YCbCr,
            },
        }
    }

    /// Joins the chunks of the ICC profile, if they are all there.
    fn icc_profile(&self) -> Option<Vec<u8>> {
        let mut chunks = self.icc_chunks.clone();
        chunks.sort_by_key(|&(number, _)| number);
        let complete = chunks
            .iter()
            .map(|&(number, _)| number)
            .eq(1..=chunks.len() as u8);
        if chunks.is_empty() || !complete {
            return None;
        }
        Some(
            chunks
                .iter()
                .flat_map(|&(_, bytes)| bytes)
                .copied()
                .collect(),
        )
    }
}

/// Whether only the end of the image, or of the file, follows the scan whose
/// data starts at `pos`.
fn is_last_scan(data: &[u8], mut pos: usize) -> bool {
    loop {
        match find_marker(data, pos) {
            // Restart markers are part of the data.
            Some((at, 0xD0..=0xD7)) => pos = at + 2,
            Some((_, code)) => return code == 0xD9,
            None => return true,
        }
    }
}

/// Finds the image height when the frame header leaves it open: a DNL segment
/// then follows the first scan (T.81, B.2.5).
fn height_after_first_scan(data: &[u8], mut pos: usize) -> Option<usize> {
    loop {
        let (at, code) = find_marker(data, pos)?;
        if code == 0xDC {
            let segment = data.get(at + 2..at + 6)?;
            return Some(usize::from(segment[2]) << 8 | usize::from(segment[3]));
        }
        pos = at + 2;
    }
}
