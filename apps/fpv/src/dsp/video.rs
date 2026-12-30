// Lines to fields: level control, vertical sync, PAL/NTSC, colour. render.rs makes them pictures.
// A port of the SDR++ FPV plugin's FpvVideo, with colour added.

use super::follow::Levels;
use super::linesync::{Carrier, LINE_SIZE, SYNC_LEN};
use super::render::{Lines, LINES, SIDE, SPAN};

const EQUAL_LEN: usize = 23;
const HBLANK_START: usize = SYNC_LEN;
const HBLANK_END: usize = 105;
const HBLANK_LEN: usize = HBLANK_END - HBLANK_START + 1;
const SYNC_LEVEL: f32 = -0.428;

/// The colour burst: 5.6 us after the start of line sync, 2.25 us long, at 10 Msps; its
/// amplitude in brightness units (black to white is 1), the same in PAL and NTSC.
const BURST_START: usize = 57;
const BURST_LEN: usize = 22;
const BURST_AMP: f32 = 0.214;
/// Colour across a line: its band has no more detail than this.
pub const CHROMA: usize = WIDTH / 2;
/// Colour noise, of black to white, from which a field's colour leans on the one before of
/// its parity as much as on itself; and the least a field counts.
const CHROMA_NOISE: f32 = 0.05;
const CHROMA_LEAST: f32 = 0.15;
/// The most a field counts: detail that reads as colour changes sign from frame to frame, and
/// two of them cancel it. And the noise that movement is told from at least, for that to pass.
const CHROMA_MOST: f32 = 0.5;
const CHROMA_STILL: f32 = 0.03;
/// Neighbours that movement is judged by.
const MOVED: usize = 8;
/// Where a line is at the sync tip whatever the picture, clear of both its edges.
const TIP: std::ops::Range<usize> = 10..40;
/// Below this share of a full burst there is no colour to decode: on a weak signal it comes
/// down to a sixth.
const COLOUR_KILL: f32 = 0.1;
/// Noise, in grey levels, up to which colour shows whole, and from which not at all; and the
/// fields it takes to fade.
const FADE: (f32, f32) = (13.0, 22.0);
const FADE_FIELDS: f32 = 25.0;

/// Black and white levels after the level control (blanking 0, sync SYNC_LEVEL): PAL's are
/// 0 and 1; NTSC's sync is 40 IRE against PAL's 43, so its 100 IRE white is 1.07, and its
/// black is 7.5 IRE of setup above blanking.
fn levels(std: Standard) -> (f32, f32) {
    match std {
        Standard::Ntsc => (0.0803, 1.0700),
        _ => (0.0, 1.0),
    }
}

/// 52 us of picture (520 samples at 10 Msps) after 10.5 us of blanking, shown 4:3 in both
/// standards so the picture keeps its size when the standard changes.
pub const WIDTH: usize = 768;
pub const HEIGHT: usize = 576;
pub const PICTURE_SAMPLES: usize = 520;
const FIRST_PIXEL: usize = 105;
/// Where a line's two halves are at sync level in a broad pulse, clear of the line sync and the
/// gaps between the pulses, and how many such halves in a row are vertical sync: PAL has 5,
/// NTSC 6.
const HALVES: [std::ops::Range<usize>; 2] = [60..260, 335..585];
const BROAD_HALVES: i32 = 3;
/// Lines past its due end that a field waits for a vertical sync.
const LATE: i32 = 3;
/// No vertical sync within this many lines starts a new field anyway.
const FREE_RUN_LINES: i32 = 340;
/// Fields without vertical lock before Auto tries the other standard.
const HUNT_FIELDS: i32 = 25;
/// The same once the channel has shown its standard, ten seconds: a signal that comes back from
/// a dropout is of the standard it had, and tuned to the other its picture is torn.
const HUNT_KNOWN_FIELDS: i32 = 500;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Standard {
    Auto,
    Pal,
    Ntsc,
}

struct Geometry {
    first_active: i32,
    active_lines: i32,
}

fn geometry(std: Standard) -> Geometry {
    match std {
        Standard::Ntsc => Geometry { first_active: 14, active_lines: 240 },
        _ => Geometry { first_active: 19, active_lines: 288 },
    }
}

