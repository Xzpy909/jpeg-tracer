//! Huffman tables made to measure (T.81, K.2).

/// How often each symbol occurs.
pub type Histogram = [u64; 256];

/// A table as files store it, and its codes.
pub struct HuffmanTable {
    /// Number of codes of each length 1 to 16.
    pub counts: [u8; 16],
    /// Symbols in code order.
    pub symbols: Vec<u8>,
    /// Code and length of each symbol. The length is 0 for unused symbols.
    codes: [(u16, u8); 256],
}

impl HuffmanTable {
    /// The table that codes these symbols in the fewest bits, or close to it
    /// when the best one would have codes over 16 bits.
    pub fn new(histogram: &Histogram) -> Self {
        let lengths = code_lengths(histogram);
        let mut order: Vec<usize> = (0..256).filter(|&symbol| lengths[symbol] > 0).collect();
        order.sort_by_key(|&symbol| lengths[symbol]);

        let mut table = HuffmanTable {
            counts: limit_lengths(&lengths),
            symbols: order.iter().map(|&symbol| symbol as u8).collect(),
            codes: [(0, 0); 256],
        };
        let mut symbols = order.into_iter();
        let mut code = 0u32;
        for (length, &count) in (1..).zip(&table.counts) {
            for symbol in symbols.by_ref().take(usize::from(count)) {
                table.codes[symbol] = (code as u16, length);
                code += 1;
            }
            code <<= 1;
        }
        table
    }

    /// Code and length for a symbol of the histogram.
    #[inline]
    pub fn code(&self, symbol: u8) -> (u32, u32) {
        let (code, length) = self.codes[usize::from(symbol)];
        debug_assert!(length > 0, "symbol {symbol} was not counted");
        (u32::from(code), u32::from(length))
    }

    /// Bits that all symbols of the histogram take.
    pub fn size_of(&self, histogram: &Histogram) -> u64 {
        let lengths = self.codes.iter().map(|&(_, length)| u64::from(length));
        lengths.zip(histogram).map(|(length, n)| length * n).sum()
    }
}

/// Symbol that takes the code of only ones, which files must not use.
const RESERVED: usize = 256;

/// Length of the best code for each symbol, without a limit (figure K.1).
fn code_lengths(histogram: &Histogram) -> [usize; 257] {
    let mut lengths = [0; 257];
    // Groups of symbols that are already joined, with their total frequency.
    let mut groups: Vec<(u64, Vec<usize>)> = histogram
        .iter()
        .enumerate()
        .filter(|&(_, &frequency)| frequency > 0)
        .map(|(symbol, &frequency)| (frequency, vec![symbol]))
        .collect();
    groups.push((1, vec![RESERVED]));
    while groups.len() > 1 {
        // The last of equals, so that the reserved symbol goes deepest.
        let mut take_rarest = || {
            let last = groups.len() - 1;
            let rarest = (0..=last)
                .rev()
                .min_by_key(|&i| groups[i].0)
                .expect("not empty");
            groups.remove(rarest)
        };
        let (a, b) = (take_rarest(), take_rarest());
        let joined = [b.1, a.1].concat();
        for &symbol in &joined {
            lengths[symbol] += 1;
        }
        groups.push((a.0 + b.0, joined));
    }
    lengths
}

/// Counts the codes of each length, shortens those over 16 bits and leaves out
/// the reserved one (figures K.2 and K.3).
fn limit_lengths(lengths: &[usize; 257]) -> [u8; 16] {
    let mut counts = [0usize; 257];
    for &length in lengths {
        counts[length] += 1;
    }
    for length in (17..counts.len()).rev() {
        while counts[length] > 0 {
            // Two codes of this length share all but their last bit. One takes
            // the place of that common part. The other pairs up with a shorter
            // code, both one bit longer than that was.
            let mut shorter = length - 2;
            while counts[shorter] == 0 {
                shorter -= 1;
            }
            counts[length] -= 2;
            counts[length - 1] += 1;
            counts[shorter + 1] += 2;
            counts[shorter] -= 1;
        }
    }
    let longest = (1..=16).rev().find(|&length| counts[length] > 0);
    counts[longest.expect("the reserved symbol has a code")] -= 1;
    std::array::from_fn(|i| counts[i + 1] as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(histogram: &Histogram) -> HuffmanTable {
        let table = HuffmanTable::new(histogram);
        let used = histogram.iter().filter(|&&n| n > 0).count();
        assert_eq!(table.symbols.len(), used);
        let total: usize = table.counts.iter().map(|&n| usize::from(n)).sum();
        assert_eq!(total, used);
        // Room is left for the code of only ones.
        let space: u32 = (1..)
            .zip(&table.counts)
            .map(|(length, &count)| u32::from(count) << (16 - length))
            .sum();
        assert!(space < 1 << 16);
        table
    }

    #[test]
    fn frequent_symbols_get_short_codes() {
        let mut histogram = [0; 256];
        histogram[5] = 100;
        histogram[9] = 30;
        histogram[200] = 20;
        let table = check(&histogram);
        assert_eq!(table.code(5), (0b0, 1));
        assert_eq!(table.code(9), (0b10, 2));
        assert_eq!(table.code(200), (0b110, 3));
    }

    #[test]
    fn single_symbol() {
        let mut histogram = [0; 256];
        histogram[7] = 1;
        assert_eq!(check(&histogram).code(7), (0, 1));
    }

    #[test]
    fn long_codes_are_limited() {
        let mut histogram = [0; 256];
        let (mut a, mut b) = (1, 1);
        for n in &mut histogram[..60] {
            *n = a;
            (a, b) = (b, a + b);
        }
        let table = check(&histogram);
        assert!(table.code(59).1 < table.code(0).1);
        check(&[1; 256]);
    }
}
