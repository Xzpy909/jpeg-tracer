//! Turns the coefficients of a frame into pixels with as little error as
//! possible: everything is computed in floating point and rounded once, at the
//! end.
//!
//! A quantized coefficient stands for a whole interval of values. Small values
//! are more common than large ones, so the average of those in the interval is
//! closer to zero than its middle. How much closer follows from the statistics
//! of the file, with a Laplacian distribution as the model
//! (doi:10.1109/ITCC.2000.844179).
//!
//! Two things differ from the paper. Zeros are left out of the statistics,
//! because many encoders turn other small values into zeros too. And blocks are
//! grouped by how much detail they have, because one distribution does not fit
//! smooth and busy parts alike.

use super::idct::idct_block_f32;
use super::upsample::{ready_rows, Plane};
use crate::color::{convert_row_f32, ColorModel};
use crate::frame::{Component, Frame};
use crate::tables::ZIGZAG;

/// Number of groups of blocks. Group `n` has blocks whose AC values sum up to
/// `n` binary digits, the last one everything above.
const GROUPS: usize = 12;

/// How many values the statistics of the whole component count for in those of
/// a group, so that small groups do not go by chance.
const SHARED_WEIGHT: f64 = 10.0;

fn group(block: &[i16; 64]) -> usize {
    let magnitude = |&coef: &i16| u32::from(coef.unsigned_abs());
    let sum = block.iter().map(magnitude).sum::<u32>() - magnitude(&block[0]);
    (u32::BITS - sum.leading_zeros()).min(GROUPS as u32 - 1) as usize
}

/// How often a coefficient is not zero, and the sum of its magnitudes.
#[derive(Clone, Copy, Default)]
struct Statistics {
    count: u64,
    sum: u64,
}

/// For each group and coefficient, how far from the middle of its interval
/// toward zero the average value lies. The unit is the width of the interval.
fn shifts(component: &Component) -> [[f32; 64]; GROUPS] {
    let mut groups = [[Statistics::default(); 64]; GROUPS];
    for (block, &nonzero) in component.coefs.iter().zip(&component.nonzero) {
        let statistics = &mut groups[group(block)];
        let mut left = nonzero & !1;
        while left != 0 {
            let k = usize::from(ZIGZAG[left.trailing_zeros() as usize]);
            left &= left - 1;
            statistics[k].count += 1;
            statistics[k].sum += u64::from(block[k].unsigned_abs());
        }
    }
    let mut shifts = [[0.0; 64]; GROUPS];
    // The DC coefficient has no preference for small values.
    for k in 1..64 {
        let count = groups.iter().map(|g| g[k].count).sum::<u64>() as f64;
        let sum = groups.iter().map(|g| g[k].sum).sum::<u64>() as f64;
        // One value of 1 and a half on top keep the mean above 1.
        let shared_mean = (sum + 1.5) / (count + 1.0);
        for (shifts, group) in shifts.iter_mut().zip(&groups) {
            let count = group[k].count as f64 + SHARED_WEIGHT;
            let sum = group[k].sum as f64 + SHARED_WEIGHT * shared_mean;
            shifts[k] = laplacian_shift(sum / count) as f32;
        }
    }
    shifts
}

/// The shift for a coefficient whose nonzero magnitudes have this mean, which
/// is above 1.
fn laplacian_shift(mean: f64) -> f64 {
    // Under the model, each magnitude is `ratio` times as common as the one
    // before, and the mean of such a series is 1 / (1 - ratio).
    let ratio = 1.0 - 1.0 / mean;
    let decay = -ratio.ln();
    if decay < 1e-3 {
        // Nearly flat, and the formula below would lose all its digits.
        return decay / 12.0;
    }
    // Middle of an interval minus the mean of exp(-decay * x) over it.
    0.5 - 1.0 / decay + 1.0 / decay.exp_m1()
}

/// Dequantizes a block and runs the inverse DCT over it. Writes the samples to
/// `out` with `stride` values between rows.
fn block_samples(
    coefs: &[i16; 64],
    quant: &[f32; 64],
    shifts: &[f32; 64],
    out: &mut [f32],
    stride: usize,
) {
    let mut block = [[0.0; 8]; 8];
    let values = block.as_flattened_mut().iter_mut();
    for (value, ((&coef, &step), &shift)) in values.zip(coefs.iter().zip(quant).zip(shifts)) {
        *value = (f32::from(coef) - f32::from(coef.signum()) * shift) * step;
    }
    idct_block_f32(&mut block);
    for value in block.as_flattened_mut() {
        *value += 128.0;
    }
    for (out, row) in out.chunks_mut(stride).zip(&block) {
        out[..8].copy_from_slice(row);
    }
}

