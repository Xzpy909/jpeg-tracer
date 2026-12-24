//! Turns pixels into the quantized coefficients of a frame.

use super::fdct::{fdct_block, SCALE};
use crate::color::{rgb_to_ycc, ColorModel};
use crate::frame::{Component, Frame};

/// Fills the coefficients of `frame` from interleaved pixels. With `invert`,
/// every sample `v` counts as `255 - v`; YCbCr ignores it.
///
/// Works through the image one row of MCUs at a time and never rounds before
/// quantization.
pub fn fill_frame(frame: &mut Frame, pixels: &[u8], model: ColorModel, invert: bool) {
    let flip = if invert { 255 } else { 0 };
    let channels = frame.components.len();
    let width = frame.mcus_x * 8 * frame.h_max;
    let rows = 8 * frame.v_max;
    let mut full = vec![vec![0.0; width * rows]; channels];
    let mut reduced = Vec::new();
    let steps: Vec<[f32; 64]> = frame.components.iter().map(inverse_steps).collect();

    for mcu_y in 0..frame.mcus_y {
        for row in 0..rows {
            // Below the image its last row goes on.
            let y = (mcu_y * rows + row).min(frame.height - 1);
            let line = &pixels[y * frame.width * channels..][..frame.width * channels];
            split_row(model, line, flip, &mut full, row * width..(row + 1) * width);
        }
        for ((component, full), steps) in frame.components.iter_mut().zip(&full).zip(&steps) {
            let (across, down) = (frame.h_max / component.h, frame.v_max / component.v);
            let samples = if across * down == 1 {
                full
            } else {
                shrink(full, width, across, down, &mut reduced);
                &reduced
            };
            let first = mcu_y * component.v;
            for y in 0..component.v {
                let samples = &samples[y * 8 * component.blocks_x * 8..];
                quantize_row(component, first + y, samples, steps);
            }
            pad_blocks(component, mcu_y);
        }
    }
}

/// What to multiply each transformed value by before rounding.
fn inverse_steps(component: &Component) -> [f32; 64] {
    let quant = component.quant.expect("set before encoding");
    quant.map(|step| 1.0 / (SCALE * f32::from(step)))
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

/// Averages each group of `across` by `down` samples.
fn shrink(full: &[f32], width: usize, across: usize, down: usize, out: &mut Vec<f32>) {
    let scale = 1.0 / (across * down) as f32;
    let small = width / across;
    out.clear();
    out.resize(full.len() / (across * down), 0.0);
    for (out, rows) in out
        .chunks_exact_mut(small)
        .zip(full.chunks_exact(width * down))
    {
        for row in rows.chunks_exact(width) {
            for (out, group) in out.iter_mut().zip(row.chunks_exact(across)) {
                *out += group.iter().sum::<f32>() * scale;
            }
        }
    }
}

/// Transforms and quantizes one row of blocks.
fn quantize_row(component: &mut Component, y: usize, samples: &[f32], steps: &[f32; 64]) {
    let stride = component.blocks_x * 8;
    let used = component.width.div_ceil(8);
    if y >= component.height.div_ceil(8) {
        return;
    }
    let blocks = &mut component.coefs[y * component.blocks_x..][..used];
    for (x, out) in blocks.iter_mut().enumerate() {
        let mut block: [[f32; 8]; 8] = std::array::from_fn(|row| {
            let row = &samples[row * stride + x * 8..][..8];
            row.try_into().expect("8 samples")
        });
        fdct_block(&mut block);
        for ((out, &value), &step) in out.iter_mut().zip(block.as_flattened()).zip(steps) {
            // Baseline files hold AC values of up to 10 bits. The conversion
            // cuts off the fraction, so this rounds to the nearest.
            let value = (value * step).clamp(-1023.0, 1023.0);
            *out = (value + 0.5f32.copysign(value)) as i16;
        }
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
