//! The noise filter, for one field: what it does to a picture comes from that field alone, so
//! nothing trails or lags.
//!
//! Brightness: each pixel goes to the mean of the 5 x 3 around it, as far as those differ by no
//! more than noise makes them. Colour: over 20 x 5 blocks it is taken to follow brightness, as
//! it does within anything of one colour, by a fitted line; what does not fit is noise.

use super::video::{CHROMA, HEIGHT, WIDTH};

const LINES: usize = HEIGHT / 2;
/// Pixels a colour cell is wide, and cells a line has.
const CELL: usize = 8;
const CELLS: usize = WIDTH / CELL;
/// Cells a block is wide, lines it is tall, and samples it has.
const SPAN: usize = 5;
const BLOCK: f32 = (SPAN * SPAN) as f32;
/// The sum of the 15 differences from the mean that is noise alone, and over how much more it
/// becomes detail, in noise.
const FLAT: f32 = 10.5;
const DETAIL: f32 = 19.5;
/// Noise, in grey levels, from which colour is all fitted.
const COLOUR_FULL: f32 = 10.0;

/// A cell's brightness and colours, and their products, that a line is fitted by.
type Sums = [[f32; CELLS]; 6];

pub struct NoiseFilter {
    clean: Vec<u8>,
    sums: Vec<Sums>,
}

impl NoiseFilter {
    pub fn new() -> NoiseFilter {
        NoiseFilter { clean: vec![0; WIDTH * LINES], sums: vec![[[0.0; CELLS]; 6]; LINES] }
    }

    /// A field's `lines` lines: brightness, WIDTH pixels of each, and U and V, CHROMA of each.
    /// `noise` is in grey levels.
    pub fn process(&mut self, luma: &mut Vec<u8>, chroma: &mut [Vec<f32>; 2], lines: usize, noise: f32) {
        let noise = noise.clamp(1.7, 100.0);
        for r in 0..lines {
            let row = |r: usize| &luma[r * WIDTH..][..WIDTH];
            brightness([row(r.saturating_sub(1)), row(r), row((r + 1).min(lines - 1))], noise, &mut self.clean[r * WIDTH..][..WIDTH]);
        }
        std::mem::swap(luma, &mut self.clean);
        for r in 0..lines {
            cells(&luma[r * WIDTH..][..WIDTH], [0, 1].map(|c| &chroma[c][r * CHROMA..][..CHROMA]), &mut self.sums[r]);
        }
        let share = (noise / COLOUR_FULL).min(1.0);
        for r in 0..lines {
            let near = [-2, -1, 0, 1, 2].map(|d: isize| &self.sums[r.saturating_add_signed(d).min(lines - 1)]);
            let fits = fit(near, noise);
            for (c, plane) in chroma.iter_mut().enumerate() {
                colour(&luma[r * WIDTH..][..WIDTH], &fits[2 * c], &fits[2 * c + 1], share, &mut plane[r * CHROMA..][..CHROMA]);
            }
        }
    }
}

/// `x` in the middle of `M`, its ends repeated either side.
fn padded<T: Copy + Default, const M: usize>(x: &[T]) -> [T; M] {
    let mut out = [T::default(); M];
    let side = (M - x.len()) / 2;
    out[..side].fill(x[0]);
    out[side..side + x.len()].copy_from_slice(x);
    out[side + x.len()..].fill(x[x.len() - 1]);
    out
}

/// The sum of how far four times each of the 5 x 3 pixels around one is from `mean`.
#[cfg(target_arch = "aarch64")]
fn strays(p: &[[u8; WIDTH + 4]; 3], mean: &[u16; WIDTH]) -> [u16; WIDTH] {
    use std::arch::aarch64::*;
    const _: () = assert!(WIDTH % 8 == 0);
    let mut far = [0u16; WIDTH];
    for i in (0..WIDTH).step_by(8) {
        // SAFETY: i + 8 is at most WIDTH, and the rows have 4 more
        unsafe {
            let m = vld1q_u16(mean.as_ptr().add(i));
            let mut sum = vdupq_n_u16(0);
            for row in p {
                for k in 0..5 {
                    sum = vabaq_u16(sum, vshll_n_u8::<2>(vld1_u8(row.as_ptr().add(i + k))), m);
                }
            }
            vst1q_u16(far.as_mut_ptr().add(i), sum);
        }
    }
    far
}

