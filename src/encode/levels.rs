//! Chooses the level of each coefficient by weighing its error against the
//! bits it takes ("trellis quantization").

use crate::tables::{HuffmanSpec, ZIGZAG};

/// Largest number of bits of an AC value in a baseline file.
const MAX_SIZE: usize = 10;

/// Bits that AC values take.
pub struct BitCosts {
    /// By the size of a value in bits and the number of zeros before it: what
    /// takes to write both.
    values: [[f32; 64]; MAX_SIZE + 1],
    /// The smallest number for this many zeros or more.
    lowest: [[f32; 64]; MAX_SIZE + 1],
    /// End of block.
    end: f32,
}

/// Estimates the costs from a typical table. The table a scan gets in the end
/// is similar enough.
pub fn bit_costs(spec: &HuffmanSpec) -> BitCosts {
    // Each symbol together with the bits that follow it.
    let mut costs = [0.0; 256];
    let mut symbols = spec.symbols.iter();
    for (length, &count) in (1u8..).zip(&spec.counts) {
        for &symbol in symbols.by_ref().take(usize::from(count)) {
            costs[usize::from(symbol)] = f32::from(length + (symbol & 15));
        }
    }
    let values: [[f32; 64]; MAX_SIZE + 1] = std::array::from_fn(|size| {
        std::array::from_fn(|zeros| {
            costs[(zeros % 16) << 4 | size] + (zeros / 16) as f32 * costs[ZERO_RUN]
        })
    });
    let mut lowest = values;
    for costs in &mut lowest {
        for zeros in (0..63).rev() {
            costs[zeros] = costs[zeros].min(costs[zeros + 1]);
        }
    }
    BitCosts {
        values,
        lowest,
        end: costs[END],
    }
}

/// End of block, and sixteen zeros.
const END: usize = 0;
const ZERO_RUN: usize = 0xF0;

/// The cheapest way found to code a block up to and with one nonzero value.
#[derive(Clone, Copy)]
struct Path {
    /// Where that value is in zigzag order. The path at 0 is the start.
    position: usize,
    level: i32,
    cost: f32,
    /// Index of the path up to the nonzero value before.
    previous: usize,
    /// No path up to this one has a lower cost, compared to that of having all
    /// zeros up to the same position.
    lowest_gain: f32,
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

/// Quantizes a block. `values` are in natural order and in units of the
/// quantization step, `weights` in zigzag order. DC is only rounded.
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
    result.levels[0] = values[0].round() as i16;

    // Everything that rounds to zero stays zero.
    let is_large = |value: f32| value.abs() + 0.5 >= 1.0;
    let any_large = values[1..]
        .iter()
        .fold(false, |any, &value| any | is_large(value));
    if !any_large {
        return result;
    }

    // Error if all AC values before a position become zero.
    let mut zeroed = [0.0; 65];
    let mut sum = 0.0;
    // Bits of the positions of large values.
    let mut large = 0u64;
    for position in 1..64 {
        let value = values[usize::from(ZIGZAG[position] & 63)];
        sum += weights[position] * value * value;
        zeroed[position + 1] = sum;
        large |= u64::from(is_large(value)) << position;
    }

    let start = Path {
        position: 0,
        level: 0,
        cost: 0.0,
        previous: 0,
        lowest_gain: 0.0,
    };
    let mut paths = [start; 64];
    let mut count = 1;
    while large != 0 {
        let position = large.trailing_zeros() as usize;
        large &= large - 1;
        let value = values[usize::from(ZIGZAG[position] & 63)].abs();
        // The conversion cuts off the fraction, so this rounds to the nearest.
        let nearest = (value + 0.5).min(1023.0) as i32;
        let mut best = Path {
            position,
            cost: f32::INFINITY,
            ..start
        };
        for level in (nearest - 1).max(1)..=nearest {
            let error = value - level as f32;
            // Losing a little contrast is the lesser evil.
            let weight = weights[position] * if error > 0.0 { 0.75 } else { 1.0 };
            let error = weight * error * error;
            let size = level.ilog2() as usize + 1;
            let (bits, lowest_bits) = (&costs.values[size], &costs.lowest[size]);
            // The best path is mostly among the last. Of equal ones, the first
            // is taken.
            for (index, path) in paths[..count].iter().enumerate().rev() {
                let zeros = position - path.position - 1;
                // This path and those before it cost at least as much as the
                // sum of these two, apart from rounding errors.
                let least = zeroed[position] + error + bit_price * lowest_bits[zeros & 63];
                if path.lowest_gain + 0.9999 * least > best.cost {
                    break;
                }
                let cost = path.cost
                    + (zeroed[position] - zeroed[path.position + 1])
                    + error
                    + bit_price * bits[zeros & 63];
                if cost < best.cost || cost == best.cost && best.level == level {
                    best.level = level;
                    best.cost = cost;
                    best.previous = index;
                }
            }
        }
        let gain = best.cost - zeroed[position + 1];
        best.lowest_gain = gain.min(paths[count - 1].lowest_gain);
        paths[count] = best;
        count += 1;
    }

    let total = |path: &Path| {
        let end = if path.position < 63 { costs.end } else { 0.0 };
        path.cost + (zeroed[64] - zeroed[path.position + 1]) + bit_price * end
    };
    let mut last = 0;
    let mut lowest = total(&paths[0]);
    for (index, path) in paths[..count].iter().enumerate().skip(1) {
        let total = total(path);
        if total < lowest {
            (last, lowest) = (index, total);
        }
    }

    while last > 0 {
        let path = paths[last];
        let natural = usize::from(ZIGZAG[path.position] & 63);
        // Takes the sign without a branch, which would be hard to predict.
        let sign = -(values[natural].to_bits() as i32 >> 31 & 1) as i16;
        result.levels[natural] = (path.level as i16 ^ sign) - sign;
        result.nonzero |= 1 << path.position;
        result.larger[0] |= u64::from(path.level >= 2) << path.position;
        result.larger[1] |= u64::from(path.level >= 4) << path.position;
        last = path.previous;
    }
    result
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