/// Line sync omega for a standard: LINE_SIZE samples per PAL line at 10 Msps.
pub fn line_omega(std: Standard) -> f64 {
    match std {
        Standard::Ntsc => (10e6 / 15734.264) / LINE_SIZE as f64,
        _ => 1.0,
    }
}

#[derive(Default)]
pub struct LineResult {
    pub field_done: bool,
    /// The line sync should move to this omega.
    pub retune: Option<f64>,
}

pub struct Video {
    pub standard: Standard,
    pub invert: bool,
    pub detected: Standard,
    pub field_lines: i32,
    pub vlock: i32,
    /// Fields ended by a vertical sync at a length PAL or NTSC has, counted for ever: the
    /// scan's check for video looks at how many arrive.
    pub good_fields: u32,
    pub offset: f32,
    pub gain: f32,
    /// Decode colour, when the signal has it.
    pub colour: bool,
    /// The last line had a colour burst strong enough to decode.
    pub has_colour: bool,
    /// Colour on a signal too weak for it: faded out, or shown all the same.
    pub fade: bool,
    /// The field so far, but for its colour.
    field: Lines,
    /// How much of the colour shows.
    shown: f32,
    prev_burst: (f32, f32),
    burst: (f32, f32),
    burst_amp: f32,
    /// The -U axis, smoothed over lines.
    axis: (f32, f32),
    /// PAL: this line's V sign, alternating, and how well measurements agree with it.
    v_sign: f32,
    v_agree: f32,
    /// The colour of the line before, U then V, and of the last field of each parity.
    prev_uv: Vec<f32>,
    field_uv: [Vec<f32>; 2],
    /// What the burst strays from its mean by, squared.
    burst_noise: f32,
    /// The same for a sync tip, and the last one.
    tip_noise: f32,
    tip: [f32; TIP.end - TIP.start],
    line_no: i32,
    /// Halves of lines in a row at sync level.
    broad_run: i32,
    line_std: Standard,
    unlocked_fields: i32,
    /// The standard this channel has locked in.
    known: Option<Standard>,
    /// The line sync is locked, for the caller to keep. The levels hold while it is not, or a
    /// dropout's noise would leave them far off when the signal is back.
    pub line_locked: bool,
    /// This field is the top one of the frame.
    top: bool,
    /// The two fields before it differed in that.
    interlaced: bool,
    /// The lines the last field of each parity had, from one vertical sync to the next; 0 when
    /// not known.
    lengths: [i32; 2],
    /// The parity of the field just completed, for whoever weaves fields together.
    pub field_lowered: bool,
}

/// Colour's band as it was on the carrier, from its two parts at baseband: a line's detail there
/// keeps its place from line to line. `at` is where on the line `cr` starts.
fn band(cr: &[f32], ci: &[f32], carrier: Carrier, at: usize, k: f32, out: &mut [f32]) {
    const PART: usize = 8;
    let turn = |t: f64| {
        let (s, c) = (t.fract() as f32 * std::f32::consts::TAU).sin_cos();
        (c, s)
    };
    let steps: [(f32, f32); PART] = std::array::from_fn(|i| turn(carrier.step * i as f64));
    for (n, ((out, cr), ci)) in out.chunks_exact_mut(PART).zip(cr.chunks_exact(PART)).zip(ci.chunks_exact(PART)).enumerate() {
        let (c, s) = turn(carrier.phase + carrier.step * (at + n * PART) as f64);
        for i in 0..PART {
            let (cos, sin) = (c * steps[i].0 - s * steps[i].1, s * steps[i].0 + c * steps[i].1);
            out[i] = k * (cr[i] * cos - ci[i] * sin);
        }
    }
}

impl Video {
    pub fn new() -> Video {
        Video {
            standard: Standard::Auto,
            invert: false,
            detected: Standard::Pal,
            field_lines: 0,
            vlock: 0,
            good_fields: 0,
            offset: 0.0,
            gain: 1.0,
            colour: true,
            has_colour: false,
            fade: true,
            field: Lines::new(),
            shown: 0.0,
            prev_burst: (0.0, 0.0),
            burst: (0.0, 0.0),
            burst_amp: 0.0,
            axis: (0.0, 0.0),
            v_sign: 1.0,
            v_agree: 0.0,
            prev_uv: vec![0.0; 2 * CHROMA],
            field_uv: [0, 1].map(|_| vec![0.0; 2 * CHROMA * HEIGHT / 2]),
            burst_noise: 0.0,
            tip_noise: 0.0,
            tip: [0.0; TIP.end - TIP.start],
            line_no: 0,
            broad_run: 0,
            line_std: Standard::Pal,
            unlocked_fields: 0,
            known: None,
            line_locked: false,
            top: false,
            interlaced: false,
            lengths: [0; 2],
            field_lowered: false,
        }
    }

