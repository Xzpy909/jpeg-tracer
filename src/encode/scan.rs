//! Entropy coding of one scan (T.81, F.1.2 and G.1.2).

use super::bits::BitWriter;
use super::huffman::{Histogram, HuffmanTable};
use crate::frame::{Component, Frame};
use crate::tables::ZIGZAG;

/// What a scan holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scan {
    /// Indexes into the components of the frame.
    pub components: Vec<usize>,
    /// First and last coefficient in zigzag order.
    pub start: usize,
    pub end: usize,
    /// Successive approximation: bit position of the previous scan (0 if this
    /// is the first) and of this one. DC is always sent at once.
    pub high: u32,
    pub low: u32,
}

/// Slot of the Huffman tables for a component: chroma shares 1, everything else
/// uses 0.
pub fn huffman_slot(component: &Component) -> usize {
    component.quant_index.min(1)
}

/// Kinds of Huffman table, as numbered in files.
#[derive(Clone, Copy)]
pub enum Class {
    Dc = 0,
    Ac = 1,
}

/// Receives the symbols and bits of a scan. The first pass counts them, the
/// second writes them.
pub trait Sink {
    fn symbol(&mut self, class: Class, slot: usize, symbol: u8);
    /// Writes the lowest `count` bits of `bits`, at most 16, whatever is above
    /// them.
    fn bits(&mut self, bits: u32, count: u32);
    fn restart(&mut self, number: u8);
}

/// Counts what a scan will take.
pub struct Counter {
    /// By class and slot.
    pub symbols: [[Histogram; 2]; 2],
    /// Bits apart from the symbols.
    pub bits: u64,
}

impl Counter {
    pub fn new() -> Self {
        Counter {
            symbols: [[[0; 256]; 2]; 2],
            bits: 0,
        }
    }
}

impl Sink for Counter {
    #[inline]
    fn symbol(&mut self, class: Class, slot: usize, symbol: u8) {
        self.symbols[class as usize][slot][usize::from(symbol)] += 1;
    }
    #[inline]
    fn bits(&mut self, _: u32, count: u32) {
        self.bits += u64::from(count);
    }
    fn restart(&mut self, _: u8) {
        self.bits += 16;
    }
}

/// Writes with one table for each class and slot in use.
pub struct Writer<'a> {
    pub tables: &'a [[Option<HuffmanTable>; 2]; 2],
    pub out: BitWriter<'a>,
}

impl Sink for Writer<'_> {
    #[inline]
    fn symbol(&mut self, class: Class, slot: usize, symbol: u8) {
        let table = self.tables[class as usize][slot].as_ref();
        let (code, length) = table.expect("made from the count").code(symbol);
        self.out.write(code, length);
    }
    #[inline]
    fn bits(&mut self, bits: u32, count: u32) {
        self.out.write(bits & ((1 << count) - 1), count);
    }
    fn restart(&mut self, number: u8) {
        self.out.restart(number);
    }
}

/// Blocks without further coefficients that are not written yet (T.81,
/// G.1.2.2).
#[derive(Default)]
struct EndOfBand {
    blocks: u32,
    /// Correction bits of those blocks, with their number.
    corrections: Vec<(u64, u32)>,
}

impl EndOfBand {
    const MAX_BLOCKS: u32 = 0x7FFF;

    fn flush(&mut self, slot: usize, sink: &mut impl Sink) {
        if self.blocks == 0 {
            return;
        }
        let size = self.blocks.ilog2();
        sink.symbol(Class::Ac, slot, (size << 4) as u8);
        sink.bits(self.blocks, size);
        self.blocks = 0;
        for (bits, count) in self.corrections.drain(..) {
            write_long(bits, count, sink);
        }
    }

    fn add(&mut self, corrections: (u64, u32), slot: usize, sink: &mut impl Sink) {
        self.blocks += 1;
        if corrections.1 > 0 {
            self.corrections.push(corrections);
        }
        if self.blocks == Self::MAX_BLOCKS {
            self.flush(slot, sink);
        }
    }
}

/// Writes up to 64 bits.
fn write_long(bits: u64, mut count: u32, sink: &mut impl Sink) {
    while count > 0 {
        let part = count.min(16);
        count -= part;
        sink.bits((bits >> count) as u32, part);
    }
}

/// Number of MCUs of a scan in each direction. A scan of one component has one
/// block per MCU and leaves out padding blocks (T.81, A.2.2).
pub fn scan_size(frame: &Frame, scan: &Scan) -> (usize, usize) {
    match scan.components[..] {
        [index] => {
            let c = &frame.components[index];
            (c.width.div_ceil(8), c.height.div_ceil(8))
        }
        _ => (frame.mcus_x, frame.mcus_y),
    }
}

