//! An MP4 of one H.264 track that survives losing power halfway through.
//!
//! Pictures go out in fragments, one per key picture, each with its own small index and
//! synced to storage, so a file cut short plays up to its last whole fragment. Players
//! seek better with one index for the whole file, so a recording that ends properly gets
//! one after the last fragment, and the `free` box at the head becomes an `mdat` over
//! everything between: the fragments turn into plain data, and what is left is an
//! ordinary MP4. The boxes are the Screen Recorder's (`apps/screen-recorder`).

use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};

/// Ticks per second, the usual for video.
pub const SCALE: u32 = 90_000;

/// The movie header's own timescale.
const MOVIE_SCALE: u32 = 1000;

/// How long the last picture lasts when it is also the only one.
const ONE_FRAME: u32 = SCALE / 25;

/// One picture: length-prefixed NAL units, starting `start` ticks into the movie.
pub struct Sample {
    pub start: u64,
    pub key: bool,
    pub data: Vec<u8>,
}

pub struct Mp4 {
    file: File,
    at: u64,
    /// Where the `free` box is that ends up an `mdat`.
    hole: u64,
    size: (u16, u16),
    sps: Vec<u8>,
    pps: Vec<u8>,
    fragments: u32,
    /// Pictures not written yet: a fragment ends where the next one starts.
    pending: Vec<Sample>,
    sizes: Vec<u32>,
    offsets: Vec<u64>,
    durations: Vec<u32>,
    /// 1-based numbers of the pictures a player can start from.
    sync: Vec<u32>,
}

impl Mp4 {
    pub fn new(mut file: File, size: (u16, u16), sps: &[u8], pps: &[u8]) -> io::Result<Mp4> {
        let mut head = Vec::new();
        bx(&mut head, b"ftyp", |o| {
            o.extend_from_slice(b"isom");
            put32(o, 512);
            for brand in [b"isom", b"iso5", b"avc1", b"mp41"] {
                o.extend_from_slice(brand);
            }
        });
        let hole = head.len() as u64;
        // As long as an mdat header with a 64-bit size, which overwrites it.
        bx(&mut head, b"free", |o| o.extend_from_slice(&[0; 8]));
        let mut mp4 = Mp4 {
            file: file.try_clone()?,
            at: 0,
            hole,
            size,
            sps: sps.to_vec(),
            pps: pps.to_vec(),
            fragments: 0,
            pending: Vec::new(),
            sizes: Vec::new(),
            offsets: Vec::new(),
            durations: Vec::new(),
            sync: Vec::new(),
        };
        mp4.moov(&mut head, true);
        file.write_all(&head)?;
        mp4.at = head.len() as u64;
        Ok(mp4)
    }

    /// Take a picture. Whether that completed a fragment, now on storage.
    pub fn push(&mut self, sample: Sample) -> io::Result<bool> {
        let whole = sample.key && !self.pending.is_empty();
        if whole {
            self.flush(sample.start)?;
        }
        self.pending.push(sample);
        Ok(whole)
    }

    /// The last fragment and the whole file's index.
    pub fn finish(mut self) -> io::Result<()> {
        if let Some(last) = self.pending.last() {
            let before = self.pending.len().checked_sub(2).map(|i| self.pending[i].start);
            let end = last.start + before.map_or(u64::from(ONE_FRAME), |b| last.start - b);
            self.flush(end)?;
        }
        let end = self.at;
        let mut index = Vec::new();
        self.moov(&mut index, false);
        self.write(&index)?;
        // The index is on storage before the head points past the fragments to it.
        self.file.sync_data()?;
        let mut head = Vec::new();
        // Size 1 says a 64-bit one follows.
        put32(&mut head, 1);
        head.extend_from_slice(b"mdat");
        head.extend_from_slice(&(end - self.hole).to_be_bytes());
        self.file.seek(SeekFrom::Start(self.hole))?;
        self.file.write_all(&head)?;
        self.file.sync_all()
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.write_all(bytes)?;
        self.at += bytes.len() as u64;
        Ok(())
    }

