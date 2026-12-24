//! Turns blocks on their side. Transforms work on eight columns side by side,
//! which the compiler makes vector instructions of, so rows have to become
//! columns in between.
//!
//! The obvious loops would do, but these are about twice as fast.

/// Writes `rows` to `out` with rows and columns swapped.
#[inline(always)]
pub fn transpose_i16(rows: &[[i16; 8]; 8], out: &mut [[i16; 8]; 8]) {
    // Two and two values trade places within words of four.
    const ODD: u64 = 0xFFFF_0000_FFFF_0000;
    const HIGH: u64 = 0xFFFF_FFFF_0000_0000;
    for (y, x) in [(0, 0), (0, 4), (4, 0), (4, 4)] {
        let word = |i: usize| {
            let row = &rows[y + i];
            (0..4).fold(0, |word, j| word | u64::from(row[x + j] as u16) << (16 * j))
        };
        let [a, b, c, d] = [word(0), word(1), word(2), word(3)];
        let (a, b) = (a & !ODD | (b & !ODD) << 16, (a & ODD) >> 16 | b & ODD);
        let (c, d) = (c & !ODD | (d & !ODD) << 16, (c & ODD) >> 16 | d & ODD);
        let columns = [
            a & !HIGH | c << 32,
            b & !HIGH | d << 32,
            a >> 32 | c & HIGH,
            b >> 32 | d & HIGH,
        ];
        for (i, column) in columns.into_iter().enumerate() {
            for j in 0..4 {
                out[x + i][y + j] = (column >> (16 * j)) as i16;
            }
        }
    }
}

/// Writes `rows` to `out` with rows and columns swapped.
#[inline(always)]
pub fn transpose_f32(rows: &[[f32; 8]; 8], out: &mut [[f32; 8]; 8]) {
    for (y, x) in [(0, 0), (0, 4), (4, 0), (4, 4)] {
        let part = |i: usize| {
            let row = &rows[y + i];
            [row[x], row[x + 1], row[x + 2], row[x + 3]]
        };
        let [a, b, c, d] = [part(0), part(1), part(2), part(3)];
        for i in 0..4 {
            out[x + i][y..y + 4].copy_from_slice(&[a[i], b[i], c[i], d[i]]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transposes() {
        for (y, x) in (0..64).map(|i| (i / 8, i % 8)) {
            let value = |y: usize, x: usize| (y as i16 * 8 + x as i16 - 32) * 1000;
            let rows = std::array::from_fn(|y| std::array::from_fn(|x| value(y, x)));
            let mut out = [[0; 8]; 8];
            transpose_i16(&rows, &mut out);
            assert_eq!(out[y][x], value(x, y));
            let rows = rows.map(|row| row.map(f32::from));
            let mut out = [[0.0; 8]; 8];
            transpose_f32(&rows, &mut out);
            assert_eq!(out[y][x], f32::from(value(x, y)));
        }
    }
}
