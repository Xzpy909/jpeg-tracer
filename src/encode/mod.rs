//! The encoder: chooses quantization tables and scans, and writes the marker
//! segments (T.81, Annex B).

mod bits;
mod fdct;
mod huffman;
mod levels;
mod planes;
mod quant;
mod scan;

use crate::color::ColorModel;
use crate::error::EncodeError;
use crate::frame::{Component, Frame};
use crate::tables::ZIGZAG;
use crate::PixelFormat;
use bits::BitWriter;
use huffman::HuffmanTable;
use quant::{strength, Kind, Quantizer};
use scan::{code_scan, huffman_slot, scan_size, Class, Counter, Scan, Writer};

/// Longest content of a marker segment. Its length field counts itself.
const MAX_SEGMENT: usize = 65533;

/// Resolution of the color components compared to brightness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Subsampling {
    /// 4:4:4, full resolution.
    Yuv444,
    /// 4:2:2, half the width.
    Yuv422,
    /// 4:4:0, half the height.
    Yuv440,
    /// 4:2:0, half the width and height.
    Yuv420,
}

impl Subsampling {
    /// Sampling factors of the brightness component. Color has 1 and 1.
    fn factors(self) -> (usize, usize) {
        match self {
            Subsampling::Yuv444 => (1, 1),
            Subsampling::Yuv422 => (2, 1),
            Subsampling::Yuv440 => (1, 2),
            Subsampling::Yuv420 => (2, 2),
        }
    }
}

/// Encodes one image as a JPEG file.
///
/// ```
/// use jpeg_tracer::{Encoder, PixelFormat};
///
/// let pixels = [200, 30, 30].repeat(32 * 16);
/// let jpeg = Encoder::new(32, 16, PixelFormat::Rgb8)
///     .quality(90)
///     .encode(&pixels)?;
/// # Ok::<(), jpeg_tracer::EncodeError>(())
/// ```
#[derive(Debug, Clone)]
pub struct Encoder<'a> {
    width: u32,
    height: u32,
    format: PixelFormat,
    quality: u8,
    progressive: bool,
    /// The default depends on the quality.
    subsampling: Option<Subsampling>,
    restart_rows: u16,
    inverted_cmyk: bool,
    icc_profile: Option<&'a [u8]>,
    exif: Option<&'a [u8]>,
}

impl<'a> Encoder<'a> {
    /// An encoder for images of this size and format, with default settings.
    pub fn new(width: u32, height: u32, format: PixelFormat) -> Self {
        Encoder {
            width,
            height,
            format,
            quality: 85,
            progressive: true,
            subsampling: None,
            restart_rows: 0,
            inverted_cmyk: false,
            icc_profile: None,
            exif: None,
        }
    }

    /// Quality from 1 to 100. The numbers mean about the same as those of
    /// libjpeg. The default is 85.
    pub fn quality(mut self, quality: u8) -> Self {
        self.quality = quality.clamp(1, 100);
        self
    }

    /// Whether to write a progressive file, which is the default. The pixels
    /// are the same as in a baseline file. Progressive files are smaller,
    /// baseline ones faster to write and read.
    pub fn progressive(mut self, progressive: bool) -> Self {
        self.progressive = progressive;
        self
    }

    /// Resolution of the color of [`PixelFormat::Rgb8`] images.
    ///
    /// The default is [`Subsampling::Yuv420`] below quality 90, where it looks
    /// better at the same file size, and [`Subsampling::Yuv444`] from there on.
    pub fn subsampling(mut self, subsampling: Subsampling) -> Self {
        self.subsampling = Some(subsampling);
        self
    }

    /// Writes a restart marker after every so many rows of MCUs (blocks of 8
    /// or 16 pixels), so that damage to the file stays local. The default, 0,
    /// writes none.
    ///
    /// Some decoders, those of Jpegli and Go among them, fail on many
    /// progressive files with restart markers, whoever wrote them. Baseline
    /// files are the safe choice here.
    pub fn restart_rows(mut self, rows: u16) -> Self {
        self.restart_rows = rows;
        self
    }

    /// Whether 255 means no ink in the [`PixelFormat::Cmyk8`] pixels to encode,
    /// as in [`Image::inverted_cmyk`](crate::Image::inverted_cmyk). Off by
    /// default.
    ///
    /// The file is the same either way: it always holds inverted values, like
    /// those of Adobe software, because many programs expect nothing else.
    pub fn inverted_cmyk(mut self, inverted: bool) -> Self {
        self.inverted_cmyk = inverted;
        self
    }

    /// Embeds an ICC color profile. Pixels are not converted with it.
    pub fn icc_profile(mut self, profile: &'a [u8]) -> Self {
        self.icc_profile = Some(profile).filter(|p| !p.is_empty());
        self
    }

