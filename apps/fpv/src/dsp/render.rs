//! A field's lines to its picture: what noise broke mended, fine detail told from colour,
//! sharpness, the noise filter, and brightness, contrast and saturation.
//!
//! Everything here works on one field, but for what tells a speck from a small bright thing:
//! that was there in the field before as well.

use super::halfband::low_pass;
use super::noise::NoiseFilter;
use super::video::{CHROMA, HEIGHT, PICTURE_SAMPLES, WIDTH};

/// Samples a line has here, SIDE of them before the picture and after it.
pub const SPAN: usize = PICTURE_SAMPLES + 2 * SIDE;
pub const SIDE: usize = 8;
pub const LINES: usize = HEIGHT / 2;
type Line = [f32; SPAN];

/// Detail near the colour carrier, which the brightness filter took out with it, back to a
/// flat response: half of a symmetric filter from its middle, for NTSC and for PAL.
const BACK: [[f32; 8]; 2] = [
    [0.7272, 0.0850, 0.0510, 0.3178, 0.1675, 0.2598, 0.0974, 0.0715],
    [0.1001, -0.6105, -0.4053, -0.1323, -0.2864, -0.2175, -0.1335, 0.0622],
];
/// Its noise, in that of brightness; and the noise from which the comb fades out, as a weak
/// signal's clicks ring in the band, and is gone.
const BAND_NOISE: f32 = 1.5;
const COMBED: (f32, f32) = (4.0, 8.0);
/// Coring of the detail: by its noise, and by what the lines disagree in.
const CORE: f32 = 0.3;
const DISAGREE: f32 = 0.157;
/// Noise in grey levels up to which any detail counts, and from which only what stands out.
const GATED: (f32, f32) = (0.8, 1.6);

/// What Sharpness at 50% adds: +0.3 dB at 1 MHz, 2.9 at 2, 4.4 at 2.75, 4.9 at 3.2, and little
/// from 4.8.
const DETAIL: [f32; 6] = [0.3527, -0.1141, -0.1360, 0.0801, -0.0261, 0.0198];
/// Noise, in grey levels, up to which it adds all of that, and from which none.
const DETAIL_NOISE: (f32, f32) = (5.0, 10.0);

/// Steps of brightness across a colour sample, in grey levels, from which its colour fades, and
/// from which there is none: such edges read as colours of their own.
const EDGE: (f32, f32) = (24.0, 152.0);

/// A speck stands out of the lines above and below by this many times the noise, and by this
/// many grey levels at least; its skirt by this share of that; and is this wide at most.
const SPECK: f32 = 4.0;
const SPECK_LEAST: f32 = 30.0;
const SKIRT: f32 = 0.4;
const SPECK_WIDE: usize = 15;
/// Noise from which a picture is soft but for the detail that stands out, and all so.
const WEAK: (f32, f32) = (6.0, 10.0);
/// Detail that stands out, in times its noise.
const STANDS: f32 = 2.2;

/// A piece of a line with a sample this far below black is broken, and so are NEAR pieces
/// either side of it.
const PIECE: usize = 10;
const PIECES: usize = PICTURE_SAMPLES / PIECE;
const BROKEN: f32 = -70.0;
const NEAR: usize = 2;
/// Mended from the line above in no more lines in a row than this, and not at all for REST
/// fields after one with this share of it broken: a fade is shown as it is.
const IN_A_ROW: u8 = 4;
const FADE: f32 = 0.15;
const REST: u32 = 4;

/// A field as the decoder leaves it.
pub struct Lines {
    /// Brightness, black 0 and white 255, and the band around the colour carrier.
    pub y: Vec<f32>,
    pub band: Vec<f32>,
    /// U and V in turn, CHROMA of each a line.
    pub uv: Vec<f32>,
    pub lines: usize,
    pub ntsc: bool,
    /// The top field.
    pub lowered: bool,
    /// Noise in grey levels.
    pub noise: f32,
    /// Whether the band is there, and how much of its colour to show.
    pub banded: bool,
    pub colour: f32,
}

impl Lines {
    pub fn new() -> Lines {
        Lines {
            y: vec![0.0; LINES * SPAN],
            band: vec![0.0; LINES * SPAN],
            uv: vec![0.0; LINES * 2 * CHROMA],
            lines: LINES,
            ntsc: false,
            lowered: false,
            noise: 0.0,
            banded: false,
            colour: 0.0,
        }
    }

