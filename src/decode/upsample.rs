//! Brings subsampled components up to the size of the image.
//!
//! T.81 leaves the method open. Components at half resolution are
//! interpolated with a triangle filter, 3/4 of the nearer sample and 1/4 of
//! the farther one. For 8-bit samples that is rounded the way libjpeg-turbo does
//! by default, so results can be compared exactly, and other ratios repeat the
//! nearest sample. In floating point all ratios are interpolated.

use crate::frame::{Component, Frame};
use std::ops::Range;

/// Rows of samples that a [`Plane`] keeps from the row of MCUs before.
const KEPT_ROWS: usize = 2;

/// How many rows at the end of a row of MCUs have to wait for the next one,
/// because they are interpolated with its samples. For this many rows,
/// `KEPT_ROWS` rows of samples are enough at every ratio.
fn waiting_rows(frame: &Frame) -> usize {
    frame.v_max / 2
}

/// The rows of the image that can be made once the samples of row `mcu_y` of
/// the MCUs are there, and not before.
pub fn ready_rows(frame: &Frame, mcu_y: usize) -> Range<usize> {
    let end_of = |mcu_rows: usize| {
        if mcu_rows == frame.mcus_y {
            frame.height
        } else {
            (mcu_rows * 8 * frame.v_max).saturating_sub(waiting_rows(frame))
        }
    };
    end_of(mcu_y)..end_of(mcu_y + 1)
}

/// The part of a decoded component around one row of MCUs.
pub struct Plane<S> {
    /// `KEPT_ROWS` rows, then those of the current row of MCUs.
    samples: Vec<S>,
    /// Row of the component after the kept ones.
    first: usize,
    /// Samples from one row to the next.
    stride: usize,
    /// Size without the padding to whole blocks.
    width: usize,
    height: usize,
    /// Sampling factors of this component.
    h: usize,
    v: usize,
    /// Largest sampling factors in the image.
    h_max: usize,
    v_max: usize,
}

impl<S: Copy> Plane<S> {
    fn new(frame: &Frame, component: &Component, fill: S) -> Self {
        let stride = component.blocks_x * 8;
        Plane {
            samples: vec![fill; stride * (KEPT_ROWS + component.v * 8)],
            first: 0,
            stride,
            width: component.width,
            height: component.height,
            h: component.h,
            v: component.v,
            h_max: frame.h_max,
            v_max: frame.v_max,
        }
    }

    /// One for each component. Samples that are never written stay `fill`.
    pub fn for_frame(frame: &Frame, fill: S) -> Vec<Self> {
        let components = frame.components.iter();
        components.map(|c| Plane::new(frame, c, fill)).collect()
    }

    /// Goes on to row `mcu_y` of the MCUs. Returns the space for its samples.
    pub fn next_rows(&mut self, mcu_y: usize) -> &mut [S] {
        let kept = KEPT_ROWS * self.stride;
        let end = self.samples.len();
        self.samples.copy_within(end - kept.., 0);
        self.first = mcu_y * self.v * 8;
        &mut self.samples[kept..]
    }

    fn row(&self, y: usize) -> &[S] {
        &self.samples[(y + KEPT_ROWS - self.first) * self.stride..][..self.width]
    }
}

impl Plane<u8> {
    /// Row `y` of the full-size image. `out` is as wide as the image and may
    /// be used for it. `sums` is scratch space.
    pub fn upsample_row<'a>(
        &'a self,
        y: usize,
        out: &'a mut [u8],
        sums: &mut Vec<u16>,
    ) -> &'a [u8] {
        let double_h = self.h * 2 == self.h_max && self.width > 2;
        let same_h = self.h == self.h_max;
        let same_v = self.v == self.v_max;
        // Very narrow components are not smoothed when both directions double.
        let double_v = self.v * 2 == self.v_max && (same_h || double_h);

        let near = self.row((y * self.v / self.v_max).min(self.height - 1));
        if double_v {
            let far = if y.is_multiple_of(2) {
                (y / 2).saturating_sub(1)
            } else {
                (y / 2 + 1).min(self.height - 1)
            };
            let far = self.row(far);
            if same_h {
                let bias = if y.is_multiple_of(2) { 1 } else { 2 };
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
                double_width::<8, 7, 4>(sums, out);
            }
        } else if same_h {
            return near;
        } else if double_h && same_v {
            sums.clear();
            sums.extend(near.iter().map(|&n| u16::from(n)));
            double_width::<1, 2, 2>(sums, out);
        } else {
            for (x, out) in out.iter_mut().enumerate() {
                *out = near[x * self.h / self.h_max];
            }
        }
        out
    }
}

