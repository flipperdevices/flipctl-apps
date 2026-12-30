// Fields to frames: each new field woven with the latest field of the other parity, which the
// decoder tells (Video::field_lowered is the top field). The fields of the camera's picture are
// half a line apart and an FPV camera's OSD is not, so shown one by one either the picture or
// the text bobs by half a line; woven, neither does.
//
// Where the picture moves, the two fields disagree and woven they comb, so there the rows
// between are made from the new field alone: Sharp from four of its lines, which keeps more
// detail, Bob from the two next to it. Motion is told over time, by each field against the
// field of its own parity before it, and from one to the other the picture goes gradually.

use crate::dsp::video::{HEIGHT, WIDTH};

const ROW: usize = 3 * WIDTH;
/// Neighbours whose changes of brightness are added up to tell motion.
const NEAR: usize = 8;
/// The sum that is motion for sure, on a clean picture; `BLEND` below it nothing moves.
const MOTION: f32 = 96.0;
const BLEND: i16 = 64;
/// How much of a field's usual change, which is noise, goes on top of `MOTION`.
const NOISE: f32 = 1.5;
/// Differences between the fields left out: where brightness drifts they draw fine lines.
const CORE: i16 = 2;

pub struct Weave {
    /// The latest field of each parity, RGB lines, how much each pixel had changed since the
    /// one before it, and how many lines it has.
    fields: [Vec<u8>; 2],
    moved: [Vec<u8>; 2],
    lines: [usize; 2],
    /// Fields in, and the count when each parity last had one.
    count: u64,
    seen: [u64; 2],
    /// The change that a quarter of the pixels stay under: noise, as something always is still.
    noise: f32,
    frame: Vec<u8>,
}

impl Weave {
    pub fn new() -> Weave {
        let field = || vec![0; ROW * HEIGHT];
        let moved = || vec![u8::MAX; WIDTH * HEIGHT];
        Weave { fields: [field(), field()], moved: [moved(), moved()], lines: [0; 2], count: 0, seen: [0; 2], noise: 0.0, frame: field() }
    }

    /// One field (its `lines` lines, each repeated over the rows it covers in `image`, RGB
    /// WIDTH x HEIGHT) in, with its parity; the frame, RGB WIDTH x HEIGHT, out.
    pub fn process(&mut self, image: &[u8], lines: usize, lowered: bool, sharp: bool, out: &mut [u8]) {
        let (own, other) = (lowered as usize, !lowered as usize);
        self.count += 1;
        // Only the field two before can tell motion, and only the one just before be woven in:
        // with the parity misread, the other's lines are from seconds ago
        let known = self.lines[own] == lines && self.count - self.seen[own] == 2;
        let fresh = self.lines[other] == lines && self.count - self.seen[other] == 1;
        (self.seen[own], self.lines[own]) = (self.count, lines);
        let mut counts = [0u32; 256];
        for r in 0..lines {
            let new = &image[(r * HEIGHT / lines) * ROW..][..ROW];
            let old = &mut self.fields[own][r * ROW..][..ROW];
            let moved = &mut self.moved[own][r * WIDTH..][..WIDTH];
            if known {
                change(new, old, moved);
                moved.iter().step_by(NEAR).for_each(|&m| counts[usize::from(m)] += 1);
            } else {
                moved.fill(u8::MAX);
            }
            old.copy_from_slice(new);
        }
        if known {
            let (mut left, total) = (0, counts.iter().sum::<u32>());
            let usual = counts.iter().position(|&c| { left += c; left * 4 >= total }).unwrap_or(0);
            self.noise += 0.2 * (usual as f32 - self.noise);
        }
        let motion = (MOTION + NOISE * self.noise).min(255.0) as i16;
        let rows = 2 * lines;
        let straight = rows == HEIGHT;
        let frame = if straight { &mut *out } else { &mut self.frame[..rows * ROW] };
        for r in 0..lines {
            let (at, made) = if lowered { (2 * r, 2 * r + 1) } else { (2 * r + 1, 2 * r) };
            let line = |k: usize| &self.fields[own][k.min(lines - 1) * ROW..][..ROW];
            let moved = |k: usize| &self.moved[own][k.min(lines - 1) * WIDTH..][..WIDTH];
            frame[at * ROW..][..ROW].copy_from_slice(line(r));
            // The row made lies between lines r and r + 1 of the top field, r - 1 and r of the other
            let (a, b) = if lowered { (r, r + 1) } else { (r.saturating_sub(1), r) };
            let o = &mut frame[made * ROW..][..ROW];
            if sharp {
                between4(o, [line(a.saturating_sub(1)), line(a), line(b), line(b + 1)]);
            } else {
                between2(o, line(a), line(b));
            }
            if fresh {
                still(o, &self.fields[other][r * ROW..][..ROW], [moved(a), moved(b), &self.moved[other][r * WIDTH..][..WIDTH]], motion);
            }
        }
        // Out at HEIGHT rows: NTSC's 480 stretched
        if !straight {
            for y in 0..HEIGHT {
                out[y * ROW..][..ROW].copy_from_slice(&self.frame[(y * rows / HEIGHT) * ROW..][..ROW]);
            }
        }
    }
}

