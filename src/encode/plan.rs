//! Which scans a file consists of, and how they are stored.

use super::bits::BitWriter;
use super::huffman::HuffmanTable;
use super::scan::{code_scan, huffman_slot, scan_size, Class, Counter, Scan, Writer};
use super::write_segment;
use crate::frame::Frame;

/// A scan with the Huffman tables made for it.
pub struct PlannedScan {
    scan: Scan,
    /// Number of MCUs between restart markers, 0 for none.
    restart_interval: usize,
    /// By class and slot.
    tables: [[Option<HuffmanTable>; 2]; 2],
    /// Marker segments with the tables and the scan header.
    header: Vec<u8>,
    /// Bits in the file, apart from those that fill up bytes and the zero
    /// bytes after FF bytes.
    size: u64,
}

impl PlannedScan {
    /// Looks at every `step`th row of MCUs. With less than all of them, the
    /// result is only good for its size, which is an estimate then.
    fn new(frame: &Frame, scan: Scan, restart_rows: u16, step: usize) -> Self {
        // As many whole rows as the 16-bit field can hold.
        let row = scan_size(frame, &scan).0;
        let restart_interval = usize::from(restart_rows).min(65535 / row) * row;

        let mut counter = Counter::new();
        code_scan(frame, &scan, restart_interval, step, &mut counter);
        let mut size = counter.bits;
        let tables = counter.symbols.each_ref().map(|slots| {
            slots.each_ref().map(|histogram| {
                let used = histogram.iter().any(|&n| n > 0);
                used.then(|| {
                    let table = HuffmanTable::new(histogram);
                    size += table.size_of(histogram);
                    table
                })
            })
        });

        let mut header = Vec::new();
        for (class, slots) in tables.iter().enumerate() {
            for (slot, table) in slots.iter().enumerate() {
                if let Some(table) = table {
                    let head = [(class << 4 | slot) as u8];
                    write_segment(&mut header, 0xC4, &[&head, &table.counts, &table.symbols]);
                }
            }
        }
        let mut content = vec![scan.components.len() as u8];
        for &index in &scan.components {
            let slot = huffman_slot(&frame.components[index]) as u8;
            // Tables that a scan does not use are given as 0.
            let slot_of = |class: Class| match tables[class as usize][usize::from(slot)] {
                Some(_) => slot,
                None => 0,
            };
            content.push(frame.components[index].id);
            content.push(slot_of(Class::Dc) << 4 | slot_of(Class::Ac));
        }
        content.extend([scan.start as u8, scan.end as u8]);
        content.push((scan.high << 4 | scan.low) as u8);
        write_segment(&mut header, 0xDA, &[&content]);
        size = size * step as u64 + header.len() as u64 * 8;

        PlannedScan {
            scan,
            restart_interval,
            tables,
            header,
            size,
        }
    }

    /// Writes the scan. `restart_interval` is the one in force.
    pub fn write(&self, out: &mut Vec<u8>, frame: &Frame, restart_interval: &mut usize) {
        if self.restart_interval != *restart_interval {
            *restart_interval = self.restart_interval;
            write_segment(out, 0xDD, &[&(*restart_interval as u16).to_be_bytes()]);
        }
        out.extend_from_slice(&self.header);
        let mut writer = Writer {
            tables: &self.tables,
            out: BitWriter::new(out),
        };
        code_scan(frame, &self.scan, self.restart_interval, 1, &mut writer);
        writer.out.align();
    }
}

/// The scans to write, in order.
///
/// Progressive files start with DC, the lowest frequencies of luma and all of
/// chroma. The rest of luma follows in one, two or three passes, whichever is
/// smallest: mostly one at low quality and three at high quality. Choosing
/// among 25 ways to send each component would make photos only 0.3 % smaller.
pub fn plan(frame: &Frame, restart_rows: u16) -> Vec<PlannedScan> {
    let plan = |components: &[usize], start, end, high, low, step| {
        let scan = Scan {
            components: components.to_vec(),
            start,
            end,
            high,
            low,
        };
        PlannedScan::new(frame, scan, restart_rows, step)
    };
    let scan = |components: &[usize], start, end| plan(components, start, end, 0, 0, 1);
    let all: Vec<usize> = (0..frame.components.len()).collect();
    if !frame.progressive {
        return vec![scan(&all, 0, 63)];
    }

    // All colors of CMYK count as luma.
    let (luma, chroma): (Vec<usize>, Vec<usize>) = all
        .iter()
        .partition(|&&index| frame.components[index].quant_index == 0);
    let mut scans = Vec::new();
    if frame.h_max * frame.v_max == 1 {
        scans.push(scan(&all, 0, 0));
    } else {
        // On its own, luma goes row by row and without padding blocks. Both
        // chroma components stay together, or viewers that show the file while
        // it loads would tint it green in between.
        scans.push(scan(&luma, 0, 0));
        scans.push(scan(&chroma, 0, 0));
    }
    // Progressive scans of AC values have one component each.
    scans.extend(luma.iter().map(|&index| scan(&[index], 1, 2)));
    scans.extend(chroma.iter().map(|&index| scan(&[index], 1, 63)));
    for &index in &luma {
        let pass = |(high, low), step| plan(&[index], 3, 63, high, low, step);
        // In all but small images, every eighth row is enough to choose.
        let step = (frame.components[index].height / 8 / 16).clamp(1, 8);
        let ways: [&[(u32, u32)]; 3] = [&[(0, 0)], &[(0, 1), (1, 0)], &[(0, 2), (2, 1), (1, 0)]];
        let size_of =
            |way: &&[(u32, u32)]| way.iter().map(|&bits| pass(bits, step).size).sum::<u64>();
        let way = ways.into_iter().min_by_key(size_of).expect("three ways");
        scans.extend(way.iter().map(|&bits| pass(bits, 1)));
    }
    scans
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::ColorModel;
    use crate::encode::planes::{fill_frame, Source};
    use crate::encode::Encoder;
    use crate::PixelFormat;

    #[test]
    fn size_is_what_the_file_grows_by() {
        let pixels: Vec<u8> = (0..100 * 75 * 3).map(|i| (i * i / 64) as u8).collect();
        for progressive in [false, true] {
            let encoder = Encoder::new(100, 75, PixelFormat::Rgb8).progressive(progressive);
            let source = Source {
                pixels: &pixels,
                model: ColorModel::YCbCr,
                invert: false,
            };
            let (mut frame, quantizers) = encoder.frame(&source);
            fill_frame(&mut frame, &quantizers, &source);
            for scan in plan(&frame, 0) {
                let mut out = Vec::new();
                scan.write(&mut out, &frame, &mut 0);
                // Each FF byte of the data has a zero byte after it.
                let data = &out[scan.header.len()..];
                let zeros = data.iter().filter(|&&byte| byte == 0xFF).count();
                let bits = (out.len() - zeros) as u64 * 8;
                assert!((scan.size..scan.size + 8).contains(&bits));
            }
        }
    }
}
