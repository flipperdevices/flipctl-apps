//! The picture in colour to an MP4 in ~/Videos, H.264 by OpenH264, compiled in.
//!
//! Two threads a recording: one takes the latest frame and encodes it, about 90% of a
//! slow core at 12 Mbit/s, and one writes, so that waiting for the storage costs no
//! frames. Every picture carries the time it was taken, so an encoder that falls behind,
//! as it does on snow, skips frames and the video keeps its speed.
//!
//! A file holds one channel: the recording ends itself on another, and on a scan.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use openh264::encoder::{BitRate, Complexity, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, RateControlMode, UsageType, VuiConfig};
use openh264::formats::YUVSlices;
use openh264::{OpenH264API, Timestamp};

use crate::dsp::video::{HEIGHT, WIDTH};
use crate::mp4::{Mp4, Sample, SCALE};
use crate::pin;
use crate::radio::{ColourUse, Shared};

/// What Bitrate offers, Mbit/s. At 16 the encoder no longer keeps up.
pub const BITRATES: [u32; 4] = [4, 8, 10, 12];
pub const BITRATE: u32 = 12;

/// Between key pictures, and so also what losing power can cost.
const KEY_EVERY: Duration = Duration::from_secs(2);
/// Left free on the storage.
const RESERVE: u64 = 500 << 20;
/// Pictures waiting for the storage, over two seconds of them.
const QUEUE: usize = 64;
/// Failures in a row before the encoder is given up on.
const PATIENCE: u32 = 3;
/// The slow cores, apart from 3, which the decoder's colour has.
const CPUS: [usize; 3] = [0, 1, 2];

/// Who started a recording, and so who stops it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum By {
    Ptt,
    Auto,
}

struct Progress {
    quit: AtomicBool,
    /// Milliseconds recorded.
    length: AtomicU64,
    error: Mutex<Option<String>>,
}

impl Progress {
    fn fail(&self, e: String) {
        self.error.lock().unwrap().get_or_insert(e);
    }
}

/// A recording. Dropping it waits until the file is whole.
pub struct Recording {
    pub by: By,
    progress: Arc<Progress>,
    threads: Vec<JoinHandle<()>>,
}

impl Recording {
    /// Record channel `index`, called `name`, or say why not in words for the Info page.
    pub fn start(radio: Arc<Shared>, index: usize, name: &str, mbits: u32, by: By) -> Result<Recording, String> {
        let failed = |e: io::Error| format!("Could not record: {e}");
        let dir = videos().map_err(failed)?;
        std::fs::create_dir_all(&dir).map_err(failed)?;
        let encoder = encoder(mbits, radio.ntsc.load(Relaxed))?;
        let (path, file) = create(&dir, &format!("FPV_{name}_{}", stamp())).map_err(failed)?;
        if free(&file).is_some_and(|f| f < RESERVE) {
            let _ = std::fs::remove_file(&path);
            return Err(FULL.into());
        }
        let progress = Arc::new(Progress { quit: AtomicBool::new(false), length: AtomicU64::new(0), error: Mutex::new(None) });
        let (tx, rx) = sync_channel(QUEUE);
        let mut recording = Recording { by, progress: progress.clone(), threads: Vec::new() };
        let writer = {
            let progress = progress.clone();
            std::thread::Builder::new().name("fpv-save".into()).spawn(move || {
                pin::pin_to(&CPUS);
                save(file, &path, &rx, &progress);
            })
        };
        recording.threads.push(writer.map_err(failed)?);
        let coder = std::thread::Builder::new().name("fpv-h264".into()).spawn(move || {
            pin::pin_to(&CPUS);
            let colour = ColourUse::new(&radio);
            encode(&radio, index, mbits, encoder, &tx, &progress);
            drop(colour);
        });
        recording.threads.insert(0, coder.map_err(failed)?);
        Ok(recording)
    }

    /// Ask it to end; `ended` says when it has.
    pub fn stop(&self) {
        self.progress.quit.store(true, Relaxed);
    }

    pub fn ended(&self) -> bool {
        self.threads.iter().all(JoinHandle::is_finished)
    }

    /// Whether the encoder is still taking frames.
    pub fn running(&self) -> bool {
        self.threads.first().is_some_and(|t| !t.is_finished())
    }

    pub fn error(&self) -> Option<String> {
        self.progress.error.lock().unwrap().clone()
    }

