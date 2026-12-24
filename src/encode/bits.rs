//! Writes entropy-coded data.

/// Collects bits, most significant first, and puts a zero byte after each FF
/// byte (T.81, B.1.1.5).
pub struct BitWriter<'a> {
    out: &'a mut Vec<u8>,
    /// The lowest `count` bits, 63 at most, are waiting to be written. What is
    /// above them has no meaning.
    waiting: u64,
    count: u32,
}

impl<'a> BitWriter<'a> {
    pub fn new(out: &'a mut Vec<u8>) -> Self {
        BitWriter {
            out,
            waiting: 0,
            count: 0,
        }
    }

    /// Writes the lowest `count` bits of `bits`, at most 32. The bits above
    /// them must be zero.
    #[inline]
    pub fn write(&mut self, bits: u32, count: u32) {
        debug_assert!(u64::from(bits) < 1 << count);
        let free = 64 - self.count;
        if count < free {
            self.waiting = self.waiting << count | u64::from(bits);
            self.count += count;
        } else {
            self.count = count - free;
            let word = self.waiting << free | u64::from(bits) >> self.count;
            self.waiting = u64::from(bits);
            push_word(self.out, word);
        }
    }

    /// Fills the last byte with ones, as T.81, F.1.2.3 asks for. Afterwards
    /// nothing is waiting.
    pub fn align(&mut self) {
        let missing = (8 - self.count % 8) % 8;
        let waiting = self.waiting << missing | ((1 << missing) - 1);
        for i in (0..self.count.div_ceil(8)).rev() {
            push(self.out, (waiting >> (8 * i)) as u8);
        }
        self.count = 0;
    }

    /// Ends the interval with a restart marker, numbered 0 to 7.
    pub fn restart(&mut self, number: u8) {
        self.align();
        self.out.extend([0xFF, 0xD0 + number]);
    }
}

fn push_word(out: &mut Vec<u8>, word: u64) {
    const HIGH: u64 = 0x8080_8080_8080_8080;
    let bytes = word.to_be_bytes();
    // Looks for FF bytes. Adding 1 to the lower seven bits of a byte carries
    // over into the highest only if all of them are set.
    if word & HIGH & (word & !HIGH).wrapping_add(HIGH / 128) == 0 {
        out.extend_from_slice(&bytes);
    } else {
        bytes.into_iter().for_each(|byte| push(out, byte));
    }
}

fn push(out: &mut Vec<u8>, byte: u8) {
    out.push(byte);
    if byte == 0xFF {
        out.push(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stuffs_and_pads() {
        let mut out = Vec::new();
        let mut writer = BitWriter::new(&mut out);
        writer.write(0xFFF, 12);
        writer.write(0, 1);
        writer.restart(3);
        writer.write(0x1234_5678, 32);
        writer.align();
        assert_eq!(out, [0xFF, 0, 0xF7, 0xFF, 0xD3, 0x12, 0x34, 0x56, 0x78]);
    }
}
