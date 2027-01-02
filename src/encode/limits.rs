//! Makes use of what decoders cut off.
//!
//! In white paper, black ink and strong colors, samples are at an end of their
//! range. Everything beyond that end looks the same, so blocks with such
//! samples can have the values there that take the fewest bits.

use super::fdct::{fdct_1d, SCALE};
use super::levels::{HIGHEST_DC, LOWEST_DC};
use super::quant::{Quantizer, Visibility};
use crate::color::{rgb_to_ycc, ycc_to_rgb_f32};
use crate::decode::idct::idct_1d_f32;
use crate::lanes::transpose_f32;

type Block = [[f32; 8]; 8];

/// Ends of the range of samples that are centered on zero.
const LOWEST: f32 = -128.0;
const HIGHEST: f32 = 127.0;

/// Steps of the search, by how far samples go towards what comes out of
/// quantization. The first go farther than that, so that whole coefficients
/// become unnecessary.
const PUSHES: [f32; 6] = [3.0, 2.6, 2.2, 1.8, 1.4, 1.0];
/// The same for color, which takes three times as long.
const PUSHES_COLOR: [f32; 4] = [3.0, 2.3, 1.7, 1.0];

/// Tells for each block of a strip, row by row, whether it has samples at an
/// end of the range.
pub fn at_ends(plane: &[f32], width: usize) -> impl Iterator<Item = bool> + '_ {
    plane
        .chunks_exact(width * 8)
        .flat_map(move |strip| (0..width / 8).map(move |x| (strip, x)))
        .map(move |(strip, x)| Room::new(&read(strip, width, x)).any_free())
}

/// Moves samples at an end of the range outwards, to where their blocks take
/// fewer bits. All other samples stay as they are.
///
/// Each plane is a strip of samples, `width` wide, with a quantizer and a
/// visibility for each block. Only the blocks that `at_ends` names can have
/// such samples. With `color`, the planes are Y, Cb and Cr of full resolution,
/// and the ends are those of RGB.
pub fn relax(
    planes: &mut [Vec<f32>],
    width: usize,
    at_ends: &[bool],
    visible: &[&[Visibility]],
    quantizers: &[Quantizer],
    color: bool,
) {
    let rough: Vec<Rough> = quantizers.iter().map(Rough::new).collect();
    let blocks = at_ends.iter().enumerate().filter(|&(_, &at_end)| at_end);
    for (index, _) in blocks {
        let x = index % (width / 8);
        let strip = index / (width / 8) * width * 8..;
        let price = |i: usize| quantizers[i].bit_price(visible[i][index]);
        if let (true, [y, cb, cr]) = (color, &mut *planes) {
            let mut strips = [y, cb, cr].map(|plane| &mut plane[strip.clone()]);
            let mut blocks = strips.each_ref().map(|strip| read(strip, width, x));
            if relax_color(&mut blocks, &rough, [price(0), price(1), price(2)]) {
                for (strip, block) in strips.iter_mut().zip(&blocks) {
                    write(strip, width, x, block);
                }
            }
        } else {
            for (i, plane) in planes.iter_mut().enumerate() {
                let strip = &mut plane[strip.clone()];
                let mut block = read(strip, width, x);
                if relax_block(&mut block, &rough[i], price(i)) {
                    write(strip, width, x, &block);
                }
            }
        }
    }
}

fn read(strip: &[f32], width: usize, x: usize) -> Block {
    let mut block = [[0.0; 8]; 8];
    for (row, line) in block.iter_mut().zip(strip.chunks_exact(width)) {
        row.copy_from_slice(&line[x * 8..][..8]);
    }
    block
}

fn write(strip: &mut [f32], width: usize, x: usize, block: &Block) {
    for (row, line) in block.iter().zip(strip.chunks_exact_mut(width)) {
        line[x * 8..][..8].copy_from_slice(row);
    }
}

/// Where the samples of a block may be: mostly only where they are, but those
/// at an end of the range also beyond it.
struct Room {
    from: Block,
    to: Block,
}

