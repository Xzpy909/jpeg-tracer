//! Turns pixels into the quantized coefficients of a frame.

use super::fdct::{fdct_block, SCALE};
use super::levels::{bit_costs, choose_levels, BitCosts};
use super::limits::{at_ends, relax};
use super::quant::{visibility, Content, Quantizer, Visibility};
use super::scan::huffman_slot;
use crate::color::{rgb_to_ycc, ColorModel};
use crate::frame::{Component, Frame};
use crate::tables::STANDARD_AC;

/// Interleaved pixels, and what they are.
pub struct Source<'a> {
    pub pixels: &'a [u8],
    pub model: ColorModel,
    /// Whether every sample `v` counts as `255 - v`. YCbCr ignores it.
    pub invert: bool,
}

impl Source<'_> {
    /// Fills one plane for each component with a row of MCUs, in full
    /// resolution, centered on zero and not rounded.
    fn read(&self, frame: &Frame, mcu_y: usize, planes: &mut [Vec<f32>]) {
        let flip = if self.invert { 255 } else { 0 };
        let length = frame.width * planes.len();
        let width = frame.mcus_x * 8 * frame.h_max;
        let rows = 8 * frame.v_max;
        for row in 0..rows {
            // Below the image its last row goes on.
            let y = (mcu_y * rows + row).min(frame.height - 1);
            let line = &self.pixels[y * length..][..length];
            split_row(
                self.model,
                line,
                flip,
                planes,
                row * width..(row + 1) * width,
            );
        }
    }

    /// Tells for each block of a row of MCUs, in full resolution, whether any
    /// of its pixels has a value at an end of the range.
    fn at_ends(&self, frame: &Frame, mcu_y: usize) -> Vec<bool> {
        let channels = frame.components.len();
        let length = frame.width * channels;
        let (blocks_x, rows) = (frame.mcus_x * frame.h_max, 8 * frame.v_max);
        let mut at_ends = vec![false; blocks_x * frame.v_max];
        let lines = self.pixels[mcu_y * rows * length..].chunks_exact(length);
        for (y, line) in lines.take(rows).enumerate() {
            let at_ends = &mut at_ends[y / 8 * blocks_x..];
            for (at_end, values) in at_ends.iter_mut().zip(line.chunks(8 * channels)) {
                *at_end |= values
                    .iter()
                    .fold(false, |any, &v| any | (v.wrapping_add(1) < 2));
            }
        }
        at_ends
    }
}

/// Empty planes for a row of MCUs.
fn planes(frame: &Frame) -> Vec<Vec<f32>> {
    let samples = frame.mcus_x * frame.h_max * frame.v_max * 64;
    vec![vec![0.0; samples]; frame.components.len()]
}

/// Looks at what an image holds: at its brightness if it is YCbCr, otherwise at
/// each component.
pub fn contents(frame: &Frame, source: &Source) -> Vec<Content> {
    let looks = match source.model {
        ColorModel::YCbCr => 1,
        _ => frame.components.len(),
    };
    let width = frame.mcus_x * 8 * frame.h_max;
    let mut full = planes(frame);
    // Blocks, their activity, blocks with detail, and those at an end.
    let mut sums = vec![[0.0f64; 4]; looks];
    // In all but small images, every fourth row of MCUs is enough to tell.
    for mcu_y in (0..frame.mcus_y).step_by((frame.mcus_y / 16).clamp(1, 4)) {
        source.read(frame, mcu_y, &mut full);
        for (sums, plane) in sums.iter_mut().zip(&full) {
            for (block, at_end) in visibility(plane, width).iter().zip(at_ends(plane, width)) {
                let detailed = block.log_activity > 0.1;
                sums[0] += 1.0;
                sums[1] += f64::from(block.log_activity);
                sums[2] += f64::from(u8::from(detailed));
                sums[3] += f64::from(u8::from(detailed && at_end));
            }
        }
    }
    sums.iter()
        .map(|[blocks, activity, detailed, at_end]| Content {
            busy: (activity / blocks) as f32,
            paper: (at_end / detailed.max(1.0)) as f32,
        })
        .collect()
}

