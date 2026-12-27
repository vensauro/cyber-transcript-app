//! Sample rate conversion and WAV writing.

use crate::Wav;
use rayon::prelude::*;
use std::f64::consts::PI;
use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::Path;

/// Zero crossings of the filter on each side.
const TAPS: f64 = 16.0;

/// Windowed-sinc conversion between two rates, with every filter it needs worked out before.
/// Filters below the lower of both rates, so nothing folds back when going down.
pub struct Resampler {
    /// Output `i` sits at input `i * step / phases`.
    step: u64,
    phases: u64,
    half: usize,
    table: Vec<f32>,
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Resampler {
        let g = gcd(from.into(), to.into());
        let (step, phases) = (u64::from(from) / g, u64::from(to) / g);
        let cut = (f64::from(to) / f64::from(from)).min(1.0);
        let reach = TAPS / cut;
        let half = reach.ceil() as usize;
        let table = (0..phases as usize)
            .into_par_iter()
            .flat_map_iter(|p| {
                let shift = p as f64 / phases as f64;
                let mut row: Vec<f64> = (0..2 * half)
                    .map(|k| {
                        let d = k as f64 - (half as f64 - 1.0) - shift;
                        if d.abs() >= reach {
                            return 0.0;
                        }
                        let t = PI * d * cut;
                        let sinc = if t.abs() < 1e-9 { 1.0 } else { t.sin() / t };
                        sinc * (0.5 + 0.5 * (PI * d / reach).cos())
                    })
                    .collect();
                let sum: f64 = row.iter().sum();
                row.iter_mut().for_each(|w| *w /= sum);
                row.into_iter().map(|w| w as f32)
            })
            .collect();
        Resampler { step, phases, half, table }
    }

    /// Output length for `n` input frames.
    pub fn len(&self, n: usize) -> usize {
        ((n as u64 * self.phases + self.step / 2) / self.step) as usize
    }

    /// The input that outputs `out` need. Starts before 0 and ends past the input at its edges.
    pub(crate) fn needs(&self, out: &Range<usize>) -> Range<i64> {
        let at = |i: usize| (i as u64 * self.step / self.phases) as i64;
        let half = self.half as i64;
        at(out.start) - half + 1..at(out.end.max(1) - 1) + half + 1
    }

    /// Outputs `out`, from input that starts at `first` (see [`Self::needs`]).
    pub(crate) fn run(&self, x: &[f32], first: i64, out: Range<usize>) -> Vec<f32> {
        let n = 2 * self.half;
        out.into_par_iter()
            .with_min_len(4096)
            .map(|i| {
                let at = i as u64 * self.step;
                let (whole, phase) = ((at / self.phases) as i64, (at % self.phases) as usize);
                let start = (whole - self.half as i64 + 1 - first) as usize;
                let row = &self.table[phase * n..(phase + 1) * n];
                // Eight sums side by side: the compiler turns them into vector instructions.
                let mut s = [0f32; 8];
                let (a, b) = (x[start..start + n].chunks_exact(8), row.chunks_exact(8));
                let rest: f32 = a.remainder().iter().zip(b.remainder()).map(|(a, b)| a * b).sum();
                for (a, b) in a.zip(b) {
                    for k in 0..8 {
                        s[k] += a[k] * b[k];
                    }
                }
                s.iter().sum::<f32>() + rest
            })
            .collect()
    }

    /// Part of a file as mono audio at the new rate: one channel, or the mean of all.
    pub fn file(&self, wav: &Wav, channel: Option<usize>, out: Range<usize>) -> Vec<f32> {
        let out = out.start..out.end.min(self.len(wav.frames()));
        if out.is_empty() {
            return vec![];
        }
        let need = self.needs(&out);
        let mut x = vec![0.0; (need.end - need.start) as usize];
        let (from, to) = (need.start.max(0) as usize, (need.end.max(0) as usize).min(wav.frames()));
        let (ch, lead) = (wav.channels(), (from as i64 - need.start) as usize);
        let mut i = 0;
        wav.each(from..to, |s| {
            match channel {
                None => x[lead + i / ch] += s / ch as f32,
                Some(c) if i % ch == c => x[lead + i / ch] = s,
                _ => {}
            }
            i += 1;
        });
        self.run(&x, need.start, out)
    }
}

