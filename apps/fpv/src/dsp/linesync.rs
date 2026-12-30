// Horizontal sync: resamples 10 Msps video into lines of LINE_SIZE samples, each starting
// where its sync pulse does. Finished lines go straight to the handler on this thread. The
// colour carrier at baseband is resampled at the same instants, when asked for.
//
// A line's own pulse is too noisy at low signal to place the line by, so nothing is decided
// from one line:
//
//   - where the sync is comes from the lines added up, one on another. Noise averages out of
//     that sum, and the sync is the lowest stretch of its length in it;
//   - where each line starts is a straight line fitted to the pulses measured in the last
//     hundred or so, without those far off it;
//   - while the sum shows no sync, the lines run on at the fitted rate.
//
// Positions are in input samples.

pub const LINE_SIZE: usize = 640;
pub const SYNC_LEN: usize = 47;
const MAX_LOCK: i32 = 1000;
/// The lock a newly found sync starts with: under the "locked" mark, so it has to last.
const FOUND: i32 = MAX_LOCK / 2;
/// What each line with or without the sync in place moves the lock by.
const LOCK_STEP: i32 = 2;

const PHASES: usize = 128;
const TAPS: usize = 8;
/// How far the line rate may be from the standard's.
const PERIOD_WINDOW: f64 = 0.002;

/// Half the pulse, and the porch looked at on each side of it.
const HALF: f64 = SYNC_LEN as f64 / 2.0;
const PORCH: f64 = 12.0;

/// The sum is kept in bins of BIN samples; the pulse and a porch in bins.
const BIN: usize = 4;
const BINS: usize = LINE_SIZE / BIN;
const PULSE_BINS: usize = SYNC_LEN / BIN;
const PORCH_BINS: usize = 3;
/// Lines the sum remembers, and how often it is looked at. Vertical sync, 7.5 lines without
/// the usual pulse, has to be a small part of it.
const SUM_LINES: f32 = 32.0;
/// Lines enough to find the sync in a quiet signal. At a rate off the standard's the sync
/// moves from line to line until the fit has it, and more lines smear it.
const QUICK_LINES: f32 = 8.0;
const LOOK_EVERY: u32 = 8;
/// The sync has to stand this many times over the noise left in the sum.
const CLEAR: f32 = 5.0;
/// Looks in a row that must agree on a new place before the lines move there.
const AGREE: u32 = 2;

/// SDR++'s windowed sinc (Nuttall window, as it calls it) split into a polyphase bank.
fn interp_bank() -> Vec<[f32; TAPS]> {
    let count = PHASES * TAPS;
    let omega = 2.0 * std::f64::consts::PI * (0.5 / PHASES as f64);
    let half = count as f64 / 2.0;
    let corr = PHASES as f64 * omega / std::f64::consts::PI;
    let coefs = [0.355768, 0.487396, 0.144232, 0.012604];
    let nuttall = |n: f64, big_n: f64| -> f64 {
        let mut w = 0.0;
        let mut sign = 1.0;
        for (i, c) in coefs.iter().enumerate() {
            w += sign * c * (i as f64 * 2.0 * std::f64::consts::PI * n / big_n).cos();
            sign = -sign;
        }
        w
    };
    let mut bank = vec![[0.0f32; TAPS]; PHASES];
    for i in 0..count {
        let t = i as f64 - half + 0.5;
        let x = t * omega;
        let sinc = if x == 0.0 { 1.0 } else { x.sin() / x };
        let tap = sinc * nuttall(t - half, count as f64) * corr;
        bank[(PHASES - 1) - (i % PHASES)][i / PHASES] = tap as f32;
    }
    bank
}

/// Line starts fitted to the measured pulses by least squares, each line back counting a
/// little less. The fit itself is moved onto every measurement, so what is left to remember is
/// only how much each age weighs: the sums of 1, age and age squared.
struct Fit {
    s0: f64,
    s1: f64,
    s2: f64,
    /// Mean square distance of a pulse from the fit.
    var: f64,
    /// Pulses in a row far from the fit but near each other, and where.
    away: u32,
    away_at: f64,
}

