// BirriaSDR's interleaved i16 I,Q to f32, shifted so that the sample at `offset` Hz lands at 0.
//
// QuarterShift is what the decoder uses: the chip is tuned so the channel sits at exactly a
// quarter of the rate below the centre, and moving it to 0 is then multiplying sample n by
// j^n, only signs and a swap. Shift moves by any amount, for recordings made at other centres.
//
// A phasor stepped once per sample is a dependency chain that does not vectorize. Instead a
// table holds the phasor for TABLE consecutive samples, and each block of TABLE samples is
// multiplied by its start phasor times the table: two independent complex multiplies per
// sample. The start phasor advances in f64 and is renormalized, so it does not drift.

use super::v4::quarter_turn;

const TABLE: usize = 1024;
pub const SCALE: f32 = 1.0 / 8192.0;

pub struct Shift {
    rate: f64,
    table_re: Vec<f32>,
    table_im: Vec<f32>,
    step: (f64, f64),
    base: (f64, f64),
    pos: usize,
    offset: f64,
}

impl Shift {
    pub fn new(rate: f64, offset: f64) -> Shift {
        let mut s = Shift { rate, table_re: vec![0.0; TABLE], table_im: vec![0.0; TABLE], step: (1.0, 0.0), base: (1.0, 0.0), pos: 0, offset: 0.0 };
        s.set_offset(offset);
        s
    }

    pub fn offset(&self) -> f64 {
        self.offset
    }

    pub fn set_offset(&mut self, offset: f64) {
        self.offset = offset;
        let w = -2.0 * std::f64::consts::PI * offset / self.rate;
        for k in 0..TABLE {
            let a = w * k as f64;
            self.table_re[k] = a.cos() as f32;
            self.table_im[k] = a.sin() as f32;
        }
        let a = w * TABLE as f64;
        self.step = (a.cos(), a.sin());
        self.pos = 0;
    }

    /// Appends iq.len() / 2 samples to `re` and `im`.
    pub fn process(&mut self, iq: &[i16], re: &mut Vec<f32>, im: &mut Vec<f32>) {
        let n = iq.len() / 2;
        let start = re.len();
        re.resize(start + n, 0.0);
        im.resize(start + n, 0.0);
        let (re, im) = (&mut re[start..], &mut im[start..]);
        let mut i = 0;
        while i < n {
            // As far as the end of this table block or of the input
            let len = (TABLE - self.pos).min(n - i);
            let (br, bi) = (self.base.0 as f32, self.base.1 as f32);
            let tr = &self.table_re[self.pos..self.pos + len];
            let ti = &self.table_im[self.pos..self.pos + len];
            let x = &iq[2 * i..2 * (i + len)];
            let (or, oi) = (&mut re[i..i + len], &mut im[i..i + len]);
            // Zipped, not indexed: bounds checks per element kept this from vectorizing
            for ((((x, &tr), &ti), or), oi) in x.chunks_exact(2).zip(tr).zip(ti).zip(or.iter_mut()).zip(oi.iter_mut()) {
                let pr = tr * br - ti * bi;
                let pi = tr * bi + ti * br;
                let (xr, xi) = (x[0] as f32 * SCALE, x[1] as f32 * SCALE);
                *or = xr * pr - xi * pi;
                *oi = xr * pi + xi * pr;
            }
            i += len;
            self.pos += len;
            if self.pos == TABLE {
                self.pos = 0;
                let (a, b) = self.base;
                let (c, d) = self.step;
                let (r, s) = (a * c - b * d, a * d + b * c);
                let m = (r * r + s * s).sqrt();
                self.base = (r / m, s / m);
            }
        }
    }
}

/// i16 I,Q to f32 with the channel moved up from -rate/4 to 0.
pub struct QuarterShift {
    /// n modulo 4 of the next sample
    pub n: usize,
}

impl QuarterShift {
    pub fn new() -> QuarterShift {
        QuarterShift { n: 0 }
    }

    /// Appends iq.len() / 2 samples to `re` and `im`.
    pub fn process(&mut self, iq: &[i16], re: &mut Vec<f32>, im: &mut Vec<f32>) {
        // x * j^n for n = 0, 1, 2, 3: (r, i), (-i, r), (-r, -i), (i, -r)
        let one = |n: usize, r: f32, i: f32| match n & 3 {
            0 => (r, i),
            1 => (-i, r),
            2 => (-r, -i),
            _ => (i, -r),
        };
        let mut x = iq;
        // Up to a multiple of four, one at a time
        while self.n & 3 != 0 && x.len() >= 2 {
            let (r, i) = one(self.n, x[0] as f32 * SCALE, x[1] as f32 * SCALE);
            re.push(r);
            im.push(i);
            self.n += 1;
            x = &x[2..];
        }
        // Then eight at a time
        let (eights, rest) = x.as_chunks::<16>();
        let (r0, i0) = (re.len(), im.len());
        re.resize(r0 + 8 * eights.len(), 0.0);
        im.resize(i0 + 8 * eights.len(), 0.0);
        for ((x, r), i) in eights.iter().zip(re[r0..].as_chunks_mut().0).zip(im[i0..].as_chunks_mut().0) {
            quarter_turn(x, r, i);
        }
        for c in rest.chunks_exact(2) {
            let (r, i) = one(self.n, c[0] as f32 * SCALE, c[1] as f32 * SCALE);
            re.push(r);
            im.push(i);
            self.n += 1;
        }
        self.n &= 3;
    }
}

