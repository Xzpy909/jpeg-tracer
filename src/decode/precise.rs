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
use super::upsample::Plane;
use crate::color::{convert_row_f32, ColorModel};
use crate::frame::{Component, Frame};

/// Number of groups of blocks. Group `n` has blocks whose AC values sum up to
/// `n` binary digits, the last one everything above.
const GROUPS: usize = 12;

/// How many values the statistics of the whole component count for in those of
/// a group, so that small groups do not go by chance.
const SHARED_WEIGHT: f64 = 10.0;

fn group(block: &[i16; 64]) -> usize {
    let sum: u32 = block[1..].iter().map(|c| u32::from(c.unsigned_abs())).sum();
    (u32::BITS - sum.leading_zeros()).min(GROUPS as u32 - 1) as usize
}

/// How often a coefficient is not zero, and the sum of its magnitudes.
#[derive(Clone, Copy, Default)]
struct Statistics {
    count: f64,
    sum: f64,
}

/// For each group and coefficient, how far from the middle of its interval
/// toward zero the average value lies. The unit is the width of the interval.
fn shifts(component: &Component) -> [[f32; 64]; GROUPS] {
    let mut groups = [[Statistics::default(); 64]; GROUPS];
    for block in &component.coefs {
        let statistics = &mut groups[group(block)];
        for (s, &coef) in statistics.iter_mut().zip(block) {
            if coef != 0 {
                s.count += 1.0;
                s.sum += f64::from(coef.unsigned_abs());
            }
        }
    }
    let mut shifts = [[0.0; 64]; GROUPS];
    // The DC coefficient has no preference for small values.
    for k in 1..64 {
        let count: f64 = groups.iter().map(|g| g[k].count).sum();
        let sum: f64 = groups.iter().map(|g| g[k].sum).sum();
        // One value of 1 and a half on top keep the mean above 1.
        let shared_mean = (sum + 1.5) / (count + 1.0);
        for (shifts, group) in shifts.iter_mut().zip(&groups) {
            let count = group[k].count + SHARED_WEIGHT;
            let sum = group[k].sum + SHARED_WEIGHT * shared_mean;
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

/// Dequantizes a component and runs the inverse DCT over it. `full_size` says
/// whether the component has the resolution of the image.
fn component_samples(component: &Component, full_size: bool) -> Vec<f32> {
    let stride = component.blocks_x * 8;
    let mut samples = vec![128.0; component.coefs.len() * 64];
    // No table means no scan had this component, so it stays gray.
    let Some(quant) = &component.quant else {
        return samples;
    };
    // The filters for reduced components already soften them. Moving their
    // coefficients toward zero as well makes the result worse.
    let shifts = if full_size {
        shifts(component)
    } else {
        [[0.0; 64]; GROUPS]
    };
    let block_rows = component.coefs.chunks_exact(component.blocks_x);
    for (out, blocks) in samples.chunks_exact_mut(stride * 8).zip(block_rows) {
        for (x, coefs) in blocks.iter().enumerate() {
            let shifts = &shifts[group(coefs)];
            let mut block = std::array::from_fn(|v| {
                std::array::from_fn(|u| {
                    let k = v * 8 + u;
                    let coef = f32::from(coefs[k]);
                    let shift = f32::from(coefs[k].signum()) * shifts[k];
                    (coef - shift) * f32::from(quant[k])
                })
            });
            idct_block_f32(&mut block);
            for (out, row) in out.chunks_exact_mut(stride).zip(&block) {
                for (out, &value) in out[x * 8..][..8].iter_mut().zip(row) {
                    *out = value + 128.0;
                }
            }
        }
    }
    samples
}

/// Returns the interleaved pixels of the image. `round` turns a value into the
/// output type. The values are on a scale of 0 to 255 and can lie outside it.
pub fn render<T>(mut frame: Frame, model: ColorModel, round: impl Fn(f32) -> T) -> Vec<T> {
    let mut decoded = Vec::with_capacity(frame.components.len());
    for component in &mut frame.components {
        let full_size = component.h == frame.h_max && component.v == frame.v_max;
        decoded.push(component_samples(component, full_size));
        component.coefs = Vec::new();
    }
    let planes: Vec<_> = frame
        .components
        .iter()
        .zip(&decoded)
        .map(|(component, samples)| {
            let plane = Plane::new(&frame, component, samples);
            let columns = plane.columns(frame.width);
            (plane, columns)
        })
        .collect();

    let mut pixels = Vec::with_capacity(frame.width * planes.len() * frame.height);
    let mut rows = vec![vec![0.0; frame.width]; planes.len()];
    let mut line = vec![0.0; frame.width * planes.len()];
    let mut mixed = Vec::new();
    for y in 0..frame.height {
        for ((plane, columns), row) in planes.iter().zip(&mut rows) {
            plane.interpolate_row(y, columns, row, &mut mixed);
        }
        convert_row_f32(model, &rows, &mut line);
        pixels.extend(line.iter().map(|&value| round(value)));
    }
    pixels
}

/// Rounds to 8 bits.
pub fn to_u8(value: f32) -> u8 {
    // The conversion clamps.
    value.round() as u8
}

/// Rounds to 16 bits, where 65535 is what 255 is in 8 bits.
pub fn to_u16(value: f32) -> u16 {
    (value * 257.0).round() as u16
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
        assert_eq!(
            [-3.0, 128.0, 255.0, 300.0].map(to_u16),
            [0, 32896, 65535, 65535]
        );
    }
}
