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

/// Decodes one scan, a few rows of MCUs at a time.
pub struct ScanDecoder<'a> {
    mode: Mode,
    header: &'a ScanHeader,
    coders: Vec<Coder<'a>>,
    reader: BitReader<'a>,
    /// The next MCU.
    mcu: usize,
    mcus_x: usize,
    total: usize,
    restart_interval: usize,
    /// The MCU before which a restart marker is due.
    next_restart: usize,
    skipped_blocks: u32,
    damage: Option<&'static str>,
}

impl<'a> ScanDecoder<'a> {
    /// The data starts at `pos`. The AC tables must be prepared for reading
    /// coefficients.
    pub fn new(
        data: &'a [u8],
        pos: usize,
        frame: &Frame,
        header: &'a ScanHeader,
        tables: &'a HuffmanTables,
        restart_interval: usize,
    ) -> Result<Self, Error> {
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
        let (mcus_x, mcus_y) = if let [coder] = &coders[..] {
            let c = &frame.components[coder.index];
            (c.width.div_ceil(8), c.height.div_ceil(8))
        } else {
            (frame.mcus_x, frame.mcus_y)
        };
        Ok(ScanDecoder {
            mode,
            header,
            coders,
            reader: BitReader::new(data, pos),
            mcu: 0,
            mcus_x,
            total: mcus_x * mcus_y,
            restart_interval,
            next_restart: match restart_interval {
                0 => usize::MAX,
                interval => interval,
            },
            skipped_blocks: 0,
            damage: None,
        })
    }

    /// Decodes everything above row `end` of the frame's MCUs. The first
    /// coefficients that the components hold are those of row `first`.
    pub fn decode_rows(&mut self, frame: &mut Frame, first: usize, end: usize) {
        const CHECKED: &str = "tables were checked before the scan";
        let header = self.header;
        // One copy of the loop for each procedure.
        match self.mode {
            Mode::Sequential => self.decode_with(frame, first, end, |reader, coder, _, block| {
                block.coefs[0] = decode_dc(reader, coder) as i16;
                decode_ac(reader, coder.ac.expect(CHECKED), block);
            }),
            Mode::DcFirst => self.decode_with(frame, first, end, |reader, coder, _, block| {
                block.coefs[0] = (decode_dc(reader, coder) << header.low) as i16;
            }),
            Mode::DcRefine => self.decode_with(frame, first, end, |reader, _, _, block| {
                block.coefs[0] |= (reader.read(1) << header.low) as i16;
            }),
            Mode::AcFirst => self.decode_with(frame, first, end, |reader, coder, skip, block| {
                decode_ac_first(reader, coder.ac.expect(CHECKED), header, skip, block);
            }),
            Mode::AcRefine => self.decode_with(frame, first, end, |reader, coder, skip, block| {
                decode_ac_refine(reader, coder.ac.expect(CHECKED), header, skip, block);
            }),
        }
    }

    /// `decode` gets the reader, the coder of the component, the number of
    /// blocks to skip and the block.
    #[inline(always)]
    fn decode_with(
        &mut self,
        frame: &mut Frame,
        first: usize,
        end: usize,
        decode: impl Fn(&mut BitReader, &mut Coder, &mut u32, &mut Block),
    ) {
        let single = self.coders.len() == 1;
        let rows = |mcu_rows: usize| match &self.coders[..] {
            [coder] => mcu_rows * frame.components[coder.index].v,
            _ => mcu_rows,
        };
        let first = rows(first);
        let end = (rows(end) * self.mcus_x).min(self.total);
        // Local copies can stay in registers.
        let mut reader = self.reader;
        let mut skipped_blocks = self.skipped_blocks;
        while self.mcu < end {
            if self.mcu == self.next_restart {
                self.reader = reader;
                self.restart();
                reader = self.reader;
                skipped_blocks = 0;
            }
            // Without data the rest of the interval stays as it is.
            if reader.exhausted() {
                self.damage.get_or_insert("image data ends early");
                self.mcu = self.next_restart;
                continue;
            }
            let (mcu_x, mcu_y) = (self.mcu % self.mcus_x, self.mcu / self.mcus_x - first);
            for coder in &mut self.coders {
                let component = &mut frame.components[coder.index];
                let (h, v) = if single {
                    (1, 1)
                } else {
                    (component.h, component.v)
                };
                for y in mcu_y * v..(mcu_y + 1) * v {
                    let start = y * component.blocks_x + mcu_x * h;
                    let blocks = component.coefs[start..][..h].iter_mut();
                    for (coefs, nonzero) in blocks.zip(&mut component.nonzero[start..][..h]) {
                        let block = &mut Block { coefs, nonzero };
                        decode(&mut reader, coder, &mut skipped_blocks, block);
                    }
                }
            }
            self.mcu += 1;
        }
        self.reader = reader;
        self.skipped_blocks = skipped_blocks;
    }

    fn restart(&mut self) {
        let number = (self.mcu / self.restart_interval - 1) % 8;
        if self.reader.restart(number as u8) == Restart::Damaged {
            self.damage
                .get_or_insert("restart marker missing or misplaced");
        }
        self.next_restart += self.restart_interval;
        for coder in &mut self.coders {
            coder.prediction = 0;
        }
    }

    /// Call this after the last row.
    pub fn finish(mut self) -> ScanEnd {
        if self.reader.exhausted() {
            self.damage.get_or_insert("image data ends early");
        }
        if self.reader.corrupt() {
            self.damage.get_or_insert("corrupt image data");
        }
        let (pos, leftover) = self.reader.finish();
        if leftover {
            self.damage.get_or_insert("more image data than expected");
        }
        ScanEnd {
            pos,
            damage: self.damage,
        }
    }
}

