//! Memory-mapped WAV reader: a one-hour file opens at once and never sits in RAM as a whole.

use memmap2::Mmap;
use std::{fs::File, io, ops::Range, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sample {
    I16,
    I24,
    F32,
}

pub struct Wav {
    map: Mmap,
    data: Range<usize>,
    sample: Sample,
    channels: usize,
    rate: u32,
}

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

impl Wav {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Wav> {
        let file = File::open(path)?;
        // SAFETY: read-only map. Recordings are never truncated while they are open here.
        let map = unsafe { Mmap::map(&file)? };
        let (data, sample, channels, rate) = parse(&map)?;
        Ok(Wav { map, data, sample, channels, rate })
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Length in frames (one sample per channel).
    pub fn frames(&self) -> usize {
        self.data.len() / self.frame_bytes()
    }

    pub fn seconds(&self) -> f64 {
        self.frames() as f64 / f64::from(self.rate)
    }

    fn frame_bytes(&self) -> usize {
        self.channels
            * match self.sample {
                Sample::I16 => 2,
                Sample::I24 => 3,
                Sample::F32 => 4,
            }
    }

    /// Calls `f` with every sample of `frames` (all channels), in [-1, 1].
    #[inline]
    pub fn each(&self, frames: Range<usize>, mut f: impl FnMut(f32)) {
        let n = self.frames();
        let (start, end) = (frames.start.min(n), frames.end.min(n));
        if start >= end {
            return;
        }
        let fb = self.frame_bytes();
        let bytes = &self.map[self.data.start + start * fb..self.data.start + end * fb];
        match self.sample {
            Sample::I16 => {
                for b in bytes.as_chunks::<2>().0 {
                    f(f32::from(i16::from_le_bytes(*b)) / 32768.0);
                }
            }
            Sample::I24 => {
                for b in bytes.as_chunks::<3>().0 {
                    f((i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0);
                }
            }
            Sample::F32 => {
                for b in bytes.as_chunks::<4>().0 {
                    f(f32::from_le_bytes(*b));
                }
            }
        }
    }

    /// The mean of all channels at one frame, 0 past the end.
    pub fn mono(&self, frame: usize) -> f32 {
        let mut sum = 0.0;
        self.each(frame..frame + 1, |s| sum += s);
        sum / self.channels as f32
    }
}

type Layout = (Range<usize>, Sample, usize, u32);

fn parse(b: &[u8]) -> io::Result<Layout> {
    if b.len() < 12 || &b[..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return Err(bad("not a WAV file"));
    }
    let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let mut fmt = None;
    let mut at = 12;
    while at + 8 <= b.len() {
        let size = u32_at(at + 4) as usize;
        let body = at + 8;
        match &b[at..at + 4] {
            b"fmt " if size >= 16 && body + size <= b.len() => {
                let mut tag = u16_at(body);
                if tag == 0xFFFE && size >= 26 {
                    tag = u16_at(body + 24); // extensible: the real tag starts the sub-format
                }
                let sample = match (tag, u16_at(body + 14)) {
                    (1, 16) => Sample::I16,
                    (1, 24) => Sample::I24,
                    (3, 32) => Sample::F32,
                    _ => return Err(bad("only 16-bit, 24-bit and 32-bit float WAV are supported")),
                };
                let (channels, rate) = (u16_at(body + 2) as usize, u32_at(body + 4));
                if channels == 0 || rate == 0 {
                    return Err(bad("the WAV header has no channels or no sample rate"));
                }
                fmt = Some((sample, channels, rate));
            }
            b"data" => {
                let (sample, channels, rate) = fmt.ok_or_else(|| bad("data before format"))?;
                // A recording cut short, or streamed, has a wrong size: take what is there.
                let end = body.saturating_add(size).min(b.len());
                let end = if size == 0 { b.len() } else { end };
                return Ok((body..end, sample, channels, rate));
            }
            _ => {}
        }
        at = body.saturating_add(size).saturating_add(size & 1);
    }
    Err(bad("the WAV file has no audio"))
}
