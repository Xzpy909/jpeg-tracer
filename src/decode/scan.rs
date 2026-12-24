//! Decodes the entropy-coded data of one scan into coefficients (T.81, F.2.2
//! and G.2).

use super::bits::{BitReader, Restart};
use super::huffman::HuffmanTable;
use crate::error::Error;
use crate::frame::Frame;
use crate::tables::ZIGZAG;

/// One component's part in a scan.
pub struct ScanComponent {
    /// Index into the components of the frame.
    pub index: usize,
    pub dc_table: usize,
    pub ac_table: usize,
}

/// A scan header (T.81, B.2.3).
pub struct ScanHeader {
    pub components: Vec<ScanComponent>,
    /// First and last coefficient in zigzag order.
    pub start: usize,
    pub end: usize,
    /// Successive approximation: bit position of the previous scan (0 if this
    /// is the first) and of this one.
    pub high: u32,
    pub low: u32,
}

/// The four table slots of each kind.
#[derive(Default)]
pub struct HuffmanTables {
    pub dc: [Option<HuffmanTable>; 4],
    pub ac: [Option<HuffmanTable>; 4],
}

/// Which procedure reads the blocks of a scan.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Sequential,
    DcFirst,
    DcRefine,
    AcFirst,
    AcRefine,
}

/// Tables and predictor for one component during a scan.
struct Coder<'t> {
    index: usize,
    dc: Option<&'t HuffmanTable>,
    ac: Option<&'t HuffmanTable>,
    prediction: i32,
}

/// Where a scan ended.
pub struct ScanEnd {
    /// Where to look for the next marker.
    pub pos: usize,
    pub damage: Option<&'static str>,
}

/// Decodes the scan whose data starts at `pos` into the coefficients of
/// `frame`.
pub fn decode_scan(
    data: &[u8],
    pos: usize,
    frame: &mut Frame,
    header: &ScanHeader,
    tables: &HuffmanTables,
    restart_interval: usize,
) -> Result<ScanEnd, Error> {
    let mode = match (frame.progressive, header.start, header.high) {
        (false, _, _) => Mode::Sequential,
        (true, 0, 0) => Mode::DcFirst,
        (true, 0, _) => Mode::DcRefine,
        (true, _, 0) => Mode::AcFirst,
        (true, _, _) => Mode::AcRefine,
    };
    let needs_dc = matches!(mode, Mode::Sequential | Mode::DcFirst);
    let needs_ac = matches!(mode, Mode::Sequential | Mode::AcFirst | Mode::AcRefine);
    let missing = Error::Invalid("missing Huffman table");
    let mut coders = Vec::with_capacity(header.components.len());
    for c in &header.components {
        let coder = Coder {
            index: c.index,
            dc: tables.dc[c.dc_table].as_ref(),
            ac: tables.ac[c.ac_table].as_ref(),
            prediction: 0,
        };
        if needs_dc && coder.dc.is_none() || needs_ac && coder.ac.is_none() {
            return Err(missing);
        }
        coders.push(coder);
    }

    // A scan of one component has one block per MCU and leaves out the blocks
    // that only pad the image to whole MCUs (T.81, A.2.2).
    let single = coders.len() == 1;
    let (mcus_x, mcus_y) = if single {
        let c = &frame.components[coders[0].index];
        (c.width.div_ceil(8), c.height.div_ceil(8))
    } else {
        (frame.mcus_x, frame.mcus_y)
    };
    let total = mcus_x * mcus_y;

    let mut reader = BitReader::new(data, pos);
    let mut skipped_blocks = 0u32;
    let mut damage = None;
    let mut mcu = 0;
    while mcu < total {
        if restart_interval > 0 && mcu > 0 && mcu % restart_interval == 0 {
            let number = (mcu / restart_interval - 1) % 8;
            if reader.restart(number as u8) == Restart::Damaged {
                damage.get_or_insert("restart marker missing or misplaced");
            }
            skipped_blocks = 0;
            for coder in &mut coders {
                coder.prediction = 0;
            }
        }
        // Without data the rest of the interval stays as it is.
        if reader.exhausted() {
            damage.get_or_insert("image data ends early");
            if restart_interval == 0 {
                break;
            }
            mcu = (mcu / restart_interval + 1) * restart_interval;
            continue;
        }
        let (mcu_x, mcu_y) = (mcu % mcus_x, mcu / mcus_x);
        for coder in &mut coders {
            let component = &mut frame.components[coder.index];
            let (h, v) = if single {
                (1, 1)
            } else {
                (component.h, component.v)
            };
            for y in mcu_y * v..(mcu_y + 1) * v {
                for x in mcu_x * h..(mcu_x + 1) * h {
                    let block = &mut component.coefs[y * component.blocks_x + x];
                    decode_block(mode, &mut reader, coder, header, &mut skipped_blocks, block);
                }
            }
        }
        mcu += 1;
    }
    if reader.exhausted() {
        damage.get_or_insert("image data ends early");
    }
    if reader.corrupt() {
        damage.get_or_insert("corrupt image data");
    }
    let (pos, leftover) = reader.finish();
    if leftover {
        damage.get_or_insert("more image data than expected");
    }
    Ok(ScanEnd { pos, damage })
}