// The loops below go byte by byte in lockstep, no indexing: so they vectorize, as the back
// thread needs.

/// How much the brightness of the `NEAR` pixels around each changed, up to 255.
fn change(new: &[u8], old: &[u8], moved: &mut [u8]) {
    let mut d = [0u16; WIDTH + NEAR];
    for ((d, n), o) in d[NEAR / 2..].iter_mut().zip(new.chunks_exact(3)).zip(old.chunks_exact(3)) {
        let y = |p: &[u8]| (u16::from(p[0]) + 2 * u16::from(p[1]) + u16::from(p[2])) >> 2;
        *d = y(n).abs_diff(y(o));
    }
    let (first, last) = (d[NEAR / 2], d[NEAR / 2 + WIDTH - 1]);
    d[..NEAR / 2].fill(first);
    d[NEAR / 2 + WIDTH..].fill(last);
    // Sums of 2, of 4, of 8
    for step in [1, 2, 4] {
        for i in 0..d.len() - step {
            d[i] += d[i + step];
        }
    }
    for (m, d) in moved.iter_mut().zip(d) {
        *m = d.min(255) as u8;
    }
}

fn between2(out: &mut [u8], a: &[u8], b: &[u8]) {
    for ((o, &a), &b) in out.iter_mut().zip(a).zip(b) {
        *o = ((u16::from(a) + u16::from(b) + 1) >> 1) as u8;
    }
}

fn between4(out: &mut [u8], [a3, a, b, b3]: [&[u8]; 4]) {
    for ((((o, &a3), &a), &b), &b3) in out.iter_mut().zip(a3).zip(a).zip(b).zip(b3) {
        let v = 5 * (i16::from(a) + i16::from(b)) - i16::from(a3) - i16::from(b3);
        *o = ((v + 4) >> 3).clamp(0, 255) as u8;
    }
}