/// Returns the interleaved pixels of the image. `round` turns a value into the
/// output type. The values are on a scale of 0 to 255 and can lie outside it.
pub fn render<T: Copy + Default>(
    frame: &Frame,
    model: ColorModel,
    round: impl Fn(f32) -> T,
) -> Vec<T> {
    // No table means no scan had this component, so it stays gray.
    let quants = frame.components.iter().map(|c| c.quant);
    let quants: Vec<_> = quants.map(|q| q.map(|q| q.map(f32::from))).collect();
    let shifts: Vec<_> = frame
        .components
        .iter()
        .map(|component| {
            // The filters for reduced components already soften them. Moving
            // their coefficients toward zero as well makes the result worse.
            if component.h == frame.h_max && component.v == frame.v_max {
                shifts(component)
            } else {
                [[0.0; 64]; GROUPS]
            }
        })
        .collect();
    let mut planes = Plane::for_frame(frame, 128.0);
    let columns: Vec<_> = planes.iter().map(|p| p.columns(frame.width)).collect();

    let row_values = frame.width * planes.len();
    let mut pixels = vec![T::default(); row_values * frame.height];
    let mut scratch = vec![vec![0.0; frame.width]; planes.len()];
    let mut mixed = vec![Vec::new(); planes.len()];
    for mcu_y in 0..frame.mcus_y {
        for (i, plane) in planes.iter_mut().enumerate() {
            let component = &frame.components[i];
            let row = component.blocks_x;
            let samples = plane.next_rows(mcu_y);
            let Some(quant) = &quants[i] else {
                continue;
            };
            let blocks = component.coefs[mcu_y * component.v * row..].chunks_exact(row);
            for (strip, blocks) in samples.chunks_exact_mut(row * 8 * 8).zip(blocks) {
                for (x, coefs) in blocks.iter().enumerate() {
                    let shifts = &shifts[i][group(coefs)];
                    block_samples(coefs, quant, shifts, &mut strip[x * 8..], row * 8);
                }
            }
        }

        let ready = ready_rows(frame, mcu_y);
        let pixels = &mut pixels[ready.start * row_values..ready.end * row_values];
        for (y, out) in ready.zip(pixels.chunks_exact_mut(row_values)) {
            let mut rows: [&[f32]; 4] = [&[]; 4];
            let scratch = scratch.iter_mut().zip(&mut mixed);
            let sources = planes.iter().zip(&columns).zip(scratch);
            for (row, ((plane, columns), (scratch, mixed))) in rows.iter_mut().zip(sources) {
                *row = plane.interpolate_row(y, columns, scratch, mixed);
            }
            convert_row_f32(model, &rows[..planes.len()], out, &round);
        }
    }
    pixels
}

/// Rounds a value to an integer from 0 to `max`, halves up.
#[inline(always)]
fn round_to(value: f32, max: f32) -> u32 {
    // From this number on, floats have no digits after the point, so adding it
    // rounds. That is faster than a conversion, which has to check the range.
    const WHOLE: f32 = 8_388_608.0;
    let value = value.max(0.0).min(max);
    let shifted = value + WHOLE;
    // Halves were rounded to the even neighbor, which may be the lower one.
    let up = value - (shifted - WHOLE) >= 0.5;
    shifted.to_bits() - WHOLE.to_bits() + u32::from(up)
}

/// Rounds to 8 bits.
#[inline(always)]
pub fn to_u8(value: f32) -> u8 {
    round_to(value, 255.0) as u8
}

/// Rounds to 16 bits, where 65535 is what 255 is in 8 bits.
#[inline(always)]
pub fn to_u16(value: f32) -> u16 {
    round_to(value * 257.0, 65535.0) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Averages exp(-decay * x) over an interval of width 1 step by step.
    fn numeric_shift(decay: f64) -> f64 {
        let (mut sum, mut weights) = (0.0, 0.0);
        for i in 0..100_000 {
            let x = (f64::from(i) + 0.5) / 100_000.0;
            let weight = (-decay * x).exp();
            sum += x * weight;
            weights += weight;
        }
        0.5 - sum / weights
    }

    #[test]
    fn shift_is_the_mean_of_the_interval() {
        for decay in [1e-5f64, 9e-4, 1.1e-3, 0.1, 1.0, 5.0] {
            let mean = 1.0 / (1.0 - (-decay).exp());
            let (got, want) = (laplacian_shift(mean), numeric_shift(decay));
            assert!((got - want).abs() < 1e-6, "{decay}: {got} {want}");
        }
    }

    #[test]
    fn rounding_clamps() {
        assert_eq!([-3.0, 0.4, 254.5, 300.0].map(to_u8), [0, 0, 255, 255]);
        assert_eq!([0.5, 0.499_999_97, 1.5, 2.5].map(to_u8), [1, 0, 2, 3]);
        assert_eq!(
            [-3.0, 128.0, 255.0, 300.0].map(to_u16),
            [0, 32896, 65535, 65535]
        );
    }
}
