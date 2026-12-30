// The carrier follower, for a weak signal, in front of the FM discriminator.
//
// An FM signal needs its whole bandwidth, and at low signal the noise in that width throws the
// discriminator whole turns off: the specks. But at any instant the carrier is at one place,
// and a line of video is much like the line before. So where the carrier is comes from the
// sums of the turn from sample to sample, over the samples around and over the lines before,
// summed before the angle is taken, which has no threshold; the signal is turned back by it,
// what is left goes through a filter as narrow as the noise asks for, and the discriminator
// gets that, its frequency put back on after. What stands far out of the filter, bright thin
// strokes such as an OSD's, goes past it.
//
// Every output is DELAY samples late in every mode, so nothing moves when it goes on or off.

use super::v4::{atan2, cos_sin, dup, ld, ldi, st, sti, LANES, V};
use std::f32::consts::PI;

/// Samples worked on at a time, with one filter and one noise estimate.
const RUN: usize = 512;
/// The carrier is looked for at every other sample: its sum is far wider than that.
const HALVES: usize = RUN / 2;
/// The filter in front, against noise from outside the channel, and its taps either side.
const PRE: usize = 5;
/// Samples either side in the carrier's sum of 16 turns, 0.8 us in all.
const BOX: usize = 7;
/// The narrow filter's taps either side.
const HALF: usize = 8;
/// Samples either side in the power of a stroke, which is looked for by pairs too.
const STROKE: usize = 4;
/// How late the last stage is behind the angle's, in pairs.
const LATE: usize = (HALF + STROKE) / 2;
pub const DELAY: usize = PRE + BOX + HALF + STROKE;
/// The longest line, and history for all of the above.
const LINE: usize = 1280;
const PAST: usize = LINE / 2 + 8;
const SHORT: usize = 64;

/// What the line before counts in the sum.
const MEMORY: f32 = 0.8;
/// Filters a dB apart from FLOOR_DB, by carrier to noise in 10 MHz.
const FILTERS: usize = 25;
const FLOOR_DB: f32 = -10.0;
/// Off from here up, and back on from a dB under it.
const OFF_DB: f32 = 14.0;
/// Under this there is no carrier; after GONE runs of that the plain signal is passed.
const NONE_DB: f32 = -5.0;
const GONE: i32 = 400;

/// Where the video's sync tip and blanking are, in the discriminator's units.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Levels {
    pub tip: f32,
    pub blank: f32,
}

/// A run of N values with `past` more in front of them, which carry over.
struct Row<const N: usize = RUN> {
    v: Vec<f32>,
    past: usize,
}

impl<const N: usize> Row<N> {
    fn new(past: usize) -> Row<N> {
        Row { v: vec![0.0; past + N], past }
    }

    /// The run as it was `late` samples ago, and `more` after it.
    fn at(&self, late: usize, more: usize) -> &[f32] {
        &self.v[self.past - late..][..N + more]
    }

    fn run(&mut self) -> &mut [f32] {
        &mut self.v[self.past..]
    }

    fn keep(&mut self) {
        self.v.copy_within(N.., 0);
    }
}

pub struct Follower {
    /// A line, in pairs of samples: whole and the rest.
    line: (usize, f32),
    scale: f32,
    pre: [f32; PRE + 1],
    /// The filtered noise's correlation from one sample to the next, and its bandwidth in 10 MHz.
    noise_step: f32,
    noise_db: f32,
    filters: Vec<[f32; HALF + 1]>,
    /// The share of the noise's power each filter takes off.
    takes: Vec<f32>,
    input: (Vec<f32>, Vec<f32>),
    xr: Row,
    xi: Row,
    zr: Row,
    zi: Row,
    pr: Row<HALVES>,
    pi: Row<HALVES>,
    sr: Row<HALVES>,
    si: Row<HALVES>,
    f: Row<HALVES>,
    qr: Row,
    qi: Row,
    yr: Row,
    yi: Row,
    t: Row<HALVES>,
    or: Row,
    oi: Row,
    angle: i32,
    /// Smoothed power and noise.
    power: f32,
    noise: f32,
    on: bool,
    age: u32,
    gone: i32,
    pub levels: Levels,
}

/// A low-pass of `HALF` taps either side by its passband in MHz, added to `h` with weight `by`.
fn add_low_pass<const N: usize>(h: &mut [f32; N], rate: f64, mhz: f64, by: f64) {
    let fc = mhz * 1e6 / rate;
    let pi = std::f64::consts::PI;
    let tap = |k: usize| {
        let k = k as f64;
        (if k == 0.0 { 2.0 * fc } else { (2.0 * pi * fc * k).sin() / (pi * k) }) * (0.5 + 0.5 * (pi * k / N as f64).cos())
    };
    let sum = tap(0) + 2.0 * (1..N).map(tap).sum::<f64>();
    for (k, h) in h.iter_mut().enumerate() {
        *h += (by * tap(k) / sum) as f32;
    }
}

