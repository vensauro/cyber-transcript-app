//! Puts new speech over a recording: the original goes silent, or quiet, where its people spoke.

use crate::{Wav, WavWriter, resample};
use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// New speech, and the frame of the recording where it starts.
#[derive(Clone, Debug)]
pub struct Piece {
    pub at: u64,
    pub sound: PathBuf,
}

/// Seconds the original takes to go and to come back, and to spare on both sides of a line.
const RAMP: f64 = 0.06;
const SPARE: f64 = 0.08;
/// The original under new speech, when it stays: 20 dB lower.
const UNDER: f32 = 0.1;

/// How loud speech is, without its pauses.
pub fn level(x: &[f32], rate: u32) -> f32 {
    let power: Vec<f32> = x.chunks((rate as usize / 20).max(1)).map(|c| c.iter().map(|s| s * s).sum::<f32>() / c.len() as f32).collect();
    let top = power.iter().copied().fold(0.0, f32::max);
    let loud: Vec<f32> = power.into_iter().filter(|p| *p > top * 0.02).collect();
    (loud.iter().sum::<f32>() / loud.len().max(1) as f32).sqrt()
}

/// What covers the original: where its people speak and where the new ones do.
fn covered(rate: u32, frames: u64, mut all: Vec<Range<u64>>) -> Vec<Range<u64>> {
    let spare = (f64::from(rate) * SPARE) as u64;
    all.sort_by_key(|r| r.start);
    let mut out: Vec<Range<u64>> = vec![];
    for r in all {
        let r = r.start.saturating_sub(spare)..(r.end + spare).min(frames);
        match out.last_mut() {
            // The room is not switched on for a moment between two lines.
            Some(l) if r.start <= l.end + 4 * spare => l.end = l.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

/// Writes the dubbed sound, as long as the recording. `spoken` is where its people speak. `go` gets
/// the part done and stops the work by answering no.
pub fn lay(wav: &Wav, tracks: bool, spoken: Vec<Range<u64>>, pieces: &[Piece], under: bool, out: &Path, go: impl Fn(f32) -> bool) -> io::Result<()> {
    let part = out.with_extension("part");
    let done = write(wav, tracks, spoken, pieces, under, &part, go).and_then(|()| fs::rename(&part, out));
    if done.is_err() {
        let _ = fs::remove_file(part);
    }
    done
}

fn write(wav: &Wav, tracks: bool, spoken: Vec<Range<u64>>, pieces: &[Piece], under: bool, out: &Path, go: impl Fn(f32) -> bool) -> io::Result<()> {
    let (rate, frames, ch) = (wav.rate(), wav.frames() as u64, wav.channels());
    let to = if tracks { 1 } else { ch };
    let mut order: Vec<(Range<u64>, &Piece)> = pieces
        .iter()
        .map(|p| {
            let n = Wav::open(&p.sound)?;
            let long = (n.frames() as u64 * u64::from(rate)).div_ceil(u64::from(n.rate()));
            Ok((p.at..(p.at + long).min(frames).max(p.at), p))
        })
        .collect::<io::Result<_>>()?;
    order.sort_by_key(|o| o.0.start);
    let cover = covered(rate, frames, spoken.into_iter().chain(order.iter().map(|o| o.0.clone())).collect());
    let ramp = (f64::from(rate) * RAMP).max(1.0);
    let low = if under { UNDER } else { 0.0 };

    let mut w = WavWriter::create(out, rate, to)?;
    let block = u64::from(rate).max(1);
    let (mut next, mut on): (usize, Vec<(u64, Vec<f32>)>) = (0, vec![]);
    let mut buf = Vec::new();
    let mut c = 0;
    let mut at = 0;
    while at < frames {
        let end = (at + block).min(frames);
        while next < order.len() && order[next].0.start < end {
            on.push((order[next].0.start, voice(wav, tracks, &order[next])?));
            next += 1;
        }
        buf.clear();
        wav.each(at as usize..end as usize, |s| buf.push(s));
        if tracks {
            buf = buf.chunks_exact(ch).map(|f| f.iter().sum::<f32>()).collect();
        }
        for (i, f) in buf.chunks_exact_mut(to).enumerate() {
            let pos = at + i as u64;
            while c < cover.len() && cover[c].end <= pos {
                c += 1;
            }
            // How far the nearest covered part is.
            let far = match (cover.get(c), c.checked_sub(1).map(|b| cover[b].end)) {
                (Some(r), _) if r.start <= pos => 0,
                (r, before) => r.map_or(u64::MAX, |r| r.start - pos).min(before.map_or(u64::MAX, |b| pos - b)),
            };
            let open = (far as f64 / ramp).min(1.0) as f32;
            let v = low + (1.0 - low) * open;
            let new: f32 = on.iter().filter_map(|(start, x)| x.get(pos.checked_sub(*start)? as usize)).sum();
            f.iter_mut().for_each(|s| *s = *s * v + new);
        }
        w.write(&buf)?;
        at = end;
        on.retain(|(start, x)| start + x.len() as u64 > at);
        if !go(at as f32 / frames as f32) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
    }
    w.finish()
}

/// A piece at the recording's rate, with soft edges, as loud as what was said there before.
fn voice(wav: &Wav, tracks: bool, (range, piece): &(Range<u64>, &Piece)) -> io::Result<Vec<f32>> {
    let new = Wav::open(&piece.sound)?;
    let mut x = vec![];
    new.each(0..new.frames(), |s| x.push(s));
    let ch = new.channels();
    if ch > 1 {
        x = x.chunks_exact(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect();
    }
    let mut x = resample(&x, new.rate(), wav.rate());
    let (mut old, ch) = (vec![], wav.channels());
    wav.each(range.start as usize..range.end as usize, |s| old.push(s));
    let old: Vec<f32> = old.chunks_exact(ch).map(|f| f.iter().sum::<f32>() / if tracks { 1.0 } else { ch as f32 }).collect();
    let (was, is) = (level(&old, wav.rate()), level(&x, wav.rate()));
    // Only corrected so far: a whisper that is dubbed aloud must not become noise.
    let gain = if was > 1e-3 && is > 1e-3 { (was / is).clamp(0.5, 2.5) } else { 1.0 };
    let edge = (wav.rate() as usize / 100).max(1);
    let n = x.len();
    for (i, s) in x.iter_mut().enumerate() {
        *s *= gain * (i.min(n - 1 - i) as f32 / edge as f32).min(1.0);
    }
    Ok(x)
}

/// Seconds from the start of `x` to where a voice begins. Nothing when it never gets loud.
pub fn begins(x: &[f32], rate: u32) -> Option<f64> {
    let step = (rate as usize / 100).max(1);
    let loud: Vec<f32> = x.chunks(step).map(|c| (c.iter().map(|s| s * s).sum::<f32>() / c.len() as f32).sqrt()).collect();
    let mut order = loud.clone();
    order.sort_by(f32::total_cmp);
    let floor = order.get(order.len() * 19 / 20)? * 0.1;
    // A click is shorter than three hundredths of a second.
    let at = loud.windows(3).position(|w| w.iter().all(|l| *l > floor))?;
    Some(at as f64 / 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::write_wav;

    fn tone(n: usize, by: f32) -> Vec<f32> {
        (0..n).map(|i| by * (i as f32 * 0.2).sin()).collect()
    }

    #[test]
    fn a_voice_begins_after_the_noise_before_it() {
        let mut x: Vec<f32> = (0..16_000).map(|i| if i % 2 == 0 { 0.003 } else { -0.003 }).collect();
        x[4_000..4_100].fill(0.9); // a click
        x.extend(tone(16_000, 0.3));
        assert!((begins(&x, 16_000).unwrap() - 1.0).abs() < 0.02);
        assert_eq!(begins(&[0.0; 16_000], 16_000), None);
        assert_eq!(begins(&[], 16_000), None);
    }

    #[test]
    fn new_speech_takes_the_place_of_the_old() {
        let dir = std::env::temp_dir().join(format!("ct-lay-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let [old, new, out] = ["old", "new", "out"].map(|n| dir.join(format!("{n}.wav")));
        write_wav(&old, &tone(80_000, 0.4), 16_000).unwrap();
        write_wav(&new, &tone(24_000, 0.2), 24_000).unwrap();
        let read = |under: bool| {
            let pieces = [Piece { at: 32_000, sound: new.clone() }];
            #[allow(clippy::single_range_in_vec_init)]
            lay(&Wav::open(&old).unwrap(), false, vec![32_000..56_000], &pieces, under, &out, |_| true).unwrap();
            let (w, mut x) = (Wav::open(&out).unwrap(), vec![]);
            w.each(0..w.frames(), |s| x.push(s));
            x
        };
        let x = read(false);
        let loud = |r: Range<usize>| level(&x[r], 16_000);
        assert_eq!(x.len(), 80_000);
        // As it was before, as loud during, silent where the old speech went on, as it was after.
        assert!(x[..28_000].iter().zip(tone(28_000, 0.4)).all(|(a, b)| (a - b).abs() < 1e-3));
        assert!((loud(34_000..46_000) - 0.283).abs() < 0.02, "{}", loud(34_000..46_000));
        assert!(loud(49_000..56_000) < 1e-4);
        assert!((loud(60_000..80_000) - 0.283).abs() < 0.01);
        assert!((level(&read(true)[49_000..56_000], 16_000) - 0.0283).abs() < 0.003);
        // Stopped: nothing is left.
        fs::remove_file(&out).unwrap();
        assert!(lay(&Wav::open(&old).unwrap(), false, vec![], &[], false, &out, |_| false).is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_dir_all(dir).unwrap();
    }
}
