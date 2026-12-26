//! Huffman tables (T.81, Annex C and F.2.2.3).

use super::bits::{extend, BitReader};
use crate::error::Error;

/// Codes up to this length are found with one table lookup.
const LOOKUP_BITS: u32 = 10;

/// An AC symbol with the value after it.
#[derive(Clone, Copy, Default)]
pub struct Coefficient {
    /// Number of bits of both. Zero in the lookup table when the code is
    /// longer than `LOOKUP_BITS`.
    pub length: u8,
    pub symbol: u8,
    /// Zero if the value did not fit in the bits looked at, and for symbols
    /// that have none.
    pub value: i16,
}

#[derive(Clone)]
pub struct HuffmanTable {
    /// Indexed by the next `LOOKUP_BITS` bits: code length in the high byte,
    /// symbol in the low byte. Zero when the code is longer.
    lookup: Vec<u16>,
    /// The same for a symbol and its value. All zero before
    /// [`HuffmanTable::prepare_coefficients`].
    coefficients: Box<[Coefficient; 1 << LOOKUP_BITS]>,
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
            coefficients: Box::new([Coefficient::default(); 1 << LOOKUP_BITS]),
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

    /// Must come before [`HuffmanTable::coefficient`].
    pub fn prepare_coefficients(&mut self) {
        let entries = self.coefficients.iter_mut().zip(&self.lookup);
        for (bits, (found, &entry)) in (0u32..).zip(entries) {
            let (length, symbol) = (u32::from(entry >> 8), entry as u8);
            let size = u32::from(symbol & 15);
            *found = Coefficient {
                length: length as u8,
                symbol,
                value: 0,
            };
            if length > 0 && size > 0 && length + size <= LOOKUP_BITS {
                let after = bits >> (LOOKUP_BITS - length - size) & ((1 << size) - 1);
                found.length += size as u8;
                found.value = extend(after, size) as i16;
            }
        }
    }

    /// What [`HuffmanTable::coefficient`] is going to read, if it is a value
    /// that is short enough to look up. Otherwise the value is zero.
    #[inline(always)]
    pub fn short_coefficient(&self, reader: &mut BitReader) -> Coefficient {
        reader.prepare();
        self.coefficients[reader.prepared(LOOKUP_BITS) as usize]
    }

    /// Reads one AC symbol and the value after it, which is not zero if the
    /// size in the symbol is not. An invalid code marks the reader as corrupt
    /// and counts as symbol 0.
    #[inline(always)]
    pub fn coefficient(&self, reader: &mut BitReader) -> Coefficient {
        reader.prepare();
        let index = reader.prepared(LOOKUP_BITS) as usize;
        let mut found = self.coefficients[index];
        if found.length > 0 {
            reader.consume(u32::from(found.length));
        } else {
            let bits = reader.prepared(16);
            found.symbol = self.decode_long(reader, bits);
        }
        if found.value == 0 {
            found.value = reader.read_signed(u32::from(found.symbol & 15)) as i16;
        }
        found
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

    #[inline]
    fn decode_long(&self, reader: &mut BitReader, bits: u32) -> u8 {
        let (length, symbol) = self.find_long(bits);
        reader.consume(length);
        if symbol.is_none() {
            reader.mark_corrupt();
        }
        symbol.unwrap_or(0)
    }

    /// Length and symbol of the code at the start of these 16 bits, which is
    /// longer than `LOOKUP_BITS`.
    #[inline(never)]
    fn find_long(&self, bits: u32) -> (u32, Option<u8>) {
        for len in LOOKUP_BITS + 1..=16 {
            if bits < self.limit[len as usize] {
                let index = (bits >> (16 - len)) as i32 + self.offset[len as usize];
                return (len, Some(self.symbols[index as usize]));
            }
        }
        (16, None)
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
