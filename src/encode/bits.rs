//! Writes entropy-coded data.

/// Collects bits, most significant first, and puts a zero byte after each FF
/// byte (T.81, B.1.1.5).
pub struct BitWriter<'a> {
    out: &'a mut Vec<u8>,
    /// The lowest `count` bits are waiting to be written.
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
        self.waiting = self.waiting << count | u64::from(bits);
        self.count += count;
        while self.count >= 8 {
            self.count -= 8;
            let byte = (self.waiting >> self.count) as u8;
            self.out.push(byte);
            if byte == 0xFF {
                self.out.push(0);
            }
        }
    }

    /// Fills the last byte with ones, as T.81, F.1.2.3 asks for.
    pub fn align(&mut self) {
        let missing = (8 - self.count % 8) % 8;
        self.write((1 << missing) - 1, missing);
    }

    /// Ends the interval with a restart marker, numbered 0 to 7.
    pub fn restart(&mut self, number: u8) {
        self.align();
        self.out.extend([0xFF, 0xD0 + number]);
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
