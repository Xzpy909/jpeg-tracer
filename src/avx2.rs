//! The slowest steps of decoding, written with the AVX2 instructions that most
//! x86-64 processors have. The compiler can't use them by itself, because the
//! crate also has to run on processors without them.
//!
//! This is the only file with unsafe code: three calls, one for each step.
//! Calling a function that uses AVX2 is only sound on a processor that has it,
//! so each call comes right after a check for that. Nothing in here uses
//! pointers. Data goes through references and slices with the usual checks.
//!
//! Each step gives exactly the same results as the plain code that calls it,
//! and returns false without doing anything if the processor lacks AVX2.

use std::arch::is_x86_feature_detected;
use std::arch::x86_64::*;

/// Number of pixels that are converted side by side.
const BATCH: usize = 16;

/// Does the same as `decode::idct::idct_full`.
#[inline]
#[allow(unsafe_code)]
pub fn idct(coefs: &[i16; 64], quant: &[u16; 64], out: &mut [u8], stride: usize) -> bool {
    let supported = is_x86_feature_detected!("avx2");
    if supported {
        // SAFETY: the processor has AVX2.
        unsafe { idct_avx2(coefs, quant, out, stride) };
    }
    supported
}

/// Does the same as `color::ycc_row_to_rgb`.
#[inline]
#[allow(unsafe_code)]
pub fn ycc_row_to_rgb(y: &[u8], cb: &[u8], cr: &[u8], out: &mut [u8]) -> bool {
    let supported = is_x86_feature_detected!("avx2");
    if supported {
        // SAFETY: the processor has AVX2.
        unsafe { ycc_row_to_rgb_avx2(y, cb, cr, out) };
    }
    supported
}

/// Does the same as `decode::upsample::double_inner`, as far as there are
/// whole batches. Returns how many input samples it has finished.
#[inline]
#[allow(unsafe_code)]
pub fn double_inner<const LEFT: u16, const RIGHT: u16, const SHIFT: u32>(
    input: &[u16],
    out: &mut [u8],
) -> usize {
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the processor has AVX2.
        unsafe { double_inner_avx2::<LEFT, RIGHT, SHIFT>(input, out) }
    } else {
        0
    }
}

/// Loads 16 samples as 16-bit values.
#[inline]
#[target_feature(enable = "avx2")]
fn load_u8(from: &[u8]) -> __m256i {
    let (low, high) = from.split_at(8);
    let word = |bytes: &[u8]| bytes.first_chunk().map_or(0, |b| i64::from_le_bytes(*b));
    _mm256_cvtepu8_epi16(_mm_set_epi64x(word(high), word(low)))
}

/// The lower and the upper eight bytes of `value`.
#[inline]
#[target_feature(enable = "avx2")]
fn bytes(value: __m128i) -> [[u8; 8]; 2] {
    [_mm_cvtsi128_si64(value), _mm_extract_epi64::<1>(value)].map(i64::to_le_bytes)
}

/// The compiler makes a single instruction of this.
#[inline]
#[target_feature(enable = "avx2")]
fn load_i16(v: &[i16; 16]) -> __m256i {
    _mm256_setr_epi16(
        v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7], v[8], v[9], v[10], v[11], v[12], v[13],
        v[14], v[15],
    )
}

#[inline]
#[target_feature(enable = "avx2")]
fn load_u16(v: &[u16; 16]) -> __m256i {
    load_i16(&v.map(|v| v as i16))
}

#[inline]
#[target_feature(enable = "avx2")]
fn halves(v: __m256i) -> [__m128i; 2] {
    [_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v)]
}

/// Two 16-bit factors for `_mm256_madd_epi16`, over and over.
#[inline]
#[target_feature(enable = "avx2")]
fn factors(a: i32, b: i32) -> __m256i {
    _mm256_set1_epi32((a & 0xFFFF) | (b << 16))
}

