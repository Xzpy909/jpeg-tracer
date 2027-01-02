//! Inverse DCT (T.81, A.3.3), in integers for output like that of libjpeg-turbo
//! and in floating point for precise output.
//!
//! The first uses the factorization with 11 multiplications per dimension that
//! was published at ICASSP 1989. The constants have 13 fractional bits and the
//! first pass keeps 2 extra bits. libjpeg's accurate integer method uses the
//! same precision, which is what makes the pixels comparable exactly.

use crate::lanes::{transpose_f32, transpose_i16};
use crate::tables::{C1, C2, C3, C5, C6, C7, ZIGZAG};

pub const FRACTION_BITS: u32 = 13;
pub const PASS1_BITS: u32 = 2;

/// Far above what 8-bit samples produce (about 1024), low enough that damaged
/// data cannot overflow the sums below.
pub const COEF_LIMIT: i16 = 8191;
pub const PASS1_LIMIT: i16 = 16383;

/// Turns one block of coefficients in natural order into 8x8 samples, written
/// to `out` with `stride` bytes between rows. `nonzero` is as in
/// [`Component::nonzero`](crate::frame::Component::nonzero).
#[inline]
pub fn idct_block(
    coefs: &[i16; 64],
    nonzero: u64,
    quant: &[u16; 64],
    out: &mut [u8],
    stride: usize,
) {
    if nonzero >> 1 == 0 {
        let dc = i32::from(dequantize(coefs[0], quant[0]));
        let sample = (((dc + 4) >> 3) + 128).clamp(0, 255) as u8;
        for row in out.chunks_mut(stride).take(8) {
            row[..8].fill(sample);
        }
        return;
    }
    #[cfg(target_arch = "x86_64")]
    if crate::avx2::idct(coefs, quant, out, stride) {
        return;
    }
    if nonzero & !LOW == 0 {
        idct_full::<true>(coefs, quant, out, stride);
    } else {
        idct_full::<false>(coefs, quant, out, stride);
    }
}

/// The four lowest frequencies in both directions, as in `nonzero`.
const LOW: u64 = {
    let mut low = 0;
    let mut k = 0;
    while k < 64 {
        if ZIGZAG[k] < 32 && ZIGZAG[k] % 8 < 4 {
            low |= 1 << k;
        }
        k += 1;
    }
    low
};

/// With `SMALL`, all coefficients that are not in `LOW` have to be zero. Most
/// blocks are like that, and it saves half of the multiplications.
#[inline(never)]
fn idct_full<const SMALL: bool>(
    coefs: &[i16; 64],
    quant: &[u16; 64],
    out: &mut [u8],
    stride: usize,
) {
    let mut rows = [[0; 8]; 8];
    let dequantized = rows.as_flattened_mut().iter_mut();
    for (value, (&coef, &step)) in dequantized.zip(coefs.iter().zip(quant)) {
        *value = dequantize(coef, step);
    }
    let mut half = [[0; 8]; 8];
    idct_1d::<SMALL, { FRACTION_BITS - PASS1_BITS }, PASS1_LIMIT>(&rows, &mut half);
    transpose_i16(&half, &mut rows);
    // The transform is scaled up by 8 over both passes.
    idct_1d::<SMALL, { FRACTION_BITS + PASS1_BITS + 3 }, { i16::MAX }>(&rows, &mut half);
    transpose_i16(&half, &mut rows);
    let mut samples = [0; 64];
    for (sample, value) in samples.iter_mut().zip(rows.as_flattened()) {
        *sample = value.saturating_add(128).clamp(0, 255) as u8;
    }
    for (out, row) in out.chunks_mut(stride).zip(samples.chunks_exact(8)) {
        out[..8].copy_from_slice(row);
    }
}

#[inline(always)]
fn dequantize(coef: i16, quant: u16) -> i16 {
    // Capping the step makes no difference after the limit below.
    let step = quant.min(i16::MAX as u16) as i16;
    saturate(i32::from(coef) * i32::from(step)).clamp(-COEF_LIMIT, COEF_LIMIT)
}

#[inline(always)]
fn saturate(value: i32) -> i16 {
    value.clamp(i16::MIN.into(), i16::MAX.into()) as i16
}