impl Room {
    fn new(samples: &Block) -> Self {
        // Some samples have been converted and are not exact.
        const CLOSE: f32 = 0.02;
        // Some decoders turn white into black where samples are more than 512
        // from the middle. Quantization can still add to this.
        const FAR: f32 = 250.0;
        let (mut from, mut to) = (*samples, *samples);
        for sample in from.as_flattened_mut() {
            *sample = if *sample < LOWEST + CLOSE {
                -FAR
            } else {
                *sample
            };
        }
        for sample in to.as_flattened_mut() {
            *sample = if *sample > HIGHEST - CLOSE {
                FAR
            } else {
                *sample
            };
        }
        Room { from, to }
    }

    #[inline(always)]
    fn is_free(&self, i: usize) -> bool {
        self.from.as_flattened()[i] < self.to.as_flattened()[i]
    }

    fn any_free(&self) -> bool {
        (0..64).fold(false, |any, i| any | self.is_free(i))
    }

    /// The allowed value that is closest.
    #[inline(always)]
    fn limit(&self, i: usize, value: f32) -> f32 {
        limit(
            value,
            self.from.as_flattened()[i],
            self.to.as_flattened()[i],
        )
    }
}

/// Like `clamp`, which checks its arguments and is slower for that.
#[inline(always)]
pub fn limit(value: f32, from: f32, to: f32) -> f32 {
    let value = if value > from { value } else { from };
    if value < to {
        value
    } else {
        to
    }
}

/// Compares blocks without branches, which is faster.
fn is_same(a: &Block, b: &Block) -> bool {
    let pairs = a.as_flattened().iter().zip(b.as_flattened());
    pairs.fold(true, |same, (a, b)| same & (a == b))
}

fn is_flat(block: &Block) -> bool {
    is_same(block, &[[block[0][0]; 8]; 8])
}

/// A stand-in for the real quantization that takes a fraction of the time.
///
/// The blocks in it are on their side, with horizontal frequencies from row to
/// row, because that is how they come out of the first transform.
struct Rough {
    /// What makes transformed samples multiples of the steps.
    factors: Block,
    /// What makes samples of these, apart from the transform.
    steps: Block,
    /// How much a bit price of 1 adds to the smallest value that does not
    /// become zero, in steps.
    dropped: Block,
    /// Largest and smallest DC level.
    dc: [f32; 2],
}

impl Rough {
    fn new(quantizer: &Quantizer) -> Self {
        // Zero in place of one saves about this many bits.
        const BITS: f32 = 5.0;
        let steps: Block =
            std::array::from_fn(|u| std::array::from_fn(|v| f32::from(quantizer.table[v * 8 + u])));
        let mut dropped: Block = std::array::from_fn(|u| {
            std::array::from_fn(|v| 0.5 * BITS / quantizer.weights[v * 8 + u])
        });
        // DC is only rounded.
        dropped[0][0] = 0.0;
        Rough {
            factors: steps.map(|row| row.map(|step| 1.0 / (SCALE * step))),
            steps: steps.map(|row| row.map(|step| step / SCALE)),
            dropped,
            dc: [LOWEST_DC, HIGHEST_DC],
        }
    }

    /// Sets `coefs` to about what the block has after quantization. Returns
    /// whether that is anything new.
    fn quantize(&self, block: &Block, bit_price: f32, coefs: &mut Block) -> bool {
        // Large enough that adding it rounds to whole numbers.
        const ROUND: f32 = 12_582_912.0;
        let (mut half, mut turned) = ([[0.0; 8]; 8], [[0.0; 8]; 8]);
        let mut new = [[0.0; 8]; 8];
        fdct_1d(block, &mut half);
        transpose_f32(&half, &mut turned);
        fdct_1d(&turned, &mut new);
        // One long loop, which the compiler makes vector instructions of.
        let tables = self.factors.as_flattened().iter();
        let tables = tables
            .zip(self.steps.as_flattened())
            .zip(self.dropped.as_flattened());
        for (new, ((factor, step), dropped)) in new.as_flattened_mut().iter_mut().zip(tables) {
            let value = *new * factor;
            let rounded = (value + ROUND - ROUND) * step;
            let smallest = 0.5 + bit_price * dropped;
            *new = if value.abs() < smallest { 0.0 } else { rounded };
        }
        // With a step of 1, files cannot hold all brightness beyond the ends.
        let step = self.steps[0][0];
        new[0][0] = limit(new[0][0], self.dc[0] * step, self.dc[1] * step);
        let is_new = !is_same(&new, coefs);
        *coefs = new;
        is_new
    }
}