/// The other field's line `q` over the row made, as far as nothing moves there.
fn still(out: &mut [u8], q: &[u8], [m0, m1, m2]: [&[u8]; 3], motion: i16) {
    for ((((o, q), &m0), &m1), &m2) in out.chunks_exact_mut(3).zip(q.chunks_exact(3)).zip(m0).zip(m1).zip(m2) {
        let share = (motion - i16::from(m0.max(m1).max(m2))).clamp(0, BLEND);
        for (o, &q) in o.iter_mut().zip(q) {
            let was = i16::from(*o);
            let v = i16::from(q) - was;
            let v = v - v.clamp(-CORE, CORE);
            *o = (was + ((v * share + BLEND / 2) >> 6)) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A field of `frame` (HEIGHT rows): its even rows for the top field, odd for the bottom,
    /// each line repeated over two rows as the decoder draws it.
    fn field(frame: &[u8], top: bool) -> Vec<u8> {
        let mut image = vec![0; ROW * HEIGHT];
        for r in 0..HEIGHT / 2 {
            let src = &frame[(2 * r + !top as usize) * ROW..][..ROW];
            image[2 * r * ROW..][..ROW].copy_from_slice(src);
            image[(2 * r + 1) * ROW..][..ROW].copy_from_slice(src);
        }
        image
    }

    #[test]
    fn a_still_picture_comes_back_whole_text_and_all() {
        // A smooth gradient with a sharp bar a few rows tall, as text is: still, it is woven
        // whole once each parity has had two fields, to the differences left out
        let whole = |out: &[u8], frame: &[u8]| out.iter().zip(frame).all(|(a, b)| i16::from(a.abs_diff(*b)) <= CORE);
        let mut frame: Vec<u8> = (0..ROW * HEIGHT).map(|i| ((i / ROW) / 3) as u8).collect();
        for row in 300..309 {
            frame[row * ROW..][..ROW].fill(250);
        }
        let mut weave = Weave::new();
        let mut out = vec![0; ROW * HEIGHT];
        for top in [true, false, true, false, true] {
            weave.process(&field(&frame, top), HEIGHT / 2, top, true, &mut out);
        }
        assert!(whole(&out, &frame));
        weave.process(&field(&frame, false), HEIGHT / 2, false, true, &mut out);
        assert!(whole(&out, &frame));
    }

    #[test]
    fn a_field_of_one_parity_after_another_is_not_woven_with_an_old_one() {
        // Both parities once from a still picture, then the top parity only, from another:
        // the bottom field is old by then and none of it shows
        let (old, new) = (vec![40; ROW * HEIGHT], vec![200; ROW * HEIGHT]);
        let mut weave = Weave::new();
        let mut out = vec![0; ROW * HEIGHT];
        for top in [true, false] {
            weave.process(&field(&old, top), HEIGHT / 2, top, true, &mut out);
        }
        for _ in 0..4 {
            weave.process(&field(&new, true), HEIGHT / 2, true, true, &mut out);
        }
        assert!(out.iter().all(|&v| v == 200));
    }

    #[test]
    fn motion_is_interpolated_not_combed() {
        // A still picture, then a new top field from a different one: its lines are not woven
        // with the old bottom field's
        let (still, moved) = (vec![40; ROW * HEIGHT], vec![200; ROW * HEIGHT]);
        let mut weave = Weave::new();
        let mut out = vec![0; ROW * HEIGHT];
        for top in [true, false, true, false] {
            weave.process(&field(&still, top), HEIGHT / 2, top, true, &mut out);
        }
        weave.process(&field(&moved, true), HEIGHT / 2, true, true, &mut out);
        assert!(out.iter().all(|&v| v == 200));
    }

    #[test]
    fn a_moving_edge_is_made_from_four_lines() {
        // Every field new, a step half way down: it overshoots by an eighth on each side
        let mut weave = Weave::new();
        let mut out = vec![0; ROW * HEIGHT];
        let mut frame = vec![80; ROW * HEIGHT];
        frame[ROW * HEIGHT / 2..].fill(160);
        weave.process(&field(&frame, true), HEIGHT / 2, true, true, &mut out);
        let at = |r: usize| out[r * ROW];
        assert_eq!([at(284), at(285), at(286), at(287), at(288), at(289)], [80, 70, 80, 120, 160, 170]);
        weave.process(&field(&frame, true), HEIGHT / 2, true, false, &mut out);
        assert_eq!([out[285 * ROW], out[287 * ROW], out[289 * ROW]], [80, 120, 160]);
    }

    #[test]
    fn noise_leaves_a_still_picture_woven() {
        // Lines of the two fields far apart in brightness: interpolated, the odd rows would
        // be as dark as the even ones
        let mut seed = 1u32;
        let mut weave = Weave::new();
        let mut out = vec![0; ROW * HEIGHT];
        for n in 0..8 {
            let frame: Vec<u8> = (0..ROW * HEIGHT)
                .map(|i| {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    (if (i / ROW) % 2 == 0 { 80 } else { 160 }) + (seed >> 27) as u8
                })
                .collect();
            weave.process(&field(&frame, n % 2 == 0), HEIGHT / 2, n % 2 == 0, true, &mut out);
        }
        let mean = |odd: usize| (0..HEIGHT / 2).map(|r| u64::from(out[(2 * r + odd) * ROW + 900])).sum::<u64>() / (HEIGHT / 2) as u64;
        assert!((90..102).contains(&mean(0)) && (165..182).contains(&mean(1)), "{} {}", mean(0), mean(1));
    }
}
