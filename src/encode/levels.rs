//! Chooses the level of each coefficient by weighing its error against the
//! bits it takes ("trellis quantization").

use super::limits::limit;
use crate::tables::{HuffmanSpec, ZIGZAG};

/// The range of DC levels, so that their differences take 11 bits at most.
pub const LOWEST_DC: f32 = -1024.0;
pub const HIGHEST_DC: f32 = 1023.0;
/// The highest level of AC values.
const HIGHEST_AC: f32 = 1023.0;

/// How much an error counts that makes a value smaller. Losing a little
/// contrast is the lesser evil.
const LOSS: f32 = 0.75;
/// The fraction of a level from which on the next one has the smaller error, if
/// losses count that much: `1 / (1 + LOSS.sqrt())`.
const ROUND_UP_FROM: f32 = 0.535_898_4;

/// Costs are counted in parts of a bit, because whole numbers of 16 bits take
/// half the time of floating point.
const UNITS_PER_BIT: i16 = 16;
/// The most that a single value can save. Nothing that saves this much is ever
/// given up, so it need not be exact.
const MOST_SAVED: f32 = 8000.0;

/// What AC values cost.
pub struct BitCosts {
    /// By the size of a value in bits: the cost of the value with up to 15
    /// zeros before it. The one without zeros is the last.
    values: [[i16; 16]; 16],
    /// The lowest cost for each size.
    lowest: [i32; 16],
    /// Sixteen zeros.
    zeros: i32,
    /// End of block.
    end: i32,
}

/// Estimates the costs from a typical table. The table a scan gets in the end
/// is similar enough.
pub fn bit_costs(spec: &HuffmanSpec) -> BitCosts {
    // Each symbol together with the bits that follow it.
    let mut costs = [0; 256];
    let mut symbols = spec.symbols.iter();
    for (length, &count) in (1u8..).zip(&spec.counts) {
        for &symbol in symbols.by_ref().take(usize::from(count)) {
            costs[usize::from(symbol)] = i16::from(length + (symbol & 15)) * UNITS_PER_BIT;
        }
    }
    let values: [[i16; 16]; 16] =
        std::array::from_fn(|size| std::array::from_fn(|i| costs[(15 - i) << 4 | size]));
    BitCosts {
        values,
        lowest: values.map(|costs| i32::from(costs.into_iter().fold(i16::MAX, i16::min))),
        zeros: i32::from(costs[0xF0]),
        end: i32::from(costs[0]),
    }
}

/// A quantized block.
pub struct Levels {
    /// In natural order.
    pub levels: [i16; 64],
    /// See [`Component::nonzero`](crate::frame::Component::nonzero).
    pub nonzero: u64,
    /// See [`Component::larger`](crate::frame::Component::larger).
    pub larger: [u64; 2],
}

/// The cheapest way to code a block up to and with one value.
#[derive(Clone, Copy, Default)]
struct Way {
    level: i16,
    /// Costs compared to zeros up to there, with and without the value itself.
    cost: i32,
    cost_before: i32,
}

