//! Quantization tables, and how much detail each block may lose.
//!
//! The numbers here were found by search: they make files small at the same
//! SSIMULACRA 2 and Butteraugli scores, averaged over about a hundred photos
//! (see `tools/compare_encoders.py`).

use crate::tables::ZIGZAG;

/// What a component holds, as far as quantization is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Brightness, and the components of images that are not YCbCr.
    Luma,
    Cb,
    Cr,
}

/// Quantization of one component at one strength.
pub struct Quantizer {
    /// Steps between levels in natural order, 1 to 255.
    pub table: [u16; 64],
    /// How much errors count, in units of the squared step and zigzag order.
    pub weights: [f32; 64],
    /// Natural logarithm of the error that saving one bit is worth, before
    /// the block is looked at.
    log_bit_price: f32,
}

impl Quantizer {
    /// `strength` comes from [`strength`]. `subsampled` tells whether the
    /// color of the image has less than full resolution.
    pub fn new(kind: Kind, strength: f32, subsampled: bool) -> Self {
        let ideal: [f32; 64] =
            std::array::from_fn(|i| ideal_step(kind, strength, subsampled, i % 8, i / 8));
        let actual = ideal.map(|step| step.round().clamp(1.0, 255.0));
        let weights = ZIGZAG.map(|natural| {
            let natural = usize::from(natural);
            // Where the table cannot be as fine as it should, bits are worth
            // less.
            let limited = ideal[natural].clamp(1.0, 255.0) / ideal[natural];
            (0.73 * frequency(natural % 8, natural / 8)).exp() * limited.powi(2)
        });
        let color = if kind == Kind::Luma { 0.0 } else { -1.45 };
        Quantizer {
            table: actual.map(|step| step as u16),
            weights,
            log_bit_price: -3.48 - 0.23 * strength.ln() + color,
        }
    }

    /// The error that saving one bit is worth in a block. Busy and bright
    /// blocks hide more.
    pub fn bit_price(&self, block: Visibility) -> f32 {
        (self.log_bit_price + 0.49 * block.log_activity + 0.34 * block.brightness).exp()
    }
}

/// Position on the way from the lowest (0) to the highest (1) frequency.
fn frequency(u: usize, v: usize) -> f32 {
    (u + v) as f32 / 14.0
}

fn ideal_step(kind: Kind, strength: f32, subsampled: bool, u: usize, v: usize) -> f32 {
    // Logarithm of the step: value at DC, then a parabola over the frequency,
    // and what is added away from the diagonal.
    let (dc, [a, b, c], side) = match kind {
        Kind::Luma => (1.5, [2.32, 0.61, 0.57], 0.35),
        Kind::Cb => (2.25, [3.37, 3.7, -0.75], 0.85),
        Kind::Cr => (2.55, [2.95, 2.93, -0.97], 0.5),
    };
    // Zero in the middle of the useful range.
    let level = (strength.ln() + 1.2).max(-2.0);
    let f = frequency(u, v);
    let mut log = if (u, v) == (0, 0) {
        dc + 0.15 * level
    } else {
        a + b * f + c * f * f + side * u.abs_diff(v) as f32 / 7.0
    };
    log += 0.18 * f * level * level;
    if u + v == 1 {
        log += if kind == Kind::Luma { -0.47 } else { 0.17 };
    }
    if subsampled && kind != Kind::Luma {
        // Each value stands for more pixels.
        log -= 1.15;
    }
    strength * log.exp()
}

/// Strengths that give about the same SSIMULACRA 2 score as libjpeg-turbo at
/// some qualities, with 4:4:4 from quality 90 on and 4:2:0 below.
const STRENGTHS: [(u8, f32); 15] = [
    (1, 40.0),
    (10, 8.5),
    (20, 4.1),
    (30, 2.7),
    (40, 2.05),
    (50, 1.65),
    (70, 1.12),
    (80, 0.8),
    (85, 0.64),
    (89, 0.52),
    (90, 0.31),
    (95, 0.138),
    (98, 0.0445),
    (99, 0.021),
    // Nothing but rounding.
    (100, 0.00001),
];