    /// How long it is, as the picture shows it: `0:42`, `75:05`.
    pub fn clock(&self) -> String {
        let s = self.progress.length.load(Relaxed) / 1000;
        format!("{}:{:02}", s / 60, s % 60)
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.stop();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

const FULL: &str = "Recording needs 500 MB of free storage.";

/// When Auto Record starts and stops: a second of steady sync starts it, and only five
/// without any stop it, so a dropout does not split the flight.
#[derive(Default)]
pub struct Auto {
    locked: Option<Instant>,
    lost: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    Start,
    Stop,
}

impl Auto {
    const START: Duration = Duration::from_secs(1);
    const STOP: Duration = Duration::from_secs(5);

    /// What to do now, given the sync and who is recording. A recording PTT started is
    /// left alone.
    pub fn step(&mut self, now: Instant, locked: bool, recording: Option<By>) -> Option<Step> {
        let (since, other) = if locked { (&mut self.locked, &mut self.lost) } else { (&mut self.lost, &mut self.locked) };
        *other = None;
        let held = now - *since.get_or_insert(now);
        match recording {
            None if locked && held >= Self::START => Some(Step::Start),
            Some(By::Auto) if !locked && held >= Self::STOP => Some(Step::Stop),
            _ => None,
        }
    }
}

fn encoder(mbits: u32, ntsc: bool) -> Result<Encoder, String> {
    let config = EncoderConfig::new()
        .usage_type(UsageType::CameraVideoRealTime)
        .complexity(Complexity::Low)
        .rate_control_mode(RateControlMode::Bitrate)
        .bitrate(BitRate::from_bps(mbits * 1_000_000))
        .skip_frames(false)
        .max_frame_rate(FrameRate::from_hz(if ntsc { 30.0 } else { 25.0 }))
        // Key pictures are asked for by the clock, below.
        .intra_frame_period(IntraFramePeriod::from_num_frames(0))
        // On one thread a picture took 37 ms at 12 Mbit/s, more than NTSC's 33; on two 25.
        // The threads need slices, which a size limit gives
        .num_threads(2)
        .max_slice_len(40_000)
        // Off, the two save a millisecond or two
        .adaptive_quantization(false)
        .background_detection(false)
        .vui(VuiConfig::bt601());
    Encoder::with_api_config(OpenH264API::from_source(), config).map_err(|e| format!("Could not record: {e}"))
}

/// Frames to pictures until told to stop, the channel changes or the writer gives up.
fn encode(radio: &Shared, index: usize, mbits: u32, mut encoder: Encoder, tx: &SyncSender<(Sample, Sets)>, progress: &Progress) {
    let mut rgb = vec![0u8; WIDTH * HEIGHT * 3];
    let (mut y, mut u, mut v) = (vec![0u8; WIDTH * HEIGHT], vec![0u8; WIDTH * HEIGHT / 4], vec![0u8; WIDTH * HEIGHT / 4]);
    let start = Instant::now();
    let (mut seen, mut key_at, mut failures) = (None, None::<Instant>, 0);
    while !progress.quit.load(Relaxed) && radio.viewing.load(Relaxed) == index && !radio.scanning.load(Relaxed) {
        // Every other field: a frame that has all of both
        let serial = {
            let f = radio.frame.lock().unwrap();
            let serial = f.serial;
            let was = *seen.get_or_insert(serial);
            if f.serial == 0 || serial < was + 2 {
                None
            } else {
                rgb.copy_from_slice(&f.pixels);
                Some(serial)
            }
        };
        let Some(serial) = serial else {
            std::thread::sleep(Duration::from_millis(3));
            continue;
        };
        let now = Instant::now();
        seen = Some(serial);
        planes(&rgb, &mut y, &mut u, &mut v);
        if key_at.is_some_and(|k| now - k >= KEY_EVERY) {
            encoder.force_intra_frame();
        }
        let at = now - start;
        let yuv = YUVSlices::new((&y, &u, &v), (WIDTH, HEIGHT), (WIDTH, WIDTH / 2, WIDTH / 2));
        let picture = encoder.encode_at(&yuv, Timestamp::from_millis(at.as_millis() as u64)).map(|s| s.to_vec());
        let stream = match picture {
            Ok(stream) => stream,
            // A picture too big for its buffer takes the encoder down with it: a new one
            // starts over with a key picture
            Err(e) => {
                failures += 1;
                match self::encoder(mbits, radio.ntsc.load(Relaxed)) {
                    Ok(fresh) if failures < PATIENCE => encoder = fresh,
                    _ => return progress.fail(format!("Could not record: {e}")),
                }
                continue;
            }
        };
        failures = 0;
        let (mut sample, sets) = split(&stream);
        if sample.data.is_empty() {
            continue;
        }
        sample.start = at.as_micros() as u64 * u64::from(SCALE) / 1_000_000;
        if sample.key {
            key_at = Some(now);
        }
        if tx.send((sample, sets)).is_err() {
            return;
        }
        progress.length.store(at.as_millis() as u64, Relaxed);
    }
}

fn save(file: File, path: &Path, rx: &Receiver<(Sample, Sets)>, progress: &Progress) {
    let result = (|| -> io::Result<bool> {
        let mut mp4: Option<Mp4> = None;
        let mut origin = 0;
        for (mut sample, sets) in rx {
            let writer = match &mut mp4 {
                Some(m) => m,
                None => {
                    // The movie starts at its first picture
                    origin = sample.start;
                    mp4.insert(Mp4::new(file.try_clone()?, (WIDTH as u16, HEIGHT as u16), &sets.sps, &sets.pps)?)
                }
            };
            sample.start -= origin;
            if writer.push(sample)? && free(&file).is_some_and(|f| f < RESERVE) {
                progress.fail(FULL.into());
                break;
            }
        }
        match mp4 {
            Some(m) => m.finish().map(|()| true),
            None => Ok(false),
        }
    })();
    match result {
        Ok(true) => {}
        // Stopped before the first picture
        Ok(false) => drop(std::fs::remove_file(path)),
        Err(e) => progress.fail(format!("Could not save the recording: {e}")),
    }
}

/// The parameter sets, which a key picture brings along.
#[derive(Default)]
struct Sets {
    sps: Vec<u8>,
    pps: Vec<u8>,
}

/// An Annex B picture as the MP4 stores it, its parameter sets apart.
fn split(stream: &[u8]) -> (Sample, Sets) {
    let mut sample = Sample { start: 0, key: false, data: Vec::with_capacity(stream.len()) };
    let mut sets = Sets::default();
    for nal in openh264::nal_units(stream) {
        // With its start code, of three bytes or four
        let nal = &nal[nal.iter().position(|b| *b == 1).map_or(0, |i| i + 1)..];
        match nal.first().map(|b| b & 0x1f) {
            Some(7) => sets.sps = nal.to_vec(),
            Some(8) => sets.pps = nal.to_vec(),
            Some(kind) => {
                sample.key |= kind == 5;
                sample.data.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                sample.data.extend_from_slice(nal);
            }
            None => {}
        }
    }
    (sample, sets)
}

/// RGB to BT.601 in limited range, the chroma a mean over each 2x2 pixels.
fn planes(rgb: &[u8], y: &mut [u8], u: &mut [u8], v: &mut [u8]) {
    for (p, y) in rgb.chunks_exact(3).zip(y) {
        let [r, g, b] = [0, 1, 2].map(|i| i32::from(p[i]));
        *y = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
    }
    let rows = rgb.chunks_exact(WIDTH * 3 * 2).zip(u.chunks_exact_mut(WIDTH / 2)).zip(v.chunks_exact_mut(WIDTH / 2));
    for ((pair, us), vs) in rows {
        let (a, b) = pair.split_at(WIDTH * 3);
        for (((p, q), u), v) in a.chunks_exact(6).zip(b.chunks_exact(6)).zip(us).zip(vs) {
            let [r, g, b] = [0, 1, 2].map(|i| i32::from(p[i]) + i32::from(p[i + 3]) + i32::from(q[i]) + i32::from(q[i + 3]));
            *u = (((-38 * r - 74 * g + 112 * b + 512) >> 10) + 128) as u8;
            *v = (((112 * r - 94 * g - 18 * b + 512) >> 10) + 128) as u8;
        }
    }
}

fn videos() -> io::Result<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Videos")).ok_or_else(|| io::Error::other("no HOME"))
}

/// A new file, numbered when a recording of the same second has the name.
fn create(dir: &Path, name: &str) -> io::Result<(PathBuf, File)> {
    let mut n = 1;
    loop {
        let path = dir.join(if n == 1 { format!("{name}.mp4") } else { format!("{name}_{n}.mp4") });
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e),
        }
    }
}

