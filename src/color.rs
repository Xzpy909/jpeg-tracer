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

#[inline(always)]
fn ycc_to_rgb(y: u8, cb: u8, cr: u8) -> [u8; 3] {
    // `value * factor / 65536` rounded to nearest, for a factor that fits in 16
    // bits. One bit is kept for the rounding.
    let scale = |value: i16, factor: i16| {
        let doubled = (i32::from(2 * value) * i32::from(factor)) >> 16;
        (doubled as i16 + 1) >> 1
    };
    let clamp = |value: i16| value.clamp(0, 255) as u8;
    let y = i16::from(y);
    let cb = i16::from(cb) - 128;
    let cr = i16::from(cr) - 128;
    // 1.402, 0.34414, 0.71414 and 1.772, times 65536, are 91881, 22554, 46802
    // and 116130. Whole parts are split off where they are too large.
    let r = y + cr + scale(cr, (91881 - 65536) as i16);
    let g = i32::from(cb) * -22554 + i32::from(cr) * (65536 - 46802) + (1 << 15);
    let g = y - cr + (g >> 16) as i16;
    let b = y + 2 * cb + scale(cb, (116130 - 2 * 65536) as i16);
    [clamp(r), clamp(g), clamp(b)]
}

/// RGB to YCbCr, on the same scale and not rounded. Cb and Cr are zero for
/// gray.
#[inline(always)]
pub fn rgb_to_ycc([r, g, b]: [f32; 3]) -> [f32; 3] {
    let y = 0.299 * r + 0.587 * g + 0.114 * b;
    [y, (b - y) / 1.772, (r - y) / 1.402]
}

/// The reverse of [`rgb_to_ycc`].
#[inline(always)]
pub fn ycc_to_rgb_f32([y, cb, cr]: [f32; 3]) -> [f32; 3] {
    let r = y + 1.402 * cr;
    let b = y + 1.772 * cb;
    [r, (y - 0.299 * r - 0.114 * b) / 0.587, b]
}

/// Number of pixels that are converted side by side.
const BATCH: usize = 16;

/// Calls `f` for every batch of pixels, with the position of the first one and
/// where to put them. `N` is the number of values in a batch. If the last one
/// is cut off, it goes to a buffer first.
#[inline(always)]
fn in_batches<T: Copy + Default, const N: usize>(
    out: &mut [T],
    mut f: impl FnMut(usize, &mut [T; N]),
) {
    for (i, out) in out.chunks_mut(N).enumerate() {
        if let Some(out) = out.first_chunk_mut() {
            f(i * BATCH, out);
        } else {
            let mut buffer = [T::default(); N];
            f(i * BATCH, &mut buffer);
            out.copy_from_slice(&buffer[..out.len()]);
        }
    }
}

/// The samples of a row from `start` on. Past its end, `fill`.
#[inline(always)]
fn batch<T: Copy>(row: &[T], start: usize, fill: T) -> [T; BATCH] {
    match row[start..].first_chunk() {
        Some(samples) => *samples,
        None => {
            let mut samples = [fill; BATCH];
            samples[..row.len() - start].copy_from_slice(&row[start..]);
            samples
        }
    }
}

/// Red, green and blue of a batch of pixels, neither rounded nor clamped. The
/// reverse of `rgb_to_ycc`, with samples on a scale of 0 to 255.
#[inline(always)]
fn batch_to_rgb_f32(y: &[f32; BATCH], cb: &[f32; BATCH], cr: &[f32; BATCH]) -> [[f32; BATCH]; 3] {
    let mut out = [[0.0; BATCH]; 3];
    for i in 0..BATCH {
        let rgb = ycc_to_rgb_f32([y[i], cb[i] - 128.0, cr[i] - 128.0]);
        for (out, value) in out.iter_mut().zip(rgb) {
            out[i] = value;
        }
    }
    out
}

#[inline(always)]
fn round_batch<T: Copy + Default>(values: &[f32; BATCH], round: impl Fn(f32) -> T) -> [T; BATCH] {
    let mut out = [T::default(); BATCH];
    for (out, &value) in out.iter_mut().zip(values) {
        *out = round(value);
    }
    out
}

/// Like [`convert_row`], for samples on a scale of 0 to 255 that are neither
/// rounded nor clamped. `round` turns the results into the output type.
pub fn convert_row_f32<T: Copy + Default>(
    model: ColorModel,
    rows: &[&[f32]],
    out: &mut [T],
    round: impl Fn(f32) -> T,
) {
    let samples = |i: usize, start: usize| batch(rows[i], start, 0.0);
    let rgb = |start| batch_to_rgb_f32(&samples(0, start), &samples(1, start), &samples(2, start));
    match model {
        ColorModel::YCbCr => in_batches::<T, { 3 * BATCH }>(out, |start, out| {
            let rgb = rgb(start);
            let r = round_batch(&rgb[0], &round);
            let g = round_batch(&rgb[1], &round);
            let b = round_batch(&rgb[2], &round);
            for (i, out) in out.chunks_exact_mut(3).enumerate() {
                out.copy_from_slice(&[r[i], g[i], b[i]]);
            }
        }),
        ColorModel::Ycck => in_batches::<T, { 4 * BATCH }>(out, |start, out| {
            let rgb = rgb(start);
            let c = round_batch(&rgb[0], |v| round(255.0 - v));
            let m = round_batch(&rgb[1], |v| round(255.0 - v));
            let y = round_batch(&rgb[2], |v| round(255.0 - v));
            let k = round_batch(&samples(3, start), &round);
            for (i, out) in out.chunks_exact_mut(4).enumerate() {
                out.copy_from_slice(&[c[i], m[i], y[i], k[i]]);
            }
        }),
        ColorModel::Gray | ColorModel::Rgb | ColorModel::Cmyk => {
            interleave(rows, out, round);
        }
    }
}