/// How strongly to quantize at a quality of 1 to 100.
pub fn strength(quality: u8) -> f32 {
    let above = STRENGTHS.partition_point(|&(known, _)| known < quality);
    if above == 0 {
        return STRENGTHS[0].1;
    }
    let ((from, start), (to, end)) = (STRENGTHS[above - 1], STRENGTHS[above]);
    let part = f32::from(quality - from) / f32::from(to - from);
    start * (end / start).powf(part)
}

/// What decides how visible errors in a block are.
#[derive(Debug, Clone, Copy, Default)]
pub struct Visibility {
    /// Natural logarithm of the typical contrast within 4x4 samples.
    pub log_activity: f32,
    /// Mean brightness from -1 to 1.
    pub brightness: f32,
}

/// Looks at a strip of samples centered on zero, `width` samples wide, and
/// returns a value for each 8x8 block in it, row by row.
pub fn visibility(samples: &[f32], width: usize) -> Vec<Visibility> {
    // Contrast and mean of each 4x4 part.
    let (parts_x, parts_y) = (width / 4, samples.len() / width / 4);
    let mut parts = Vec::with_capacity(parts_x * parts_y);
    for rows in samples.chunks_exact(width * 4) {
        for x in 0..parts_x {
            let (mut sum, mut squares) = (0.0, 0.0);
            for row in rows.chunks_exact(width) {
                for &sample in &row[x * 4..][..4] {
                    sum += sample;
                    squares += sample * sample;
                }
            }
            let mean = sum / 16.0;
            let contrast = (squares / 16.0 - mean * mean).max(0.0).sqrt();
            parts.push((contrast, mean));
        }
    }

    let mut blocks = Vec::with_capacity(parts.len() / 4);
    for y in (0..parts_y).step_by(2) {
        for x in (0..parts_x).step_by(2) {
            // The parts around the block count too, but less.
            let (mut contrast, mut weights, mut brightness) = (0.0, 0.0, 0.0);
            for part_y in y.saturating_sub(1)..(y + 3).min(parts_y) {
                for part_x in x.saturating_sub(1)..(x + 3).min(parts_x) {
                    let part = parts[part_y * parts_x + part_x];
                    let inside = part_y / 2 == y / 2 && part_x / 2 == x / 2;
                    let weight = if inside { 1.0 } else { 0.3 };
                    contrast += weight * part.0;
                    weights += weight;
                    if inside {
                        brightness += part.1 / 4.0;
                    }
                }
            }
            blocks.push(Visibility {
                log_activity: (contrast / weights + 1.0).ln(),
                brightness: brightness / 128.0,
            });
        }
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn higher_quality_has_finer_steps() {
        for kind in [Kind::Luma, Kind::Cb, Kind::Cr] {
            let tables: Vec<[u16; 64]> = (1..=100)
                .map(|quality| Quantizer::new(kind, strength(quality), false).table)
                .collect();
            assert_eq!(tables[99], [1; 64]);
            for pair in tables.windows(2) {
                assert!(pair[0].iter().zip(&pair[1]).all(|(low, high)| low >= high));
            }
        }
    }

    #[test]
    fn full_quality_only_rounds() {
        let quantizer = Quantizer::new(Kind::Luma, strength(100), false);
        let busy = Visibility {
            log_activity: 128f32.ln(),
            brightness: 1.0,
        };
        let lowest = quantizer.weights.iter().copied().fold(f32::MAX, f32::min);
        // 30 bits are not worth an error of a hundredth of a step.
        assert!(quantizer.bit_price(busy) * 30.0 < lowest * 0.01);
    }

    #[test]
    fn visibility_of_flat_and_busy_blocks() {
        // Two blocks: a flat dark one, then stripes.
        let width = 16;
        let samples: Vec<f32> = (0..width * 8)
            .map(|i| match i % width {
                0..=7 => -128.0,
                x if x % 2 == 0 => 50.0,
                _ => -50.0,
            })
            .collect();
        let [flat, busy] = visibility(&samples, width)[..] else {
            panic!("two blocks");
        };
        assert_eq!(flat.brightness, -1.0);
        assert_eq!(busy.brightness, 0.0);
        assert!(flat.log_activity < busy.log_activity);
        assert!(busy.log_activity < 51f32.ln());
    }
}
