//! Turns the coefficients of a frame into 8-bit pixels, the same ones as
//! libjpeg-turbo.

use super::idct::idct_block;
use super::upsample::{ready_rows, Plane};
use crate::color::{convert_row, ColorModel};
use crate::frame::Frame;

/// Makes pixels one row of MCUs after the other.
pub struct Renderer {
    model: ColorModel,
    planes: Vec<Plane<u8>>,
    /// Scratch space, one full-size row for each component.
    rows: Vec<Vec<u8>>,
    sums: Vec<u16>,
    pixels: Vec<u8>,
}

impl Renderer {
    pub fn new(frame: &Frame, model: ColorModel) -> Self {
        let count = frame.components.len();
        Renderer {
            model,
            planes: Plane::for_frame(frame, 128),
            rows: vec![vec![0; frame.width]; count],
            sums: Vec::new(),
            pixels: vec![0; frame.width * count * frame.height],
        }
    }

    /// Continues with row `mcu_y` of the MCUs. The first coefficients that the
    /// components hold are those of row `first`.
    pub fn render_row(&mut self, frame: &Frame, first: usize, mcu_y: usize) {
        for (component, plane) in frame.components.iter().zip(&mut self.planes) {
            let row = component.blocks_x;
            let samples = plane.next_rows(mcu_y);
            // No table means no scan had this component, so it stays gray.
            let Some(quant) = &component.quant else {
                continue;
            };
            let start = (mcu_y - first) * component.v * row;
            let blocks = component.coefs[start..].chunks_exact(row);
            let nonzero = component.nonzero[start..].chunks_exact(row);
            let strips = samples.chunks_exact_mut(row * 8 * 8);
            for (strip, (blocks, nonzero)) in strips.zip(blocks.zip(nonzero)) {
                for (x, (block, &nonzero)) in blocks.iter().zip(nonzero).enumerate() {
                    idct_block(block, nonzero, quant, &mut strip[x * 8..], row * 8);
                }
            }
        }

        let row_bytes = frame.width * self.planes.len();
        let ready = ready_rows(frame, mcu_y);
        let pixels = &mut self.pixels[ready.start * row_bytes..ready.end * row_bytes];
        for (y, out) in ready.zip(pixels.chunks_exact_mut(row_bytes)) {
            let mut rows: [&[u8]; 4] = [&[]; 4];
            let scratch = self.planes.iter().zip(&mut self.rows);
            for (row, (plane, scratch)) in rows.iter_mut().zip(scratch) {
                *row = plane.upsample_row(y, scratch, &mut self.sums);
            }
            convert_row(self.model, &rows[..self.planes.len()], out);
        }
    }

    /// The interleaved pixels of the image, once all rows are done.
    pub fn finish(self) -> Vec<u8> {
        self.pixels
    }
}

/// Returns the interleaved pixels of a frame that has all its coefficients.
pub fn render(frame: &Frame, model: ColorModel) -> Vec<u8> {
    let mut renderer = Renderer::new(frame, model);
    for mcu_y in 0..frame.mcus_y {
        renderer.render_row(frame, 0, mcu_y);
    }
    renderer.finish()
}