/// Fills the coefficients of `frame`, with one quantizer for each component.
///
/// Works through the image one row of MCUs at a time and never rounds before
/// quantization.
pub fn fill_frame(frame: &mut Frame, quantizers: &[Quantizer], source: &Source) {
    let model = source.model;
    let width = frame.mcus_x * 8 * frame.h_max;
    let mut full = planes(frame);
    let costs = STANDARD_AC.each_ref().map(bit_costs);

    for mcu_y in 0..frame.mcus_y {
        source.read(frame, mcu_y, &mut full);
        // Detail in brightness also hides errors in color.
        let visible: Vec<Vec<Visibility>> = if model == ColorModel::YCbCr {
            vec![visibility(&full[0], width)]
        } else {
            full.iter().map(|plane| visibility(plane, width)).collect()
        };
        let visible: Vec<&[Visibility]> = (0..full.len())
            .map(|index| &visible[index.min(visible.len() - 1)][..])
            .collect();
        let at_ends = source.at_ends(frame, mcu_y);
        let (planes, color) = match model {
            // What is at an end in RGB is not in the averages of Cb and Cr.
            ColorModel::YCbCr if frame.h_max * frame.v_max > 1 => (&mut full[..1], false),
            _ => (&mut full[..], model == ColorModel::YCbCr),
        };
        relax(planes, width, &at_ends, &visible, quantizers, color);
        for (index, component) in frame.components.iter_mut().enumerate() {
            let (across, down) = (frame.h_max / component.h, frame.v_max / component.v);
            let (samples, averaged);
            let (samples, visible) = if across * down == 1 {
                (&full[index], visible[index])
            } else {
                samples = shrink(&full[index], width, across, down);
                averaged = average_blocks(visible[index], width / 8, across, down);
                (&samples, &averaged[..])
            };
            let row = component.blocks_x;
            for y in 0..component.v {
                quantize_row(
                    component,
                    mcu_y * component.v + y,
                    &samples[y * 8 * row * 8..],
                    &visible[y * row..],
                    &quantizers[index],
                    &costs[huffman_slot(component)],
                );
            }
            pad_blocks(component, mcu_y);
        }
    }
}

/// Writes one row of pixels to the planes, centered on zero. Its last pixel
/// goes on to the right of the image.
fn split_row(
    model: ColorModel,
    pixels: &[u8],
    flip: u8,
    planes: &mut [Vec<f32>],
    range: std::ops::Range<usize>,
) {
    let channels = planes.len();
    if let (ColorModel::YCbCr, [y, cb, cr]) = (model, &mut *planes) {
        let out = y[range.clone()]
            .iter_mut()
            .zip(&mut cb[range.clone()])
            .zip(&mut cr[range.clone()]);
        for (p, ((y, cb), cr)) in pixels.chunks_exact(3).zip(out) {
            [*y, *cb, *cr] = rgb_to_ycc([p[0], p[1], p[2]].map(|v| f32::from(v) - 128.0));
        }
    } else {
        for (i, plane) in planes.iter_mut().enumerate() {
            let samples = pixels[i..].iter().step_by(channels);
            for (out, &sample) in plane[range.clone()].iter_mut().zip(samples) {
                *out = f32::from(sample ^ flip) - 128.0;
            }
        }
    }
    let used = pixels.len() / channels;
    for plane in planes {
        let row = &mut plane[range.clone()];
        let last = row[used - 1];
        row[used..].fill(last);
    }
}

/// Reduces a strip of samples so that enlarging it again comes as close to the
/// original as possible.
fn shrink(full: &[f32], width: usize, across: usize, down: usize) -> Vec<f32> {
    // The averages alone come out too soft, because decoders interpolate
    // between them. So add what is lost on the way there and back.
    let mut small = average(full, width, across, down);
    let mut lost = enlarge(&small, width / across, across, down);
    for (lost, &sample) in lost.iter_mut().zip(full) {
        *lost = sample - *lost;
    }
    for (sample, lost) in small.iter_mut().zip(average(&lost, width, across, down)) {
        *sample += lost;
    }
    small
}

