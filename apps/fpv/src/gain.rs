// The receiver's own gain control and its choice of antenna.
//
// The chip sends both antennas' samples at once, so the better one is picked block by block
// from what both carry, with no switch in the radio and nothing lost. The gain is the same
// for both and follows the level of the one in use. A change moves the level cleanly, which
// FM does not see, but the call takes 25 to 40 ms: it is made on a thread of its own.
//
// BirriaSDR has an automatic gain too. Its table has the filter stage at 2 and 4 dB for
// codes 7 and 8 and nothing for the rest, where on these samples every code is 2 dB, so it
// stepped by the wrong amounts.

use crate::birria::Gain;

/// Each LNA code's gain in dB, measured on a transmitter at 5.7 GHz through both antennas.
const LNA: [i32; 6] = [0, 6, 11, 13, 19, 24];
const LPF_DB: i32 = 2;
const LPF_MAX: i32 = 9;
const DIGITAL_MAX: i32 = 12;
const ANALOG: i32 = LNA[5] + LPF_DB * LPF_MAX;

/// The level aimed at, dB under full scale, and how far off is left alone. FM's level is
/// steady, so it can sit high; from about 30 under, more gain no longer lowers the noise.
const TARGET_DB: f32 = -15.0;
const SLACK_DB: f32 = 4.0;
/// The largest step, but for the first after a new channel.
const STEP_DB: f32 = 6.0;
const FIRST_STEP_DB: f32 = 30.0;
/// The share of values at full scale that is clipping, and heavy clipping.
const CLIPPING: f32 = 0.01;
const HEAVY: f32 = 0.2;

pub fn total(g: Gain) -> i32 {
    LNA[usize::from(g.lna).min(5)] + LPF_DB * i32::from(g.lpf) + i32::from(g.digital)
}

/// The codes for a total, within a dB: the LNA first, which costs the least noise, and
/// digital gain only once the analog stages have no more.
pub fn codes(total: i32) -> Gain {
    let t = total.clamp(0, ANALOG + DIGITAL_MAX);
    let lna = LNA.iter().rposition(|&g| g <= t).unwrap_or(0);
    let lpf = ((t - LNA[lna] + 1) / LPF_DB).min(LPF_MAX);
    Gain { lna: lna as u8, lpf: lpf as u8, digital: (t - ANALOG).max(0) as u8 }
}

/// What some of an antenna's samples show.
#[derive(Clone, Copy, Default)]
pub struct Reading {
    /// Mean square of a component, of full scale.
    pub power: f32,
    /// The share of values at full scale.
    pub rail: f32,
    /// Carrier to noise, dB, from -10 to 30.
    pub cnr: f32,
}

impl Reading {
    /// Of interleaved I,Q. An FM carrier's power is steady and noise's is not, which tells
    /// them apart as in the follower.
    pub fn of(iq: &[i16], full_scale: f32) -> Reading {
        const N: usize = 8;
        let (mut m2, mut m4, mut rail) = ([0.0f32; N], [0.0f32; N], [0.0f32; N]);
        let (unit, limit) = (1.0 / full_scale, 0.97);
        let chunks = iq.chunks_exact(2 * N);
        let n = (chunks.len() * N).max(1) as f32;
        for c in chunks {
            for k in 0..N {
                let (i, q) = (f32::from(c[2 * k]) * unit, f32::from(c[2 * k + 1]) * unit);
                let p = i * i + q * q;
                m2[k] += p;
                m4[k] += p * p;
                rail[k] += f32::from(u8::from(i.abs() >= limit)) + f32::from(u8::from(q.abs() >= limit));
            }
        }
        let sum = |v: [f32; N]| v.iter().sum::<f32>() / n;
        let (m2, m4) = (sum(m2), sum(m4));
        let carrier = (2.0 * m2 * m2 - m4).max(0.0).sqrt().min(m2);
        let cnr = 10.0 * ((carrier + 1e-12) / (m2 - carrier + 1e-12)).log10();
        Reading { power: m2 / 2.0, rail: sum(rail) / 2.0, cnr: cnr.clamp(-10.0, 30.0) }
    }
}

/// Which antenna is used.
pub struct Antennas {
    pub used: usize,
    /// Smoothed carrier to noise of both, and the blocks since the last change.
    cnr: Option<[f32; 2]>,
    held: u32,
}

impl Antennas {
    /// Blocks of 0.8 ms: how fast the readings settle, and how long a choice is kept.
    const SMOOTH: f32 = 0.02;
    const HOLD: u32 = 370;
    /// Better by this to take over, and over this the one in use is good enough.
    const BETTER_DB: f32 = 2.0;
    const GOOD_DB: f32 = 18.0;

    pub fn new() -> Antennas {
        Antennas { used: 0, cnr: None, held: 0 }
    }

    /// Another channel: the first readings decide again.
    pub fn restart(&mut self) {
        self.cnr = None;
    }

    pub fn choose(&mut self, now: [Reading; 2]) -> usize {
        let now = now.map(|r| r.cnr);
        let Some(cnr) = &mut self.cnr else {
            self.cnr = Some(now);
            self.used = usize::from(now[1] > now[0]);
            // Not held: one block is little to go by
            self.held = Self::HOLD - 50;
            return self.used;
        };
        for (c, n) in cnr.iter_mut().zip(now) {
            *c += Self::SMOOTH * (n - *c);
        }
        self.held = self.held.saturating_add(1);
        let (own, other) = (cnr[self.used], cnr[1 - self.used]);
        if self.held >= Self::HOLD && own < Self::GOOD_DB && other > own + Self::BETTER_DB {
            self.used = 1 - self.used;
            self.held = 0;
        }
        self.used
    }
}

