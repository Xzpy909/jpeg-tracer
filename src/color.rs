//! Color conversion with the equations of JFIF (ITU-T T.871): in 16-bit fixed
//! point for decoding, in floating point for encoding.

/// How the components of a file are to be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorModel {
    Gray,
    YCbCr,
    Rgb,
    Cmyk,
    /// YCbCr of the inverted CMY values, plus K.
    Ycck,
}

#[inline]
fn ycc_to_rgb(y: u8, cb: u8, cr: u8) -> [u8; 3] {
    const HALF: i32 = 1 << 15;
    let y = i32::from(y);
    let cb = i32::from(cb) - 128;
    let cr = i32::from(cr) - 128;
    // 1.402, 0.34414, 0.71414 and 1.772, times 65536.
    let r = y + ((91881 * cr + HALF) >> 16);
    let g = y + ((-22554 * cb - 46802 * cr + HALF) >> 16);
    let b = y + ((116130 * cb + HALF) >> 16);
    [r, g, b].map(|v| v.clamp(0, 255) as u8)
}

/// RGB to YCbCr with all three centered on zero, not rounded.
#[inline]
pub fn rgb_to_ycc([r, g, b]: [u8; 3]) -> [f32; 3] {
    let [r, g, b] = [r, g, b].map(f32::from);
    let y = 0.299 * r + 0.587 * g + 0.114 * b;
    [y - 128.0, (b - y) / 1.772, (r - y) / 1.402]
}

/// Like [`convert_row`], for samples on a scale of 0 to 255 that are neither
/// rounded nor clamped.
pub fn convert_row_f32(model: ColorModel, rows: &[Vec<f32>], out: &mut [f32]) {
    for (i, row) in rows.iter().enumerate() {
        for (out, &sample) in out.chunks_exact_mut(rows.len()).zip(row) {
            out[i] = sample;
        }
    }
    if matches!(model, ColorModel::YCbCr | ColorModel::Ycck) {
        for pixel in out.chunks_exact_mut(rows.len()) {
            let (y, cb, cr) = (pixel[0], pixel[1] - 128.0, pixel[2] - 128.0);
            // The reverse of `rgb_to_ycc`.
            let r = y + 1.402 * cr;
            let b = y + 1.772 * cb;
            let g = (y - 0.299 * r - 0.114 * b) / 0.587;
            pixel[..3].copy_from_slice(&[r, g, b]);
        }
    }
    if model == ColorModel::Ycck {
        for pixel in out.chunks_exact_mut(4) {
            for value in &mut pixel[..3] {
                *value = 255.0 - *value;
            }
        }
    }
}

/// Combines one row of each component into interleaved pixels.
pub fn convert_row(model: ColorModel, rows: &[Vec<u8>], out: &mut [u8]) {
    match model {
        ColorModel::Gray => out.copy_from_slice(&rows[0]),
        ColorModel::YCbCr => {
            let samples = rows[0].iter().zip(&rows[1]).zip(&rows[2]);
            for (out, ((&y, &cb), &cr)) in out.chunks_exact_mut(3).zip(samples) {
                out.copy_from_slice(&ycc_to_rgb(y, cb, cr));
            }
        }
        ColorModel::Ycck => {
            let samples = rows[0].iter().zip(&rows[1]).zip(&rows[2]).zip(&rows[3]);
            for (out, (((&y, &cb), &cr), &k)) in out.chunks_exact_mut(4).zip(samples) {
                let [r, g, b] = ycc_to_rgb(y, cb, cr);
                out.copy_from_slice(&[255 - r, 255 - g, 255 - b, k]);
            }
        }
        ColorModel::Rgb | ColorModel::Cmyk => {
            for (i, row) in rows.iter().enumerate() {
                for (out, &sample) in out.chunks_exact_mut(rows.len()).zip(row) {
                    out[i] = sample;
                }
            }
        }
    }
}

/// Plain CMYK to RGB without a color profile, for values up to `max`, which is
/// at most 65535. In an `inverted` file `max` means no ink.
pub fn cmyk_to_rgb(cmyk: [u32; 4], max: u32, inverted: bool) -> [u32; 3] {
    let light = cmyk.map(|v| if inverted { v } else { max - v });
    [0, 1, 2].map(|i| (light[i] * light[3] + max / 2) / max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_survive_a_round_trip() {
        for i in 0..1 << 12 {
            let rgb = [i >> 8, i >> 4 & 15, i & 15].map(|v| (v * 17) as u8);
            let [y, cb, cr] = rgb_to_ycc(rgb).map(|v| (v + 128.0).round() as u8);
            for (got, want) in ycc_to_rgb(y, cb, cr).into_iter().zip(rgb) {
                assert!(got.abs_diff(want) <= 2, "{rgb:?}");
            }
        }
    }

    #[test]
    fn known_colors() {
        assert_eq!(ycc_to_rgb(128, 128, 128), [128; 3]);
        assert_eq!(ycc_to_rgb(76, 85, 255), [254, 0, 0]);
        assert_eq!(ycc_to_rgb(255, 0, 0), [76, 255, 28]);
        assert_eq!(cmyk_to_rgb([0, 0, 0, 0], 255, false), [255; 3]);
        assert_eq!(cmyk_to_rgb([0, 0, 0, 0], 255, true), [0; 3]);
        assert_eq!(cmyk_to_rgb([255, 0, 0, 0], 255, false), [0, 255, 255]);
        assert_eq!(cmyk_to_rgb([65535; 4], 65535, true), [65535; 3]);
    }
}