    /// The standard being drawn: the forced one, or in Auto the current guess.
    pub fn effective(&self) -> Standard {
        if self.standard != Standard::Auto {
            self.standard
        } else {
            self.line_std
        }
    }

    /// Picture lines per field in the standard being drawn.
    pub fn active_lines(&self) -> usize {
        geometry(self.effective()).active_lines as usize
    }

    /// Returns the omega to retune the line sync to, if any.
    pub fn set_standard(&mut self, std: Standard) -> Option<f64> {
        self.standard = std;
        self.tune(if std != Standard::Auto { std } else { self.line_std })
    }

    /// Where the sync tip and blanking are in the demodulated video.
    pub fn levels(&self) -> Levels {
        let blank = -self.offset;
        Levels { tip: blank + SYNC_LEVEL / self.gain, blank }
    }

    /// Noise in the picture, in grey levels of 255.
    pub fn noise(&self) -> f32 {
        let (black, white) = levels(self.effective());
        // A picture has some more of it than a sync tip
        1.25 * self.tip_noise.sqrt() * 255.0 / (white - black)
    }

    /// Colour noise, of black to white.
    fn colour_noise(&self) -> f32 {
        let (black, white) = levels(self.effective());
        // A sample's from the burst's, whose mean is over some BURST_LEN / 4 that are
        // independent in the colour's band
        (self.burst_noise * (BURST_LEN / 4) as f32).sqrt() * BURST_AMP / self.burst_amp.max(1e-6) / (white - black)
    }

    /// The field just completed.
    pub fn copy_to(&self, to: &mut Lines) {
        to.copy_from(&self.field);
        let n = self.field.lines * 2 * CHROMA;
        to.uv[..n].copy_from_slice(&self.field_uv[usize::from(self.field_lowered)][..n]);
    }

    /// Another channel, which may be of another standard.
    pub fn new_channel(&mut self) {
        self.known = None;
    }

    fn tune(&mut self, std: Standard) -> Option<f64> {
        if std == self.line_std {
            return None;
        }
        self.line_std = std;
        self.unlocked_fields = 0;
        self.vlock = 0;
        self.lengths = [0; 2];
        Some(line_omega(std))
    }