impl Fit {
    const MEMORY: f64 = 128.0;
    /// The weight of the rate the fit starts from, against pulses a sample off.
    const RATE_PRIOR: f64 = 300.0;
    /// Pulses this many deviations off are left out, once SETTLED of them are in.
    const FAR: f64 = 3.0;
    const SETTLED: f64 = 8.0;
    /// This many left out in a row at one place: the lines did move.
    const MOVED: u32 = 6;

    fn new() -> Fit {
        Fit { s0: 0.0, s1: 0.0, s2: Self::RATE_PRIOR, var: 4.0, away: 0, away_at: 0.0 }
    }

    /// A pulse `d` samples after where the fit has this line: what to move the line and the
    /// period by.
    fn add(&mut self, d: f64) -> (f64, f64) {
        if self.s0 > Self::SETTLED && d * d > Self::FAR * Self::FAR * self.var.max(0.05) {
            self.away = if self.away > 0 && (d - self.away_at).abs() < 3.0 { self.away + 1 } else { 1 };
            self.away_at = d;
            if self.away < Self::MOVED {
                return (0.0, 0.0);
            }
            *self = Fit::new();
        }
        self.away = 0;
        self.var += (d * d - self.var) / 32.0;
        let keep = 1.0 - 1.0 / Self::MEMORY;
        self.s0 = self.s0 * keep + 1.0;
        self.s1 *= keep;
        self.s2 *= keep;
        let den = self.s0 * self.s2 - self.s1 * self.s1;
        (d * self.s2 / den, -d * self.s1 / den)
    }

    fn next_line(&mut self) {
        self.s2 += self.s0 - 2.0 * self.s1;
        self.s1 -= self.s0;
    }
}

/// The colour carrier along some samples: its phase at the first and what each adds, in turns.
#[derive(Clone, Copy, Default)]
pub struct Carrier {
    pub phase: f64,
    pub step: f64,
}

pub struct LineSync {
    bank: Vec<[f32; TAPS]>,
    y: Vec<f32>,
    cr: Vec<f32>,
    ci: Vec<f32>,
    /// The carrier from the first sample of these on.
    carrier: Carrier,
    line: Vec<f32>,
    line_cr: Vec<f32>,
    line_ci: Vec<f32>,
    nominal: f64,
    period: f64,
    /// Where the next line starts in `y`.
    start: f64,
    fit: Fit,
    /// The lines added up, the weight in it, and the last line, for the noise between two.
    sum: [f32; BINS],
    weight: f32,
    memory: f32,
    last: [f32; BINS],
    noise: f32,
    since_look: u32,
    /// The sum has its sync where the lines start, this deep.
    in_place: bool,
    depth: f64,
    /// Another place the sum had it, in bins, and how many looks agree.
    elsewhere: (usize, u32),
    pub locked: i32,
}

impl LineSync {
    /// Samples kept before a line's start: the porch, and room for the fit to move it back.
    const BEFORE: usize = 64;

    pub fn new(omega: f64) -> LineSync {
        let mut s = LineSync {
            bank: interp_bank(),
            y: vec![0.0; Self::BEFORE],
            cr: vec![0.0; Self::BEFORE],
            ci: vec![0.0; Self::BEFORE],
            carrier: Carrier::default(),
            line: vec![0.0; LINE_SIZE],
            line_cr: vec![0.0; LINE_SIZE],
            line_ci: vec![0.0; LINE_SIZE],
            nominal: 0.0,
            period: 0.0,
            start: Self::BEFORE as f64,
            fit: Fit::new(),
            sum: [0.0; BINS],
            weight: 0.0,
            memory: SUM_LINES,
            last: [0.0; BINS],
            noise: 0.0,
            since_look: 0,
            in_place: false,
            depth: 0.0,
            elsewhere: (0, 0),
            locked: 0,
        };
        s.set_omega(omega);
        s
    }

    /// Input samples per output sample: 1.0 for PAL at 10 Msps, the fit staying within
    /// PERIOD_WINDOW of it.
    pub fn set_omega(&mut self, omega: f64) {
        self.nominal = omega * LINE_SIZE as f64;
        self.period = self.nominal;
        self.fit = Fit::new();
        self.sum = [0.0; BINS];
        self.weight = 0.0;
        self.since_look = 0;
        self.in_place = false;
        self.elsewhere = (0, 0);
        self.locked = 0;
    }