    pub fn copy_from(&mut self, from: &Lines) {
        let n = from.lines * SPAN;
        self.y[..n].copy_from_slice(&from.y[..n]);
        if from.banded {
            self.band[..n].copy_from_slice(&from.band[..n]);
        }
        let Lines { lines, ntsc, lowered, noise, banded, colour, .. } = *from;
        (self.lines, self.ntsc, self.lowered) = (lines, ntsc, lowered);
        (self.noise, self.banded, self.colour) = (noise, banded, colour);
    }
}

/// What the person sets, as Setup shows it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Look {
    /// Fine detail to bring out, percent.
    pub sharpness: u8,
    pub noise_filter: bool,
    pub line_repair: bool,
    /// Percent of black to white, added.
    pub brightness: i8,
    /// Percent, about mid-grey.
    pub contrast: u8,
    /// Percent.
    pub saturation: u8,
}

impl Default for Look {
    fn default() -> Look {
        Look { sharpness: 0, noise_filter: false, line_repair: true, brightness: 0, contrast: 100, saturation: 100 }
    }
}

pub struct Renderer {
    soft: Vec<f32>,
    fine: Vec<f32>,
    /// Where the last field of each parity stood out of its lines, a little wider.
    stood: [Vec<u8>; 2],
    soft_taps: [f32; 6],
    rest: u32,
    luma: Vec<u8>,
    chroma: [Vec<f32>; 2],
    filter: NoiseFilter,
}

fn row(x: &[f32], r: usize) -> &Line {
    x[r * SPAN..][..SPAN].try_into().unwrap()
}

fn row_mut(x: &mut [f32], r: usize) -> &mut Line {
    (&mut x[r * SPAN..][..SPAN]).try_into().unwrap()
}

// Each output's inputs are added up in registers, in one pass: a pass per input took three times
// as long. By windows: with indices the compiler checks each and gives up on vectors.

/// The sum of the N samples around each, where the line has them all. Six and
/// nine by way of threes, for fewer additions.
fn sums<const N: usize>(x: &Line, out: &mut Line) {
    let mut part = [0f32; SPAN];
    let done = SPAN - N + 1;
    let to = &mut out[N / 2..][..done];
    if N % 3 == 0 && N > 3 {
        for (p, x) in part.iter_mut().zip(x.windows(3)) {
            *p = x[0] + x[1] + x[2];
        }
        if N == 6 {
            for (o, p) in to.iter_mut().zip(part.windows(4)) {
                *o = p[0] + p[3];
            }
        } else {
            const { assert!(N <= 6 || N % 3 != 0 || N == 9) };
            for (o, p) in to.iter_mut().zip(part.windows(7)) {
                *o = p[0] + p[3] + p[6];
            }
        }
    } else {
        for (o, x) in to.iter_mut().zip(x.windows(N)) {
            let x: &[f32; N] = x.try_into().unwrap();
            *o = x[1..].iter().fold(x[0], |a, v| a + v);
        }
    }
    out[..N / 2].fill(0.0);
    out[N / 2 + done..].fill(0.0);
}

/// A symmetric filter of W = 2 N - 1 taps, half of it from its middle given.
fn symmetric<const N: usize, const W: usize>(x: &Line, half: &[f32; N], out: &mut Line) {
    const { assert!(W == 2 * N - 1) };
    for (o, x) in out[N - 1..].iter_mut().zip(x.windows(W)) {
        let x: &[f32; W] = x.try_into().unwrap();
        let mut a = half[0] * x[N - 1];
        for k in 1..N {
            a += half[k] * (x[N - 1 - k] + x[N - 1 + k]);
        }
        *o = a;
    }
    out[..N - 1].fill(0.0);
    out[SPAN - N + 1..].fill(0.0);
}

fn ramp(v: f32, (from, to): (f32, f32)) -> f32 {
    ((v - from) / (to - from)).clamp(0.0, 1.0)
}