#[target_feature(enable = "avx2")]
fn ycc_row_to_rgb_avx2(y: &[u8], cb: &[u8], cr: &[u8], out: &mut [u8]) {
    // See `color::ycc_to_rgb` for the arithmetic.
    let scale = |value: __m256i, factor: i16| {
        let doubled = _mm256_mulhi_epi16(_mm256_add_epi16(value, value), _mm256_set1_epi16(factor));
        _mm256_srai_epi16::<1>(_mm256_add_epi16(doubled, _mm256_set1_epi16(1)))
    };
    let green = |cb_cr: __m256i| {
        let sum = _mm256_madd_epi16(cb_cr, factors(-22554, 65536 - 46802));
        _mm256_srai_epi32::<16>(_mm256_add_epi32(sum, _mm256_set1_epi32(1 << 15)))
    };
    let clamp = |value: __m256i| {
        let [low, high] = halves(value);
        _mm_packus_epi16(low, high)
    };

    // Moves the bytes of one color to where they belong in the output, all
    // three registers of it in one. The masks then pick green and blue in the
    // first register, and what comes second and third in the other two.
    let red_order = _mm_setr_epi8(0, 11, 6, 1, 12, 7, 2, 13, 8, 3, 14, 9, 4, 15, 10, 5);
    let green_order = _mm_setr_epi8(5, 0, 11, 6, 1, 12, 7, 2, 13, 8, 3, 14, 9, 4, 15, 10);
    let blue_order = _mm_setr_epi8(10, 5, 0, 11, 6, 1, 12, 7, 2, 13, 8, 3, 14, 9, 4, 15);
    let second = _mm_setr_epi8(0, -1, 0, 0, -1, 0, 0, -1, 0, 0, -1, 0, 0, -1, 0, 0);
    let third = _mm_setr_epi8(0, 0, -1, 0, 0, -1, 0, 0, -1, 0, 0, -1, 0, 0, -1, 0);
    let mix = |a, b, c| _mm_blendv_epi8(_mm_blendv_epi8(a, b, second), c, third);

    let samples = y.chunks_exact(BATCH).zip(cb.chunks_exact(BATCH));
    let samples = samples.zip(cr.chunks_exact(BATCH));
    for (out, ((y, cb), cr)) in out.chunks_exact_mut(3 * BATCH).zip(samples) {
        let center = _mm256_set1_epi16(128);
        let y = load_u8(y);
        let cb = _mm256_sub_epi16(load_u8(cb), center);
        let cr = _mm256_sub_epi16(load_u8(cr), center);

        let r = _mm256_add_epi16(y, cr);
        let r = _mm256_add_epi16(r, scale(cr, (91881 - 65536) as i16));
        let g = _mm256_packs_epi32(
            green(_mm256_unpacklo_epi16(cb, cr)),
            green(_mm256_unpackhi_epi16(cb, cr)),
        );
        let g = _mm256_add_epi16(_mm256_sub_epi16(y, cr), g);
        let b = _mm256_add_epi16(y, _mm256_add_epi16(cb, cb));
        let b = _mm256_add_epi16(b, scale(cb, (116130 - 2 * 65536) as i16));

        let r = _mm_shuffle_epi8(clamp(r), red_order);
        let g = _mm_shuffle_epi8(clamp(g), green_order);
        let b = _mm_shuffle_epi8(clamp(b), blue_order);
        let pixels = [mix(r, g, b), mix(g, b, r), mix(b, r, g)];
        for (out, value) in out.chunks_exact_mut(16).zip(pixels) {
            out.copy_from_slice(bytes(value).as_flattened());
        }
    }
}