/// Averages each group of `across` by `down` samples.
fn average(full: &[f32], width: usize, across: usize, down: usize) -> Vec<f32> {
    let scale = 1.0 / (across * down) as f32;
    let small = width / across;
    let mut out = vec![0.0; full.len() / (across * down)];
    for (out, rows) in out
        .chunks_exact_mut(small)
        .zip(full.chunks_exact(width * down))
    {
        for row in rows.chunks_exact(width) {
            if across == 2 {
                for (out, pair) in out.iter_mut().zip(row.chunks_exact(2)) {
                    *out += (pair[0] + pair[1]) * scale;
                }
            } else {
                for (out, group) in out.iter_mut().zip(row.chunks_exact(across)) {
                    *out += group.iter().sum::<f32>() * scale;
                }
            }
        }
    }
    out
}

/// Enlarges a strip by 1 or 2 in each direction like most decoders do: three
/// parts of the nearest sample and one part of the next.
fn enlarge(small: &[f32], width: usize, across: usize, down: usize) -> Vec<f32> {
    let height = small.len() / width;
    let mut out = vec![0.0; small.len() * across * down];
    let mut mixed = vec![0.0; width];
    for (y, out) in out.chunks_exact_mut(width * across).enumerate() {
        let near = y / down;
        let next = match (down, y % 2) {
            (1, _) => near,
            (_, 0) => near.saturating_sub(1),
            _ => (near + 1).min(height - 1),
        };
        let (near, next) = (&small[near * width..], &small[next * width..]);
        let rows = near[..width].iter().zip(&next[..width]);
        for (mixed, (&near, &next)) in mixed.iter_mut().zip(rows) {
            *mixed = 0.75 * near + 0.25 * next;
        }
        if across == 1 {
            out.copy_from_slice(&mixed);
            continue;
        }
        // The outermost samples have no neighbor to mix with.
        out[0] = mixed[0];
        out[2 * width - 1] = mixed[width - 1];
        let neighbors = mixed.iter().zip(&mixed[1..]);
        for (out, (&left, &right)) in out[1..].chunks_exact_mut(2).zip(neighbors) {
            out[0] = 0.75 * left + 0.25 * right;
            out[1] = 0.75 * right + 0.25 * left;
        }
    }
    out
}

/// Averages each group of `across` by `down` blocks.
fn average_blocks(
    blocks: &[Visibility],
    width: usize,
    across: usize,
    down: usize,
) -> Vec<Visibility> {
    let part = |get: fn(&Visibility) -> f32| {
        let values: Vec<f32> = blocks.iter().map(get).collect();
        average(&values, width, across, down)
    };
    let activity = part(|block| block.log_activity);
    let brightness = part(|block| block.brightness);
    activity
        .into_iter()
        .zip(brightness)
        .map(|(log_activity, brightness)| Visibility {
            log_activity,
            brightness,
        })
        .collect()
}

/// Transforms and quantizes one row of blocks.
fn quantize_row(
    component: &mut Component,
    y: usize,
    samples: &[f32],
    visible: &[Visibility],
    quantizer: &Quantizer,
    costs: &BitCosts,
) {
    let stride = component.blocks_x * 8;
    let used = component.width.div_ceil(8);
    if y >= component.height.div_ceil(8) {
        return;
    }
    let factors = quantizer.table.map(|step| 1.0 / (SCALE * f32::from(step)));
    let first = y * component.blocks_x;
    let coefs = component.coefs[first..][..used].iter_mut();
    let masks = component.nonzero[first..]
        .iter_mut()
        .zip(&mut component.larger[first..]);
    for (x, ((coefs, masks), &visible)) in coefs.zip(masks).zip(visible).enumerate() {
        let mut block = [[0.0; 8]; 8];
        for (row, line) in block.iter_mut().zip(samples.chunks(stride)) {
            row.copy_from_slice(&line[x * 8..][..8]);
        }
        fdct_block(&mut block);
        let mut values = [0.0; 64];
        for (value, (&coef, &factor)) in values
            .iter_mut()
            .zip(block.as_flattened().iter().zip(&factors))
        {
            *value = coef * factor;
        }
        let bit_price = quantizer.bit_price(visible);
        let chosen = choose_levels(&values, &quantizer.weights, bit_price, costs);
        *coefs = chosen.levels;
        (*masks.0, *masks.1) = (chosen.nonzero, chosen.larger);
    }
}

