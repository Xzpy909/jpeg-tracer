//! Forward DCT (T.81, A.3.3) in floating point.

use crate::lanes::transpose_f32;
use crate::tables::{C1, C2, C3, C5, C6, C7};

/// What the transform scales its results by.
pub const SCALE: f32 = 8.0;

/// Replaces 8x8 samples by their coefficients in natural order, scaled up by
/// [`SCALE`].
#[inline]
pub fn fdct_block(block: &mut [[f32; 8]; 8]) {
    // Rows, then columns.
    let (mut columns, mut half) = ([[0.0; 8]; 8], [[0.0; 8]; 8]);
    transpose_f32(block, &mut columns);
    fdct_1d(&columns, &mut half);
    transpose_f32(&half, &mut columns);
    fdct_1d(&columns, block);
}

/// One-dimensional transform of each column, scaled up by `sqrt(8)`.
///
/// Even coefficients depend only on the sums of samples mirrored at the
/// center, odd ones only on the differences.
#[inline(always)]
pub fn fdct_1d(samples: &[[f32; 8]; 8], out: &mut [[f32; 8]; 8]) {
    for x in 0..8 {
        let sum = |i: usize| samples[i][x] + samples[7 - i][x];
        let difference = |i: usize| samples[i][x] - samples[7 - i][x];
        let s = [sum(0), sum(1), sum(2), sum(3)];
        let d = [difference(0), difference(1), difference(2), difference(3)];
        let (outer, inner) = (s[0] + s[3], s[1] + s[2]);
        let (outer_diff, inner_diff) = (s[0] - s[3], s[1] - s[2]);
        out[0][x] = outer + inner;
        out[1][x] = C1 * d[0] + C3 * d[1] + C5 * d[2] + C7 * d[3];
        out[2][x] = C2 * outer_diff + C6 * inner_diff;
        out[3][x] = C3 * d[0] - C7 * d[1] - C1 * d[2] - C5 * d[3];
        out[4][x] = outer - inner;
        out[5][x] = C5 * d[0] - C1 * d[1] + C7 * d[2] + C3 * d[3];
        out[6][x] = C6 * outer_diff - C2 * inner_diff;
        out[7][x] = C7 * d[0] - C5 * d[1] + C3 * d[2] - C1 * d[3];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    #[test]
    fn matches_the_defining_formula() {
        let mut state = 0x2545_F491u32;
        for _ in 0..100 {
            let samples: [[f32; 8]; 8] = std::array::from_fn(|_| {
                std::array::from_fn(|_| {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    (state % 256) as f32 - 128.0
                })
            });
            let mut block = samples;
            fdct_block(&mut block);
            for (v, row) in block.iter().enumerate() {
                for (u, &got) in row.iter().enumerate() {
                    let c = |k: usize| if k == 0 { 0.5f64.sqrt() } else { 1.0 };
                    let wave =
                        |x: usize, u: usize| ((2 * x + 1) as f64 * u as f64 * PI / 16.0).cos();
                    let mut want = 0.0;
                    for (y, row) in samples.iter().enumerate() {
                        for (x, &sample) in row.iter().enumerate() {
                            want += f64::from(sample) * wave(x, u) * wave(y, v);
                        }
                    }
                    want *= c(u) * c(v) / 4.0;
                    assert!((f64::from(got / SCALE) - want).abs() < 1e-3);
                }
            }
        }
    }
}