impl Renderer {
    pub fn new() -> Renderer {
        let plane = || vec![0f32; LINES * SPAN];
        let taps = low_pass(11, 0.15);
        Renderer {
            soft: plane(),
            fine: plane(),
            stood: [0, 1].map(|_| vec![0; LINES * SPAN]),
            soft_taps: std::array::from_fn(|k| taps[5 + k] as f32),
            rest: 0,
            luma: vec![0; LINES * WIDTH],
            chroma: [0, 1].map(|_| vec![0.0; LINES * CHROMA]),
            filter: NoiseFilter::new(),
        }
    }

    /// The field in RGB, WIDTH x HEIGHT, each line at the first of the rows it covers.
    pub fn process(&mut self, f: &mut Lines, look: &Look, out: &mut [u8]) {
        self.repair(f, look.line_repair);
        self.specks(f);
        if f.banded && f.noise < COMBED.1 {
            Self::comb(f);
        }
        let weak = ramp(f.noise, WEAK);
        if weak > 0.0 {
            self.soften(f, weak);
        }
        let share = 1.0 - ramp(f.noise, DETAIL_NOISE);
        let sharp = 0.02 * f32::from(look.sharpness) * share;
        let mut more = [0f32; SPAN];
        for r in 0..f.lines {
            let y = row_mut(&mut f.y, r);
            if sharp > 0.0 {
                symmetric::<6, 11>(y, &DETAIL, &mut more);
                y.iter_mut().zip(&more).for_each(|(y, m)| *y += sharp * m);
            }
            stretch(y, &mut self.luma[r * WIDTH..][..WIDTH]);
            let [u, v] = &mut self.chroma;
            let planes = u[r * CHROMA..][..CHROMA].iter_mut().zip(&mut v[r * CHROMA..][..CHROMA]);
            for ((u, v), uv) in planes.zip(f.uv[r * 2 * CHROMA..].chunks_exact(2)) {
                (*u, *v) = (255.0 * uv[0], 255.0 * uv[1]);
            }
        }
        if f.colour > 0.0 {
            let [u, v] = &mut self.chroma;
            let planes = u.chunks_exact_mut(CHROMA).zip(v.chunks_exact_mut(CHROMA));
            for ((u, v), luma) in planes.zip(self.luma.chunks_exact(WIDTH)).take(f.lines) {
                edges(luma, u, v);
            }
        }
        if look.noise_filter {
            self.filter.process(&mut self.luma, &mut self.chroma, f.lines, f.noise);
        }
        let colour = f.colour * f32::from(look.saturation) / 100.0;
        let tone = tones(look);
        for r in 0..f.lines {
            let [u, v] = &self.chroma;
            let to = &mut out[(r * HEIGHT / f.lines) * 3 * WIDTH..][..3 * WIDTH];
            rgb(&self.luma[r * WIDTH..][..WIDTH], &u[r * CHROMA..][..CHROMA], &v[r * CHROMA..][..CHROMA], &tone, colour, to);
        }
    }

    /// Pieces of a line that noise broke, from the line above.
    fn repair(&mut self, f: &mut Lines, on: bool) {
        let mut run = [0u8; PIECES];
        let mut count = 0;
        for r in 0..f.lines {
            let mut bad = [false; PIECES];
            for (bad, piece) in bad.iter_mut().zip(row(&f.y, r)[SIDE..].chunks_exact(PIECE)) {
                *bad = piece.iter().fold(f32::INFINITY, |a, &b| a.min(b)) < BROKEN;
            }
            if !bad.contains(&true) {
                run = [0; PIECES];
                continue;
            }
            for p in 0..PIECES {
                if !bad[p.saturating_sub(NEAR)..(p + NEAR + 1).min(PIECES)].contains(&true) {
                    run[p] = 0;
                    continue;
                }
                count += 1;
                run[p] = run[p].saturating_add(1);
                if !on || self.rest > 0 || r == 0 || run[p] > IN_A_ROW {
                    continue;
                }
                let at = r * SPAN + SIDE + p * PIECE;
                f.y.copy_within(at - SPAN..at - SPAN + PIECE, at);
                f.band[at..at + PIECE].fill(0.0);
                let (from, to) = (p * PIECE * CHROMA / PICTURE_SAMPLES, (p + 1) * PIECE * CHROMA / PICTURE_SAMPLES);
                let at = r * 2 * CHROMA;
                f.uv.copy_within(at - 2 * CHROMA + 2 * from..at - 2 * CHROMA + 2 * to, at + 2 * from);
            }
        }
        let fade = count as f32 > FADE * (PIECES * f.lines) as f32;
        self.rest = if fade { REST } else { self.rest.saturating_sub(1) };
    }