fn ramp(x: f64, a: f64, b: f64) -> f64 {
    ((x - a) / (b - a)).clamp(0.0, 1.0)
}

/// The low-pass `h`, from its middle tap out, around x[i + N - 1] and the three after it.
#[inline(always)]
fn low_pass<const N: usize>(h: &[f32; N], x: &[f32], i: usize) -> V {
    let mid = i + N - 1;
    let mut sum = ld(x, mid).mul(dup(h[0]));
    for k in 1..N {
        sum = sum.fma(ld(x, mid - k).add(ld(x, mid + k)), dup(h[k]));
    }
    sum
}

/// Sums of eight: s[i] is that of x[i..i + 8].
fn eights(x: &[f32], s: &mut [f32]) {
    // By pairs first: every sum of eight is four of them
    let n = s.len();
    let mut two = [0.0; HALVES + 8];
    let two = &mut two[..n + 6];
    for i in (0..n + 6 - LANES).step_by(LANES).chain([n + 6 - LANES]) {
        st(two, i, ld(x, i).add(ld(x, i + 1)));
    }
    for i in (0..n).step_by(LANES) {
        st(s, i, ld(two, i).add(ld(two, i + 2)).add(ld(two, i + 4).add(ld(two, i + 6))));
    }
}

/// The discriminator: the angle from each sample to the next.
#[inline(always)]
fn turn(r1: V, i1: V, r0: V, i0: V) -> V {
    atan2(i1.mul(r0).fms(r1, i0), r1.mul(r0).fma(i1, i0))
}

impl Follower {
    /// Output in units of `deviation` Hz, as the discriminator's.
    pub fn new(deviation: f64, rate: f64) -> Follower {
        let mut pre = [0.0; PRE + 1];
        add_low_pass(&mut pre, rate, 5.5, 1.0);
        let tap = |k: i32| pre.get(k.unsigned_abs() as usize).map_or(0.0, |&h| f64::from(h));
        let past = |lag: i32| (-(PRE as i32)..=PRE as i32).map(|k| tap(k) * tap(k + lag)).sum::<f64>();
        let width = past(0) * rate / 10e6;
        let corr = |lag: i32| past(lag) / past(0);
        let (mut filters, mut takes) = (Vec::new(), Vec::new());
        for k in 0..FILTERS {
            let db = f64::from(FLOOR_DB) + k as f64 + 0.5;
            let mut h = [0.0; HALF + 1];
            // Narrow for the brightness, wide for its detail, wider for the colour
            let open = ramp(db, 8.0, 14.0);
            let colour = (0.2 + 0.8 * ramp(db, 1.0, 5.0)).max(open);
            add_low_pass(&mut h, rate, 0.7 + 0.5 * ramp(db, 0.0, 6.0), 1.0 - open);
            add_low_pass(&mut h, rate, 2.8, open - colour);
            add_low_pass(&mut h, rate, 4.5 + 1.5 * ramp(db, 8.0, 12.0), colour);
            let h_at = |i: i32| f64::from(h[i.unsigned_abs() as usize]);
            let rest = |i: i32| f64::from(i == 0) - h_at(i);
            let all = -(HALF as i32)..=HALF as i32;
            let take: f64 = all.clone().flat_map(|i| all.clone().map(move |j| (i, j))).map(|(i, j)| rest(i) * rest(j) * corr(i - j)).sum();
            filters.push(h);
            takes.push(take.max(0.01) as f32);
        }
        Follower {
            line: (LINE / 2, 0.0),
            scale: (rate / (2.0 * std::f64::consts::PI * deviation)) as f32,
            pre,
            noise_step: corr(1) as f32,
            noise_db: 10.0 * width.log10() as f32,
            filters,
            takes,
            input: (Vec::new(), Vec::new()),
            xr: Row::new(SHORT),
            xi: Row::new(SHORT),
            zr: Row::new(SHORT),
            zi: Row::new(SHORT),
            pr: Row::new(SHORT),
            pi: Row::new(SHORT),
            sr: Row::new(PAST),
            si: Row::new(PAST),
            f: Row::new(SHORT),
            qr: Row::new(SHORT),
            qi: Row::new(SHORT),
            yr: Row::new(SHORT),
            yi: Row::new(SHORT),
            t: Row::new(SHORT),
            or: Row::new(SHORT),
            oi: Row::new(SHORT),
            angle: 0,
            power: 0.0,
            noise: 0.0,
            on: false,
            age: 0,
            gone: 0,
            levels: Levels::default(),
        }
    }