/// Takes off the tuner's own leak into the middle of the band, where the edge of the video is:
/// the mean of the samples, which the channel, a quarter of the rate away, hardly moves. It
/// works on what QuarterShift gives, where that is a tone of four phases.
#[derive(Default)]
pub struct Leak {
    n: usize,
    /// The sums of this window, by phase, and the leak as it is in each phase.
    sums: [[f32; 4]; 2],
    leak: [[f32; 4]; 2],
    dc: (f32, f32),
}

impl Leak {
    /// Samples to a mean, and what each moves the leak by: 2 ms to follow a gain change.
    const WINDOW: usize = 2048;
    const SMOOTH: f32 = 0.05;

    pub fn process(&mut self, re: &mut [f32], im: &mut [f32]) {
        let mut at = 0;
        while at < re.len() {
            let len = (Self::WINDOW - self.n).min(re.len() - at);
            let phase = self.n & 3;
            for (v, (sums, leak)) in [&mut *re, &mut *im].into_iter().zip(self.sums.iter_mut().zip(&self.leak)) {
                let (head, fours) = v[at..at + len].split_at_mut(((4 - phase) & 3).min(len));
                let (fours, tail) = fours.as_chunks_mut::<4>();
                let mut one = |v: &mut f32, k: usize| {
                    sums[k] += *v;
                    *v -= leak[k];
                };
                head.iter_mut().enumerate().for_each(|(k, v)| one(v, phase + k));
                tail.iter_mut().enumerate().for_each(|(k, v)| one(v, k));
                for v in fours {
                    for k in 0..4 {
                        sums[k] += v[k];
                        v[k] -= leak[k];
                    }
                }
            }
            at += len;
            self.n += len;
            if self.n == Self::WINDOW {
                self.end_window();
            }
        }
    }

    fn end_window(&mut self) {
        let [r, i] = std::mem::take(&mut self.sums);
        // Turned back by j^n
        let n = Self::WINDOW as f32;
        let mean = ((r[0] + i[1] - r[2] - i[3]) / n, (i[0] - r[1] - i[2] + r[3]) / n);
        self.dc.0 += Self::SMOOTH * (mean.0 - self.dc.0);
        self.dc.1 += Self::SMOOTH * (mean.1 - self.dc.1);
        let (r, i) = self.dc;
        self.leak = [[r, -i, -r, i], [i, r, -i, -r]];
        self.n = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_leak_goes_and_the_channel_stays() {
        let n = 400_000;
        // A leak at (900, -500) beside a channel a quarter below
        let iq: Vec<i16> = (0..n).flat_map(|k| { let a = -std::f32::consts::FRAC_PI_2 * (k % 4) as f32; [(4000.0 * a.cos()) as i16 + 900, (4000.0 * a.sin()) as i16 - 500] }).collect();
        let (mut shift, mut leak) = (QuarterShift::new(), Leak::default());
        let (mut re, mut im) = (Vec::new(), Vec::new());
        // Blocks that are no multiple of the four phases
        for b in iq.chunks(2 * 1777) {
            let from = re.len();
            shift.process(b, &mut re, &mut im);
            leak.process(&mut re[from..], &mut im[from..]);
        }
        let want = 4000.0 * SCALE;
        assert!(re[n - 4000..].iter().zip(&im[n - 4000..]).all(|(r, i)| (r - want).abs() < 1e-3 && i.abs() < 1e-3), "{:?} {:?}", &re[n - 4..], &im[n - 4..]);
    }

    #[test]
    fn quarter_shift_moves_a_carrier_at_minus_a_quarter_to_zero() {
        let n = 10_000;
        let iq: Vec<i16> = (0..n)
            .flat_map(|i| {
                let a = -std::f64::consts::FRAC_PI_2 * i as f64 + 0.3;
                [(a.cos() * 4000.0).round() as i16, (a.sin() * 4000.0).round() as i16]
            })
            .collect();
        let mut s = QuarterShift::new();
        let (mut re, mut im) = (Vec::new(), Vec::new());
        for chunk in iq.chunks(2 * 7) {
            s.process(chunk, &mut re, &mut im);
        }
        assert_eq!(re.len(), n);
        assert!(re.iter().zip(&im).all(|(r, i)| (i.atan2(*r) - 0.3).abs() < 1e-3));
    }

    #[test]
    fn moves_a_carrier_to_zero() {
        let rate = 40e6;
        let f = -8e6;
        let n = 50_000;
        let iq: Vec<i16> = (0..n)
            .flat_map(|i| {
                let a = 2.0 * std::f64::consts::PI * f * i as f64 / rate;
                [(a.cos() * 4000.0) as i16, (a.sin() * 4000.0) as i16]
            })
            .collect();
        let mut s = Shift::new(rate, f);
        let (mut re, mut im) = (Vec::new(), Vec::new());
        for chunk in iq.chunks(2 * 777) {
            s.process(chunk, &mut re, &mut im);
        }
        // Constant phase after the shift: no residual rotation
        let p0 = im[0].atan2(re[0]);
        let p1 = im[n - 1].atan2(re[n - 1]);
        assert!((p1 - p0).abs() < 1e-2, "phase drifted from {p0} to {p1}");
    }
}
