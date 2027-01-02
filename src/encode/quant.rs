//! Quantization tables, and how much detail each block may lose.
//!
//! The numbers here were found by search: they make files small at the same
//! SSIMULACRA 2 and Butteraugli scores, averaged over about 180 photos, color
//! drawings and comic pages (see `tools/compare_encoders.py`).

/// What a component holds, as far as quantization is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Brightness, and the components of images that are not YCbCr.
    Luma,
    Cb,
    Cr,
}

/// What an image holds, as far as quantization is concerned.
#[derive(Debug, Clone, Copy)]
pub struct Content {
    /// Mean activity of its blocks.
    pub busy: f32,
    /// Share of its blocks with detail that also have pure white or black, from
    /// 0 to 1. Photos have few of them, line art on paper has many.
    pub paper: f32,
}

/// Quantization of one component at one strength.
pub struct Quantizer {
    /// Steps between levels in natural order, 1 to 255.
    pub table: [u16; 64],
    /// How much errors count, in units of the squared step and natural order.
    pub weights: [f32; 64],
    /// Natural logarithm of the error that saving one bit is worth, before
    /// the block is looked at.
    log_bit_price: f32,
}

impl Quantizer {
    /// `strength` comes from [`strength`]. `subsampled` tells whether the
    /// color of the image has less than full resolution.
    pub fn new(kind: Kind, strength: f32, subsampled: bool, content: Content) -> Self {
        // Line art gets finer color and keeps more detail below. Larger steps
        // make up for it, so that it looks about as good as a photo with the
        // same quality.
        let strength = strength * (0.4 * content.paper).exp();
        let ideal: [f32; 64] =
            std::array::from_fn(|i| ideal_step(kind, strength, subsampled, content, i % 8, i / 8));
        let actual = ideal.map(|step| step.round().clamp(1.0, 255.0));
        let weights = std::array::from_fn(|i| {
            // Where the table cannot be as fine as it should, bits are worth
            // less.
            let limited = ideal[i].clamp(1.0, 255.0) / ideal[i];
            (0.4 * frequency(i % 8, i / 8)).exp() * limited.powi(2)
        });
        // Detail in lines on white paper is easier to see than in the texture
        // of photos.
        let detail = -0.23 * (content.busy - 2.5) - 0.9 * content.paper;
        let color = if kind == Kind::Luma { 0.0 } else { -1.2 };
        Quantizer {
            table: actual.map(|step| step as u16),
            weights,
            log_bit_price: -3.55 - 0.23 * strength.ln() + detail + color,
        }
    }

    /// The error that saving one bit is worth in a block. Busy and bright
    /// blocks hide more, but the busiest have edges that should stay clean.
    pub fn bit_price(&self, block: Visibility) -> f32 {
        let activity = block.log_activity;
        let hidden = 0.48 * activity - 0.1 * (activity - 3.0).powi(2) + 0.34 * block.brightness;
        (self.log_bit_price + hidden).exp()
    }
}

/// Position on the way from the lowest (0) to the highest (1) frequency.
fn frequency(u: usize, v: usize) -> f32 {
    (u + v) as f32 / 14.0
}

fn ideal_step(
    kind: Kind,
    strength: f32,
    subsampled: bool,
    content: Content,
    u: usize,
    v: usize,
) -> f32 {
    // Logarithm of the step: value at DC, then a parabola over the frequency,
    // what is added away from the diagonal, and for the two lowest frequencies.
    let (dc, [a, b, c], side, lowest) = match kind {
        Kind::Luma => (1.5, [2.32, 1.85, -1.05], 0.0, -0.47),
        Kind::Cb => (2.25, [3.34, 3.12, -1.15], 0.85, -0.2),
        Kind::Cr => (2.55, [2.95, 2.93, -0.97], 0.5, 0.17),
    };
    // Zero in the middle of the useful range.
    let level = (strength.ln() + 1.2).max(-2.0);
    let f = frequency(u, v);
    let mut log = if (u, v) == (0, 0) {
        dc + 0.15 * level
    } else {
        a + b * f + c * f * f + side * u.abs_diff(v) as f32 / 7.0
    };
    log += f * level * (0.21 * level - 0.16);
    if u + v == 1 {
        log += lowest;
    }
    if kind != Kind::Luma {
        // Drawings have sharp edges in color, photos hardly ever do.
        log -= (0.1 + f) * content.paper;
        if subsampled {
            // Each value stands for more pixels.
            log -= 1.1;
        }
    }
    strength * log.exp()
}

