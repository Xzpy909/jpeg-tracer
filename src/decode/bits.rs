//! Reads entropy-coded data bit by bit (T.81, F.2.2.5), and finds the restart
//! markers in it.

/// What a restart marker search led to.
#[derive(Debug, PartialEq, Eq)]
pub enum Restart {
    /// The expected marker directly followed the data.
    Clean,
    /// Data was skipped, or the marker is missing.
    Damaged,
}

#[derive(Clone, Copy)]
pub struct BitReader<'a> {
    data: &'a [u8],
    /// Next byte to load. Once `ended` is set, this is the marker's position.
    pos: usize,
    /// Unread bits, left-aligned, zeros below them.
    acc: u64,
    count: u32,
    /// A marker or the end of the file was reached.
    ended: bool,
    /// More bits were asked for than there were before `ended`.
    exhausted: bool,
    /// An invalid code was met.
    corrupt: bool,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8], pos: usize) -> Self {
        BitReader {
            data,
            pos,
            acc: 0,
            count: 0,
            ended: false,
            exhausted: false,
            corrupt: false,
        }
    }

    /// True once reads return made-up zeros instead of data.
    pub fn exhausted(&self) -> bool {
        self.exhausted
    }

    pub fn corrupt(&self) -> bool {
        self.corrupt
    }

    pub fn mark_corrupt(&mut self) {
        self.corrupt = true;
    }

    #[inline]
    fn refill(&mut self) {
        if self.ended || self.count > 56 {
            return;
        }
        // Eight bytes at once, unless one of them is FF.
        if let Some(bytes) = self.data[self.pos..].first_chunk() {
            const LOWEST: u64 = u64::MAX / 255;
            let next = u64::from_be_bytes(*bytes);
            if (!next).wrapping_sub(LOWEST) & next & (LOWEST << 7) == 0 {
                let taken = (63 - self.count) / 8;
                self.acc |= next >> self.count;
                self.pos += taken as usize;
                self.count += taken * 8;
                self.acc &= u64::MAX << (64 - self.count);
                return;
            }
        }
        // Passed by value, so that the reader can stay in registers.
        *self = self.refill_bytewise();
    }

    #[cold]
    fn refill_bytewise(mut self) -> Self {
        while self.count <= 56 {
            let Some(&byte) = self.data.get(self.pos) else {
                self.ended = true;
                break;
            };
            let mut next = self.pos + 1;
            if byte == 0xFF {
                // Any number of FF fill bytes may come before a marker.
                while self.data.get(next) == Some(&0xFF) {
                    next += 1;
                }
                if self.data.get(next) != Some(&0) {
                    self.ended = true;
                    break;
                }
                next += 1;
            }
            self.pos = next;
            self.acc |= u64::from(byte) << (56 - self.count);
            self.count += 8;
        }
        self
    }

    /// Loads bits so that at least 32 can be taken, unless the data ends.
    #[inline]
    pub fn prepare(&mut self) {
        if self.count < 32 {
            self.refill();
        }
    }

    /// The next `n` bits (1 to 16) without taking them, padded with zeros
    /// past the end.
    #[inline]
    pub fn peek(&mut self, n: u32) -> u32 {
        if self.count < n {
            self.refill();
        }
        self.prepared(n)
    }

    /// Like [`BitReader::peek`], right after [`BitReader::prepare`].
    #[inline]
    pub fn prepared(&self, n: u32) -> u32 {
        (self.acc >> (64 - n)) as u32
    }

    /// Takes `n` bits (0 to 32) that were peeked at before.
    #[inline]
    pub fn consume(&mut self, n: u32) {
        if n > self.count {
            self.exhausted = true;
            self.acc = 0;
            self.count = 0;
        } else {
            self.acc <<= n;
            self.count -= n;
        }
    }

    /// Reads `n` bits (0 to 16).
    #[inline]
    pub fn read(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let value = self.peek(n);
        self.consume(n);
        value
    }

    /// Reads an `n`-bit difference and sign-extends it (RECEIVE and EXTEND in
    /// T.81, F.2.2.1).
    #[inline]
    pub fn read_signed(&mut self, n: u32) -> i32 {
        if n == 0 {
            return 0;
        }
        extend(self.read(n), n)
    }

    /// Moves past restart marker number `expected` (0 to 7).
    ///
    /// When another restart marker turns up, its number tells whether
    /// intervals were lost. In that case the reader stays in front of it and
    /// is `exhausted`, so the caller skips intervals until the numbers match.
    pub fn restart(&mut self, expected: u8) -> Restart {
        let mut result = if self.count >= 8 {
            Restart::Damaged
        } else {
            Restart::Clean
        };
        self.acc = 0;
        self.count = 0;
        self.ended = true;
        self.exhausted = true;
        loop {
            let Some((at, code)) = find_marker(self.data, self.pos) else {
                self.pos = self.data.len();
                return Restart::Damaged;
            };
            if at != self.pos {
                result = Restart::Damaged;
            }
            self.pos = at;
            match code {
                0xD0..=0xD7 => match (code - 0xD0).wrapping_sub(expected) & 7 {
                    0 => {
                        self.pos = at + 2;
                        self.ended = false;
                        self.exhausted = false;
                        return result;
                    }
                    // Ahead of us: this interval's data is missing.
                    1..=4 => return Restart::Damaged,
                    // Left over from an earlier interval.
                    _ => {}
                },
                // Not a marker that can follow a scan, so damaged data.
                0x01..=0xBF => {}
                _ => return Restart::Damaged,
            }
            result = Restart::Damaged;
            self.pos = at + 2;
        }
    }

    /// Ends the scan. Returns where to look for the next marker, and whether
    /// whole bytes of data were left unread.
    pub fn finish(mut self) -> (usize, bool) {
        let mut leftover = self.count >= 8;
        self.count = 0;
        self.refill();
        leftover |= self.count > 0;
        (self.pos, leftover)
    }
}