/// Sets `samples` to what comes out of the coefficients.
fn transform_back(coefs: &Block, samples: &mut Block) {
    let (mut half, mut turned) = ([[0.0; 8]; 8], [[0.0; 8]; 8]);
    idct_1d_f32(coefs, &mut half);
    transpose_f32(&half, &mut turned);
    idct_1d_f32(&turned, samples);
}

/// Relaxes a block whose samples are cut off on their own. Returns whether it
/// has changed.
fn relax_block(block: &mut Block, rough: &Rough, bit_price: f32) -> bool {
    let room = Room::new(block);
    if !room.any_free() || is_flat(block) {
        return false;
    }
    let (mut coefs, mut seen) = ([[0.0; 8]; 8], [[0.0; 8]; 8]);
    for push in PUSHES {
        if !rough.quantize(block, bit_price, &mut coefs) {
            break;
        }
        transform_back(&coefs, &mut seen);
        let samples = block.as_flattened_mut().iter_mut();
        for (i, (sample, seen)) in samples.zip(seen.as_flattened()).enumerate() {
            *sample = room.limit(i, *sample + push * (seen - *sample));
        }
    }
    true
}

/// Relaxes blocks of Y, Cb and Cr that are cut off as RGB. Returns whether they
/// have changed.
fn relax_color(blocks: &mut [Block; 3], rough: &[Rough], bit_prices: [f32; 3]) -> bool {
    let mut seen = *blocks;
    change_colors(&mut seen, blocks, |_, _, color| ycc_to_rgb_f32(color));
    let rooms = [
        Room::new(&seen[0]),
        Room::new(&seen[1]),
        Room::new(&seen[2]),
    ];
    if !rooms.iter().any(Room::any_free) || blocks.iter().all(is_flat) {
        return false;
    }
    // Only white and black are at an end here.
    let luma_room = Room::new(&blocks[0]);
    let mut coefs = [[[0.0; 8]; 8]; 3];
    for push in PUSHES_COLOR {
        let mut is_new = false;
        for (i, coefs) in coefs.iter_mut().enumerate() {
            is_new |= rough[i].quantize(&blocks[i], bit_prices[i], coefs);
        }
        if !is_new {
            break;
        }
        for (coefs, seen) in coefs.iter().zip(&mut seen) {
            transform_back(coefs, seen);
        }
        change_colors(blocks, &seen, |i, [now, ..], [y, cb, cr]| {
            // Most decoders also cut off Y, Cb and Cr before they convert to
            // RGB. So errors in color do not get lost in what Y has too much.
            let [r, g, b] = ycc_to_rgb_f32([y, cb, cr].map(|v| limit(v, LOWEST, HIGHEST)));
            let [target, cb, cr] = rgb_to_ycc([
                rooms[0].limit(i, r),
                rooms[1].limit(i, g),
                rooms[2].limit(i, b),
            ]);
            let moved = luma_room.limit(i, now + push * (y - now));
            let is_free = luma_room.is_free(i);
            [
                if is_free {
                    moved
                } else {
                    limit(target, LOWEST, HIGHEST)
                },
                cb,
                cr,
            ]
        });
    }
    true
}