#[target_feature(enable = "avx2")]
fn double_inner_avx2<const LEFT: u16, const RIGHT: u16, const SHIFT: u32>(
    input: &[u16],
    out: &mut [u8],
) -> usize {
    let round = |sum: __m256i, bias: u16| {
        let sum = _mm256_add_epi16(sum, _mm256_set1_epi16(bias as i16));
        _mm256_srl_epi16(sum, _mm_cvtsi32_si128(SHIFT as i32))
    };
    let mut done = 0;
    for out in out.chunks_exact_mut(2 * BATCH) {
        let input = &input[done..];
        let (Some(before), Some(near), Some(after)) = (
            input.first_chunk(),
            input.get(1..).and_then(<[u16]>::first_chunk),
            input.get(2..).and_then(<[u16]>::first_chunk),
        ) else {
            break;
        };
        let near = _mm256_mullo_epi16(load_u16(near), _mm256_set1_epi16(3));
        let left = round(_mm256_add_epi16(near, load_u16(before)), LEFT);
        let right = round(_mm256_add_epi16(near, load_u16(after)), RIGHT);
        let pairs = halves(_mm256_or_si256(left, _mm256_slli_epi16::<8>(right)));
        for (out, pairs) in out.chunks_exact_mut(16).zip(pairs) {
            out.copy_from_slice(bytes(pairs).as_flattened());
        }
        done += BATCH;
    }
    done
}

/// See `decode::idct` for the method and the limits.
#[target_feature(enable = "avx2")]
fn idct_avx2(coefs: &[i16; 64], quant: &[u16; 64], out: &mut [u8], stride: usize) {
    use crate::decode::idct::{COEF_LIMIT, FRACTION_BITS, PASS1_BITS, PASS1_LIMIT};
    const SHIFT1: i32 = (FRACTION_BITS - PASS1_BITS) as i32;
    const SHIFT2: i32 = (FRACTION_BITS + PASS1_BITS + 3) as i32;

    let mut rows = [_mm_setzero_si128(); 8];
    let pairs = coefs.chunks_exact(16).zip(quant.chunks_exact(16));
    for (rows, (coefs, quant)) in rows.chunks_exact_mut(2).zip(pairs) {
        let (Some(coefs), Some(quant)) = (coefs.first_chunk(), quant.first_chunk()) else {
            return;
        };
        let coefs = load_i16(coefs);
        let quant = _mm256_min_epu16(load_u16(quant), _mm256_set1_epi16(i16::MAX));
        let low = _mm256_mullo_epi16(coefs, quant);
        let high = _mm256_mulhi_epi16(coefs, quant);
        let products = _mm256_packs_epi32(
            _mm256_unpacklo_epi16(low, high),
            _mm256_unpackhi_epi16(low, high),
        );
        rows.copy_from_slice(&halves(limit(products, COEF_LIMIT)));
    }

    let columns = transpose(idct_1d::<SHIFT1>(rows, PASS1_LIMIT));
    let [c04, c15, c26, c37] = columns.map(|pair| halves(pair));
    let columns = [
        c04[0], c15[0], c26[0], c37[0], c04[1], c15[1], c26[1], c37[1],
    ];
    let rows = transpose(idct_1d::<SHIFT2>(columns, i16::MAX));
    let [r04, r15, r26, r37] = rows.map(|pair| _mm256_adds_epi16(pair, _mm256_set1_epi16(128)));
    let [r01, r45] = halves(_mm256_packus_epi16(r04, r15));
    let [r23, r67] = halves(_mm256_packus_epi16(r26, r37));

    let samples = [bytes(r01), bytes(r23), bytes(r45), bytes(r67)];
    for (out, row) in out.chunks_mut(stride).zip(samples.as_flattened()) {
        out[..8].copy_from_slice(row);
    }
}

#[inline]
#[target_feature(enable = "avx2")]
fn limit(values: __m256i, limit: i16) -> __m256i {
    let values = _mm256_min_epi16(values, _mm256_set1_epi16(limit));
    _mm256_max_epi16(values, _mm256_set1_epi16(-limit))
}

