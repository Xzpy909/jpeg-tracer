//! Turns the coefficients of a frame into 8-bit pixels.

use super::idct::idct_block;
use super::upsample::Plane;
use crate::color::{convert_row, ColorModel};
use crate::frame::{Component, Frame};

/// Runs the inverse DCT over a component. Returns the samples and the number
/// of samples from one row to the next.
fn component_samples(component: &Component) -> (Vec<u8>, usize) {
    let stride = component.blocks_x * 8;
    let mut samples = vec![128; component.coefs.len() * 64];
    // No table means no scan had this component, so it stays gray.
    if let Some(quant) = &component.quant {
        let block_rows = component.coefs.chunks_exact(component.blocks_x);
        for (out, blocks) in samples.chunks_exact_mut(stride * 8).zip(block_rows) {
            for (x, block) in blocks.iter().enumerate() {
                idct_block(block, quant, &mut out[x * 8..], stride);
            }
        }
    }
    (samples, stride)
}

/// Returns the interleaved pixels of the image.
pub fn render(mut frame: Frame, model: ColorModel) -> Vec<u8> {
    let mut decoded = Vec::with_capacity(frame.components.len());
    for component in &mut frame.components {
        decoded.push(component_samples(component));
        component.coefs = Vec::new();
    }
    let planes: Vec<Plane> = frame
        .components
        .iter()
        .zip(&decoded)
        .map(|(c, (samples, stride))| Plane {
            samples,
            stride: *stride,
            width: c.width,
            height: c.height,
            h: c.h,
            v: c.v,
            h_max: frame.h_max,
            v_max: frame.v_max,
        })
        .collect();

    let row_bytes = frame.width * planes.len();
    let mut pixels = vec![0; row_bytes * frame.height];
    let mut rows = vec![vec![0; frame.width]; planes.len()];
    let mut sums = Vec::new();
    for (y, out) in pixels.chunks_exact_mut(row_bytes).enumerate() {
        for (plane, row) in planes.iter().zip(&mut rows) {
            plane.upsample_row(y, row, &mut sums);
        }
        convert_row(model, &rows, out);
    }
    pixels
}