/// Readings of the antenna in use since they were last taken.
#[derive(Default)]
pub struct Meter {
    power: f32,
    rail: f32,
    count: u32,
}

impl Meter {
    pub fn add(&mut self, r: Reading) {
        self.power += r.power;
        self.rail += r.rail;
        self.count += 1;
    }

    /// The level in dB under full scale and the share clipped, if there were readings.
    pub fn take(&mut self) -> Option<(f32, f32)> {
        let m = std::mem::take(self);
        (m.count > 0).then(|| (10.0 * (m.power / m.count as f32 + 1e-12).log10(), m.rail / m.count as f32))
    }
}

/// The gain's rule, a reading every 50 ms or so.
#[derive(Default)]
pub struct Agc {
    level: Option<f32>,
}

impl Agc {
    /// Another channel: nothing of the last one's level holds.
    pub fn restart(&mut self) {
        self.level = None;
    }

    /// The total to go to from `total`, when it should change.
    pub fn next(&mut self, total: i32, (level, rail): (f32, f32)) -> Option<i32> {
        let limit = if self.level.is_none() { FIRST_STEP_DB } else { STEP_DB };
        let mean = self.level.map_or(level, |l| l + 0.5 * (level - l));
        let error = TARGET_DB - mean;
        let step = if rail >= HEAVY {
            -12.0
        } else if rail >= CLIPPING {
            -6.0
        } else if error.abs() > SLACK_DB {
            error.clamp(-limit, limit)
        } else {
            0.0
        };
        let next = (total + step.round() as i32).clamp(0, ANALOG + DIGITAL_MAX);
        self.level = Some(mean + (next - total) as f32);
        (next != total).then_some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_total_has_codes_within_a_db() {
        for t in 0..=ANALOG + DIGITAL_MAX {
            let g = codes(t);
            assert!((total(g) - t).abs() <= 1, "{t}: {}/{}/{}", g.lna, g.lpf, g.digital);
            assert!(g.lna <= 5 && g.lpf <= 9 && g.digital <= 12);
            assert!(g.digital == 0 || (g.lna, g.lpf) == (5, 9));
        }
    }

    /// Runs the rule on a signal of `input` dB at no gain, from `start`; the level it ends
    /// at and how many readings that took.
    fn settle(input: f32, start: i32) -> (f32, usize) {
        let (mut agc, mut t, mut last) = (Agc::default(), start, 0);
        let level = |t: i32| (input + total(codes(t)) as f32).min(-3.0);
        for k in 1..100 {
            let l = level(t);
            if let Some(next) = agc.next(t, (l, if input + t as f32 > -4.0 { 0.3 } else { 0.0 })) {
                (t, last) = (total(codes(next)), k);
            }
        }
        (level(t), last)
    }

    #[test]
    fn it_settles_on_any_signal_and_stays() {
        for input in -60..-16 {
            for start in [0, 20, ANALOG, ANALOG + DIGITAL_MAX] {
                let (level, readings) = settle(input as f32, start);
                assert!((level - TARGET_DB).abs() <= SLACK_DB + 1.0, "{input} from {start}: {level}");
                assert!(readings <= 8, "{input} from {start}: {readings} readings");
            }
        }
    }

    #[test]
    fn a_reading_tells_a_carrier_from_noise() {
        let mut seed = 1u32;
        let mut rng = || (0..12).map(|_| { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (seed >> 8) as f32 / 16_777_216.0 }).sum::<f32>() - 6.0;
        let mut iq = |carrier: f32, noise: f32| -> Vec<i16> {
            (0..8192).flat_map(|n| { let a = n as f32 * 0.3; [a.cos() * carrier + rng() * noise, a.sin() * carrier + rng() * noise] }).map(|v| v as i16).collect()
        };
        assert!(Reading::of(&iq(8000.0, 100.0), 32768.0).cnr > 25.0);
        // 8000^2 over 2 * 2000^2 is 9 dB
        assert!((Reading::of(&iq(8000.0, 2000.0), 32768.0).cnr - 9.0).abs() < 1.0);
        assert!(Reading::of(&iq(0.0, 2000.0), 32768.0).cnr < 0.0);
        assert!(Reading::of(&iq(60000.0, 0.0), 32768.0).rail > 0.3);
    }

    #[test]
    fn the_better_antenna_takes_over_but_not_for_nothing() {
        let r = |cnr: f32| Reading { cnr, ..Reading::default() };
        let mut a = Antennas::new();
        assert_eq!(a.choose([r(5.0), r(12.0)]), 1);
        let run = |a: &mut Antennas, c: [f32; 2]| (0..1000).map(|_| a.choose(c.map(r))).last();
        assert_eq!(run(&mut a, [10.0, 9.0]), Some(1), "1 dB is not worth a change");
        assert_eq!(run(&mut a, [10.0, 5.0]), Some(0));
        let mut a = Antennas::new();
        a.choose([r(19.0), r(18.0)]);
        assert_eq!(run(&mut a, [19.0, 28.0]), Some(0), "good enough");
    }
}