    /// Specks: what stands out of both lines around it, is short, and was not there a frame
    /// ago. The mean of those lines goes there.
    fn specks(&mut self, f: &mut Lines) {
        let stood = &mut self.stood[usize::from(f.lowered)];
        let limit = (SPECK * f.noise).max(SPECK_LEAST);
        let mut own = *row(&f.y, 0);
        for r in 1..f.lines - 1 {
            // The line above as it was, not as mended
            let above = std::mem::replace(&mut own, *row(&f.y, r));
            let below = *row(&f.y, r + 1);
            let [u, y, d] = [&above, &own, &below];
            let mut out = [0u8; SPAN];
            let mut any = 0;
            for (((o, y), u), d) in out.iter_mut().zip(y).zip(u).zip(d) {
                let whole = limit + 0.5 * (u - d).abs();
                let (a, b) = (y - u, y - d);
                let (up, down) = (a.min(b), -a.max(b));
                let bits = |v: f32| u8::from(v > SKIRT * whole) | u8::from(v > whole) << 1;
                *o = bits(up) | bits(down) << 2;
                any |= *o;
            }
            let was = &mut stood[r * SPAN..][..SPAN];
            if any & 0b1010 != 0 {
                mend(&out, was, [u, y, d], row_mut(&mut f.y, r));
            }
            // Where it stood out, and a little beside
            was.fill(0);
            if any != 0 {
                for i in SIDE..SPAN - SIDE {
                    if out[i] != 0 {
                        was[i - 3..=i + 3].iter_mut().for_each(|w| *w |= out[i] & 0b0101);
                    }
                }
            }
        }
    }

    /// Fine detail from the band around the colour carrier. From a line to the next that has
    /// the carrier turned half round, detail stays and colour changes sign, so their mean is
    /// detail alone; of the lines above and below, the one whose picture is more alike.
    fn comb(f: &mut Lines) {
        let step = if f.ntsc { 1 } else { 2 };
        let n = f.lines;
        // The mean size of what noise leaves in the detail
        let noise = 0.52 * BAND_NOISE * f.noise + 0.05;
        let gate = ramp(f.noise, GATED);
        let share = 1.0 - ramp(f.noise, COMBED);
        let (floor, slope) = (1.1 * noise, 1.0 / (0.8 * noise));
        let back = &BACK[usize::from(!f.ntsc)];
        // Only the lines at hand of each: whole fields of them would not stay in the cache.
        // The detail, and how much of it is around, of the last lines
        let (mut detail, mut around) = ([[0f32; SPAN]; 3], [[0f32; SPAN]; 3]);
        let mut coarse = [[0f32; SPAN]; 5];
        // How far each of the last lines is from the one `step` below it
        let mut apart = [[0f32; SPAN]; 3];
        for r in 0..2 {
            sums::<6>(row(&f.y, r), &mut coarse[r]);
        }
        for r in 0..n {
            if r + 2 < n {
                sums::<6>(row(&f.y, r + 2), &mut coarse[(r + 2) % 5]);
            }
            if r + step < n {
                let mut far = [0f32; SPAN];
                for ((f, x), y) in far.iter_mut().zip(&coarse[r % 5]).zip(&coarse[(r + step) % 5]) {
                    *f = (x - y).abs();
                }
                sums::<6>(&far, &mut apart[r % 3]);
            }
            // The first and the last lines have one neighbour, taken for both
            let up = if r >= step { r - step } else { r };
            let down = if r + step < n { r } else { r - step };
            let (a, b) = (&apart[up % 3], &apart[down % 3]);
            let up = if r >= step { r - step } else { r + step };
            let down = if r + step < n { r + step } else { r - step };
            let [above, own, below] = [up, r, down].map(|r| row(&f.band, r));
            let mut left = [0f32; SPAN];
            let own_detail = &mut detail[r % 3];
            for i in 0..SPAN {
                let mean = 0.5 * (above[i] + below[i]);
                let near = if a[i] < 0.5 * b[i] { above[i] } else if b[i] < 0.5 * a[i] { below[i] } else { mean };
                own_detail[i] = 0.5 * (own[i] + near);
                left[i] = (own[i] - own_detail[i]).abs();
            }
            let mut size = [0f32; SPAN];
            size.iter_mut().zip(&*own_detail).for_each(|(s, d)| *s = d.abs());
            sums::<9>(&size, &mut around[r % 3]);
            let mut spread = [0f32; SPAN];
            sums::<6>(&left, &mut spread);
            let core = CORE * BAND_NOISE * f.noise;
            for (d, s) in own_detail.iter_mut().zip(&spread) {
                *d = (d.abs() - core - DISAGREE / 6.0 * s).max(0.0).copysign(*d);
            }
            // The line above has all around it now; the last one has no more to wait for
            for q in [r.checked_sub(1), (r + 1 == n).then_some(r)].into_iter().flatten() {
                let [u, o, d] = [q.saturating_sub(1), q, (q + 1).min(n - 1)].map(|r| &around[r % 3]);
                let mut x = [0f32; SPAN];
                for ((((x, h), u), o), d) in x.iter_mut().zip(&detail[q % 3]).zip(u).zip(o).zip(d) {
                    let stands = (((u + o + d) / 27.0 - floor) * slope).clamp(0.0, 1.0);
                    *x = share * h * (1.0 - gate + gate * stands);
                }
                let mut add = [0f32; SPAN];
                symmetric::<8, 15>(&x, back, &mut add);
                row_mut(&mut f.y, q).iter_mut().zip(&add).for_each(|(y, a)| *y += a);
            }
        }
    }

