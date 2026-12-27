//! Min/max pyramid. A bar on screen reads a handful of bins whatever the zoom, so drawing one
//! hour costs the same as drawing one second.

use crate::Wav;
use rayon::prelude::*;
use std::ops::Range;

/// Frames per bin at the finest level. Closer than this the samples themselves are read.
const BASE: usize = 256;
/// Bins of one level that make a bin of the next.
const FACTOR: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Peak {
    pub min: f32,
    pub max: f32,
    /// Mean of the squared samples: how loud it is, where the peak only says how high it jumps.
    pub power: f32,
}

impl Peak {
    const EMPTY: Peak = Peak { min: f32::INFINITY, max: f32::NEG_INFINITY, power: 0.0 };
    pub const SILENCE: Peak = Peak { min: 0.0, max: 0.0, power: 0.0 };

    #[inline]
    fn add(&mut self, s: f32) {
        self.min = self.min.min(s);
        self.max = self.max.max(s);
        self.power += s * s;
    }

    #[inline]
    fn join(&mut self, o: Peak) {
        self.min = self.min.min(o.min);
        self.max = self.max.max(o.max);
        self.power += o.power;
    }

    /// Turns the sum of `n` powers into their mean.
    fn mean(mut self, n: usize) -> Peak {
        self.power /= n.max(1) as f32;
        self
    }

    pub fn rms(&self) -> f32 {
        self.power.sqrt()
    }
}

pub struct Peaks {
    levels: Vec<Vec<Peak>>,
    frames: usize,
}

impl Peaks {
    pub fn build(wav: &Wav) -> Peaks {
        let frames = wav.frames();
        let base: Vec<Peak> = (0..frames.div_ceil(BASE))
            .into_par_iter()
            .with_min_len(256)
            .map(|i| {
                let mut p = Peak::EMPTY;
                let mut n = 0;
                wav.each(i * BASE..(i + 1) * BASE, |s| {
                    p.add(s);
                    n += 1;
                });
                p.mean(n)
            })
            .collect();
        let mut levels = vec![base];
        while levels.last().is_some_and(|l| l.len() > FACTOR) {
            let next = levels[levels.len() - 1]
                .chunks(FACTOR)
                .map(|c| {
                    let mut p = Peak::EMPTY;
                    c.iter().for_each(|&x| p.join(x));
                    p.mean(c.len())
                })
                .collect();
            levels.push(next);
        }
        Peaks { levels, frames }
    }

    pub fn bytes(&self) -> usize {
        self.levels.iter().map(|l| l.len() * size_of::<Peak>()).sum()
    }

    /// The lowest and highest sample of `range`. Zoomed out, the edges round to whole bins, less
    /// than half the range each.
    pub fn query(&self, wav: &Wav, range: Range<usize>) -> Peak {
        let (start, end) = (range.start.min(self.frames), range.end.min(self.frames));
        if start >= end {
            return Peak::SILENCE;
        }
        let mut out = Peak::EMPTY;
        let len = end - start;
        if len < BASE * 2 {
            wav.each(start..end, |s| out.add(s));
            return out.mean(len * wav.channels());
        }
        let mut level = 0;
        let mut bin = BASE;
        while level + 1 < self.levels.len() && bin * FACTOR * 2 <= len {
            level += 1;
            bin *= FACTOR;
        }
        let bins = &self.levels[level];
        let to = end.div_ceil(bin).min(bins.len());
        let bins = &bins[start / bin..to];
        bins.iter().for_each(|&p| out.join(p));
        out.mean(bins.len())
    }
}
