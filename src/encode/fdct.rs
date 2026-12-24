//! Forward DCT (T.81, A.3.3) in floating point.

/// What the transform scales its results by.
pub const SCALE: f32 = 8.0;

/// Replaces 8x8 samples by their coefficients in natural order, scaled up by
/// [`SCALE`].
pub fn fdct_block(block: &mut [[f32; 8]; 8]) {
    // Rows, then columns.
    for _ in 0..2 {
        let rows = block.map(fdct_1d);
        *block = std::array::from_fn(|y| std::array::from_fn(|x| rows[x][y]));
    }
}

/// One-dimensional transform, scaled up by `sqrt(8)`.
///
/// Even coefficients depend only on the sums of samples mirrored at the
/// center, odd ones only on the differences.
#[inline]
fn fdct_1d(samples: [f32; 8]) -> [f32; 8] {
    // sqrt(2) * cos(k * pi / 16)
    const C1: f32 = 1.387_039_8;
    const C2: f32 = 1.306_563;
    const C3: f32 = 1.175_875_6;
    const C5: f32 = 0.785_694_96;
    const C6: f32 = 0.541_196_1;
    const C7: f32 = 0.275_899_38;

    let s: [f32; 4] = std::array::from_fn(|i| samples[i] + samples[7 - i]);
    let d: [f32; 4] = std::array::from_fn(|i| samples[i] - samples[7 - i]);
    let (outer, inner) = (s[0] + s[3], s[1] + s[2]);
    let (outer_diff, inner_diff) = (s[0] - s[3], s[1] - s[2]);
    [
        outer + inner,
        C1 * d[0] + C3 * d[1] + C5 * d[2] + C7 * d[3],
        C2 * outer_diff + C6 * inner_diff,
        C3 * d[0] - C7 * d[1] - C1 * d[2] - C5 * d[3],
        outer - inner,
        C5 * d[0] - C1 * d[1] + C7 * d[2] + C3 * d[3],
        C6 * outer_diff - C2 * inner_diff,
        C7 * d[0] - C5 * d[1] + C3 * d[2] - C1 * d[3],
    ]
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