    /// Embeds Exif data, starting at its TIFF header.
    pub fn exif(mut self, exif: &'a [u8]) -> Self {
        self.exif = Some(exif).filter(|e| !e.is_empty());
        self
    }

    /// Encodes pixels given row by row from the top left, without padding.
    pub fn encode(&self, pixels: &[u8]) -> Result<Vec<u8>, EncodeError> {
        let (width, height) = (self.width, self.height);
        if !(1..=65535).contains(&width) || !(1..=65535).contains(&height) {
            return Err(EncodeError::BadSize { width, height });
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(self.format.bytes_per_pixel()))
            .ok_or(EncodeError::BadSize { width, height })?;
        if pixels.len() != expected {
            return Err(EncodeError::BadLength {
                expected,
                actual: pixels.len(),
            });
        }

        let mut out = vec![0xFF, 0xD8];
        self.write_metadata(&mut out)?;
        let model = match self.format {
            PixelFormat::Gray8 => ColorModel::Gray,
            PixelFormat::Rgb8 => ColorModel::YCbCr,
            PixelFormat::Cmyk8 => ColorModel::Cmyk,
        };
        let (mut frame, quantizers) = self.frame(model);
        let invert = model == ColorModel::Cmyk && !self.inverted_cmyk;
        planes::fill_frame(&mut frame, &quantizers, pixels, model, invert);
        write_frame_header(&mut out, &frame);
        let mut restart_interval = 0;
        for scan in scans(&frame) {
            self.write_scan(&mut out, &frame, &scan, &mut restart_interval);
        }
        out.extend([0xFF, 0xD9]);
        Ok(out)
    }