/// One-dimensional transform of each column. The result is scaled up by
/// `sqrt(8) * 2^FRACTION_BITS`, then divided by `2^SHIFT`, rounded to nearest
/// and kept within `LIMIT`.
///
/// Written so that all factors and what they are multiplied with fit in 16
/// bits, for which processors have fast instructions. The limits of the input
/// see to it that the sums do.
#[inline(always)]
fn idct_1d<const SMALL: bool, const SHIFT: u32, const LIMIT: i16>(
    s: &[[i16; 8]; 8],
    out: &mut [[i16; 8]; 8],
) {
    // Sum of two products.
    let rotate = |a: i16, fa: i16, b: i16, fb: i16| {
        i32::from(a) * i32::from(fa) + i32::from(b) * i32::from(fb)
    };
    let round = |v: i32| saturate((v + (1 << (SHIFT - 1))) >> SHIFT).clamp(-LIMIT, LIMIT);

    // One loop with everything in it is what the compiler vectorizes best.
    for x in 0..8 {
        let [s0, s1, s2, s3] = [s[0][x], s[1][x], s[2][x], s[3][x]];
        let [s4, s5, s6, s7] = if SMALL {
            [0; 4]
        } else {
            [s[4][x], s[5][x], s[6][x], s[7][x]]
        };

        // Even half. The published factors are 4433 = 0.541196100,
        // 6270 = 0.765366865 and 15137 = 1.847759065.
        let e2 = rotate(s2, 4433, s6, 4433 - 15137);
        let e3 = rotate(s2, 4433 + 6270, s6, 4433);
        let e0 = i32::from(s0.wrapping_add(s4)) << FRACTION_BITS;
        let e1 = i32::from(s0.wrapping_sub(s4)) << FRACTION_BITS;
        let even = [e0 + e3, e1 + e2, e1 - e2, e0 - e3];

        // Odd half. 9633 = 1.175875602, 7373 = 0.899976223, 20995 = 2.562915447,
        // 16069 = 1.961570560, 3196 = 0.390180644, 12299 = 1.501321110,
        // 25172 = 3.072711026, 16819 = 2.053119869, 2446 = 0.298631336.
        let (s37, s15) = (s3.wrapping_add(s7), s1.wrapping_add(s5));
        let z37 = rotate(s37, 9633 - 16069, s15, 9633);
        let z15 = rotate(s37, 9633, s15, 9633 - 3196);
        let odd = [
            z15 + rotate(s1, 12299 - 7373, s7, -7373),
            z37 + rotate(s3, 25172 - 20995, s5, -20995),
            z15 + rotate(s5, 16819 - 20995, s3, -20995),
            z37 + rotate(s7, 2446 - 7373, s1, -7373),
        ];

        for i in 0..4 {
            out[i][x] = round(even[i] + odd[i]);
            out[7 - i][x] = round(even[i] - odd[i]);
        }
    }
}

/// Turns dequantized coefficients in natural order into samples centered on
/// zero.
#[inline]
pub fn idct_block_f32(block: &mut [[f32; 8]; 8]) {
    // Rows, then columns. Each pass scales up by sqrt(8).
    for value in block.as_flattened_mut() {
        *value /= 8.0;
    }
    let (mut columns, mut half) = ([[0.0; 8]; 8], [[0.0; 8]; 8]);
    transpose_f32(block, &mut columns);
    idct_1d_f32(&columns, &mut half);
    transpose_f32(&half, &mut columns);
    idct_1d_f32(&columns, block);
}

/// One-dimensional transform of each column, scaled up by `sqrt(8)`. The
/// reverse of the one in `encode::fdct`.
#[inline(always)]
pub fn idct_1d_f32(s: &[[f32; 8]; 8], out: &mut [[f32; 8]; 8]) {
    for x in 0..8 {
        let [s0, s1, s2, s3] = [s[0][x], s[1][x], s[2][x], s[3][x]];
        let [s4, s5, s6, s7] = [s[4][x], s[5][x], s[6][x], s[7][x]];
        let (sum, difference) = (s0 + s4, s0 - s4);
        let outer = C2 * s2 + C6 * s6;
        let inner = C6 * s2 - C2 * s6;
        let even = [
            sum + outer,
            difference + inner,
            difference - inner,
            sum - outer,
        ];
        let odd = [
            C1 * s1 + C3 * s3 + C5 * s5 + C7 * s7,
            C3 * s1 - C7 * s3 - C1 * s5 - C5 * s7,
            C5 * s1 - C1 * s3 + C7 * s5 + C3 * s7,
            C7 * s1 - C5 * s3 + C3 * s5 - C1 * s7,
        ];
        for i in 0..4 {
            out[i][x] = even[i] + odd[i];
            out[7 - i][x] = even[i] - odd[i];
        }
    }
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
            idct_block(&coefs, u64::MAX, &[1; 64], &mut out, 8);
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
            idct_block(&coefs, u64::MAX, &[u16::MAX; 64], &mut [0; 64], 8);
        }
    }

    /// Other processors have nothing to compare.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn avx2_gives_the_same_samples() {
        let mut state = 0x2545_F491u32;
        let mut random = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        for round in 0..20_000 {
            // From ordinary blocks to what only damaged files have.
            let bits = round % 17;
            let mut value = |bits: u32| ((random() >> 16) as i32 - 32768) >> (16 - bits.min(16));
            let mut coefs = [0; 64];
            for _ in 0..=round % 64 {
                let at = (value(6) + 32) as usize;
                coefs[at] = value(bits) as i16;
            }
            let quant = std::array::from_fn(|_| (value(bits) as u16).max(1));
            let (mut fast, mut plain) = ([0; 80], [0; 80]);
            if !crate::avx2::idct(&coefs, &quant, &mut fast, 10) {
                return;
            }
            idct_full::<false>(&coefs, &quant, &mut plain, 10);
            assert_eq!(fast, plain, "{coefs:?} {quant:?}");
            let small = (0..64).all(|k| LOW >> k & 1 == 1 || coefs[usize::from(ZIGZAG[k])] == 0);
            if small {
                idct_full::<true>(&coefs, &quant, &mut plain, 10);
                assert_eq!(fast, plain, "{coefs:?} {quant:?}");
            }
        }
    }
}