#[cfg(not(target_arch = "aarch64"))]
fn strays(p: &[[u8; WIDTH + 4]; 3], mean: &[u16; WIDTH]) -> [u16; WIDTH] {
    std::array::from_fn(|i| p.iter().flat_map(|row| &row[i..i + 5]).map(|&v| (4 * u16::from(v)).abs_diff(mean[i])).sum())
}

fn brightness(rows: [&[u8]; 3], noise: f32, out: &mut [u8]) {
    const M: usize = WIDTH + 4;
    let p: [[u8; M]; 3] = rows.map(padded);
    let mut column = [0u16; M];
    for i in 0..M {
        column[i] = u16::from(p[0][i]) + u16::from(p[1][i]) + u16::from(p[2][i]);
    }
    // Four times the mean, and the sum of how far four times each is from it
    let mut mean = [0u16; WIDTH];
    for (m, c) in mean.iter_mut().zip(column.windows(5)) {
        let c: &[u16; 5] = c.try_into().unwrap();
        let s = c[0] + c[1] + c[2] + c[3] + c[4];
        *m = ((u32::from(s) * 17476 + 32768) >> 16) as u16;
    }
    let far = strays(&p, &mean);
    // How much of itself a pixel keeps, in 32nds, and what it takes of the mean: both then
    // over the 5 around it, and all in 16 bits
    let floor = (4.0 * FLAT * noise) as u16;
    let slope = (65536.0 * 32.0 / (4.0 * DETAIL * noise)) as u32;
    let (mut own, mut pull) = ([0u16; WIDTH], [0u16; WIDTH]);
    for (((own, pull), &far), &mean) in own.iter_mut().zip(&mut pull).zip(&far).zip(&mean) {
        let g = ((u32::from(far.saturating_sub(floor)) * slope) >> 16).min(32) as u16;
        (*own, *pull) = (g, (mean * (32 - g) + 2) >> 2);
    }
    let (own, pull): ([u16; M], [u16; M]) = (padded(&own), padded(&pull));
    for (((o, own), pull), &p) in out.iter_mut().zip(own.windows(5)).zip(pull.windows(5)).zip(&p[1][2..]) {
        let (own, pull): (&[u16; 5], &[u16; 5]) = (own.try_into().unwrap(), pull.try_into().unwrap());
        let g = own[0] + own[1] + own[2] + own[3] + own[4];
        let h = pull[0] + pull[1] + pull[2] + pull[3] + pull[4];
        // By 160
        *o = ((u32::from(g * u16::from(p) + h + 80) * 52429) >> 23).min(255) as u8;
    }
}

/// The means of each cell of a line: brightness, U, V; then their products.
fn cells(luma: &[u8], [u, v]: [&[f32]; 2], sums: &mut Sums) {
    let cells = luma.chunks_exact(CELL).zip(u.chunks_exact(CELL / 2)).zip(v.chunks_exact(CELL / 2));
    for (j, ((l, u), v)) in cells.enumerate() {
        let l = l.iter().map(|&l| u16::from(l)).sum::<u16>() as f32 / CELL as f32;
        let mean = |x: &[f32]| x.iter().sum::<f32>() / (CELL / 2) as f32;
        let (u, v) = (mean(u), mean(v));
        for (s, v) in sums.iter_mut().zip([l, u, v, l * l, l * u, l * v]) {
            s[j] = v;
        }
    }
}

/// Lines through the blocks: per cell, U and then V as slope and offset, smoothed over
/// the blocks around it.
fn fit(rows: [&Sums; SPAN], noise: f32) -> [[f32; CELLS + 2]; 4] {
    const M: usize = CELLS + SPAN - 1;
    let sum = |x: [f32; CELLS]| {
        let x: [f32; M] = padded(&x);
        let mut out = [0f32; CELLS];
        for (o, x) in out.iter_mut().zip(x.windows(5)) {
            let x: &[f32; 5] = x.try_into().unwrap();
            *o = x[0] + x[1] + x[2] + x[3] + x[4];
        }
        out
    };
    let s: [[f32; CELLS]; 6] = std::array::from_fn(|k| {
        let mut x = [0f32; CELLS];
        for row in rows {
            for (x, v) in x.iter_mut().zip(row[k]) {
                *x += v;
            }
        }
        sum(x)
    });
    // Brightness that varies by no more than its noise tells nothing of colour
    let least = 1.0 + 0.0625 * noise * noise;
    let mut lines = [[0f32; CELLS]; 4];
    for j in 0..CELLS {
        let l = s[0][j] / BLOCK;
        let over = 1.0 / (s[3][j] / BLOCK - l * l + least);
        for c in 0..2 {
            let z = s[1 + c][j] / BLOCK;
            let k = (s[4 + c][j] / BLOCK - l * z) * over;
            lines[2 * c][j] = k;
            lines[2 * c + 1][j] = z - k * l;
        }
    }
    lines.map(|x| padded(&sum(x).map(|v| v / SPAN as f32)))
}