#[inline]
fn decode_block(
    mode: Mode,
    reader: &mut BitReader,
    coder: &mut Coder,
    header: &ScanHeader,
    skipped_blocks: &mut u32,
    block: &mut [i16; 64],
) {
    match (mode, coder.dc, coder.ac) {
        (Mode::Sequential, Some(dc), Some(ac)) => {
            block[0] = decode_dc(reader, dc, &mut coder.prediction) as i16;
            decode_ac(reader, ac, block);
        }
        (Mode::DcFirst, Some(dc), _) => {
            let value = decode_dc(reader, dc, &mut coder.prediction);
            block[0] = (value << header.low) as i16;
        }
        (Mode::DcRefine, _, _) => block[0] |= (reader.read(1) << header.low) as i16,
        (Mode::AcFirst, _, Some(ac)) => decode_ac_first(reader, ac, header, skipped_blocks, block),
        (Mode::AcRefine, _, Some(ac)) => {
            decode_ac_refine(reader, ac, header, skipped_blocks, block);
        }
        _ => unreachable!("tables were checked before the scan"),
    }
}

#[inline]
fn decode_dc(reader: &mut BitReader, table: &HuffmanTable, prediction: &mut i32) -> i32 {
    let mut size = u32::from(table.decode(reader));
    if size > 15 {
        reader.mark_corrupt();
        size = 0;
    }
    // Only damaged data gets anywhere near wrapping.
    *prediction = prediction.wrapping_add(reader.read_signed(size));
    *prediction
}

#[inline]
fn decode_ac(reader: &mut BitReader, table: &HuffmanTable, block: &mut [i16; 64]) {
    let mut k = 1;
    while k < 64 {
        let symbol = table.decode(reader);
        let (run, size) = (usize::from(symbol >> 4), u32::from(symbol & 15));
        if size == 0 {
            if run != 15 {
                return;
            }
            k += 16;
            continue;
        }
        k += run;
        let value = reader.read_signed(size);
        if k > 63 {
            reader.mark_corrupt();
            return;
        }
        block[usize::from(ZIGZAG[k])] = value as i16;
        k += 1;
    }
}

/// First scan of a band of AC coefficients (T.81, G.1.2.2).
fn decode_ac_first(
    reader: &mut BitReader,
    table: &HuffmanTable,
    header: &ScanHeader,
    skipped_blocks: &mut u32,
    block: &mut [i16; 64],
) {
    if *skipped_blocks > 0 {
        *skipped_blocks -= 1;
        return;
    }
    let mut k = header.start;
    while k <= header.end {
        let symbol = table.decode(reader);
        let (run, size) = (u32::from(symbol >> 4), u32::from(symbol & 15));
        if size == 0 {
            if run != 15 {
                *skipped_blocks = (1 << run) - 1 + reader.read(run);
                return;
            }
            k += 16;
            continue;
        }
        k += run as usize;
        let value = reader.read_signed(size);
        if k > header.end {
            reader.mark_corrupt();
            return;
        }
        block[usize::from(ZIGZAG[k])] = (value << header.low) as i16;
        k += 1;
    }
}

/// Later scan that adds one bit to a band of AC coefficients (T.81, G.1.2.3).
fn decode_ac_refine(
    reader: &mut BitReader,
    table: &HuffmanTable,
    header: &ScanHeader,
    skipped_blocks: &mut u32,
    block: &mut [i16; 64],
) {
    let bit = (1i32 << header.low) as i16;
    let mut k = header.start;
    if *skipped_blocks == 0 {
        while k <= header.end {
            let symbol = table.decode(reader);
            let (run, size) = (u32::from(symbol >> 4), symbol & 15);
            let mut new_value = 0;
            if size == 0 {
                if run != 15 {
                    *skipped_blocks = (1 << run) + reader.read(run);
                    break;
                }
            } else {
                if size != 1 {
                    reader.mark_corrupt();
                }
                new_value = if reader.read(1) == 1 { bit } else { -bit };
            }
            // Pass over `run` zeros. Values that are not zero yet get their
            // correction bit on the way and do not count.
            k = refine(reader, block, k, header.end, bit, run);
            if new_value != 0 {
                if k > header.end {
                    reader.mark_corrupt();
                    return;
                }
                block[usize::from(ZIGZAG[k])] = new_value;
            }
            k += 1;
        }
    }
    if *skipped_blocks > 0 {
        refine(reader, block, k, header.end, bit, u32::MAX);
        *skipped_blocks -= 1;
    }
}

/// Reads correction bits for the nonzero coefficients from `k` on, up to the
/// zero coefficient that follows `zeros` others. Returns its position, or
/// `end + 1`.
fn refine(
    reader: &mut BitReader,
    block: &mut [i16; 64],
    mut k: usize,
    end: usize,
    bit: i16,
    mut zeros: u32,
) -> usize {
    while k <= end {
        let coef = &mut block[usize::from(ZIGZAG[k])];
        if *coef == 0 {
            if zeros == 0 {
                break;
            }
            zeros -= 1;
        } else if reader.read(1) == 1 && *coef & bit == 0 {
            // Away from zero. Cannot overflow: the bit was clear.
            *coef = if *coef > 0 {
                *coef + bit
            } else {
                coef.wrapping_sub(bit)
            };
        }
        k += 1;
    }
    k
}