    /// The pending pictures as a fragment, the last of them ending at `end`.
    fn flush(&mut self, end: u64) -> io::Result<()> {
        let samples = std::mem::take(&mut self.pending);
        let Some(first) = samples.first().map(|s| s.start) else { return Ok(()) };
        let ends = samples.iter().skip(1).map(|s| s.start).chain([end]);
        let durations: Vec<u32> = samples.iter().zip(ends).map(|(s, e)| e.saturating_sub(s.start).max(1) as u32).collect();
        self.fragments += 1;
        let mut out = Vec::new();
        let mut data_offset = 0;
        bx(&mut out, b"moof", |o| {
            full(o, b"mfhd", 0, 0, |o| put32(o, self.fragments));
            bx(o, b"traf", |o| {
                // Offsets count from this moof.
                full(o, b"tfhd", 0, 0x02_0000, |o| put32(o, 1));
                full(o, b"tfdt", 1, 0, |o| o.extend_from_slice(&first.to_be_bytes()));
                // The data offset, and a duration, size and flags for each picture.
                full(o, b"trun", 0, 0x0701, |o| {
                    put32(o, samples.len() as u32);
                    data_offset = o.len();
                    put32(o, 0);
                    for (s, d) in samples.iter().zip(&durations) {
                        put32(o, *d);
                        put32(o, s.data.len() as u32);
                        // Depends on no other picture, or on others and no place to start.
                        put32(o, if s.key { 0x0200_0000 } else { 0x0101_0000 });
                    }
                });
            });
        });
        let data = out.len() as u32 + 8;
        out[data_offset..data_offset + 4].copy_from_slice(&data.to_be_bytes());
        let mut at = self.at + u64::from(data);
        bx(&mut out, b"mdat", |o| {
            for s in &samples {
                o.extend_from_slice(&s.data);
            }
        });
        for (s, d) in samples.iter().zip(&durations) {
            self.sizes.push(s.data.len() as u32);
            self.offsets.push(at);
            self.durations.push(*d);
            if s.key {
                self.sync.push(self.sizes.len() as u32);
            }
            at += s.data.len() as u64;
        }
        self.write(&out)?;
        self.file.sync_data()
    }

    /// The index: empty and announcing fragments at the head, whole at the end.
    fn moov(&self, o: &mut Vec<u8>, fragmented: bool) {
        let ticks: u64 = self.durations.iter().map(|d| u64::from(*d)).sum();
        let ms = (ticks * u64::from(MOVIE_SCALE) / u64::from(SCALE)) as u32;
        let (width, height) = self.size;
        bx(o, b"moov", |o| {
            full(o, b"mvhd", 0, 0, |o| {
                o.extend_from_slice(&[0; 8]);
                put32(o, MOVIE_SCALE);
                put32(o, ms);
                put32(o, 0x0001_0000);
                put16(o, 0x0100);
                o.extend_from_slice(&[0; 10]);
                matrix(o);
                o.extend_from_slice(&[0; 24]);
                put32(o, 2);
            });
            bx(o, b"trak", |o| {
                // Enabled and in the movie.
                full(o, b"tkhd", 0, 3, |o| {
                    o.extend_from_slice(&[0; 8]);
                    put32(o, 1);
                    put32(o, 0);
                    put32(o, ms);
                    o.extend_from_slice(&[0; 16]);
                    matrix(o);
                    put32(o, u32::from(width) << 16);
                    put32(o, u32::from(height) << 16);
                });
                bx(o, b"mdia", |o| {
                    full(o, b"mdhd", 0, 0, |o| {
                        o.extend_from_slice(&[0; 8]);
                        put32(o, SCALE);
                        put32(o, ticks.min(u64::from(u32::MAX)) as u32);
                        // "und", packed as three 5-bit letters.
                        put16(o, 0x55c4);
                        put16(o, 0);
                    });
                    full(o, b"hdlr", 0, 0, |o| {
                        put32(o, 0);
                        o.extend_from_slice(b"vide");
                        o.extend_from_slice(&[0; 12]);
                        o.extend_from_slice(b"VideoHandler\0");
                    });
                    bx(o, b"minf", |o| {
                        full(o, b"vmhd", 0, 1, |o| o.extend_from_slice(&[0; 8]));
                        bx(o, b"dinf", |o| {
                            full(o, b"dref", 0, 0, |o| {
                                put32(o, 1);
                                // The data is in this file.
                                full(o, b"url ", 0, 1, |_| {});
                            });
                        });
                        self.stbl(o);
                    });
                });
            });
            if fragmented {
                bx(o, b"mvex", |o| {
                    full(o, b"trex", 0, 0, |o| {
                        put32(o, 1);
                        put32(o, 1);
                        o.extend_from_slice(&[0; 12]);
                    });
                });
            }
        });
    }