    /// Feed video, and with `carrier` the colour on it (cr, ci) alongside; each finished line
    /// goes to `handler` (brightness, colour re and im, the carrier along them, lock), which may
    /// return a new omega.
    pub fn run(&mut self, input: &[f32], cr: &[f32], ci: &[f32], carrier: Option<Carrier>, handler: &mut dyn FnMut(&mut [f32], &[f32], &[f32], Carrier, i32) -> Option<f64>) {
        let colour = carrier.is_some();
        if let Some(Carrier { phase, step }) = carrier {
            self.carrier = Carrier { phase: phase - step * self.y.len() as f64, step };
        }
        // One sample that is not a number would stay in the sum of lines
        self.y.extend(input.iter().map(|&v| if v.is_finite() { v } else { 0.0 }));
        if colour {
            self.cr.extend_from_slice(&cr[..input.len()]);
            self.ci.extend_from_slice(&ci[..input.len()]);
        } else {
            self.cr.resize(self.y.len(), 0.0);
            self.ci.resize(self.y.len(), 0.0);
        }
        // A line and what the fit may move it by
        while self.start + self.period + (2 * TAPS) as f64 + PORCH < self.y.len() as f64 {
            if self.in_place {
                self.measure();
            }
            self.resample(colour);
            // Sample n stands for n to n + 1, as in `resample`
            let Carrier { phase, step } = self.carrier;
            let along = Carrier { phase: phase + step * (self.start - 0.5), step: step * self.period / LINE_SIZE as f64 };
            self.add_up();
            let step = if self.in_place { LOCK_STEP } else { -LOCK_STEP };
            self.locked = (self.locked + step).clamp(0, MAX_LOCK);
            let retune = handler(&mut self.line, &self.line_cr, &self.line_ci, along, self.locked);
            self.start += self.period;
            self.fit.next_line();
            self.since_look += 1;
            if let Some(omega) = retune {
                self.set_omega(omega);
            } else if self.since_look >= LOOK_EVERY {
                self.since_look = 0;
                self.look();
            }
        }

        let done = (self.start as usize).saturating_sub(Self::BEFORE).min(self.y.len());
        self.y.drain(..done);
        self.cr.drain(..done);
        self.ci.drain(..done);
        self.carrier.phase = (self.carrier.phase + self.carrier.step * done as f64).fract();
        self.start -= done as f64;
    }

    /// Mean of the video from `a` to `b`, which may lie between samples: sample n is what is
    /// between n and n + 1.
    fn mean(&self, a: f64, b: f64) -> f64 {
        let (i, j) = (a as usize, b as usize);
        let whole = f64::from(self.y[i..j].iter().sum::<f32>());
        (whole - (a - i as f64) * f64::from(self.y[i]) + (b - j as f64) * f64::from(self.y[j])) / (b - a)
    }

    /// Measure this line's pulse and move the fit by it.
    fn measure(&mut self) {
        let mid = self.start + HALF;
        let reach = HALF + PORCH;
        let pulse = self.mean(mid - HALF, mid + HALF);
        let porches = (self.mean(mid - reach, mid - HALF) + self.mean(mid + HALF, mid + reach)) / 2.0;
        // Vertical sync's pulses, half as long or most of the line, show half the depth
        if porches - pulse < 0.7 * self.depth {
            return;
        }
        // In place, both sides of the middle hold as much of the pulse
        let d = (self.mean(mid - reach, mid) - self.mean(mid, mid + reach)) * reach / (2.0 * self.depth);
        let (shift, rate) = self.fit.add(d.clamp(-PORCH, PORCH));
        self.start += shift;
        self.period = (self.period + rate).clamp(self.nominal * (1.0 - PERIOD_WINDOW), self.nominal * (1.0 + PERIOD_WINDOW));
    }

