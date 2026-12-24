//! Inverse DCT (T.81, A.3.3), in integers for output like that of libjpeg-turbo
//! and in floating point for precise output.
//!
//! The first uses the factorization with 11 multiplications per dimension that
//! was published at ICASSP 1989. The constants have 13 fractional bits and the
//! first pass keeps 2 extra bits. libjpeg's accurate integer method uses the
//! same precision, which is what makes the pixels comparable exactly.

use crate::tables::{C1, C2, C3, C5, C6, C7};

const FRACTION_BITS: u32 = 13;
const PASS1_BITS: u32 = 2;

/// Far above what 8-bit samples produce (about 1024), low enough that damaged
/// data cannot overflow the sums below.
const COEF_LIMIT: i32 = 8191;
const PASS1_LIMIT: i32 = 16383;

/// Turns one block of coefficients in natural order into 8x8 samples, written
/// to `out` with `stride` bytes between rows.
pub fn idct_block(coefs: &[i16; 64], quant: &[u16; 64], out: &mut [u8], stride: usize) {
    if coefs[1..].iter().all(|&c| c == 0) {
        let dc = dequantize(coefs[0], quant[0]);
        let sample = (((dc + 4) >> 3) + 128).clamp(0, 255) as u8;
        for row in out.chunks_mut(stride).take(8) {
            row[..8].fill(sample);
        }
        return;
    }

    let mut work = [0i32; 64];
    for x in 0..8 {
        let mut column = [0i32; 8];
        for (y, value) in column.iter_mut().enumerate() {
            *value = dequantize(coefs[y * 8 + x], quant[y * 8 + x]);
        }
        let column = idct_1d(column);
        for (y, &value) in column.iter().enumerate() {
            work[y * 8 + x] =
                descale(value, FRACTION_BITS - PASS1_BITS).clamp(-PASS1_LIMIT, PASS1_LIMIT);
        }
    }
    for (row, out) in work.chunks_exact(8).zip(out.chunks_mut(stride)) {
        let row = idct_1d(row.try_into().expect("rows have 8 values"));
        for (sample, &value) in out[..8].iter_mut().zip(&row) {
            // The transform is scaled up by 8 over both passes.
            let value = descale(value, FRACTION_BITS + PASS1_BITS + 3);
            *sample = (value + 128).clamp(0, 255) as u8;
        }
    }
}

#[inline]
fn dequantize(coef: i16, quant: u16) -> i32 {
    // At most 2^15 * (2^16 - 1), which fits.
    (i32::from(coef) * i32::from(quant)).clamp(-COEF_LIMIT, COEF_LIMIT)
}

/// Divides by 2^bits, rounding to nearest.
#[inline]
fn descale(value: i32, bits: u32) -> i32 {
    (value + (1 << (bits - 1))) >> bits
}

/// One-dimensional transform. The result is scaled up by
/// `sqrt(8) * 2^FRACTION_BITS`.
#[inline]
fn idct_1d(s: [i32; 8]) -> [i32; 8] {
    // Even half. 4433 = 0.541196100, 6270 = 0.765366865, 15137 = 1.847759065.
    let rotate = (s[2] + s[6]) * 4433;
    let e2 = rotate - s[6] * 15137;
    let e3 = rotate + s[2] * 6270;
    let e0 = (s[0] + s[4]) << FRACTION_BITS;
    let e1 = (s[0] - s[4]) << FRACTION_BITS;
    let even = [e0 + e3, e1 + e2, e1 - e2, e0 - e3];

    // Odd half. 9633 = 1.175875602, 7373 = 0.899976223, 20995 = 2.562915447,
    // 16069 = 1.961570560, 3196 = 0.390180644, 12299 = 1.501321110,
    // 25172 = 3.072711026, 16819 = 2.053119869, 2446 = 0.298631336.
    let shared = (s[7] + s[3] + s[5] + s[1]) * 9633;
    let z17 = (s[1] + s[7]) * -7373;
    let z35 = (s[3] + s[5]) * -20995;
    let z37 = (s[3] + s[7]) * -16069 + shared;
    let z15 = (s[1] + s[5]) * -3196 + shared;
    let odd = [
        s[1] * 12299 + z17 + z15,
        s[3] * 25172 + z35 + z37,
        s[5] * 16819 + z35 + z15,
        s[7] * 2446 + z17 + z37,
    ];

    [
        even[0] + odd[0],
        even[1] + odd[1],
        even[2] + odd[2],
        even[3] + odd[3],
        even[3] - odd[3],
        even[2] - odd[2],
        even[1] - odd[1],
        even[0] - odd[0],
    ]
}