    fn stbl(&self, o: &mut Vec<u8>) {
        bx(o, b"stbl", |o| {
            full(o, b"stsd", 0, 0, |o| {
                put32(o, 1);
                bx(o, b"avc1", |o| {
                    o.extend_from_slice(&[0; 6]);
                    put16(o, 1);
                    o.extend_from_slice(&[0; 16]);
                    put16(o, self.size.0);
                    put16(o, self.size.1);
                    put32(o, 0x0048_0000);
                    put32(o, 0x0048_0000);
                    put32(o, 0);
                    put16(o, 1);
                    o.extend_from_slice(&[0; 32]);
                    put16(o, 0x0018);
                    put16(o, 0xffff);
                    bx(o, b"avcC", |o| avcc(o, &self.sps, &self.pps));
                });
            });
            // Durations, run-length coded.
            let mut runs: Vec<(u32, u32)> = Vec::new();
            for d in &self.durations {
                match runs.last_mut() {
                    Some((n, last)) if last == d => *n += 1,
                    _ => runs.push((1, *d)),
                }
            }
            full(o, b"stts", 0, 0, |o| {
                put32(o, runs.len() as u32);
                for (n, d) in runs {
                    put32(o, n);
                    put32(o, d);
                }
            });
            if !self.sync.is_empty() {
                full(o, b"stss", 0, 0, |o| table(o, &self.sync));
            }
            // Every picture its own chunk.
            full(o, b"stsc", 0, 0, |o| {
                let chunks = u32::from(!self.sizes.is_empty());
                put32(o, chunks);
                for _ in 0..chunks {
                    put32(o, 1);
                    put32(o, 1);
                    put32(o, 1);
                }
            });
            full(o, b"stsz", 0, 0, |o| {
                put32(o, 0);
                table(o, &self.sizes);
            });
            full(o, b"co64", 0, 0, |o| {
                put32(o, self.offsets.len() as u32);
                for at in &self.offsets {
                    o.extend_from_slice(&at.to_be_bytes());
                }
            });
        });
    }
}

fn table(o: &mut Vec<u8>, values: &[u32]) {
    put32(o, values.len() as u32);
    for v in values {
        put32(o, *v);
    }
}

fn put16(o: &mut Vec<u8>, v: u16) {
    o.extend_from_slice(&v.to_be_bytes());
}

fn put32(o: &mut Vec<u8>, v: u32) {
    o.extend_from_slice(&v.to_be_bytes());
}

fn bx(o: &mut Vec<u8>, kind: &[u8; 4], body: impl FnOnce(&mut Vec<u8>)) {
    let at = o.len();
    o.extend_from_slice(&[0; 4]);
    o.extend_from_slice(kind);
    body(o);
    let size = (o.len() - at) as u32;
    o[at..at + 4].copy_from_slice(&size.to_be_bytes());
}

fn full(o: &mut Vec<u8>, kind: &[u8; 4], version: u8, flags: u32, body: impl FnOnce(&mut Vec<u8>)) {
    bx(o, kind, |o| {
        o.push(version);
        o.extend_from_slice(&flags.to_be_bytes()[1..]);
        body(o);
    });
}

fn matrix(o: &mut Vec<u8>) {
    for v in [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000u32] {
        put32(o, v);
    }
}

fn avcc(o: &mut Vec<u8>, sps: &[u8], pps: &[u8]) {
    o.push(1);
    o.extend_from_slice(sps.get(1..4).unwrap_or(&[66, 0, 30]));
    // Four-byte lengths before each NAL unit.
    o.push(0xff);
    o.push(0xe1);
    put16(o, sps.len() as u16);
    o.extend_from_slice(sps);
    o.push(1);
    put16(o, pps.len() as u16);
    o.extend_from_slice(pps);
}