    /// The length of a line in samples.
    pub fn set_line(&mut self, samples: f64) {
        let pairs = samples.min(LINE as f64) / 2.0;
        self.line = (pairs as usize, pairs.fract() as f32);
    }

    /// Carrier to noise in 10 MHz, dB.
    pub fn cnr(&self) -> f32 {
        let carrier = (self.power - self.noise).max(0.02 * self.power);
        10.0 * (carrier / (self.noise + 1e-3 * self.power + 1e-20)).log10() + self.noise_db
    }

    /// The frequency of (re, im), whole runs of it; the rest waits.
    pub fn process(&mut self, re: &[f32], im: &[f32], out: &mut Vec<f32>) {
        let mut input = std::mem::take(&mut self.input);
        input.0.extend_from_slice(re);
        input.1.extend_from_slice(im);
        let whole = input.0.len() / RUN * RUN;
        for at in (0..whole).step_by(RUN) {
            self.xr.run().copy_from_slice(&input.0[at..at + RUN]);
            self.xi.run().copy_from_slice(&input.1[at..at + RUN]);
            self.run(out);
        }
        input.0.drain(..whole);
        input.1.drain(..whole);
        self.input = input;
    }

    fn run(&mut self, out: &mut Vec<f32>) {
        // An FM carrier's power is steady and noise's is not: the mean and the mean square of
        // the power tell them apart
        let (mut m2, mut m4) = (dup(0.0), dup(0.0));
        {
            let (xr, xi) = (self.xr.at(2 * PRE, 2 * PRE), self.xi.at(2 * PRE, 2 * PRE));
            let (zr, zi) = (self.zr.run(), self.zi.run());
            for i in (0..RUN).step_by(LANES) {
                let (r, m) = (low_pass(&self.pre, xr, i), low_pass(&self.pre, xi, i));
                st(zr, i, r);
                st(zi, i, m);
                let p = r.mul(r).fma(m, m);
                m2 = m2.add(p);
                m4 = m4.fma(p, p);
            }
        }
        self.xr.keep();
        self.xi.keep();
        let (m2, m4) = (m2.sum() / RUN as f32, m4.sum() / RUN as f32);
        let carrier = (2.0 * m2 * m2 - m4).max(0.0).sqrt().min(m2);
        self.power += (m2 - self.power) / 8.0;
        self.noise += (m2 - carrier - self.noise) / 8.0;
        let db = self.cnr();
        self.gone = (self.gone + if db < NONE_DB { 1 } else { -2 }).clamp(0, GONE);
        let was = self.on;
        self.on = db < OFF_DB - if was { 0.0 } else { 1.0 } && self.gone < if was { GONE } else { 1 };
        if self.on {
            self.follow(db, was);
        }
        let scale = dup(self.scale);
        let mut angles = [0.0f32; RUN];
        if self.on && was {
            // What the signal was turned back by goes back on
            let f = self.f.at(LATE, 0);
            let (r, m) = (self.or.at(1, 1), self.oi.at(1, 1));
            for i in (0..HALVES).step_by(LANES) {
                let (f0, f1) = ld(f, i).twice();
                for (i, f) in [(2 * i, f0), (2 * i + LANES, f1)] {
                    let a = turn(ld(r, i + 1), ld(m, i + 1), ld(r, i), ld(m, i)).add(f);
                    let a = a.over(dup(PI)).pick(a.sub(dup(2.0 * PI)), a);
                    let a = dup(-PI).over(a).pick(a.add(dup(2.0 * PI)), a);
                    st(&mut angles, i, a.mul(scale));
                }
            }
        } else {
            // Unfiltered: a strong signal keeps all its detail
            let late = BOX + HALF + STROKE + 1;
            let (r, m) = (self.zr.at(late, 1), self.zi.at(late, 1));
            for i in (0..RUN).step_by(LANES) {
                st(&mut angles, i, turn(ld(r, i + 1), ld(m, i + 1), ld(r, i), ld(m, i)).mul(scale));
            }
        }
        out.extend_from_slice(&angles);
        for row in [&mut self.zr, &mut self.zi, &mut self.or, &mut self.oi] {
            row.keep();
        }
        self.f.keep();
    }