/// Turns dequantized coefficients in natural order into samples centered on
/// zero.
pub fn idct_block_f32(block: &mut [[f32; 8]; 8]) {
    // Rows, then columns. Each pass scales up by sqrt(8).
    for row in block.iter_mut() {
        *row = row.map(|v| v / 8.0);
    }
    for _ in 0..2 {
        let rows = block.map(idct_1d_f32);
        *block = std::array::from_fn(|y| std::array::from_fn(|x| rows[x][y]));
    }
}

/// One-dimensional transform, scaled up by `sqrt(8)`. The reverse of the one in
/// `encode::fdct`.
#[inline]
fn idct_1d_f32(s: [f32; 8]) -> [f32; 8] {
    let (sum, difference) = (s[0] + s[4], s[0] - s[4]);
    let outer = C2 * s[2] + C6 * s[6];
    let inner = C6 * s[2] - C2 * s[6];
    let even = [
        sum + outer,
        difference + inner,
        difference - inner,
        sum - outer,
    ];
    let odd = [
        C1 * s[1] + C3 * s[3] + C5 * s[5] + C7 * s[7],
        C3 * s[1] - C7 * s[3] - C1 * s[5] - C5 * s[7],
        C5 * s[1] - C1 * s[3] + C7 * s[5] + C3 * s[7],
        C7 * s[1] - C5 * s[3] + C3 * s[5] - C1 * s[7],
    ];
    std::array::from_fn(|i| {
        if i < 4 {
            even[i] + odd[i]
        } else {
            even[7 - i] - odd[7 - i]
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    /// The defining formula from T.81, A.3.3.
    fn reference(coefs: &[i16; 64]) -> [f64; 64] {
        let c = |k: usize| if k == 0 { 0.5f64.sqrt() } else { 1.0 };
        let mut out = [0.0; 64];
        for (i, sample) in out.iter_mut().enumerate() {
            let (y, x) = ((i / 8) as f64, (i % 8) as f64);
            for (j, &coef) in coefs.iter().enumerate() {
                let (v, u) = (j / 8, j % 8);
                *sample += c(u) * c(v) / 4.0
                    * f64::from(coef)
                    * ((2.0 * x + 1.0) * u as f64 * PI / 16.0).cos()
                    * ((2.0 * y + 1.0) * v as f64 * PI / 16.0).cos();
            }
        }
        out
    }

    #[test]
    fn matches_the_defining_formula() {
        let mut state = 0x2545_F491u32;
        let mut random = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        for _ in 0..500 {
            let mut coefs = [0i16; 64];
            for _ in 0..random() % 12 + 1 {
                coefs[(random() % 64) as usize] = (random() % 401) as i16 - 200;
            }
            let mut out = [0u8; 64];
            idct_block(&coefs, &[1; 64], &mut out, 8);
            let mut precise =
                std::array::from_fn(|y| std::array::from_fn(|x| f32::from(coefs[y * 8 + x])));
            idct_block_f32(&mut precise);
            for (&got, want) in precise.iter().flatten().zip(reference(&coefs)) {
                assert!((f64::from(got) - want).abs() < 0.001, "{got} {want}");
            }
            for (&got, want) in out.iter().zip(reference(&coefs)) {
                let want = (want + 128.0).clamp(0.0, 255.0);
                assert!((f64::from(got) - want).abs() < 0.6, "{got} {want}");
            }
        }
    }

    #[test]
    fn extreme_values_do_not_overflow() {
        for pattern in 0..256u32 {
            let coefs: [i16; 64] = std::array::from_fn(|i| {
                let bit = (pattern >> (i % 8)) ^ (pattern >> (i / 8));
                if bit & 1 == 0 {
                    i16::MIN
                } else {
                    i16::MAX
                }
            });
            idct_block(&coefs, &[u16::MAX; 64], &mut [0; 64], 8);
        }
    }
}