/// Quantizes a block. `values` and `weights` are in natural order and in units
/// of the quantization step. DC is only rounded.
///
/// For each value that may stay, this finds the cheapest way to code the block
/// up to there, that is, which value to have before it, with zeros in between.
pub fn choose_levels(
    values: &[f32; 64],
    weights: &[f32; 64],
    bit_price: f32,
    costs: &BitCosts,
) -> Levels {
    let mut result = Levels {
        levels: [0; 64],
        nonzero: 0,
        larger: [0; 2],
    };
    result.levels[0] = values[0].round().clamp(LOWEST_DC, HIGHEST_DC) as i16;

    // Everything that rounds to zero stays zero.
    let mut is_large = [0u8; 64];
    for (is_large, value) in is_large.iter_mut().zip(values) {
        *is_large = u8::from(value.abs() >= 0.5);
    }
    let large = zigzag_bits(&is_large) & !1;
    if large == 0 {
        return result;
    }

    // For each value the level with the smallest error, and what that saves
    // compared to zero.
    let units = f32::from(UNITS_PER_BIT) / bit_price;
    let mut nearest = [0.0; 64];
    let mut saved = [0; 64];
    for i in 0..64 {
        let value = values[i].abs();
        let level = value + (0.5 - ROUND_UP_FROM) + ROUND - ROUND;
        nearest[i] = limit(level, 1.0, HIGHEST_AC);
        let error = error_of(value - nearest[i]) - value * value;
        saved[i] = whole(weights[i] * error * units);
    }

    let mut ways = [Way::default(); 64];
    // Costs of the ways again, compared to `base`. In front of the start, which
    // is at 16, there is nothing.
    let mut relative = [i16::MAX; 16 + 64];
    relative[16] = 0;
    let (mut base, mut lowest) = (0, 0);
    let (mut last, mut total) = (0, costs.end);
    let mut left = large;
    while left != 0 {
        let position = left.trailing_zeros() as usize & 63;
        left &= left - 1;
        let natural = usize::from(ZIGZAG[position] & 63);
        let before = |size: usize| {
            let costs_of_size = &costs.values[size & 15];
            let mut best = lowest_sum(&relative[position..][..16], costs_of_size);
            // More than fifteen zeros are rarely worth it.
            let mut zeros = costs.zeros;
            let mut end = position;
            while end >= 16 && lowest + costs.lowest[size & 15] + zeros < best {
                end -= 16;
                best = best.min(lowest_sum(&relative[end..][..16], costs_of_size) + zeros);
                zeros += costs.zeros;
            }
            best
        };
        let level = nearest[natural];
        // The exponent of the level tells how many bits it has.
        let size = (level.to_bits() >> 23) as usize - 126;
        let cost_before = before(size);
        let mut way = Way {
            level: level as i16,
            cost: cost_before + saved[natural],
            cost_before,
        };
        // The level below is only worth a try where it takes fewer bits.
        if size > 1 && level.to_bits() << 9 == 0 {
            let value = values[natural].abs();
            let error = error_of(value - level + 1.0) - error_of(value - level);
            let cost_before = before(size - 1);
            let cost = cost_before + saved[natural] + whole(weights[natural] * error * units);
            if cost < way.cost {
                way = Way {
                    level: level as i16 - 1,
                    cost,
                    cost_before,
                };
            }
        }
        relative[16 + position] = way.cost.min(i32::from(i16::MAX)) as i16;
        lowest = lowest.min(way.cost);
        ways[position] = Way {
            level: way.level,
            cost: base + way.cost,
            cost_before: base + way.cost_before,
        };
        if lowest < -2 * MOST_SAVED as i32 {
            // Close to the end of what 16 bits hold.
            for cost in &mut relative {
                *cost = cost.saturating_sub(lowest as i16);
            }
            base += lowest;
            lowest = 0;
        }
        let end = if position < 63 { costs.end } else { 0 };
        if ways[position].cost + end < total {
            (last, total) = (position, ways[position].cost + end);
        }
    }

    while last > 0 {
        let way = &ways[last];
        let natural = usize::from(ZIGZAG[last] & 63);
        // Takes the sign without a branch, which would be hard to predict.
        let sign = -(values[natural].to_bits() as i32 >> 31 & 1) as i16;
        result.levels[natural] = (way.level ^ sign) - sign;
        result.nonzero |= 1 << last;
        result.larger[0] |= u64::from(way.level >= 2) << last;
        result.larger[1] |= u64::from(way.level >= 4) << last;
        // Looks for the way it came from.
        let size = way.level.ilog2() as usize + 1;
        let mut earlier = large & ((1 << last) - 1);
        last = loop {
            let position = 63 - (earlier | 1).leading_zeros() as usize;
            let zeros = last - position - 1;
            let cost = i32::from(costs.values[size & 15][15 - zeros % 16])
                + (zeros / 16) as i32 * costs.zeros;
            if position == 0 || ways[position].cost + cost == way.cost_before {
                break position;
            }
            earlier ^= 1 << position;
        };
    }
    result
}