    /// One line: brightness `data`, and the colour carrier at baseband (cr, ci).
    pub fn line(&mut self, data: &mut [f32], cr: &[f32], ci: &[f32], carrier: Carrier) -> LineResult {
        let mut result = LineResult::default();
        if self.invert {
            data.iter_mut().for_each(|v| *v = -*v);
        }
        let (offset, gain) = (self.offset, self.gain);
        data.iter_mut().for_each(|v| *v = (*v + offset) * gain);

        let sync_l = data[..EQUAL_LEN].iter().sum::<f32>() / EQUAL_LEN as f32;
        let sync_r = data[EQUAL_LEN..SYNC_LEN].iter().sum::<f32>() / (SYNC_LEN - EQUAL_LEN) as f32;
        let sync_level = (sync_l + sync_r) * 0.5;
        let blank = data[HBLANK_START..HBLANK_START + HBLANK_LEN].iter().sum::<f32>() / HBLANK_LEN as f32;

        if self.line_locked {
            // Against the line before: a tip's own ripple is the same in every line
            let mut d = [0f32; TIP.end - TIP.start];
            for ((d, v), old) in d.iter_mut().zip(&data[TIP]).zip(&mut self.tip) {
                *d = v - std::mem::replace(old, *v);
            }
            let mean = d.iter().sum::<f32>() / d.len() as f32;
            let stray = d.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / (2 * d.len()) as f32;
            // A vertical sync's lines have no tip there to compare
            if stray < 4.0 * self.tip_noise + 0.001 || self.vlock <= 5 {
                self.tip_noise += 0.01 * (stray - self.tip_noise);
            }
            self.offset = (self.offset - (blank / self.gain) * 0.001).clamp(-1.0, 1.0);
            self.gain = (self.gain - (blank - sync_level + SYNC_LEVEL) * 0.01).clamp(0.1, 10.0);
        }

        // A broad pulse keeps the signal at sync level for most of half a line; a run of them is
        // vertical sync, and the field starts where the run ends. A half's mean is over so many
        // samples that it tells in noise which the line sync is lost in.
        for (half, range) in HALVES.into_iter().enumerate() {
            let len = range.len() as f32;
            if data[range].iter().sum::<f32>() / len < 0.5 * SYNC_LEVEL {
                self.broad_run += 1;
                continue;
            }
            if self.broad_run >= BROAD_HALVES && self.line_no > self.field_window().0 {
                self.end_field(true, &mut result);
                // Interlace: the fields' vertical syncs are half a line apart, so one ends with
                // a line and the other in the middle of one. The top field is PAL's that ends in
                // the middle and NTSC's that ends with the line, and the first lines of the
                // two then lie half a line apart when counted so.
                let mid_line = half == 1;
                let ntsc = self.effective() == Standard::Ntsc;
                self.begin_field(mid_line != ntsc);
                self.line_no = if mid_line && ntsc { -1 } else { 0 };
            }
            self.broad_run = 0;
        }

        // Around the vertical sync lines have no burst: only PAL's switch goes on
        let g = geometry(self.effective());
        let bare = self.vlock > 5 && !(-2..g.active_lines).contains(&(self.line_no - g.first_active));
        if bare && self.effective() != Standard::Ntsc {
            self.v_sign = -self.v_sign;
        }
        let colour = self.colour && if bare { self.has_colour } else { self.decode_burst(cr, ci) };
        self.has_colour = colour;

        let g = geometry(self.effective());
        let row = self.line_no - g.first_active;
        if row >= 0 && row < g.active_lines {
            let row = row as usize;
            let (black, white) = levels(self.effective());
            let k = 255.0 / (white - black);
            let at = FIRST_PIXEL - SIDE;
            for (y, v) in self.field.y[row * SPAN..][..SPAN].iter_mut().zip(&data[at..]) {
                *y = (v - black) * k;
            }
            if self.colour {
                let k = 2.0 * self.gain * if self.invert { -k } else { k };
                band(&cr[at..], &ci[at..], carrier, at, k, &mut self.field.band[row * SPAN..][..SPAN]);
                self.colour_row(cr, ci, row);
            }
        }

        self.line_no += 1;
        // Locked, a field whose vertical sync was missed ends where it should have
        let due = self.lengths[self.top as usize];
        if self.vlock > 5 && due > 0 && self.line_no >= due + LATE {
            self.end_field(false, &mut result);
            self.begin_field(self.top != self.interlaced);
            self.line_no = LATE;
        } else if self.line_no >= self.field_window().1 {
            self.end_field(false, &mut result);
            self.begin_field(false);
            self.line_no = 0;
        }
        result
    }

    /// Measure this line's burst and update the colour reference from it; false if the
    /// bursts are too weak to decode colour by.
    ///
    /// The burst sits on -U. In PAL it is 45 degrees to one side of it on lines where V is
    /// sent as is and to the other where V is inverted, so the sum of two lines' bursts lies
    /// on -U; NTSC's burst sits on -U itself. One line's burst is too noisy at low signal to
    /// noise to decode by: the axis is smoothed over about ten lines, as it only drifts with
    /// the carrier's frequency error, and PAL's V switch is taken to alternate, each line's
    /// burst only voting on which way round.
    fn decode_burst(&mut self, cr: &[f32], ci: &[f32]) -> bool {
        let n = BURST_LEN as f32;
        let br = cr[BURST_START..BURST_START + BURST_LEN].iter().sum::<f32>() / n;
        let bi = ci[BURST_START..BURST_START + BURST_LEN].iter().sum::<f32>() / n;
        self.prev_burst = self.burst;
        self.burst = (br, bi);
        let pal = self.effective() != Standard::Ntsc;
        let (ar, ai) = if pal { (br + self.prev_burst.0, bi + self.prev_burst.1) } else { (br, bi) };
        self.axis = (0.9 * self.axis.0 + 0.1 * ar, 0.9 * self.axis.1 + 0.1 * ai);
        // Its strength alone: PAL's angle swings
        let stray = (br * br + bi * bi).sqrt() - self.burst_amp;
        self.burst_noise += 0.02 * (stray * stray - self.burst_noise);
        if pal {
            self.v_sign = -self.v_sign;
            // Which side of the axis this burst lies on: positive is the V-inverted side
            let side = bi * self.axis.0 - br * self.axis.1;
            let vote = if side > 0.0 { -1.0 } else { 1.0 };
            self.v_agree = 0.9 * self.v_agree + 0.1 * vote * self.v_sign;
            if self.v_agree < 0.0 {
                self.v_sign = -self.v_sign;
                self.v_agree = -self.v_agree;
            }
        }
        // Mixing to baseband halves the carrier, and luma is scaled by the level control
        let amp = (br * br + bi * bi).sqrt();
        self.burst_amp = 0.9 * self.burst_amp + 0.1 * amp;
        2.0 * self.burst_amp * self.gain > COLOUR_KILL * BURST_AMP
    }