/// A block that is being decoded.
struct Block<'b> {
    coefs: &'b mut [i16; 64],
    /// See [`Component::nonzero`](crate::frame::Component::nonzero).
    nonzero: &'b mut u64,
}

impl Block<'_> {
    /// Sets the coefficient at `k` in zigzag order.
    #[inline(always)]
    fn set(&mut self, k: usize, value: i16) {
        self.coefs[usize::from(ZIGZAG[k & 63] & 63)] = value;
        // Damaged data can make the value zero.
        *self.nonzero = *self.nonzero & !(1 << k) | u64::from(value != 0) << k;
    }
}

#[inline(always)]
fn decode_dc(reader: &mut BitReader, coder: &mut Coder) -> i32 {
    let table = coder.dc.expect("tables were checked before the scan");
    reader.prepare();
    let mut size = u32::from(table.decode(reader));
    if size > 15 {
        reader.mark_corrupt();
        size = 0;
    }
    // Only damaged data gets anywhere near wrapping.
    coder.prediction = coder.prediction.wrapping_add(reader.read_signed(size));
    coder.prediction
}

#[inline(always)]
fn decode_ac(reader: &mut BitReader, table: &HuffmanTable, block: &mut Block) {
    // A local copy can stay in a register. The values here are never zero.
    let mut nonzero = *block.nonzero;
    let mut k = 1;
    while k < 64 {
        let mut found = table.short_coefficient(reader);
        if found.value != 0 {
            reader.consume(u32::from(found.length));
        } else {
            found = table.coefficient(reader);
            if found.symbol & 15 == 0 {
                if found.symbol >> 4 != 15 {
                    break;
                }
                k += 16;
                continue;
            }
        }
        k += usize::from(found.symbol >> 4);
        if k > 63 {
            reader.mark_corrupt();
            break;
        }
        block.coefs[usize::from(ZIGZAG[k] & 63)] = found.value;
        nonzero |= 1 << k;
        k += 1;
    }
    *block.nonzero = nonzero;
}

/// First scan of a band of AC coefficients (T.81, G.1.2.2).
#[inline(always)]
fn decode_ac_first(
    reader: &mut BitReader,
    table: &HuffmanTable,
    header: &ScanHeader,
    skipped_blocks: &mut u32,
    block: &mut Block,
) {
    if *skipped_blocks > 0 {
        *skipped_blocks -= 1;
        return;
    }
    let mut k = header.start;
    while k <= header.end {
        let found = table.coefficient(reader);
        let (run, size) = (u32::from(found.symbol >> 4), found.symbol & 15);
        if size == 0 {
            if run != 15 {
                *skipped_blocks = (1 << run) - 1 + reader.read(run);
                return;
            }
            k += 16;
            continue;
        }
        k += run as usize;
        if k > header.end {
            reader.mark_corrupt();
            return;
        }
        block.set(k, found.value << header.low);
        k += 1;
    }
}

/// Later scan that adds one bit to a band of AC coefficients (T.81, G.1.2.3).
#[inline(always)]
fn decode_ac_refine(
    reader: &mut BitReader,
    table: &HuffmanTable,
    header: &ScanHeader,
    skipped_blocks: &mut u32,
    block: &mut Block,
) {
    let bit = (1i32 << header.low) as i16;
    let mut k = header.start;
    if *skipped_blocks == 0 {
        while k <= header.end {
            reader.prepare();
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
                block.set(k, new_value);
            }
            k += 1;
        }
    }
    if *skipped_blocks > 0 {
        if k <= header.end {
            let band = u64::MAX << k & u64::MAX >> (63 - header.end);
            correct(reader, block, band, bit);
        }
        *skipped_blocks -= 1;
    }
}

/// Reads correction bits for the nonzero coefficients from `k` on, up to the
/// zero coefficient that follows `zeros` others. Returns its position, or
/// `end + 1`. `k` must not be above `end`.
#[inline(always)]
fn refine(
    reader: &mut BitReader,
    block: &mut Block,
    k: usize,
    end: usize,
    bit: i16,
    zeros: u32,
) -> usize {
    let mut band = u64::MAX << k & u64::MAX >> (63 - end);
    let mut free = band & !*block.nonzero;
    for _ in 0..zeros {
        // Removes the lowest one.
        free &= free.wrapping_sub(1);
    }
    let stop = if free == 0 {
        end + 1
    } else {
        // Keeps what is below the lowest one.
        band &= free ^ free.wrapping_sub(1);
        free.trailing_zeros() as usize
    };
    correct(reader, block, band, bit);
    stop
}

/// Reads correction bits for the nonzero coefficients among those in `band`.
#[inline(always)]
fn correct(reader: &mut BitReader, block: &mut Block, band: u64, bit: i16) {
    let mut old = band & *block.nonzero;
    while old != 0 {
        let count = old.count_ones().min(32);
        reader.prepare();
        let bits = reader.prepared(count);
        reader.consume(count);
        for i in (0..count).rev() {
            let k = old.trailing_zeros() as usize;
            old &= old - 1;
            let coef = &mut block.coefs[usize::from(ZIGZAG[k] & 63)];
            // The second condition always holds in undamaged data.
            if bits >> i & 1 == 1 && *coef & bit == 0 {
                // Away from zero. Cannot overflow: the bit was clear.
                *coef = if *coef > 0 {
                    *coef + bit
                } else {
                    coef.wrapping_sub(bit)
                };
            }
        }
    }
}