/// Colour has a value for each two pixels: how far those of a cell are from its middle, in
/// cells, the first half towards the cell before, the second towards the next.
const ASIDE: [f32; CELL / 2] = [0.375, 0.125, 0.125, 0.375];

fn colour(luma: &[u8], slope: &[f32; CELLS + 2], offset: &[f32; CELLS + 2], share: f32, out: &mut [f32]) {
    // Plane by plane, which vectorizes
    let along = |x: &[f32; CELLS + 2]| {
        let mut row = [0f32; CHROMA];
        for (cell, x) in row.chunks_exact_mut(CELL / 2).zip(x.windows(3)) {
            let (before, after) = (x[0] - x[1], x[2] - x[1]);
            for (c, (a, near)) in cell.iter_mut().zip(ASIDE.iter().zip([before, before, after, after])) {
                *c = x[1] + a * near;
            }
        }
        row
    };
    let (k, o) = (along(slope), along(offset));
    for (((out, l), k), o) in out.iter_mut().zip(luma.chunks_exact(2)).zip(&k).zip(&o) {
        let l = 0.5 * f32::from(u16::from(l[0]) + u16::from(l[1]));
        *out += share * (k * l + o - *out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A field of two colours side by side with `noise` on each plane, and itself without.
    fn field(noise: f32) -> [(Vec<u8>, [Vec<f32>; 2]); 2] {
        let mut seed = 1u32;
        let mut stray = |k: f32| {
            let sum: f32 = (0..6).map(|_| { seed = seed.wrapping_mul(1664525).wrapping_add(1013904223); (seed >> 16) as f32 / 65536.0 - 0.5 }).sum();
            1.41 * k * sum
        };
        [0.0, noise].map(|k| {
            let luma = (0..WIDTH * LINES).map(|i| (if i % WIDTH < WIDTH / 2 { 110.0 } else { 90.0 } + stray(k)) as u8).collect();
            let chroma = [-1.0, 1.0].map(|s| (0..CHROMA * LINES).map(|i| if i % CHROMA < CHROMA / 2 { 40.0 * s } else { -40.0 * s } + stray(k)).collect());
            (luma, chroma)
        })
    }

    fn off(a: &(Vec<u8>, [Vec<f32>; 2]), b: &(Vec<u8>, [Vec<f32>; 2])) -> [f32; 2] {
        let luma: f32 = a.0.iter().zip(&b.0).map(|(a, b)| (f32::from(*a) - f32::from(*b)).powi(2)).sum();
        let chroma: f32 = a.1[0].iter().zip(&b.1[0]).map(|(a, b)| (a - b).powi(2)).sum();
        [luma / a.0.len() as f32, chroma / a.1[0].len() as f32].map(f32::sqrt)
    }

    #[test]
    fn noise_goes_and_edges_stay() {
        let [clean, noisy] = field(9.0);
        let mut out = noisy.clone();
        NoiseFilter::new().process(&mut out.0, &mut out.1, LINES, 9.0);
        let (was, is) = (off(&noisy, &clean), off(&out, &clean));
        assert!(is[0] < 0.45 * was[0] && is[1] < 0.6 * was[1], "{is:?} {was:?}");
        // The colours still change within a few pixels of the edge
        let at = |x: usize| out.1[0][100 * CHROMA + x];
        assert!(at(CHROMA / 2 - 6) < -20.0 && at(CHROMA / 2 + 6) > 20.0, "{} {}", at(CHROMA / 2 - 6), at(CHROMA / 2 + 6));
    }

    #[test]
    fn a_clean_picture_hardly_changes() {
        let [clean, _] = field(0.0);
        let mut out = clean.clone();
        NoiseFilter::new().process(&mut out.0, &mut out.1, LINES, 0.0);
        let is = off(&out, &clean);
        assert!(is[0] < 1.0 && is[1] < 4.0, "{is:?}");
    }
}