    /// A weak picture is soft, with fine detail where a line and one beside it hold more of it
    /// than noise.
    fn soften(&mut self, f: &mut Lines, weak: f32) {
        // The noise in what the soft picture leaves out, as a mean size
        let scale = 1.0 / (5.0 * STANDS * f.noise);
        for r in 0..f.lines {
            let y = row(&f.y, r);
            let soft = row_mut(&mut self.soft, r);
            symmetric::<6, 11>(y, &self.soft_taps, soft);
            let (mut size, mut stroke) = ([0f32; SPAN], [0f32; SPAN]);
            for ((s, y), l) in size.iter_mut().zip(y).zip(&*soft) {
                *s = (y - l).abs();
            }
            sums::<5>(&size, &mut stroke);
            let fine = row_mut(&mut self.fine, r);
            let most = |a: f32, b: f32| if a > b { a } else { b };
            for (f, s) in fine[2..].iter_mut().zip(stroke.windows(5)) {
                let s: &[f32; 5] = s.try_into().unwrap();
                *f = scale * most(s[2], most(most(s[0], s[1]), most(s[3], s[4])));
            }
        }
        for r in 0..f.lines {
            let [u, o, d] = [r.saturating_sub(1), r, (r + 1).min(f.lines - 1)].map(|r| row(&self.fine, r));
            let (mut keep, mut wide) = ([0f32; SPAN], [0f32; SPAN]);
            for (((k, u), o), d) in keep.iter_mut().zip(u).zip(o).zip(d) {
                *k = ((o.min(u.max(*d)) - 0.8) * 2.5).clamp(0.0, 1.0);
            }
            sums::<3>(&keep, &mut wide);
            let soft = row(&self.soft, r);
            for ((y, s), k) in row_mut(&mut f.y, r).iter_mut().zip(soft).zip(&wide) {
                *y -= weak * (1.0 - k / 3.0) * (*y - s);
            }
        }
    }
}

/// Take out the specks of one line: `out` flags what stands out up and down, the skirt and the
/// core of each.
fn mend(out: &[u8; SPAN], was: &[u8], [u, y, d]: [&Line; 3], to: &mut Line) {
    for sign in [0, 2] {
        let mut i = SIDE;
        while i < SPAN - SIDE {
            let on = |i: usize| out[i] >> sign & 1 != 0 && was[i] >> sign & 1 == 0;
            if !on(i) {
                i += 1;
                continue;
            }
            let from = i;
            let mut core = false;
            while i < SPAN - SIDE && on(i) {
                core |= out[i] >> sign & 2 != 0;
                i += 1;
            }
            if !core || i - from > SPECK_WIDE {
                continue;
            }
            for j in from - 2..i + 2 {
                let edge = if (from..i).contains(&j) { 1.0 } else { 0.5 };
                to[j] = y[j] + edge * (0.5 * (u[j] + d[j]) - y[j]);
            }
        }
    }
}