impl Plane<f32> {
    /// Where each column of an image of this width lies between the samples.
    pub fn columns(&self, width: usize) -> Vec<Between> {
        (0..width)
            .map(|x| between(x, self.h, self.h_max, self.width))
            .collect()
    }

    /// Row `y` of the full-size image. `out` is as wide as the image and may
    /// be used for it. `columns` comes from [`Plane::columns`], `mixed` is
    /// scratch space.
    pub fn interpolate_row<'a>(
        &'a self,
        y: usize,
        columns: &[Between],
        out: &'a mut [f32],
        mixed: &'a mut Vec<f32>,
    ) -> &'a [f32] {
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
            return row;
        }
        if self.h * 2 == self.h_max {
            // The general case below, for the most common ratio.
            out[0] = row[0];
            if let Some(last) = out.last_mut() {
                *last = row[row.len() - 1];
            }
            let neighbors = row.iter().zip(&row[1..]);
            for (out, (&a, &b)) in out[1..].chunks_exact_mut(2).zip(neighbors) {
                out.copy_from_slice(&[a + (b - a) * 0.25, a + (b - a) * 0.75]);
            }
        } else {
            for (out, &(left, right, weight)) in out.iter_mut().zip(columns) {
                *out = row[left] + (row[right] - row[left]) * weight;
            }
        }
        out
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

/// Triangle filter to twice the width. `LEFT` and `RIGHT` output samples get a
/// different rounding, so that errors do not all go one way.
fn double_width<const LEFT: u16, const RIGHT: u16, const SHIFT: u32>(
    input: &[u16],
    out: &mut [u8],
) {
    let pair = pair::<LEFT, RIGHT, SHIFT>;
    let last = input.len() - 1;
    let (first_pair, rest) = out.split_at_mut(2);
    first_pair.copy_from_slice(&pair(input[0], input[0], input[1]));
    let (inner, last_pair) = rest.split_at_mut(2 * (last - 1));
    #[cfg(target_arch = "x86_64")]
    let done = crate::avx2::double_inner::<LEFT, RIGHT, SHIFT>(input, inner);
    #[cfg(not(target_arch = "x86_64"))]
    let done = 0;
    double_inner::<LEFT, RIGHT, SHIFT>(&input[done..], &mut inner[2 * done..]);
    let pair = pair(input[last - 1], input[last], input[last]);
    last_pair.copy_from_slice(&pair[..last_pair.len()]);
}

/// The part of `double_width` where each sample has two neighbors. `input`
/// starts with the first left neighbor.
fn double_inner<const LEFT: u16, const RIGHT: u16, const SHIFT: u32>(
    input: &[u16],
    out: &mut [u8],
) {
    let neighbors = input.iter().zip(&input[1..]).zip(&input[2..]);
    for (out, ((&before, &near), &after)) in out.chunks_exact_mut(2).zip(neighbors) {
        out.copy_from_slice(&pair::<LEFT, RIGHT, SHIFT>(before, near, after));
    }
}

/// The two output samples that lie in `near`.
#[inline(always)]
fn pair<const LEFT: u16, const RIGHT: u16, const SHIFT: u32>(
    before: u16,
    near: u16,
    after: u16,
) -> [u8; 2] {
    [
        ((near * 3 + before + LEFT) >> SHIFT) as u8,
        ((near * 3 + after + RIGHT) >> SHIFT) as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doubles_the_width() {
        let mut out = [0; 7];
        double_width::<1, 2, 2>(&[0, 100, 100, 20], &mut out);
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
            samples: vec![0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4],
            first: 0,
            stride: 4,
            width: 4,
            height: 1,
            h: 2,
            v: 1,
            h_max: 3,
            v_max: 1,
        };
        let mut out = [0; 6];
        let out = plane.upsample_row(0, &mut out, &mut Vec::new());
        assert_eq!(out, [1, 1, 2, 3, 3, 4]);
    }

    /// Other processors have nothing to compare.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn avx2_gives_the_same_samples() {
        fn check<const LEFT: u16, const RIGHT: u16, const SHIFT: u32>(max: usize) {
            let input: Vec<u16> = (0..100).map(|i| (i * i * 37 % (max + 1)) as u16).collect();
            for count in 0..=98 {
                let (mut fast, mut plain) = (vec![0; 2 * count], vec![0; 2 * count]);
                let input = &input[..count + 2];
                let done = crate::avx2::double_inner::<LEFT, RIGHT, SHIFT>(input, &mut fast);
                double_inner::<LEFT, RIGHT, SHIFT>(input, &mut plain);
                assert_eq!(fast[..2 * done], plain[..2 * done]);
                assert!(done == 0 || count - done < 16);
            }
        }
        check::<8, 7, 4>(4 * 255);
        check::<1, 2, 2>(255);
    }
}
