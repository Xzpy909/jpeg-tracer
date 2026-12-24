//! Huffman tables (T.81, Annex C and F.2.2.3).

use super::bits::BitReader;
use crate::error::Error;

/// Codes up to this length are found with one table lookup.
const LOOKUP_BITS: u32 = 9;

#[derive(Clone)]
pub struct HuffmanTable {
    /// Indexed by the next `LOOKUP_BITS` bits: code length in the high byte,
    /// symbol in the low byte. Zero when the code is longer.
    lookup: Vec<u16>,
    /// For each length: the first 16-bit left-aligned value above all codes of
    /// this length and shorter.
    limit: [u32; 17],
    /// For each length: what to add to a code to get its index in `symbols`.
    offset: [i32; 17],
    symbols: Vec<u8>,
}

impl HuffmanTable {
    /// Builds a table from the number of codes of each length 1 to 16 and the
    /// symbols in code order.
    pub fn new(counts: &[u8; 16], symbols: &[u8]) -> Result<Self, Error> {
        let mut table = HuffmanTable {
            lookup: vec![0; 1 << LOOKUP_BITS],
            limit: [0; 17],
            offset: [0; 17],
            symbols: symbols.to_vec(),
        };
        let mut code = 0u32;
        let mut index = 0usize;
        for len in 1..=16u32 {
            let count = u32::from(counts[len as usize - 1]);
            if code + count > 1 << len || index + count as usize > symbols.len() {
                return Err(Error::Invalid("bad Huffman table"));
            }
            table.offset[len as usize] = index as i32 - code as i32;
            if len <= LOOKUP_BITS {
                let span = 1usize << (LOOKUP_BITS - len);
                for i in 0..count as usize {
                    let start = (code as usize + i) * span;
                    let entry = (len as u16) << 8 | u16::from(symbols[index + i]);
                    table.lookup[start..start + span].fill(entry);
                }
            }
            code += count;
            index += count as usize;
            table.limit[len as usize] = code << (16 - len);
            code <<= 1;
        }
        Ok(table)
    }

    /// Reads one symbol. An invalid code marks the reader as corrupt and
    /// counts as symbol 0.
    #[inline]
    pub fn decode(&self, reader: &mut BitReader) -> u8 {
        let bits = reader.peek(16);
        let entry = self.lookup[(bits >> (16 - LOOKUP_BITS)) as usize];
        if entry != 0 {
            reader.consume(u32::from(entry >> 8));
            return entry as u8;
        }
        self.decode_long(reader, bits)
    }

    fn decode_long(&self, reader: &mut BitReader, bits: u32) -> u8 {
        for len in LOOKUP_BITS + 1..=16 {
            if bits < self.limit[len as usize] {
                reader.consume(len);
                let index = (bits >> (16 - len)) as i32 + self.offset[len as usize];
                return self.symbols[index as usize];
            }
        }
        reader.consume(16);
        reader.mark_corrupt();
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_short_and_long_codes() {
        // One code each of 1, 2 and 12 bits: 0, 10, 110000000000.
        let mut counts = [0u8; 16];
        counts[0] = 1;
        counts[1] = 1;
        counts[11] = 1;
        let table = HuffmanTable::new(&counts, &[7, 8, 9]).unwrap();
        // 0 10 110000000000 0
        let mut r = BitReader::new(&[0b0101_1000, 0b0000_0000], 0);
        assert_eq!(table.decode(&mut r), 7);
        assert_eq!(table.decode(&mut r), 8);
        assert_eq!(table.decode(&mut r), 9);
        assert!(!r.corrupt());
        assert!(!r.exhausted());
    }

    #[test]
    fn unknown_code_is_corrupt() {
        let mut counts = [0u8; 16];
        counts[0] = 1;
        let table = HuffmanTable::new(&counts, &[7]).unwrap();
        let mut r = BitReader::new(&[0x80, 0x00], 0);
        assert_eq!(table.decode(&mut r), 0);
        assert!(r.corrupt());
    }

    #[test]
    fn rejects_too_many_codes() {
        let mut counts = [0u8; 16];
        counts[0] = 3;
        assert!(HuffmanTable::new(&counts, &[1, 2, 3]).is_err());
        assert!(HuffmanTable::new(&[1; 16], &[1, 2, 3]).is_err());
    }
}