/// Converts mono audio.
pub fn resample(x: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || x.is_empty() {
        return x.to_vec();
    }
    let r = Resampler::new(from, to);
    let out = 0..r.len(x.len());
    let need = r.needs(&out);
    let mut padded = vec![0.0; (need.end - need.start).max(0) as usize];
    let lead = -need.start as usize;
    let n = x.len().min(padded.len() - lead);
    padded[lead..lead + n].copy_from_slice(&x[..n]);
    r.run(&padded, need.start, out)
}

/// Writes 16-bit audio as it comes. The file is complete only after [`Self::finish`].
pub struct WavWriter {
    file: BufWriter<File>,
    bytes: u64,
}

impl WavWriter {
    pub fn create(path: impl AsRef<Path>, rate: u32, channels: usize) -> io::Result<WavWriter> {
        let mut file = BufWriter::with_capacity(1 << 20, File::create(path)?);
        let frame = channels as u16 * 2;
        file.write_all(b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0")?;
        file.write_all(&(channels as u16).to_le_bytes())?;
        file.write_all(&rate.to_le_bytes())?;
        file.write_all(&(rate * u32::from(frame)).to_le_bytes())?;
        file.write_all(&frame.to_le_bytes())?;
        file.write_all(b"\x10\0data\0\0\0\0")?;
        Ok(WavWriter { file, bytes: 0 })
    }

    /// Interleaved samples.
    pub fn write(&mut self, x: &[f32]) -> io::Result<()> {
        let bytes = self.bytes + x.len() as u64 * 2;
        if bytes > u64::from(u32::MAX) - 36 {
            return Err(io::Error::other("the audio is too long for a WAV file"));
        }
        self.bytes = bytes;
        for s in x {
            self.file.write_all(&((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes())?;
        }
        Ok(())
    }

    /// Hands what was written to the system, or with `deep` makes sure that it is on the disk.
    pub fn save(&mut self, deep: bool) -> io::Result<()> {
        self.file.flush()?;
        if deep { self.file.get_ref().sync_data() } else { Ok(()) }
    }

    pub fn finish(mut self) -> io::Result<()> {
        let bytes = self.bytes as u32;
        self.file.seek(SeekFrom::Start(4))?;
        self.file.write_all(&(bytes + 36).to_le_bytes())?;
        self.file.seek(SeekFrom::Start(40))?;
        self.file.write_all(&bytes.to_le_bytes())?;
        self.file.flush()?;
        self.file.get_ref().sync_all()
    }
}

/// A voice as the voice model wants it: the whole file, mono, at the given rate.
pub fn voice(path: impl AsRef<Path>, rate: u32) -> io::Result<Vec<f32>> {
    let wav = Wav::open(path)?;
    let r = Resampler::new(wav.rate(), rate);
    let mut audio = r.file(&wav, None, 0..r.len(wav.frames()));
    let channels = wav.channels();
    if channels > 2 {
        // Recorders write eight channels with sound in two. The empty ones must not make the mean, and
        // with it the speech, quieter.
        let (mut loud, mut i) = (vec![false; channels], 0);
        wav.each(0..wav.frames(), |s| {
            loud[i % channels] |= s.abs() > 0.001;
            i += 1;
        });
        let up = channels as f32 / loud.iter().filter(|l| **l).count().max(1) as f32;
        audio.iter_mut().for_each(|s| *s *= up);
    }
    Ok(audio)
}

/// Writes mono 16-bit audio.
pub fn write_wav(path: impl AsRef<Path>, x: &[f32], rate: u32) -> io::Result<()> {
    let mut w = WavWriter::create(path, rate, 1)?;
    w.write(x)?;
    w.finish()
}
