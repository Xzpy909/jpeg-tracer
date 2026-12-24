//! Chooses the level of each coefficient by weighing its error against the
//! bits it takes ("trellis quantization").

use crate::tables::{HuffmanSpec, ZIGZAG};

/// Bits that each AC symbol takes, together with the bits that follow it.
pub type BitCosts = [f32; 256];

/// Estimates the costs from a typical table. The table a scan gets in the end
/// is similar enough.
pub fn bit_costs(spec: &HuffmanSpec) -> BitCosts {
    let mut costs = [0.0; 256];
    let mut symbols = spec.symbols.iter();
    for (length, &count) in (1u8..).zip(&spec.counts) {
        for &symbol in symbols.by_ref().take(usize::from(count)) {
            costs[usize::from(symbol)] = f32::from(length + (symbol & 15));
        }
    }
    costs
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
}

/// Quantizes a block. `values` are in natural order and in units of the
/// quantization step, `weights` in zigzag order. DC is only rounded.
pub fn choose_levels(
    values: &[f32; 64],
    weights: &[f32; 64],
    bit_price: f32,
    costs: &BitCosts,
) -> [i16; 64] {
    let start = Path {
        position: 0,
        level: 0,
        cost: 0.0,
        previous: 0,
    };
    let mut paths = [start; 64];
    let mut count = 1;
    // Error if all AC values before a position become zero.
    let mut zeroed = [0.0; 65];
    for position in 1..64 {
        let value = values[usize::from(ZIGZAG[position])];
        let weight = weights[position];
        zeroed[position + 1] = zeroed[position] + weight * value * value;

        // Baseline files hold AC values of up to 10 bits. The conversion cuts
        // off the fraction, so this rounds to the nearest.
        let nearest = (value.abs() + 0.5).min(1023.0) as i32;
        let mut best = Path {
            position,
            cost: f32::INFINITY,
            ..start
        };
        for level in (nearest - 1).max(1)..=nearest {
            let error = value.abs() - level as f32;
            // Losing a little contrast is the lesser evil.
            let weight = if error > 0.0 { 0.75 * weight } else { weight };
            let size = level.ilog2() as usize + 1;
            for (index, path) in paths[..count].iter().enumerate() {
                let zeros = position - path.position - 1;
                let bits = costs[(zeros % 16) << 4 | size] + (zeros / 16) as f32 * costs[ZERO_RUN];
                let cost = path.cost
                    + (zeroed[position] - zeroed[path.position + 1])
                    + weight * error * error
                    + bit_price * bits;
                if cost < best.cost {
                    best.level = level;
                    best.cost = cost;
                    best.previous = index;
                }
            }
        }
        if nearest > 0 {
            paths[count] = best;
            count += 1;
        }
    }

    let total = |path: &Path| {
        let end = if path.position < 63 { costs[END] } else { 0.0 };
        path.cost + (zeroed[64] - zeroed[path.position + 1]) + bit_price * end
    };
    let mut last = 0;
    for index in 1..count {
        if total(&paths[index]) < total(&paths[last]) {
            last = index;
        }
    }

    let mut levels = [0; 64];
    levels[0] = values[0].round() as i16;
    while last > 0 {
        let path = paths[last];
        let natural = usize::from(ZIGZAG[path.position]);
        levels[natural] = (path.level as f32).copysign(values[natural]) as i16;
        last = path.previous;
    }
    levels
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
        let got = choose_levels(&values, &weights, 0.0, &costs);
        for (got, want) in got.iter().zip(values) {
            // Values just over a half may go down.
            assert!((f32::from(*got) - want).abs() < 0.57);
        }
        weights[1] = 0.0;
        assert_eq!(choose_levels(&[2000.0; 64], &weights, 0.0, &costs)[8], 1023);
    }

    #[test]
    fn expensive_values_are_dropped() {
        let costs = bit_costs(&STANDARD_AC[0]);
        let values = block(&[(0, -7.4), (1, 3.0), (2, -2.0), (40, 0.7)]);
        let levels = choose_levels(&values, &[1.0; 64], 0.1, &costs);
        let want = block(&[(0, -7.0), (1, 3.0), (2, -2.0)]);
        assert_eq!(levels.map(f32::from), want);
        let levels = choose_levels(&values, &[1.0; 64], 100.0, &costs);
        assert_eq!(levels.map(f32::from), block(&[(0, -7.0)]));
    }
}