/// Gives the blocks that only pad a row of MCUs the DC value coded before
/// them, which costs the fewest bits. Their AC values stay zero.
fn pad_blocks(component: &mut Component, mcu_y: usize) {
    let (h, v) = (component.h, component.v);
    let used_x = component.width.div_ceil(8);
    let used_y = component.height.div_ceil(8);
    let mcus_x = component.blocks_x / h;
    // Only the last MCU of a row, or the last row of MCUs, has padding.
    let first = if (mcu_y + 1) * v > used_y {
        0
    } else {
        mcus_x - 1
    };
    for mcu_x in first..mcus_x {
        let mut dc = 0;
        for y in mcu_y * v..(mcu_y + 1) * v {
            for x in mcu_x * h..(mcu_x + 1) * h {
                let block = &mut component.coefs[y * component.blocks_x + x];
                if x < used_x && y < used_y {
                    dc = block[0];
                } else {
                    block[0] = dc;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::idct::idct_block_f32;
    use crate::encode::{Encoder, Subsampling};
    use crate::PixelFormat;

    /// Some decoders fail where samples are more than 512 from the middle.
    #[test]
    fn samples_stay_close_to_the_range() {
        // Printed dots, which have pure black and white everywhere.
        let (width, height) = (256, 64);
        let dot = |i: usize| {
            let (x, y) = ((i % width) as f32, (i / width) as f32);
            let period = 0.5 + x / 400.0;
            ((x + y) * period).cos() + ((x - y) * period).cos() > 0.0
        };
        let pixels: Vec<u8> = (0..width * height)
            .flat_map(|i| [if dot(i) { 255 } else { 0 }; 3])
            .collect();
        let source = Source {
            pixels: &pixels,
            model: ColorModel::YCbCr,
            invert: false,
        };
        for quality in [1, 5, 10, 20, 40, 80] {
            let encoder = Encoder::new(width as u32, height as u32, PixelFormat::Rgb8)
                .subsampling(Subsampling::Yuv444)
                .quality(quality);
            let (mut frame, quantizers) = encoder.frame(&source);
            fill_frame(&mut frame, &quantizers, &source);
            let (mut lowest, mut highest) = (0.0f32, 0.0f32);
            for (component, quantizer) in frame.components.iter().zip(&quantizers) {
                for coefs in &component.coefs {
                    let mut block: [[f32; 8]; 8] = std::array::from_fn(|v| {
                        std::array::from_fn(|u| {
                            let i = v * 8 + u;
                            f32::from(coefs[i]) * f32::from(quantizer.table[i])
                        })
                    });
                    idct_block_f32(&mut block);
                    for &sample in block.as_flattened() {
                        (lowest, highest) = (lowest.min(sample), highest.max(sample));
                    }
                }
            }
            assert!(
                lowest > -480.0 && highest < 480.0,
                "{quality}: {lowest} to {highest}"
            );
        }
    }

    #[test]
    fn shrinking_makes_up_for_interpolation() {
        // A ramp with an edge, 32 by 16.
        let full: Vec<f32> = (0..32 * 16)
            .map(|i| (i % 32 + i / 32) as f32 + if i % 32 > 12 { 40.0 } else { 0.0 })
            .collect();
        for (across, down) in [(2, 1), (1, 2), (2, 2)] {
            let error = |small: &[f32]| -> f32 {
                let large = enlarge(small, 32 / across, across, down);
                assert_eq!(large.len(), full.len());
                full.iter().zip(large).map(|(a, b)| (a - b).powi(2)).sum()
            };
            let plain = average(&full, 32, across, down);
            assert!(error(&shrink(&full, 32, across, down)) < error(&plain));
        }
        assert_eq!(shrink(&[7.0; 64], 8, 2, 2), [7.0; 16]);
    }
}