/// Strengths for some qualities: with color of full resolution or none at all,
/// and with less.
///
/// From 50 to 90, the SSIMULACRA 2 scores of photos are about those of
/// libjpeg-turbo at the same quality. Above that, each step makes photos grow by
/// a little more than the one before: by about 8 % at 91 and 20 % at 99.
const STRENGTHS: [(u8, [f32; 2]); 19] = [
    (1, [40.0, 40.0]),
    (10, [6.6, 8.2]),
    (20, [3.25, 3.9]),
    (30, [2.16, 2.55]),
    (50, [1.37, 1.6]),
    (70, [0.87, 1.07]),
    (80, [0.6, 0.77]),
    (85, [0.463, 0.617]),
    (90, [0.306, 0.447]),
    (91, [0.267, 0.408]),
    (92, [0.234, 0.353]),
    (93, [0.197, 0.327]),
    (94, [0.166, 0.272]),
    (95, [0.129, 0.222]),
    (96, [0.094, 0.179]),
    (97, [0.067, 0.13]),
    (98, [0.038, 0.091]),
    (99, [0.02, 0.045]),
    // Nothing but rounding.
    (100, [0.00001, 0.00001]),
];

/// How strongly to quantize at a quality of 1 to 100. `subsampled` tells
/// whether the color has less than full resolution.
pub fn strength(quality: u8, subsampled: bool) -> f32 {
    let known = STRENGTHS.map(|(quality, strengths)| (quality, strengths[usize::from(subsampled)]));
    let above = known.partition_point(|&(known, _)| known < quality);
    if above == 0 {
        return known[0].1;
    }
    let ((from, start), (to, end)) = (known[above - 1], known[above]);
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
    let mut blocks = Vec::with_capacity(samples.len() / 64);
    for rows in samples.chunks_exact(width * 8) {
        for x in (0..width).step_by(8) {
            // Means over the four 4x4 parts.
            let (mut contrast, mut brightness) = (0.0, 0.0);
            for (x, y) in [(x, 0), (x + 4, 0), (x, 4), (x + 4, 4)] {
                let (mut sum, mut squares) = (0.0, 0.0);
                for row in rows[y * width..].chunks_exact(width).take(4) {
                    for &sample in &row[x..][..4] {
                        sum += sample;
                        squares += sample * sample;
                    }
                }
                let mean = sum / 16.0;
                contrast += (squares / 16.0 - mean * mean).max(0.0).sqrt() / 4.0;
                brightness += mean / 4.0;
            }
            blocks.push(Visibility {
                log_activity: (contrast + 1.0).ln(),
                brightness: brightness / 128.0,
            });
        }
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTENT: Content = Content {
        busy: 2.5,
        paper: 0.5,
    };

    #[test]
    fn higher_quality_has_finer_steps() {
        for (kind, subsampled) in [
            (Kind::Luma, false),
            (Kind::Luma, true),
            (Kind::Cb, false),
            (Kind::Cb, true),
            (Kind::Cr, false),
            (Kind::Cr, true),
        ] {
            let tables: Vec<[u16; 64]> = (1..=100)
                .map(|quality| {
                    let strength = strength(quality, subsampled);
                    Quantizer::new(kind, strength, subsampled, CONTENT).table
                })
                .collect();
            assert_eq!(tables[99], [1; 64]);
            for pair in tables.windows(2) {
                assert!(pair[0].iter().zip(&pair[1]).all(|(low, high)| low >= high));
            }
        }
    }

    #[test]
    fn full_quality_only_rounds() {
        let quantizer = Quantizer::new(Kind::Luma, strength(100, false), false, CONTENT);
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
        assert_eq!((flat.log_activity, flat.brightness), (0.0, -1.0));
        assert_eq!((busy.log_activity, busy.brightness), (51f32.ln(), 0.0));
    }
}