/// Changes the color of each pixel, given its index, the color that it has and
/// the one in `others`.
#[inline(always)]
fn change_colors(
    blocks: &mut [Block; 3],
    others: &[Block; 3],
    change: impl Fn(usize, [f32; 3], [f32; 3]) -> [f32; 3],
) {
    let [a, b, c] = blocks.each_mut().map(|block| block.as_flattened_mut());
    let [x, y, z] = others.each_ref().map(|block| block.as_flattened());
    let others = x.iter().zip(y).zip(z);
    let pixels = a.iter_mut().zip(b).zip(c).zip(others);
    for (i, (((a, b), c), ((x, y), z))) in pixels.enumerate() {
        [*a, *b, *c] = change(i, [*a, *b, *c], [*x, *y, *z]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::quant::{strength, visibility, Content, Kind};

    /// Samples of a strip with one block for each of `planes`.
    fn strips(planes: &[Block]) -> Vec<Vec<f32>> {
        planes.iter().map(|b| b.as_flattened().to_vec()).collect()
    }

    fn quantizers(quality: u8) -> Vec<Quantizer> {
        let content = Content {
            busy: 2.5,
            paper: 0.5,
        };
        [Kind::Luma, Kind::Cb, Kind::Cr]
            .map(|kind| Quantizer::new(kind, strength(quality, false), false, content))
            .into()
    }

    /// A black line with soft edges across white paper.
    fn line() -> Block {
        std::array::from_fn(|y| {
            std::array::from_fn(|x| match (2 * x + y).abs_diff(9) {
                0..=1 => LOWEST,
                2 => 10.0,
                _ => HIGHEST,
            })
        })
    }

    #[test]
    fn only_samples_at_the_ends_move() {
        let quantizers = quantizers(75);
        let mut planes = strips(&[line()]);
        let before = planes[0].clone();
        let visible = visibility(&before, 8);
        relax(&mut planes, 8, &[true], &[&visible], &quantizers, false);
        assert_ne!(planes[0], before);
        for (&now, &before) in planes[0].iter().zip(&before) {
            assert!(match before {
                HIGHEST => now >= before,
                LOWEST => now <= before,
                _ => now == before,
            });
        }
    }

    #[test]
    fn blocks_without_such_samples_stay() {
        let gray = line().map(|row| row.map(|sample| sample * 0.9));
        for block in [gray, [[HIGHEST; 8]; 8], [[LOWEST; 8]; 8]] {
            let mut planes = strips(&[block]);
            let visible = visibility(&planes[0], 8);
            relax(&mut planes, 8, &[true], &[&visible], &quantizers(50), false);
            assert_eq!(planes, strips(&[block]));
        }
    }

    #[test]
    fn colors_look_the_same_when_cut_off() {
        let rgb = |y: usize, x: usize| match (x / 3 + y / 2) % 4 {
            0 => [HIGHEST, LOWEST, LOWEST],
            1 => [HIGHEST, HIGHEST, LOWEST],
            2 => [-30.0, 90.0, 10.0],
            _ => [HIGHEST, 20.0, -40.0],
        };
        let mut blocks = [[[0.0; 8]; 8]; 3];
        for (y, x) in (0..64).map(|i| (i / 8, i % 8)) {
            for (block, value) in blocks.iter_mut().zip(rgb_to_ycc(rgb(y, x))) {
                block[y][x] = value;
            }
        }
        let mut planes = strips(&blocks);
        let visible = visibility(&planes[0], 8);
        relax(
            &mut planes,
            8,
            &[true],
            &[&visible[..]; 3],
            &quantizers(60),
            true,
        );
        assert_ne!(planes, strips(&blocks));
        for (i, (y, x)) in (0..64).map(|i| (i, (i / 8, i % 8))) {
            let now = ycc_to_rgb_f32([planes[0][i], planes[1][i], planes[2][i]]);
            for (now, want) in now.into_iter().zip(rgb(y, x)) {
                // Not exact where Y would have to be at an end too.
                assert!((limit(now, LOWEST, HIGHEST) - want).abs() < 5.0);
            }
        }
    }
}