/// The picture's samples to WIDTH pixels, 65 of them to every 96.
fn stretch(y: &Line, out: &mut [u8]) {
    const _: () = assert!(PICTURE_SAMPLES * 96 == WIDTH * 65);
    /// For each pixel the sample before it, and how far on to the next it lies, in 128ths.
    const AT: [(u8, i16); 96] = {
        let mut at = [(0, 0); 96];
        let mut i = 0;
        while i < 96 {
            at[i] = ((i * 65 / 96) as u8, ((i * 65 % 96 * 128 + 48) / 96) as i16);
            i += 1;
        }
        at
    };
    let mut whole = [0i16; SPAN];
    for (w, y) in whole.iter_mut().zip(y) {
        *w = (64.0 * y.clamp(0.0, 255.0)) as i16;
    }
    for (part, out) in out.chunks_exact_mut(96).enumerate() {
        let y: &[i16; 66] = whole[SIDE + 65 * part..].first_chunk().unwrap();
        for (o, (n, t)) in out.iter_mut().zip(AT) {
            let (a, b) = (i32::from(y[usize::from(n)]), i32::from(y[usize::from(n) + 1]));
            *o = ((a * 128 + i32::from(t) * (b - a) + 4096) >> 13) as u8;
        }
    }
}

/// Less colour where brightness steps.
fn edges(luma: &[u8], u: &mut [f32], v: &mut [f32]) {
    let slope = 1.0 / (EDGE.1 - EDGE.0);
    // From two pixels before each pair to two after
    for (((l, r), u), v) in luma.iter().step_by(2).zip(luma[5..].iter().step_by(2)).zip(&mut u[1..]).zip(&mut v[1..]) {
        let keep = (1.0 - (f32::from(l.abs_diff(*r)) - EDGE.0) * slope).clamp(0.0, 1.0);
        *u *= keep;
        *v *= keep;
    }
}

/// A line's brightness after brightness and contrast.
fn tones(look: &Look) -> [i16; 256] {
    let (c, b) = (f32::from(look.contrast) / 100.0, 2.55 * f32::from(look.brightness));
    std::array::from_fn(|i| (64.0 * ((i as f32 - 127.5) * c + 127.5 + b).clamp(0.0, 255.0)) as i16 + 32)
}