/// `2026-12-30_15-59-10`, in local time.
fn stamp() -> String {
    // SAFETY: time() with a null pointer only returns; localtime_r writes into `tm`.
    let tm = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        tm
    };
    format!(
        "{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

/// Bytes free to this user where `file` is.
fn free(file: &File) -> Option<u64> {
    // SAFETY: fstatvfs only fills `st`.
    unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        (libc::fstatvfs(file.as_raw_fd(), &mut st) == 0).then_some(st.f_bavail as u64 * st.f_frsize as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_waits_for_steady_sync_and_rides_out_a_dropout() {
        let (mut auto, t) = (Auto::default(), Instant::now());
        let at = |ms| t + Duration::from_millis(ms);
        assert_eq!(auto.step(at(0), true, None), None);
        assert_eq!(auto.step(at(900), false, None), None, "a flicker starts the second again");
        assert_eq!(auto.step(at(1000), true, None), None);
        assert_eq!(auto.step(at(2000), true, None), Some(Step::Start));
        let on = Some(By::Auto);
        assert_eq!(auto.step(at(3000), false, on), None);
        assert_eq!(auto.step(at(7000), true, on), None);
        assert_eq!(auto.step(at(8000), false, on), None);
        assert_eq!(auto.step(at(12_900), false, on), None);
        assert_eq!(auto.step(at(13_000), false, on), Some(Step::Stop));
    }

    #[test]
    fn auto_leaves_a_ptt_recording_alone() {
        let (mut auto, t) = (Auto::default(), Instant::now());
        for s in 0..20 {
            assert_eq!(auto.step(t + Duration::from_secs(s), s < 10, Some(By::Ptt)), None);
        }
    }

    #[test]
    fn grey_and_red_convert_to_bt601() {
        let mut rgb = vec![128u8; WIDTH * HEIGHT * 3];
        for p in rgb[WIDTH * HEIGHT * 3 / 2..].chunks_exact_mut(3) {
            p.copy_from_slice(&[255, 0, 0]);
        }
        let (mut y, mut u, mut v) = (vec![0; WIDTH * HEIGHT], vec![0; WIDTH * HEIGHT / 4], vec![0; WIDTH * HEIGHT / 4]);
        planes(&rgb, &mut y, &mut u, &mut v);
        assert_eq!((y[0], u[0], v[0]), (126, 128, 128));
        let last = (y[y.len() - 1], u[u.len() - 1], v[v.len() - 1]);
        assert!(last.0.abs_diff(81) <= 1 && last.1.abs_diff(90) <= 1 && last.2.abs_diff(240) <= 1, "{last:?}");
    }

    /// Seven seconds of a moving ramp: the finished file in target/record/whole.mp4, and
    /// the same cut off after its second fragment in cut.mp4, for a player to open.
    #[test]
    fn a_recording_is_whole_and_a_cut_one_keeps_its_fragments() {
        let dir = Path::new("target/record");
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join("whole.mp4");
        let mut coder = encoder(4, false).unwrap();
        let (mut u, mut v) = (vec![128u8; WIDTH * HEIGHT / 4], vec![128u8; WIDTH * HEIGHT / 4]);
        (u[0], v[0]) = (90, 240);
        let (mut mp4, mut cut) = (None, None);
        for n in 0..175u64 {
            let y: Vec<u8> = (0..WIDTH * HEIGHT).map(|i| ((i % WIDTH + n as usize * 4) % 220) as u8 + 16).collect();
            if n % 50 == 0 {
                coder.force_intra_frame();
            }
            let yuv = YUVSlices::new((&y, &u, &v), (WIDTH, HEIGHT), (WIDTH, WIDTH / 2, WIDTH / 2));
            let stream = coder.encode_at(&yuv, Timestamp::from_millis(n * 40)).unwrap().to_vec();
            let (mut sample, sets) = split(&stream);
            assert_eq!(sample.key, n % 50 == 0, "picture {n}");
            sample.start = n * 3600;
            let mp4 = mp4.get_or_insert_with(|| Mp4::new(File::create(&path).unwrap(), (WIDTH as u16, HEIGHT as u16), &sets.sps, &sets.pps).unwrap());
            if mp4.push(sample).unwrap() && n == 100 {
                let mut bytes = std::fs::read(&path).unwrap();
                bytes.extend_from_slice(&[0, 9, 9, 9, b'm', b'o']);
                std::fs::write(dir.join("cut.mp4"), &bytes).unwrap();
                cut = Some(bytes);
            }
        }
        mp4.unwrap().finish().unwrap();
        let count = |bytes: &[u8], kind: &[u8]| bytes.windows(4).filter(|w| *w == kind).count();
        let cut = cut.unwrap();
        assert_eq!((count(&cut, b"moof"), count(&cut, b"free")), (2, 1));
        // Its top-level boxes, to the end of the file
        let (whole, mut at, mut kinds) = (std::fs::read(&path).unwrap(), 0, Vec::new());
        while at < whole.len() {
            let size = u32::from_be_bytes(whole[at..at + 4].try_into().unwrap()) as usize;
            kinds.push(String::from_utf8_lossy(&whole[at + 4..at + 8]).into_owned());
            at += if size == 1 { u64::from_be_bytes(whole[at + 8..at + 16].try_into().unwrap()) as usize } else { size };
        }
        assert_eq!((at, kinds), (whole.len(), vec!["ftyp".to_string(), "mdat".into(), "moov".into()]));
    }
}