/// Turns the `n` bits (1 to 16) after a symbol into a signed value (EXTEND in
/// T.81, F.2.2.1).
#[inline]
pub fn extend(bits: u32, n: u32) -> i32 {
    let value = bits as i32;
    if value < 1 << (n - 1) {
        value - (1 << n) + 1
    } else {
        value
    }
}

/// Finds the next marker at or after `pos`: where its last FF byte is, and its
/// code. Stuffed zeros and fill bytes are passed over.
pub fn find_marker(data: &[u8], mut pos: usize) -> Option<(usize, u8)> {
    while pos + 1 < data.len() {
        // Most bytes are not FF, so look at many of them at once.
        if let Some(bytes) = data.get(pos..pos + 32) {
            if bytes.iter().fold(true, |none, &byte| none & (byte != 0xFF)) {
                pos += 32;
                continue;
            }
        }
        if data[pos] == 0xFF && data[pos + 1] != 0 && data[pos + 1] != 0xFF {
            return Some((pos, data[pos + 1]));
        }
        pos += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unstuffs_and_stops_at_marker() {
        let mut r = BitReader::new(&[0xAB, 0xFF, 0x00, 0xFF, 0xD9], 0);
        assert_eq!(r.read(4), 0xA);
        assert_eq!(r.read(12), 0xBFF);
        assert!(!r.exhausted());
        assert_eq!(r.read(3), 0);
        assert!(r.exhausted());
        assert_eq!(r.finish(), (3, false));
    }

    #[test]
    fn sign_extension() {
        // Category 3: 000 is -7, 011 is -4, 100 is 4, 111 is 7.
        let mut r = BitReader::new(&[0b0000_1110, 0b0111_0000], 0);
        assert_eq!(r.read_signed(3), -7);
        assert_eq!(r.read_signed(3), -4);
        assert_eq!(r.read_signed(3), 4);
        assert_eq!(r.read_signed(3), 7);
        assert_eq!(r.read_signed(0), 0);
    }

    #[test]
    fn restart_reports_lost_intervals() {
        // RST0 is missing, RST1 follows the first interval.
        let data = [0x12, 0xFF, 0xD1, 0x34, 0xFF, 0xD9];
        let mut r = BitReader::new(&data, 0);
        r.read(8);
        assert_eq!(r.restart(0), Restart::Damaged);
        assert!(r.exhausted());
        assert_eq!(r.restart(1), Restart::Clean);
        assert_eq!(r.read(8), 0x34);
    }

    #[test]
    fn restart_skips_stale_marker_and_leftover_data() {
        let data = [0x12, 0x13, 0xFF, 0xD0, 0x55, 0xFF, 0xD1, 0x34];
        let mut r = BitReader::new(&data, 0);
        r.read(8);
        assert_eq!(r.restart(1), Restart::Damaged);
        assert_eq!(r.read(8), 0x34);
    }
}