fn rgb(luma: &[u8], u: &[f32], v: &[f32], tone: &[i16; 256], colour: f32, out: &mut [u8]) {
    // In 64ths
    let mut y = [0i16; WIDTH];
    y.iter_mut().zip(luma).for_each(|(y, l)| *y = tone[usize::from(*l)]);
    let (mut r, mut g, mut b) = ([0i16; CHROMA], [0i16; CHROMA], [0i16; CHROMA]);
    let k = 64.0 * colour;
    for ((((r, g), b), u), v) in r.iter_mut().zip(&mut g).zip(&mut b).zip(u).zip(v) {
        (*r, *g, *b) = ((1.140 * k * v) as i16, ((-0.395 * u - 0.581 * v) * k) as i16, (2.032 * k * u) as i16);
    }
    for ((((o, y), &r), &g), &b) in out.chunks_exact_mut(6).zip(y.chunks_exact(2)).zip(&r).zip(&g).zip(&b) {
        for (o, &y) in o.chunks_exact_mut(3).zip(y) {
            o[0] = (y.saturating_add(r) >> 6).clamp(0, 255) as u8;
            o[1] = (y.saturating_add(g) >> 6).clamp(0, 255) as u8;
            o[2] = (y.saturating_add(b) >> 6).clamp(0, 255) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A grey field with a stripe pattern at the colour carrier, which stays from line to line,
    /// and colour on the carrier, which changes sign each `step` lines. The brightness filter
    /// has left neither in the brightness.
    fn field(ntsc: bool) -> (Lines, Vec<f32>) {
        let step = if ntsc { 1 } else { 2 };
        let mut f = Lines { ntsc, banded: true, colour: 1.0, noise: 0.3, lines: if ntsc { 240 } else { 288 }, ..Lines::new() };
        f.y.fill(120.0);
        let turn = if ntsc { 0.3555 } else { 0.4434 } * std::f32::consts::TAU;
        let stripes: Vec<f32> = (0..SPAN).map(|i| 30.0 * (turn * i as f32).cos()).collect();
        for r in 0..f.lines {
            let sign = if r / step % 2 == 0 { 40.0 } else { -40.0 };
            for (i, b) in f.band[r * SPAN..][..SPAN].iter_mut().enumerate() {
                *b = stripes[i] + sign * (turn * i as f32).sin();
            }
        }
        (f, stripes)
    }

    #[test]
    fn detail_comes_back_from_the_colour_carrier_without_the_colour() {
        for ntsc in [true, false] {
            let (mut f, stripes) = field(ntsc);
            Renderer::comb(&mut f);
            let got: Vec<f32> = row(&f.y, 100)[20..500].iter().map(|v| v - 120.0).collect();
            let size = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
            let along = got.iter().zip(&stripes[20..]).map(|(a, b)| a * b).sum::<f32>() / stripes[20..500].iter().map(|b| b * b).sum::<f32>();
            let left: Vec<f32> = got.iter().zip(&stripes[20..]).map(|(a, b)| a - along * b).collect();
            // PAL's carrier is where the response already falls
            assert!((if ntsc { 0.75 } else { 0.6 }..1.25).contains(&along), "NTSC {ntsc}: {along} of the detail");
            assert!(size(&left) < 3.0, "NTSC {ntsc}: {} of the colour left", size(&left));
        }
    }

    #[test]
    fn a_speck_goes_and_what_stays_put_stays() {
        let mut f = Lines { noise: 3.0, lowered: true, ..Lines::new() };
        let put = |f: &mut Lines, speck: bool| {
            f.y.fill(100.0);
            f.y[50 * SPAN + 200..][..6].fill(220.0);
            if speck {
                f.y[80 * SPAN + 300..][..6].fill(220.0);
            }
        };
        let mut r = Renderer::new();
        put(&mut f, false);
        r.specks(&mut f);
        put(&mut f, true);
        r.specks(&mut f);
        assert!(f.y[50 * SPAN + 203] > 200.0 && f.y[80 * SPAN + 303] < 110.0, "{} {}", f.y[50 * SPAN + 203], f.y[80 * SPAN + 303]);
    }

    #[test]
    fn only_the_broken_part_of_a_line_comes_from_the_one_above() {
        let mut f = Lines::new();
        for r in 0..LINES {
            f.y[r * SPAN..][..SPAN].fill(r as f32 / 2.0);
        }
        f.y[100 * SPAN + SIDE + 200..][..10].fill(-150.0);
        let mut off = Lines::new();
        off.copy_from(&f);
        let at = |f: &Lines, x: usize| f.y[100 * SPAN + SIDE + x];
        Renderer::new().repair(&mut f, true);
        assert_eq!([at(&f, 100), at(&f, 185), at(&f, 205), at(&f, 225), at(&f, 235)], [50.0, 49.5, 49.5, 49.5, 50.0]);
        Renderer::new().repair(&mut off, false);
        assert_eq!(at(&off, 205), -150.0);
    }

    #[test]
    fn looks_change_what_they_say() {
        let mut out = vec![0u8; 3 * WIDTH * HEIGHT];
        let mut draw = |look: Look| {
            let mut f = Lines { colour: 1.0, ..Lines::new() };
            f.y.fill(150.0);
            f.uv.fill(0.1);
            Renderer::new().process(&mut f, &look, &mut out);
            [0, 1, 2].map(|c| i32::from(out[100 * 2 * 3 * WIDTH + 900 + c]))
        };
        let near = |a: [i32; 3], b: [i32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() <= 1);
        assert!(near(draw(Look::default()), [179, 125, 202]));
        assert!(near(draw(Look { saturation: 0, ..Look::default() }), [150; 3]));
        assert!(near(draw(Look { saturation: 0, brightness: 20, ..Look::default() }), [201; 3]));
        assert!(near(draw(Look { saturation: 0, contrast: 50, ..Look::default() }), [139; 3]));
    }
}