    fn resample(&mut self, colour: bool) {
        const ONE: f64 = (1u64 << 32) as f64;
        // The bank's middle is between its fourth and fifth taps, and the middle of sample n is
        // half past n. In whole samples and 2^-32 of one, as floats it took twice as long
        let first = self.start - (TAPS / 2 - 1) as f64 - 0.5;
        let from = first as usize;
        let step = (self.period / LINE_SIZE as f64 * ONE) as u64;
        let at = ((first - from as f64) * ONE) as u64;
        let bank = &self.bank;
        let run = |x: &[f32], out: &mut [f32]| {
            let x = &x[from..];
            let mut at = at;
            for out in out {
                let i = (at >> 32) as usize;
                let t = &bank[(at >> 25) as usize % PHASES];
                let x: &[f32; TAPS] = x[i..i + TAPS].try_into().unwrap();
                *out = ((x[0] * t[0] + x[1] * t[1]) + (x[2] * t[2] + x[3] * t[3])) + ((x[4] * t[4] + x[5] * t[5]) + (x[6] * t[6] + x[7] * t[7]));
                at += step;
            }
        };
        run(&self.y, &mut self.line);
        if colour {
            run(&self.cr, &mut self.line_cr);
            run(&self.ci, &mut self.line_ci);
        }
    }

    /// Add this line to the sum.
    fn add_up(&mut self) {
        let keep = 1.0 - 1.0 / self.memory;
        let mut change = 0.0;
        for ((sum, last), px) in self.sum.iter_mut().zip(&mut self.last).zip(self.line.chunks_exact(BIN)) {
            let v = px.iter().sum::<f32>() / BIN as f32;
            *sum = *sum * keep + v;
            change += (v - *last) * (v - *last);
            *last = v;
        }
        self.weight = self.weight * keep + 1.0;
        // Two lines' noise is in the difference
        self.noise += (change / (2 * BINS) as f32 - self.noise) / SUM_LINES;
    }

    /// Look for the sync in the sum: the lowest stretch as long as the pulse.
    fn look(&mut self) {
        let level = |from: usize, bins: usize| (from..from + bins).map(|b| self.sum[b % BINS]).sum::<f32>() / (bins as f32 * self.weight);
        // How far the porches around a pulse starting at bin `at` stand over it
        let depth = |at: usize| (level(at + BINS - PORCH_BINS, PORCH_BINS) + level(at + PULSE_BINS + 1, PORCH_BINS)) / 2.0 - level(at, PULSE_BINS);
        let mut best = 0;
        let mut lowest = f32::INFINITY;
        for at in 0..BINS {
            let l = level(at, PULSE_BINS);
            if l < lowest {
                (best, lowest) = (at, l);
            }
        }
        let here = depth(0);
        let there = depth(best);
        // Noise left in the sum's weighted lines, over the bins of a pulse and two porches
        let left = |weight: f32| (self.noise / (2.0 * weight - 1.0).max(1.0) * (1.0 / PULSE_BINS as f32 + 0.5 / PORCH_BINS as f32)).sqrt();
        let quiet = there > CLEAR * left(QUICK_LINES);
        let left = left(self.weight);
        let near = best <= 2 || best >= BINS - 2;

        // Another place has to be clearly lower, not a tie broken by noise
        self.in_place = here > CLEAR * left && (near || level(0, PULSE_BINS) - lowest < 0.25 * here);
        self.memory = if quiet && !self.in_place { QUICK_LINES } else { SUM_LINES };
        if self.in_place {
            self.depth = f64::from(here);
            self.elsewhere = (0, 0);
            return;
        }
        if there <= CLEAR * left {
            self.elsewhere = (0, 0);
            return;
        }
        let (at, looks) = self.elsewhere;
        let same = looks > 0 && (best + BINS - at + 3) % BINS <= 6;
        self.elsewhere = (best, if same { looks + 1 } else { 1 });
        if self.elsewhere.1 < AGREE {
            return;
        }
        // Forward to the next pulse there: never back over samples already gone
        self.start += (best * BIN) as f64 * self.period / LINE_SIZE as f64;
        self.depth = f64::from(there);
        self.sum.rotate_left(best);
        self.last.rotate_left(best);
        self.fit = Fit::new();
        self.in_place = true;
        self.memory = SUM_LINES;
        self.elsewhere = (0, 0);
        self.locked = FOUND;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PAL lines of `period` samples from sample `first`, mid-grey with a black bar as wide as a
    /// sync, and white noise of deviation `noise`.
    fn video(lines: usize, first: f64, period: f64, noise: f32) -> Vec<f32> {
        let mut seed = 1u32;
        let mut uniform = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32 - 0.5
        };
        (0..(lines as f64 * period) as usize)
            .map(|n| {
                let at = (n as f64 - first).rem_euclid(period);
                let clean = match at as usize {
                    0..=46 => -0.43,
                    47..=104 | 625.. => 0.0,
                    300..=346 => 0.0,
                    _ => 0.5,
                };
                clean + noise * (0..12).map(|_| uniform()).sum::<f32>()
            })
            .collect()
    }