    fn follow(&mut self, db: f32, was: bool) {
        if !was {
            self.age = 0;
        }
        self.age += 1;
        let k = ((db - FLOOR_DB) as usize).min(FILTERS - 1);
        let width = (2 * BOX + 2) as f32;

        // The turns from sample to sample, times both their sizes, by pairs
        {
            let (r, m) = (self.zr.at(1, 1), self.zi.at(1, 1));
            let (pr, pi) = (self.pr.run(), self.pi.run());
            let turn = |i: usize| {
                let (r0, i0, r1, i1) = (ld(r, i), ld(m, i), ld(r, i + 1), ld(m, i + 1));
                (r1.mul(r0).fma(i1, i0), i1.mul(r0).fms(r1, i0))
            };
            for i in (0..HALVES).step_by(LANES) {
                let ((ar, ai), (br, bi)) = (turn(2 * i), turn(2 * i + LANES));
                st(pr, i, ar.pairs(br));
                st(pi, i, ai.pairs(bi));
            }
        }
        // The line before, unless the picture turned all along the run: vertical sync, or a cut
        let (whole, rest) = self.line;
        let mut memory = if self.age > (LINE / RUN) as u32 + 2 { MEMORY } else { 0.0 };
        let sum = |x: &[f32]| (0..HALVES).step_by(LANES).fold(dup(0.0), |s, i| s.add(ld(x, i))).sum();
        if memory > 0.0 {
            let (a, b) = (sum(self.pr.at(4, 0)), sum(self.pi.at(4, 0)));
            let (c, d) = (sum(self.sr.at(whole, 0)), sum(self.si.at(whole, 0)));
            if 6.0 * (b * c - a * d).abs() > a * c + b * d {
                memory = 0.0;
            }
        }
        let bias = self.noise * self.noise_step * width;
        for (p, s, bias) in [(&self.pr, &mut self.sr, bias), (&self.pi, &mut self.si, 0.0)] {
            let mut own = [0.0; HALVES];
            eights(p.at(BOX, BOX), &mut own);
            let (past, run) = s.v.split_at_mut(PAST);
            // A line is longer than a run, so its sums are all in the past
            let before = &past[PAST - whole - 1..][..HALVES + 1];
            let (near, far, bias) = (dup(memory * (1.0 - rest)), dup(memory * rest), dup(bias));
            for i in (0..HALVES).step_by(LANES) {
                let own = ld(&own, i).sub(bias);
                st(run, i, own.fma(ld(before, i + 1), near).fma(ld(before, i), far));
            }
        }

        // The angle of that, as whole numbers of 2^32 to a turn too: their sum wraps by itself.
        // A small error in it does no harm, as what is taken off is what is put back
        let (mut step, mut phase) = ([0i32; HALVES], [0i32; RUN]);
        {
            let (r, m, f) = (self.sr.at(0, 0), self.si.at(0, 0), self.f.run());
            for i in (0..HALVES).step_by(LANES) {
                let a = atan2(ld(m, i), ld(r, i));
                st(f, i, a);
                sti(&mut step, i, a.mul(dup(2_147_483_648.0 / PI)).int());
            }
        }
        for (p, step) in phase.chunks_exact_mut(2).zip(step) {
            p[0] = self.angle.wrapping_add(step);
            self.angle = p[0].wrapping_add(step);
            p[1] = self.angle;
        }
        {
            let (r, m) = (self.zr.at(BOX, 0), self.zi.at(BOX, 0));
            let (qr, qi) = (self.qr.run(), self.qi.run());
            for i in (0..RUN).step_by(LANES) {
                let (c, s) = cos_sin(ldi(&phase, i));
                let (r, m) = (ld(r, i), ld(m, i));
                st(qr, i, r.mul(c).fma(m, s));
                st(qi, i, m.mul(c).fms(r, s));
            }
        }

        // The narrow filter, and the strokes past it
        {
            let h = &self.filters[k];
            let (qr, qi) = (self.qr.at(2 * HALF, 2 * HALF), self.qi.at(2 * HALF, 2 * HALF));
            let (yr, yi, t) = (self.yr.run(), self.yi.run(), self.t.run());
            let mut some = |i: usize| {
                let (r, m) = (low_pass(h, qr, i), low_pass(h, qi, i));
                st(yr, i, r);
                st(yi, i, m);
                let (r, m) = (ld(qr, i + HALF).sub(r), ld(qi, i + HALF).sub(m));
                r.mul(r).fma(m, m)
            };
            for i in (0..HALVES).step_by(LANES) {
                let (a, b) = (some(2 * i), some(2 * i + LANES));
                st(t, i, a.pairs(b));
            }
        }
        let t = self.t.at(STROKE, STROKE);
        let alone = (2 * STROKE + 2) as f32 * self.takes[k] * self.noise;
        let by = 1.0 / (3.0 * alone + 1e-20);
        // Strokes are bright. Outside the video's range the follower is wrong, on a reflection
        // for one: the signal goes past the filter there too
        let Levels { tip, blank } = self.levels;
        let known = blank > tip;
        let unit = 1.0 / self.scale;
        let depth = blank - tip;
        let bright = if known { (tip + 0.5 * depth) * unit } else { -PI };
        let (low, high) = if known { ((tip - 1.7 * depth) * unit, (blank + 2.6 * depth) * unit) } else { (-PI, PI) };
        let f = self.f.at(LATE, 0);
        let (qr, qi) = (self.qr.at(HALF + STROKE, 0), self.qi.at(HALF + STROKE, 0));
        let (yr, yi) = (self.yr.at(STROKE, 0), self.yi.at(STROKE, 0));
        let (or, oi) = (self.or.run(), self.oi.run());
        let (zero, one) = (dup(0.0), dup(1.0));
        for i in (0..HALVES).step_by(LANES) {
            let power = (1..=STROKE).fold(ld(t, i), |s, k| s.add(ld(t, i + k)));
            let w = power.mul(dup(by)).sub(one).max(zero).min(one);
            let f = ld(f, i);
            let w = f.over(dup(bright)).pick(w, zero);
            let w = f.over(dup(high)).or(dup(low).over(f)).pick(one, w);
            let (w0, w1) = w.twice();
            for (i, w) in [(2 * i, w0), (2 * i + LANES, w1)] {
                let (r, m) = (ld(yr, i), ld(yi, i));
                st(or, i, r.fma(w, ld(qr, i).sub(r)));
                st(oi, i, m.fma(w, ld(qi, i).sub(m)));
            }
        }
        for row in [&mut self.pr, &mut self.pi, &mut self.sr, &mut self.si, &mut self.t] {
            row.keep();
        }
        for row in [&mut self.qr, &mut self.qi, &mut self.yr, &mut self.yi] {
            row.keep();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 20e6;
    const DEVIATION: f64 = 4e6;

    /// The frequency sent, in units of the deviation: lines of sync and a slow ramp.
    fn sent(n: usize) -> f32 {
        let x = n % LINE;
        if x < 94 { -0.5 } else { -0.2 + 0.6 * x as f32 / LINE as f32 }
    }

    /// The follower's error, rms, and the plain discriminator's, for a carrier with noise.
    fn errors(noise: f32) -> (f32, f32, f32) {
        let mut seed = 1u32;
        let mut rng = || {
            // Twelve uniforms make one normal
            (0..12).map(|_| { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (seed >> 8) as f32 / 16_777_216.0 }).sum::<f32>() - 6.0
        };
        let n = 400 * RUN;
        let (mut phase, mut re, mut im) = (0.0f64, Vec::new(), Vec::new());
        for k in 0..n {
            phase = (phase + f64::from(sent(k)) * DEVIATION / RATE * std::f64::consts::TAU) % std::f64::consts::TAU;
            re.push(phase.cos() as f32 + noise * rng());
            im.push(phase.sin() as f32 + noise * rng());
        }
        let (mut out, mut f) = (Vec::new(), Follower::new(DEVIATION, RATE));
        f.set_line(LINE as f64);
        // In blocks that are no multiple of a run
        for (r, i) in re.chunks(4099).zip(im.chunks(4099)) {
            f.process(r, i, &mut out);
        }
        let mut plain = Vec::new();
        crate::dsp::fm::Discriminator::new(DEVIATION, RATE).process(&re, &im, &mut plain);
        let rms = |x: &[f32], late: usize| {
            // Away from the edges, which filters round
            let e: Vec<f32> = (n / 2..n - RUN).filter(|k| (200..1200).contains(&(k % LINE))).map(|k| (x[k + late] - sent(k)).powi(2)).collect();
            (e.iter().sum::<f32>() / e.len() as f32).sqrt()
        };
        (rms(&out, DELAY), rms(&plain, 0), f.cnr())
    }

    #[test]
    fn a_strong_signal_passes_unchanged() {
        let (error, _, cnr) = errors(0.02);
        assert!(error < 0.05 && cnr > OFF_DB, "error {error}, cnr {cnr}");
    }

    #[test]
    fn a_weak_signal_comes_out_far_cleaner() {
        let (error, plain, cnr) = errors(0.6);
        assert!(cnr < OFF_DB && 4.0 * error < plain, "error {error}, plain {plain}, cnr {cnr}");
    }
}
