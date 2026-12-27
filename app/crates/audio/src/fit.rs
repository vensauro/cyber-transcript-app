//! Finds silence: the pauses around words, and the long ones worth cutting.

use crate::{Peaks, Wav};
use ct_core::Word;
use std::ops::Range;

/// Seconds between two loudness values, and the shortest pause between words that counts, in steps.
const STEP: f64 = 0.01;
const PAUSE: usize = 12;

/// The level that separates speech from the background, from the loudness of every moment.
fn quiet_below(loud: &[f32]) -> f32 {
    let mut sorted = loud.to_vec();
    sorted.sort_by(f32::total_cmp);
    let at = |q: usize| sorted.get(sorted.len() * q / 100).copied().unwrap_or(0.0);
    let (noise, speech) = (at(10), at(95));
    (noise * 3.0).max(speech * 0.04).min(speech * 0.2).max(1e-4)
}

/// The longest silent stretch of a range.
fn longest(loud: &[f32], quiet: f32, r: Range<usize>) -> Option<Range<usize>> {
    let mut best: Option<Range<usize>> = None;
    let mut from = r.start;
    for i in r.start..=r.end {
        if i == r.end || loud[i] >= quiet {
            if i - from >= PAUSE && best.as_ref().is_none_or(|b| i - from > b.len()) {
                best = Some(from..i);
            }
            from = i + 1;
        }
    }
    best
}

/// The recogniser writes a word down somewhere inside it, so a word next to a pause seems to start
/// late or end early. This moves such edges to where the sound starts and ends. Words are in time
/// order. Edges between words spoken without a pause stay: guessing them from loudness was tried
/// and cut worse.
/// `channel` is the one the words were heard in, or all.
pub fn fit(wav: &Wav, channel: Option<usize>, words: &mut [Word]) {
    use rayon::prelude::*;
    let step = f64::from(wav.rate()) * STEP;
    let n = (wav.frames() as f64 / step) as usize;
    if n == 0 || words.is_empty() {
        return;
    }
    let level = |i: usize| {
        let ch = wav.channels();
        let (mut sum, mut count, mut at) = (0.0f32, 0, 0);
        wav.each((i as f64 * step) as usize..((i + 1) as f64 * step) as usize, |s| {
            if channel.is_none_or(|c| at % ch == c) {
                sum += s * s;
                count += 1;
            }
            at += 1;
        });
        (sum / count.max(1) as f32).sqrt()
    };
    let loud: Vec<f32> = (0..n).into_par_iter().with_min_len(512).map(level).collect();
    let quiet = quiet_below(&loud);
    let at = |f: u64| ((f as f64 / step).round() as usize).min(n);
    let frame = |i: usize| (i as f64 * step) as u64;

    let first = at(words[0].start);
    if let Some(p) = longest(&loud, quiet, first.saturating_sub(100)..first) {
        words[0].start = frame(p.end);
    }
    for i in 1..words.len() {
        let (from, to) = (at(words[i - 1].end), at(words[i].start));
        if let Some(p) = (from < to).then(|| longest(&loud, quiet, from..to)).flatten() {
            words[i - 1].end = frame(p.start);
            words[i].start = frame(p.end);
        }
    }
    let last = &mut words[words.len() - 1];
    let from = at(last.end);
    if let Some(p) = longest(&loud, quiet, from..(from + 100).min(n)) {
        last.end = frame(p.start);
    }
}

/// Pauses in the source of at least `min` seconds, each shortened so `keep` seconds of it stay.
/// Quiet is judged against the recording's own noise and speech levels.
pub fn silences(wav: &Wav, peaks: &Peaks, min: f64, keep: f64) -> Vec<Range<u64>> {
    let rate = f64::from(wav.rate());
    let step = if wav.rate() >= 32_000 { 1024 } else { 512 };
    let n = wav.frames() / step;
    let loud: Vec<f32> = (0..n).map(|i| peaks.query(wav, i * step..(i + 1) * step).rms()).collect();
    let quiet = quiet_below(&loud);
    let mut out = Vec::new();
    let mut first = None;
    for i in 0..=n {
        match (i < n && loud[i] < quiet, first) {
            (true, None) => first = Some(i),
            (false, Some(a)) => {
                first = None;
                let (a, b) = ((a * step) as f64, (i * step) as f64);
                if b - a >= min * rate {
                    let half = keep * rate / 2.0;
                    out.push((a + half) as u64..(b - half) as u64);
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_reach_the_pauses_around_them() {
        // Loud from 0.5 to 1.6, silent, loud 2.0 to 2.4.
        let x: Vec<f32> = (0..48_000)
            .map(|i| {
                let t = i as f32 / 16_000.0;
                let v = match t {
                    t if (0.5..1.6).contains(&t) || (2.0..2.4).contains(&t) => 0.5,
                    _ => 0.0005,
                };
                v * (i as f32 * 0.3).sin()
            })
            .collect();
        let p = std::env::temp_dir().join(format!("ct-fit-{}.wav", std::process::id()));
        crate::write_wav(&p, &x, 16_000).unwrap();
        let word = |a: f32, b: f32| Word { text: "x".into(), start: (a * 16_000.0) as u64, end: (b * 16_000.0) as u64, ..Default::default() };
        let mut w = [word(0.64, 0.92), word(0.92, 1.3), word(2.2, 2.24)];
        fit(&Wav::open(&p).unwrap(), None, &mut w);
        let got: Vec<(f64, f64)> = w.iter().map(|w| (w.start as f64 / 16_000.0, w.end as f64 / 16_000.0)).collect();
        for (g, want) in got.iter().zip([(0.5, 0.92), (0.92, 1.6), (2.0, 2.4)]) {
            assert!((g.0 - want.0).abs() < 0.03 && (g.1 - want.1).abs() < 0.03, "{got:?}");
        }
    }
}