/// Does the same as `decode::idct::idct_1d`. Returns rows 0 and 4, 1 and 5, 2
/// and 6, 3 and 7, with the left half of both in the lower half of a register
/// and the right half of both in the upper one.
#[inline]
#[target_feature(enable = "avx2")]
fn idct_1d<const SHIFT: i32>(s: [__m128i; 8], max: i16) -> [__m256i; 4] {
    use crate::decode::idct::FRACTION_BITS;
    let add = |a, b| _mm256_add_epi32(a, b);
    let sub = |a, b| _mm256_sub_epi32(a, b);
    let zip = |a, b| {
        let low = _mm256_castsi128_si256(_mm_unpacklo_epi16(a, b));
        _mm256_inserti128_si256::<1>(low, _mm_unpackhi_epi16(a, b))
    };
    let rotate = |zipped, fa, fb| _mm256_madd_epi16(zipped, factors(fa, fb));

    // Rounding is the same for all outputs, so it goes in here.
    let half = _mm256_set1_epi32(1 << (SHIFT - 1));
    let scale = |v| {
        let v = _mm256_slli_epi32::<{ FRACTION_BITS as i32 }>(_mm256_cvtepi16_epi32(v));
        add(v, half)
    };
    let s26 = zip(s[2], s[6]);
    let e2 = rotate(s26, 4433, 4433 - 15137);
    let e3 = rotate(s26, 4433 + 6270, 4433);
    let e0 = scale(_mm_add_epi16(s[0], s[4]));
    let e1 = scale(_mm_sub_epi16(s[0], s[4]));
    let even = [add(e0, e3), add(e1, e2), sub(e1, e2), sub(e0, e3)];

    let sums = zip(_mm_add_epi16(s[3], s[7]), _mm_add_epi16(s[1], s[5]));
    let z37 = rotate(sums, 9633 - 16069, 9633);
    let z15 = rotate(sums, 9633, 9633 - 3196);
    let (s17, s35) = (zip(s[1], s[7]), zip(s[3], s[5]));
    let odd = [
        add(z15, rotate(s17, 12299 - 7373, -7373)),
        add(z37, rotate(s35, 25172 - 20995, -20995)),
        add(z15, rotate(s35, -20995, 16819 - 20995)),
        add(z37, rotate(s17, -7373, 2446 - 7373)),
    ];

    let output = |a, b| {
        let (a, b) = (_mm256_srai_epi32::<SHIFT>(a), _mm256_srai_epi32::<SHIFT>(b));
        limit(_mm256_packs_epi32(a, b), max)
    };
    [
        output(add(even[0], odd[0]), sub(even[3], odd[3])),
        output(add(even[1], odd[1]), sub(even[2], odd[2])),
        output(add(even[2], odd[2]), sub(even[1], odd[1])),
        output(add(even[3], odd[3]), sub(even[0], odd[0])),
    ]
}

/// Takes rows the way `idct_1d` returns them. Returns columns 0 and 4, 1 and 5,
/// 2 and 6, 3 and 7, each a half of a register.
#[inline]
#[target_feature(enable = "avx2")]
fn transpose([r04, r15, r26, r37]: [__m256i; 4]) -> [__m256i; 4] {
    let (r01, r45) = (
        _mm256_unpacklo_epi16(r04, r15),
        _mm256_unpackhi_epi16(r04, r15),
    );
    let (r23, r67) = (
        _mm256_unpacklo_epi16(r26, r37),
        _mm256_unpackhi_epi16(r26, r37),
    );
    let (top01, top23) = (
        _mm256_unpacklo_epi32(r01, r23),
        _mm256_unpackhi_epi32(r01, r23),
    );
    let (bottom01, bottom23) = (
        _mm256_unpacklo_epi32(r45, r67),
        _mm256_unpackhi_epi32(r45, r67),
    );
    [
        _mm256_unpacklo_epi64(top01, bottom01),
        _mm256_unpackhi_epi64(top01, bottom01),
        _mm256_unpacklo_epi64(top23, bottom23),
        _mm256_unpackhi_epi64(top23, bottom23),
    ]
}