/// Large enough that adding it rounds to whole numbers.
const ROUND: f32 = 12_582_912.0;

/// The nearest whole number, within what a single value can save.
#[inline(always)]
fn whole(value: f32) -> i32 {
    let rounded = limit(value, -MOST_SAVED, MOST_SAVED) + ROUND;
    rounded.to_bits() as i32 - ROUND.to_bits() as i32
}

/// How much the difference of a value from its level counts.
#[inline(always)]
fn error_of(difference: f32) -> f32 {
    difference * difference * if difference > 0.0 { LOSS } else { 1.0 }
}

/// The lowest sum of two costs.
#[inline(always)]
fn lowest_sum(a: &[i16], b: &[i16; 16]) -> i32 {
    let sums = a.iter().zip(b).map(|(a, b)| a.saturating_add(*b));
    i32::from(sums.fold(i16::MAX, i16::min))
}

/// Makes a bit of each value, which must be 0 or 1. The values are in natural
/// order, the bits in zigzag order.
fn zigzag_bits(values: &[u8; 64]) -> u64 {
    // The bits for each group of four values.
    static BITS: [[u64; 16]; 16] = {
        let mut bits = [[0; 16]; 16];
        let mut i = 0;
        while i < 64 * 16 {
            let (position, group) = (i / 16, i % 16);
            let natural = ZIGZAG[position] as usize;
            if group >> (natural % 4) & 1 != 0 {
                bits[natural / 4][group] |= 1 << position;
            }
            i += 1;
        }
        bits
    };
    let mut all = 0;
    for (row, bits) in values.chunks_exact(8).zip(BITS.chunks_exact(2)) {
        let row = u64::from_le_bytes(row.try_into().expect("8 bytes"));
        // Brings the lowest bit of each byte to the top.
        let groups = row.wrapping_mul(0x0102_0408_1020_4080) >> 56;
        all |= bits[0][groups as usize & 15] | bits[1][groups as usize >> 4];
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tables::STANDARD_AC;

    fn block(entries: &[(usize, f32)]) -> [f32; 64] {
        let mut values = [0.0; 64];
        for &(position, value) in entries {
            values[usize::from(ZIGZAG[position])] = value;
        }
        values
    }

    #[test]
    fn free_bits_mean_plain_rounding() {
        let mut state = 7u32;
        let values: [f32; 64] = std::array::from_fn(|_| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (state >> 16) as f32 / 6553.6 - 5.0
        });
        let costs = bit_costs(&STANDARD_AC[0]);
        let mut weights = [1.0; 64];
        let got = choose_levels(&values, &weights, 0.0, &costs).levels;
        for (got, want) in got.iter().zip(values) {
            // Values just over a half may go down.
            assert!((f32::from(*got) - want).abs() < 0.57);
        }
        weights[1] = 0.0;
        assert_eq!(
            choose_levels(&[2000.0; 64], &weights, 0.0, &costs).levels[8],
            1023
        );
    }

    #[test]
    fn expensive_values_are_dropped() {
        let costs = bit_costs(&STANDARD_AC[0]);
        let values = block(&[(0, -7.4), (1, 3.0), (2, -2.0), (40, 0.7)]);
        let levels = choose_levels(&values, &[1.0; 64], 0.1, &costs).levels;
        let want = block(&[(0, -7.0), (1, 3.0), (2, -2.0)]);
        assert_eq!(levels.map(f32::from), want);
        let levels = choose_levels(&values, &[1.0; 64], 100.0, &costs).levels;
        assert_eq!(levels.map(f32::from), block(&[(0, -7.0)]));
    }
}