    /// Where each line started and its lock, by a rotation carried in place of the colour.
    fn starts(sync: &mut LineSync, y: &[f32]) -> Vec<(f64, i32)> {
        const TURN: f64 = 4096.0;
        let turn = |n: usize| 2.0 * std::f64::consts::PI * n as f64 / TURN;
        let cr: Vec<f32> = (0..y.len()).map(|n| turn(n).cos() as f32).collect();
        let ci: Vec<f32> = (0..y.len()).map(|n| turn(n).sin() as f32).collect();
        let mut out: Vec<(f64, i32)> = Vec::new();
        for at in (0..y.len()).step_by(8192) {
            let to = (at + 8192).min(y.len());
            sync.run(&y[at..to], &cr[at..to], &ci[at..to], Some(Carrier::default()), &mut |_, cr, ci, _, locked| {
                let a = f64::from(ci[0]).atan2(f64::from(cr[0])) / (2.0 * std::f64::consts::PI) * TURN;
                let on = out.last().map_or(a, |l| l.0 + (a - l.0).rem_euclid(TURN));
                out.push((on, locked));
                None
            });
        }
        out
    }

    /// How far the starts are from the true ones, past the first `skip` lines: mean and spread.
    fn error(starts: &[(f64, i32)], skip: usize, first: f64, period: f64) -> (f64, f64) {
        let e: Vec<f64> = starts[skip..].iter().map(|(s, _)| (s - first + period / 2.0).rem_euclid(period) - period / 2.0).collect();
        let mean = e.iter().sum::<f64>() / e.len() as f64;
        (mean, (e.iter().map(|e| (e - mean).powi(2)).sum::<f64>() / e.len() as f64).sqrt())
    }

    #[test]
    fn finds_the_sync_and_holds_it() {
        for (first, period) in [(0.0, 640.0), (123.4, 640.3), (400.0, 639.6), (250.0, 641.0)] {
            let got = starts(&mut LineSync::new(1.0), &video(1000, first, period, 0.0));
            let (mean, spread) = error(&got, 300, first, period);
            assert!(mean.abs() < 0.6 && spread < 0.1, "{first} {period}: {mean} {spread}");
            assert!(got.last().unwrap().1 == MAX_LOCK);
        }
    }

    #[test]
    fn noise_as_strong_as_the_sync_moves_no_line() {
        let got = starts(&mut LineSync::new(1.0), &video(3000, 200.0, 640.1, 0.43));
        let (mean, spread) = error(&got, 500, 200.0, 640.1);
        assert!(mean.abs() < 1.0 && spread < 0.8, "{mean} {spread}");
    }

    #[test]
    fn noise_alone_is_no_sync() {
        let y: Vec<f32> = video(20000, 0.0, 640.0, 0.5).iter().zip(video(20000, 0.0, 640.0, 0.0)).map(|(a, b)| a - b).collect();
        let locks = starts(&mut LineSync::new(1.0), &y);
        assert!(locks.iter().all(|l| l.1 <= 750), "{:?}", locks.iter().map(|l| l.1).max());
    }

    #[test]
    fn follows_lines_that_jump() {
        let mut y = video(600, 100.0, 640.0, 0.05);
        y.extend(video(600, 350.0, 640.0, 0.05));
        let got = starts(&mut LineSync::new(1.0), &y);
        let (mean, spread) = error(&got[got.len() - 400..], 0, 350.0, 640.0);
        assert!(mean.abs() < 0.6 && spread < 0.2, "{mean} {spread}");
    }
}
