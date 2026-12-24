//! Turns pixels into the quantized coefficients of a frame.

use super::fdct::{fdct_block, SCALE};
use super::levels::{bit_costs, choose_levels, BitCosts};
use super::quant::{visibility, Quantizer, Visibility};
use super::scan::huffman_slot;
use crate::color::{rgb_to_ycc, ColorModel};
use crate::frame::{Component, Frame};
use crate::tables::STANDARD_AC;

/// Fills the coefficients of `frame` from interleaved pixels, with one
/// quantizer for each component. With `invert`, every sample `v` counts as
/// `255 - v`; YCbCr ignores it.
///
/// Works through the image one row of MCUs at a time and never rounds before
/// quantization.
pub fn fill_frame(
    frame: &mut Frame,
    quantizers: &[Quantizer],
    pixels: &[u8],
    model: ColorModel,
    invert: bool,
) {
    let flip = if invert { 255 } else { 0 };
    let channels = frame.components.len();
    let width = frame.mcus_x * 8 * frame.h_max;
    let rows = 8 * frame.v_max;
    let mut full = vec![vec![0.0; width * rows]; channels];
    let costs = STANDARD_AC.each_ref().map(bit_costs);

    for mcu_y in 0..frame.mcus_y {
        for row in 0..rows {
            // Below the image its last row goes on.
            let y = (mcu_y * rows + row).min(frame.height - 1);
            let line = &pixels[y * frame.width * channels..][..frame.width * channels];
            split_row(model, line, flip, &mut full, row * width..(row + 1) * width);
        }
        let mut blocks = Vec::new();
        for (index, component) in frame.components.iter_mut().enumerate() {
            let (across, down) = (frame.h_max / component.h, frame.v_max / component.v);
            // Detail in brightness also hides errors in color.
            if model != ColorModel::YCbCr || index == 0 {
                blocks = visibility(&full[index], width);
            }
            let (samples, visible);
            let (samples, visible) = if across * down == 1 {
                (&full[index], &blocks)
            } else {
                samples = shrink(&full[index], width, across, down);
                visible = average_blocks(&blocks, width / 8, across, down);
                (&samples, &visible)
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
            [*y, *cb, *cr] = rgb_to_ycc([p[0], p[1], p[2]]);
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