    /// Decode one line's colour by the reference decode_burst keeps.
    /// Colour is scaled by the measured burst, so neither gain nor pre-emphasis changes it,
    /// and averaged with the previous line's, as a PAL delay line does; with noise, over the
    /// fields too where nothing moves. `line` counts within the field.
    fn colour_row(&mut self, cr: &[f32], ci: &[f32], line: usize) {
        let theta = self.axis.1.atan2(self.axis.0);
        let v_sign = if self.effective() != Standard::Ntsc { self.v_sign } else { 1.0 };
        // Rotate -U onto the positive real axis and scale by the burst, then all of it from
        // black to white
        let (black, white) = levels(self.effective());
        let span = 1.0 / (white - black);
        let k = BURST_AMP / self.burst_amp.max(1e-6) * span;
        let (rc, rs) = ((theta + std::f32::consts::PI).cos() * k, (theta + std::f32::consts::PI).sin() * k);
        let noise = self.colour_noise();
        let share = (1.0 / (1.0 + (noise / CHROMA_NOISE).powi(2))).clamp(CHROMA_LEAST, CHROMA_MOST);
        let still = 1.0 / (2.5 * noise.max(CHROMA_STILL) + 0.006);
        let before = &mut self.field_uv[usize::from(self.top)][2 * CHROMA * line..][..2 * CHROMA];
        // How far each colour is from the one before, summed from the left
        let (mut now, mut far) = ([[0.0f32; 2]; CHROMA], [[0.0f32; 2]; CHROMA + 1]);
        for (i, (prev, old)) in self.prev_uv.chunks_exact_mut(2).zip(before.chunks_exact(2)).enumerate() {
            let s = FIRST_PIXEL + 2 * i * PICTURE_SAMPLES / WIDTH;
            let (c, d) = (cr[s], ci[s]);
            let u = c * rc + d * rs;
            let v = (d * rc - c * rs) * v_sign;
            now[i] = [(u + prev[0]) * 0.5, (v + prev[1]) * 0.5];
            (prev[0], prev[1]) = (u, v);
            far[i + 1] = [far[i][0] + now[i][0] - old[0], far[i][1] + now[i][1] - old[1]];
        }
        for (i, old) in before.chunks_exact_mut(2).enumerate() {
            // More change than noise makes is the picture's. The mean of a few neighbours
            // tells: noise mostly cancels there, and one alone left trails behind what moved
            let (a, b) = (i.saturating_sub(MOVED / 2), (i + MOVED / 2).min(CHROMA));
            let mean = |k: usize| ((far[b][k] - far[a][k]) / (b - a) as f32).abs();
            let moved = ((mean(0) + mean(1)) * still - 1.0).clamp(0.0, 1.0);
            let share = share + (1.0 - share) * moved;
            old[0] += share * (now[i][0] - old[0]);
            old[1] += share * (now[i][1] - old[1]);
        }
    }

    /// After how many lines a vertical sync is believed, and after how many the field ends
    /// without one. Once the field rate is locked, only around where a field of the standard
    /// ends: interference that reads as a broad pulse mid-field otherwise cut the field
    /// short, and one over the real sync let it run on to FREE_RUN_LINES, a field and a third
    /// of NTSC. Unlocked, anywhere past line 100, so it can find the sync again. (Changed in
    /// flipctl's copy, with the black rows in end_field.)
    fn field_window(&self) -> (i32, i32) {
        if self.vlock <= 5 {
            return (100, FREE_RUN_LINES);
        }
        match self.effective() {
            Standard::Ntsc => (250, 275),
            _ => (300, 330),
        }
    }