    fn write_metadata(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        const EXIF: &[u8] = b"Exif\0\0";
        const ICC: &[u8] = b"ICC_PROFILE\0";
        match self.format {
            // Version 1.01, square pixels, no thumbnail.
            PixelFormat::Gray8 | PixelFormat::Rgb8 => {
                write_segment(out, 0xE0, &[b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0"]);
            }
            // Version 100, no flags, no color transform. By convention its
            // presence means that the values are inverted.
            PixelFormat::Cmyk8 => write_segment(out, 0xEE, &[b"Adobe\0\x64\0\0\0\0\0"]),
        }
        if let Some(exif) = self.exif {
            if exif.len() > MAX_SEGMENT - EXIF.len() {
                return Err(EncodeError::MetadataTooLarge("Exif data"));
            }
            write_segment(out, 0xE1, &[EXIF, exif]);
        }
        if let Some(profile) = self.icc_profile {
            let chunks = profile.chunks(MAX_SEGMENT - ICC.len() - 2);
            let count = u8::try_from(chunks.len())
                .map_err(|_| EncodeError::MetadataTooLarge("ICC profile"))?;
            for (number, chunk) in (1..=count).zip(chunks) {
                write_segment(out, 0xE2, &[ICC, &[number, count], chunk]);
            }
        }
        Ok(())
    }

    /// The frame with empty coefficients, and what to quantize them with.
    fn frame(&self, model: ColorModel) -> (Frame, Vec<Quantizer>) {
        let factors = match model {
            ColorModel::YCbCr => {
                let default = if self.quality < 90 {
                    Subsampling::Yuv420
                } else {
                    Subsampling::Yuv444
                };
                self.subsampling.unwrap_or(default).factors()
            }
            _ => (1, 1),
        };
        let kinds: &[Kind] = match model {
            ColorModel::YCbCr => &[Kind::Luma, Kind::Cb, Kind::Cr],
            _ => &[Kind::Luma; 4][..self.format.bytes_per_pixel()],
        };
        let strength = strength(self.quality);
        let quantizers: Vec<Quantizer> = kinds
            .iter()
            .map(|&kind| Quantizer::new(kind, strength, factors != (1, 1)))
            .collect();
        let components = kinds
            .iter()
            .zip(&quantizers)
            .enumerate()
            .map(|(index, (&kind, quantizer))| {
                let (h, v) = if index == 0 { factors } else { (1, 1) };
                Component {
                    id: index as u8 + 1,
                    h,
                    v,
                    quant_index: kind as usize,
                    quant: Some(quantizer.table),
                    width: 0,
                    height: 0,
                    blocks_x: 0,
                    coefs: Vec::new(),
                }
            })
            .collect();
        let mut frame = Frame {
            progressive: self.progressive,
            width: self.width as usize,
            height: self.height as usize,
            h_max: factors.0,
            v_max: factors.1,
            mcus_x: 0,
            mcus_y: 0,
            components,
        };
        frame.allocate();
        (frame, quantizers)
    }

    /// Writes a scan with Huffman tables of its own. `restart_interval` is the
    /// one in force.
    fn write_scan(
        &self,
        out: &mut Vec<u8>,
        frame: &Frame,
        scan: &Scan,
        restart_interval: &mut usize,
    ) {
        // As many whole rows as the 16-bit field can hold.
        let row = scan_size(frame, scan).0;
        let interval = usize::from(self.restart_rows).min(65535 / row) * row;
        if interval != *restart_interval {
            write_segment(out, 0xDD, &[&(interval as u16).to_be_bytes()]);
            *restart_interval = interval;
        }

        let mut counter = Counter([[[0; 256]; 2]; 2]);
        code_scan(frame, scan, interval, &mut counter);
        let tables = counter.0.each_ref().map(|slots| {
            slots.each_ref().map(|histogram| {
                let used = histogram.iter().any(|&n| n > 0);
                used.then(|| HuffmanTable::new(histogram))
            })
        });
        for (class, slots) in tables.iter().enumerate() {
            for (slot, table) in slots.iter().enumerate() {
                if let Some(table) = table {
                    let head = [(class << 4 | slot) as u8];
                    write_segment(out, 0xC4, &[&head, &table.counts, &table.symbols]);
                }
            }
        }

        let mut header = vec![scan.components.len() as u8];
        for &index in &scan.components {
            let slot = huffman_slot(&frame.components[index]) as u8;
            // Tables that a scan does not use are given as 0.
            let slot_of = |class: Class| match tables[class as usize][usize::from(slot)] {
                Some(_) => slot,
                None => 0,
            };
            header.push(frame.components[index].id);
            header.push(slot_of(Class::Dc) << 4 | slot_of(Class::Ac));
        }
        header.extend([scan.start as u8, scan.end as u8]);
        header.push((scan.high << 4 | scan.low) as u8);
        write_segment(out, 0xDA, &[&header]);

        let mut writer = Writer {
            tables: &tables,
            out: BitWriter::new(out),
        };
        code_scan(frame, scan, interval, &mut writer);
        writer.out.align();
    }
}

fn write_segment(out: &mut Vec<u8>, code: u8, parts: &[&[u8]]) {
    let length: usize = parts.iter().map(|part| part.len()).sum();
    debug_assert!(length <= MAX_SEGMENT);
    out.extend([0xFF, code]);
    out.extend((length as u16 + 2).to_be_bytes());
    for part in parts {
        out.extend_from_slice(part);
    }
}

/// Writes the quantization tables and the frame header.
fn write_frame_header(out: &mut Vec<u8>, frame: &Frame) {
    for slot in 0..3 {
        let user = frame.components.iter().find(|c| c.quant_index == slot);
        if let Some(quant) = user.and_then(|c| c.quant) {
            let values = ZIGZAG.map(|natural| quant[usize::from(natural)] as u8);
            write_segment(out, 0xDB, &[&[slot as u8], &values]);
        }
    }
    let mut header = vec![8];
    header.extend((frame.height as u16).to_be_bytes());
    header.extend((frame.width as u16).to_be_bytes());
    header.push(frame.components.len() as u8);
    for c in &frame.components {
        header.extend([c.id, (c.h << 4 | c.v) as u8, c.quant_index as u8]);
    }
    let code = if frame.progressive { 0xC2 } else { 0xC0 };
    write_segment(out, code, &[&header]);
}

/// The scans to write, in order.
///
/// The progressive order gave the smallest files, or nearly, among about 25
/// that were tried on photos at several qualities. The lowest frequencies of
/// luma come early and complete, the last bits of the rest come at the end.
fn scans(frame: &Frame) -> Vec<Scan> {
    let all: Vec<usize> = (0..frame.components.len()).collect();
    let (luma, chroma): (Vec<usize>, Vec<usize>) = all
        .iter()
        .partition(|&&index| frame.components[index].quant_index == 0);
    // Components, first and last coefficient, previous and new bit position.
    let steps: &[(&[usize], usize, usize, u32, u32)] = if frame.progressive {
        &[
            (&all, 0, 0, 0, 1),
            (&luma, 1, 2, 0, 0),
            (&chroma, 1, 63, 0, 1),
            (&luma, 3, 63, 0, 2),
            (&luma, 3, 63, 2, 1),
            (&all, 0, 0, 1, 0),
            (&chroma, 1, 63, 1, 0),
            (&luma, 3, 63, 1, 0),
        ]
    } else {
        &[(&all, 0, 63, 0, 0)]
    };
    let mut scans = Vec::new();
    for &(components, start, end, high, low) in steps {
        // Progressive scans of AC values have one component each.
        let together = if start == 0 { all.len() } else { 1 };
        scans.extend(components.chunks(together).map(|components| Scan {
            components: components.to_vec(),
            start,
            end,
            high,
            low,
        }));
    }
    scans
}