/// Sends a scan to a sink, with a restart after every `restart_interval` MCUs
/// unless that is 0.
pub fn code_scan(frame: &Frame, scan: &Scan, restart_interval: usize, sink: &mut impl Sink) {
    let single = scan.components.len() == 1;
    let (mcus_x, mcus_y) = scan_size(frame, scan);
    let mut predictions = [0i32; 4];
    let mut band = EndOfBand::default();
    // Only scans of one component have such runs.
    let band_slot = huffman_slot(&frame.components[scan.components[0]]);

    for mcu in 0..mcus_x * mcus_y {
        if restart_interval > 0 && mcu > 0 && mcu % restart_interval == 0 {
            band.flush(band_slot, sink);
            sink.restart(((mcu / restart_interval - 1) % 8) as u8);
            predictions = [0; 4];
        }
        let (mcu_x, mcu_y) = (mcu % mcus_x, mcu / mcus_x);
        for &index in &scan.components {
            let component = &frame.components[index];
            let (h, v) = if single {
                (1, 1)
            } else {
                (component.h, component.v)
            };
            let slot = huffman_slot(component);
            for y in mcu_y * v..(mcu_y + 1) * v {
                for x in mcu_x * h..(mcu_x + 1) * h {
                    let block = &component.coefs[y * component.blocks_x + x];
                    if scan.start == 0 {
                        let value = i32::from(block[0]);
                        code_dc(value, &mut predictions[index], slot, sink);
                        if scan.end > 0 {
                            code_ac(block, slot, sink);
                        }
                    } else if scan.high == 0 {
                        code_ac_first(block, scan, slot, &mut band, sink);
                    } else {
                        code_ac_refine(block, scan, slot, &mut band, sink);
                    }
                }
            }
        }
    }
    band.flush(band_slot, sink);
}

/// Number of bits of the magnitude, the "category" of T.81.
#[inline]
fn size_of(value: i32) -> u32 {
    32 - value.unsigned_abs().leading_zeros()
}

/// Bits that follow the symbol: negative values are stored less one.
#[inline]
fn value_bits(value: i32) -> u32 {
    (value - i32::from(value < 0)) as u32
}

#[inline]
fn code_dc(value: i32, prediction: &mut i32, slot: usize, sink: &mut impl Sink) {
    let difference = value - *prediction;
    *prediction = value;
    let size = size_of(difference);
    sink.symbol(Class::Dc, slot, size as u8);
    sink.bits(value_bits(difference), size);
}

/// Symbol for sixteen zeros.
const ZERO_RUN: u8 = 0xF0;

/// Writes a value that follows `zeros` zeros.
#[inline]
fn code_ac_value(value: i32, zeros: u32, slot: usize, sink: &mut impl Sink) {
    for _ in 0..zeros / 16 {
        sink.symbol(Class::Ac, slot, ZERO_RUN);
    }
    let size = size_of(value);
    sink.symbol(Class::Ac, slot, ((zeros % 16) << 4 | size) as u8);
    sink.bits(value_bits(value), size);
}

#[inline]
fn code_ac(block: &[i16; 64], slot: usize, sink: &mut impl Sink) {
    let mut zeros = 0;
    for &natural in &ZIGZAG[1..] {
        let value = i32::from(block[usize::from(natural)]);
        if value == 0 {
            zeros += 1;
        } else {
            code_ac_value(value, zeros, slot, sink);
            zeros = 0;
        }
    }
    if zeros > 0 {
        sink.symbol(Class::Ac, slot, 0);
    }
}

fn code_ac_first(
    block: &[i16; 64],
    scan: &Scan,
    slot: usize,
    band: &mut EndOfBand,
    sink: &mut impl Sink,
) {
    let mut zeros = 0;
    for &natural in &ZIGZAG[scan.start..=scan.end] {
        // Division, because AC values are cut off toward zero.
        let value = i32::from(block[usize::from(natural)]) / (1 << scan.low);
        if value == 0 {
            zeros += 1;
        } else {
            band.flush(slot, sink);
            code_ac_value(value, zeros, slot, sink);
            zeros = 0;
        }
    }
    if zeros > 0 {
        band.add((0, 0), slot, sink);
    }
}

/// Adds one bit to values that earlier scans have written, and writes those
/// that become nonzero with it (T.81, G.1.2.3).
fn code_ac_refine(
    block: &[i16; 64],
    scan: &Scan,
    slot: usize,
    band: &mut EndOfBand,
    sink: &mut impl Sink,
) {
    let order = &ZIGZAG[scan.start..=scan.end];
    let value_at = |natural: u8| i32::from(block[usize::from(natural)]) / (1 << scan.low);
    // After the last new value no run of zeros has to be written out.
    let end_of_new = order
        .iter()
        .rposition(|&natural| value_at(natural).abs() == 1)
        .map_or(0, |last| last + 1);

    let mut zeros = 0;
    // Bits for old values passed since the last symbol.
    let (mut corrections, mut count) = (0u64, 0);
    for (i, &natural) in order.iter().enumerate() {
        let value = value_at(natural);
        if value == 0 {
            zeros += 1;
            continue;
        }
        while zeros > 15 && i < end_of_new {
            band.flush(slot, sink);
            sink.symbol(Class::Ac, slot, ZERO_RUN);
            write_long(corrections, count, sink);
            (corrections, count) = (0, 0);
            zeros -= 16;
        }
        if value.abs() > 1 {
            corrections = corrections << 1 | u64::from(value.unsigned_abs() & 1);
            count += 1;
        } else {
            band.flush(slot, sink);
            sink.symbol(Class::Ac, slot, (zeros << 4 | 1) as u8);
            sink.bits(u32::from(value > 0), 1);
            write_long(corrections, count, sink);
            (corrections, count) = (0, 0);
            zeros = 0;
        }
    }
    if zeros > 0 || count > 0 {
        band.add((corrections, count), slot, sink);
    }
}