/// Converts a batch of pixels. Red ends up in the lowest byte, then green and
/// blue.
#[inline(always)]
fn batch_to_rgb(y: &[u8; BATCH], cb: &[u8; BATCH], cr: &[u8; BATCH]) -> [u32; BATCH] {
    let mut out = [0; BATCH];
    for i in 0..BATCH {
        let [r, g, b] = ycc_to_rgb(y[i], cb[i], cr[i]);
        out[i] = u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16;
    }
    out
}

/// Converts whole batches.
fn ycc_row_to_rgb(y: &[u8], cb: &[u8], cr: &[u8], out: &mut [u8]) {
    #[cfg(target_arch = "x86_64")]
    if crate::avx2::ycc_row_to_rgb(y, cb, cr, out) {
        return;
    }
    ycc_row_to_rgb_plain(y, cb, cr, out);
}

#[inline(never)]
fn ycc_row_to_rgb_plain(y: &[u8], cb: &[u8], cr: &[u8], out: &mut [u8]) {
    let samples = y.chunks_exact(BATCH).zip(cb.chunks_exact(BATCH));
    let samples = samples.zip(cr.chunks_exact(BATCH));
    for (out, ((y, cb), cr)) in out.chunks_exact_mut(3 * BATCH).zip(samples) {
        let mut pixels = [0; BATCH];
        for i in 0..BATCH {
            let [r, g, b] = ycc_to_rgb(y[i], cb[i], cr[i]);
            pixels[i] = u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16;
        }
        // Four pixels at once fill twelve bytes.
        for (out, p) in out.chunks_exact_mut(12).zip(pixels.chunks_exact(4)) {
            let low = u64::from(p[0]) | u64::from(p[1]) << 24 | u64::from(p[2]) << 48;
            out[..8].copy_from_slice(&low.to_le_bytes());
            out[8..].copy_from_slice(&(p[2] >> 16 | p[3] << 8).to_le_bytes());
        }
    }
}

/// Combines one row of each component into interleaved pixels.
pub fn convert_row(model: ColorModel, rows: &[&[u8]], out: &mut [u8]) {
    let rgb = |start: usize| {
        batch_to_rgb(
            &batch(rows[0], start, 0),
            &batch(rows[1], start, 0),
            &batch(rows[2], start, 0),
        )
    };
    match model {
        ColorModel::Gray => out.copy_from_slice(rows[0]),
        ColorModel::YCbCr => {
            let whole = out.len() / (3 * BATCH) * BATCH;
            let (out, last) = out.split_at_mut(3 * whole);
            ycc_row_to_rgb(rows[0], rows[1], rows[2], out);
            if !last.is_empty() {
                let mut buffer = [0; 3 * BATCH];
                let [y, cb, cr] = [0, 1, 2].map(|i| batch(rows[i], whole, 0));
                ycc_row_to_rgb(&y, &cb, &cr, &mut buffer);
                last.copy_from_slice(&buffer[..last.len()]);
            }
        }
        ColorModel::Ycck => in_batches::<u8, { 4 * BATCH }>(out, |start, out| {
            let pixels = rgb(start).into_iter().zip(batch(rows[3], start, 0));
            for (out, (rgb, k)) in out.chunks_exact_mut(4).zip(pixels) {
                out.copy_from_slice(&((rgb ^ 0xFF_FFFF) | u32::from(k) << 24).to_le_bytes());
            }
        }),
        ColorModel::Rgb | ColorModel::Cmyk => interleave(rows, out, |sample| sample),
    }
}

/// Puts each row in its channel.
fn interleave<S: Copy, T>(rows: &[&[S]], out: &mut [T], convert: impl Fn(S) -> T) {
    for (i, row) in rows.iter().enumerate() {
        for (out, &sample) in out.chunks_exact_mut(rows.len()).zip(*row) {
            out[i] = convert(sample);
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
            let centered = rgb.map(|v| f32::from(v) - 128.0);
            let [y, cb, cr] = rgb_to_ycc(centered).map(|v| (v + 128.0).round() as u8);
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

    /// Other processors have nothing to compare.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn avx2_gives_the_same_colors() {
        let ramp: Vec<u8> = (0..=255).collect();
        for luma in 0..=255 {
            // All pairs of the two color components, for some luma each.
            for cr in (luma % 5..=255).step_by(5) {
                let (y, cr) = ([luma as u8; 256], [cr as u8; 256]);
                let (mut fast, mut plain) = ([0; 768], [0; 768]);
                if !crate::avx2::ycc_row_to_rgb(&y, &ramp, &cr, &mut fast) {
                    return;
                }
                ycc_row_to_rgb_plain(&y, &ramp, &cr, &mut plain);
                assert_eq!(fast, plain);
            }
        }
    }
}