    fn begin_field(&mut self, top: bool) {
        self.interlaced = top != self.top;
        self.top = top;
    }

    fn end_field(&mut self, synced: bool, result: &mut LineResult) {
        // The rows this field never reached are not left as the last field that did reach
        // them. A field cut short, by a vertical sync early or interference that reads as
        // one, otherwise left an older picture under the bottom of the new one, the lower
        // the rows the older. Locked, they are black; with nothing locked the field is noise,
        // and they are this field's own rows from the top again, so no signal reads as snow
        // rather than snow with black bands. (Changed in flipctl's copy; the receiver keeps
        // them.)
        let g = geometry(self.effective());
        assert!(g.active_lines as usize <= LINES);
        let drawn = (self.line_no - g.first_active).clamp(0, g.active_lines) as usize;
        let ntsc = self.effective() == Standard::Ntsc;
        let (y, band) = (&mut self.field.y, &mut self.field.band);
        let uv = &mut self.field_uv[usize::from(self.top)];
        if self.vlock > 5 || drawn == 0 {
            y[drawn * SPAN..].fill(0.0);
            band[drawn * SPAN..].fill(0.0);
            uv[drawn * 2 * CHROMA..].fill(0.0);
        } else {
            for r in drawn..g.active_lines as usize {
                y.copy_within((r - drawn) * SPAN..(r - drawn + 1) * SPAN, r * SPAN);
                band.copy_within((r - drawn) * SPAN..(r - drawn + 1) * SPAN, r * SPAN);
                uv.copy_within((r - drawn) * 2 * CHROMA..(r - drawn + 1) * 2 * CHROMA, r * 2 * CHROMA);
            }
        }
        let noise = self.noise();
        let show = match (self.has_colour, self.fade) {
            (false, _) => 0.0,
            (true, false) => 1.0,
            (true, true) => ((FADE.1 - noise) / (FADE.1 - FADE.0)).clamp(0.0, 1.0),
        };
        self.shown += (show - self.shown) / FADE_FIELDS;
        let f = &mut self.field;
        (f.lines, f.ntsc, f.lowered) = (g.active_lines as usize, ntsc, self.top);
        (f.noise, f.banded, f.colour) = (noise, self.has_colour, if self.has_colour { self.shown } else { 0.0 });
        if synced {
            self.field_lines = self.line_no;
            let pal = (300..=330).contains(&self.field_lines);
            let ntsc = (250..=275).contains(&self.field_lines);
            if pal {
                self.detected = Standard::Pal;
            }
            if ntsc {
                self.detected = Standard::Ntsc;
            }
            self.lengths[self.top as usize] = if pal || ntsc { self.line_no } else { 0 };
            if pal || ntsc {
                self.good_fields = self.good_fields.wrapping_add(1);
            }
            if (pal || ntsc) && self.vlock < 20 {
                self.vlock += 1;
            } else if !pal && !ntsc && self.vlock > 0 {
                self.vlock -= 1;
            }
        } else if self.vlock > 0 {
            self.vlock -= 1;
        }
        result.field_done = true;
        self.field_lowered = self.top;

        // Auto: follow a field length that says the other standard, and while nothing locks,
        // try the other line length.
        if self.standard == Standard::Auto {
            if self.vlock > 5 && self.detected != self.line_std {
                result.retune = self.tune(self.detected).or(result.retune);
            } else if self.vlock > 5 {
                self.known = Some(self.line_std);
                self.unlocked_fields = 0;
            } else if self.line_locked {
                // Lines of the other standard are too far off to lock to
                self.unlocked_fields = 0;
            } else {
                self.unlocked_fields += 1;
                let patience = if self.known == Some(self.line_std) { HUNT_KNOWN_FIELDS } else { HUNT_FIELDS };
                if self.unlocked_fields >= patience {
                    let other = if self.line_std == Standard::Pal { Standard::Ntsc } else { Standard::Pal };
                    result.retune = self.tune(other).or(result.retune);
                }
            }
        }
    }
}
