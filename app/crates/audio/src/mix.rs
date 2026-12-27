//! The edited result as sound: reads the clips from the source, for playing, drawing and export.

use crate::{Peak, Peaks, Wav, WavWriter};
use ct_core::Timeline;
use mp3lame_encoder::{Bitrate, Builder, FlushNoGap, InterleavedPcm, MonoPcm, Quality};
use std::fs::{self, File};
use std::io::{self, Write};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

#[derive(Clone)]
pub struct Mix {
    pub wav: Arc<Wav>,
    pub timeline: Arc<Timeline>,
    /// The channels are different people, who should be heard in both ears: together they make one.
    pub tracks: bool,
}

impl Mix {
    /// Channels of the result.
    pub fn channels(&self) -> usize {
        if self.tracks { 1 } else { self.wav.channels() }
    }

    /// Fills `out` (interleaved) from position `at` of the result, with silence past its end.
    /// Where a cut joins two far places, both sides dip for 3 ms, so it never clicks.
    pub fn read(&self, at: u64, out: &mut [f32]) {
        if self.tracks && self.wav.channels() > 1 {
            let ch = self.wav.channels();
            let mut all = vec![0.0; out.len() * ch];
            self.source(at, &mut all);
            for (o, f) in out.iter_mut().zip(all.chunks_exact(ch)) {
                *o = f.iter().sum::<f32>().clamp(-1.0, 1.0);
            }
        } else {
            self.source(at, out);
        }
    }

    fn source(&self, at: u64, out: &mut [f32]) {
        let ch = self.wav.channels();
        let (t, clips) = (&self.timeline, self.timeline.clips());
        let end = (at + (out.len() / ch) as u64).min(t.len());
        let ramp = u64::from(self.wav.rate()) * 3 / 1000;
        let mut pos = at;
        let mut done = 0;
        let mut i = t.clip_at(at).unwrap_or(0);
        while pos < end {
            let (c, start) = (&clips[i], t.start(i));
            let stop = end.min(start + c.len());
            let ramp = ramp.min(c.len() / 2).max(1);
            let dip_in = i > 0 && clips[i - 1].to != c.from;
            let dip_out = clips.get(i + 1).is_some_and(|n| n.from != c.to);
            let mut n = 0u64;
            let src = c.from + (pos - start);
            let simple = c.is_plain() && !dip_in && !dip_out;
            self.wav.each(src as usize..(src + stop - pos) as usize, |s| {
                let mut v = 1.0;
                if !simple {
                    let f = src + n / ch as u64;
                    v = c.volume(f);
                    if dip_in {
                        v *= ((f - c.from) as f32 / ramp as f32).min(1.0);
                    }
                    if dip_out {
                        v *= ((c.to - 1 - f) as f32 / ramp as f32).min(1.0);
                    }
                }
                out[done] = s * v;
                done += 1;
                n += 1;
            });
            pos = stop;
            i += 1;
        }
        out[done..].fill(0.0);
    }

    /// The range and loudness of a stretch of the result, for drawing.
    pub fn peak(&self, peaks: &Peaks, range: Range<u64>) -> Peak {
        let mut out: Option<Peak> = None;
        let (mut power, mut frames) = (0.0, 0u64);
        self.timeline.each(range, |c, r| {
            let n = r.end - r.start;
            let v = c.volume(r.start + n / 2);
            let p = peaks.query(&self.wav, r.start as usize..r.end as usize);
            power += p.power * v * v * n as f32;
            frames += n;
            let o = out.get_or_insert(Peak { min: p.min * v, max: p.max * v, power: 0.0 });
            o.min = o.min.min(p.min * v);
            o.max = o.max.max(p.max * v);
        });
        let p = out.unwrap_or(Peak { min: 0.0, max: 0.0, power: 0.0 });
        Peak { power: power / frames.max(1) as f32, ..p }
    }

    /// The mean of all channels at one frame of the result.
    pub fn mono(&self, at: u64) -> f32 {
        let mut f = vec![0.0; self.channels()];
        self.read(at, &mut f);
        f.iter().sum::<f32>() / f.len() as f32
    }

    /// Writes a range as WAV, or as MP3 when the path ends so. The file appears only when it is
    /// complete. `go` gets the part done and stops the work by answering no.
    pub fn export(&self, range: Range<u64>, path: &Path, go: impl Fn(f32) -> bool) -> io::Result<()> {
        let mp3 = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp3"));
        let part = path.with_extension("part");
        let done = if mp3 { self.mp3(range, &part, go) } else { self.pcm(range, &part, go) };
        let done = done.and_then(|()| fs::rename(&part, path));
        if done.is_err() {
            let _ = fs::remove_file(&part);
        }
        done
    }

    fn blocks(&self, range: Range<u64>, go: impl Fn(f32) -> bool, mut f: impl FnMut(&[f32]) -> io::Result<()>) -> io::Result<()> {
        const BLOCK: u64 = 1 << 16;
        let end = range.end.min(self.timeline.len());
        if range.start >= end {
            return Err(io::Error::other("there is nothing to export"));
        }
        let mut buf = vec![0.0; BLOCK as usize * self.channels()];
        let mut at = range.start;
        while at < end {
            let n = BLOCK.min(end - at);
            let block = &mut buf[..n as usize * self.channels()];
            self.read(at, block);
            f(block)?;
            at += n;
            if !go((at - range.start) as f32 / (end - range.start) as f32) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
        }
        Ok(())
    }

    fn pcm(&self, range: Range<u64>, path: &Path, go: impl Fn(f32) -> bool) -> io::Result<()> {
        let mut w = WavWriter::create(path, self.wav.rate(), self.channels())?;
        self.blocks(range, go, |b| w.write(b))?;
        w.finish()
    }

    fn mp3(&self, range: Range<u64>, path: &Path, go: impl Fn(f32) -> bool) -> io::Result<()> {
        let bad = |e: &dyn std::fmt::Display| io::Error::other(format!("MP3: {e}"));
        let (rate, ch) = (self.wav.rate(), self.channels());
        let mut enc = Builder::new()
            .ok_or_else(|| io::Error::other("MP3: no memory"))?
            .with_num_channels(ch.min(2) as u8)
            .and_then(|b| b.with_sample_rate(rate))
            .and_then(|b| b.with_brate(if ch == 1 { Bitrate::Kbps128 } else { Bitrate::Kbps192 }))
            .and_then(|b| b.with_quality(Quality::Good))
            .and_then(|b| b.build())
            .map_err(|e| bad(&e))?;
        let mut file = File::create(path)?;
        let mut out = Vec::new();
        self.blocks(range, go, |b| {
            out.clear();
            out.reserve(mp3lame_encoder::max_required_buffer_size(b.len() / ch));
            if ch == 1 { enc.encode_to_vec(MonoPcm(b), &mut out) } else { enc.encode_to_vec(InterleavedPcm(b), &mut out) }
                .map_err(|e| bad(&e))?;
            file.write_all(&out)
        })?;
        out.clear();
        out.reserve(7200);
        enc.flush_to_vec::<FlushNoGap>(&mut out).map_err(|e| bad(&e))?;
        file.write_all(&out)?;
        file.sync_all()
    }
}
