//! Brings subsampled components up to the size of the image.
//!
//! T.81 leaves the method open. Components at half resolution are
//! interpolated with a triangle filter, 3/4 of the nearer sample and 1/4 of
//! the farther one. For 8-bit samples that is rounded the way libjpeg-turbo does
//! by default, so results can be compared exactly, and other ratios repeat the
//! nearest sample. In floating point all ratios are interpolated.

use crate::frame::{Component, Frame};

/// One decoded component.
pub struct Plane<'a, S> {
    pub samples: &'a [S],
    /// Samples from one row to the next.
    pub stride: usize,
    /// Size without the padding to whole blocks.
    pub width: usize,
    pub height: usize,
    /// Sampling factors of this component.
    pub h: usize,
    pub v: usize,
    /// Largest sampling factors in the image.
    pub h_max: usize,
    pub v_max: usize,
}

impl<'a, S> Plane<'a, S> {
    pub fn new(frame: &Frame, component: &Component, samples: &'a [S]) -> Self {
        Plane {
            samples,
            stride: component.blocks_x * 8,
            width: component.width,
            height: component.height,
            h: component.h,
            v: component.v,
            h_max: frame.h_max,
            v_max: frame.v_max,
        }
    }

    fn row(&self, y: usize) -> &'a [S] {
        &self.samples[y * self.stride..][..self.width]
    }
}

impl Plane<'_, u8> {
    /// Writes row `y` of the full-size image to `out`, which is as wide as the
    /// image. `sums` is scratch space.
    pub fn upsample_row(&self, y: usize, out: &mut [u8], sums: &mut Vec<u16>) {
        let double_h = self.h * 2 == self.h_max && self.width > 2;
        let same_h = self.h == self.h_max;
        let same_v = self.v == self.v_max;
        // Very narrow components are not smoothed when both directions double.
        let double_v = self.v * 2 == self.v_max && (same_h || double_h);

        let near = self.row((y * self.v / self.v_max).min(self.height - 1));
        if double_v {
            let far = if y % 2 == 0 {
                (y / 2).saturating_sub(1)
            } else {
                (y / 2 + 1).min(self.height - 1)
            };
            let far = self.row(far);
            if same_h {
                let bias = if y % 2 == 0 { 1 } else { 2 };
                for ((out, &n), &f) in out.iter_mut().zip(near).zip(far) {
                    *out = ((u16::from(n) * 3 + u16::from(f) + bias) >> 2) as u8;
                }
            } else {
                sums.clear();
                sums.extend(
                    near.iter()
                        .zip(far)
                        .map(|(&n, &f)| u16::from(n) * 3 + u16::from(f)),
                );
                double_width(sums, out, 8, 7, 4);
            }
        } else if same_h {
            out.copy_from_slice(near);
        } else if double_h && same_v {
            sums.clear();
            sums.extend(near.iter().map(|&n| u16::from(n)));
            double_width(sums, out, 1, 2, 2);
        } else {
            for (x, out) in out.iter_mut().enumerate() {
                *out = near[x * self.h / self.h_max];
            }
        }
    }
}

impl Plane<'_, f32> {
    /// Where each column of an image of this width lies between the samples.
    pub fn columns(&self, width: usize) -> Vec<Between> {
        (0..width)
            .map(|x| between(x, self.h, self.h_max, self.width))
            .collect()
    }

    /// Writes row `y` of the full-size image to `out`. `columns` comes from
    /// [`Plane::columns`], `mixed` is scratch space.
    pub fn interpolate_row(
        &self,
        y: usize,
        columns: &[Between],
        out: &mut [f32],
        mixed: &mut Vec<f32>,
    ) {
        let (above, below, weight) = between(y, self.v, self.v_max, self.height);
        let mut row = self.row(above);
        if weight > 0.0 {
            mixed.clear();
            mixed.extend(
                row.iter()
                    .zip(self.row(below))
                    .map(|(&a, &b)| a + (b - a) * weight),
            );
            row = mixed;
        }
        if self.h == self.h_max {
            out.copy_from_slice(row);
        } else {
            for (out, &(left, right, weight)) in out.iter_mut().zip(columns) {
                *out = row[left] + (row[right] - row[left]) * weight;
            }
        }
    }
}

/// Two neighboring samples and the weight of the second one.
pub type Between = (usize, usize, f32);

/// Where pixel `at` lies between the `count` samples of a component that has
/// `factor` samples for every `factor_max` pixels. Samples lie in the middle of
/// the pixels they cover.
fn between(at: usize, factor: usize, factor_max: usize, count: usize) -> Between {
    // In units of 1 / (2 * factor_max) samples, from the middle of sample 0.
    let unit = 2 * factor_max;
    let Some(position) = ((2 * at + 1) * factor).checked_sub(factor_max) else {
        return (0, 0, 0.0);
    };
    let first = position / unit;
    if first + 1 >= count {
        return (count - 1, count - 1, 0.0);
    }
    (first, first + 1, (position % unit) as f32 / unit as f32)
}

/// Triangle filter to twice the width. Left and right output samples get a
/// different rounding `bias`, so that errors do not all go one way.
fn double_width(input: &[u16], out: &mut [u8], left: u16, right: u16, shift: u32) {
    let last = input.len() - 1;
    for (x, pair) in out.chunks_mut(2).enumerate() {
        let near = input[x] * 3;
        pair[0] = ((near + input[x.saturating_sub(1)] + left) >> shift) as u8;
        if let Some(second) = pair.get_mut(1) {
            *second = ((near + input[(x + 1).min(last)] + right) >> shift) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doubles_the_width() {
        let mut out = [0; 7];
        double_width(&[0, 100, 100, 20], &mut out, 1, 2, 2);
        assert_eq!(out, [0, 25, 75, 100, 100, 80, 40]);
    }

    #[test]
    fn interpolates_in_the_middle_of_pixels() {
        let weights = |factor, factor_max| [0, 1, 2, 3].map(|x| between(x, factor, factor_max, 2));
        assert_eq!(weights(1, 1)[..2], [(0, 1, 0.0), (1, 1, 0.0)]);
        assert_eq!(
            weights(1, 2),
            [(0, 0, 0.0), (0, 1, 0.25), (0, 1, 0.75), (1, 1, 0.0)]
        );
        assert_eq!(
            weights(1, 4)[1..],
            [(0, 0, 0.0), (0, 1, 0.125), (0, 1, 0.375)]
        );
    }

    #[test]
    fn repeats_for_uneven_ratios() {
        let plane = Plane {
            samples: &[1, 2, 3, 4],
            stride: 4,
            width: 4,
            height: 1,
            h: 2,
            v: 1,
            h_max: 3,
            v_max: 1,
        };
        let mut out = [0; 6];
        plane.upsample_row(0, &mut out, &mut Vec::new());
        assert_eq!(out, [1, 1, 2, 3, 3, 4]);
    }
}
