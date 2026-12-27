//! The edit: a list of clips over one source file that is never changed.

use serde::{Deserialize, Serialize};
use std::ops::Range;

/// A stretch of the source. All positions are source frames.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub from: u64,
    pub to: u64,
    #[serde(default = "one")]
    pub gain: f32,
    /// Volume climbs from silent to full between these source frames. They may lie outside the
    /// clip, so a clip cut in two still sounds the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rise: Option<(i64, i64)>,
    /// Volume falls from full to silent between these source frames.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fall: Option<(i64, i64)>,
}

fn one() -> f32 {
    1.0
}

impl Clip {
    pub fn new(from: u64, to: u64) -> Clip {
        Clip { from, to, gain: 1.0, rise: None, fall: None }
    }

    pub fn len(&self) -> u64 {
        self.to - self.from
    }

    pub fn is_empty(&self) -> bool {
        self.to <= self.from
    }

    pub fn is_plain(&self) -> bool {
        self.gain == 1.0 && self.rise.is_none() && self.fall.is_none()
    }

    /// The volume at a source frame.
    pub fn volume(&self, frame: u64) -> f32 {
        let along = |(a, b): (i64, i64)| ((frame as i64 - a) as f32 / (b - a).max(1) as f32).clamp(0.0, 1.0);
        self.gain * self.rise.map_or(1.0, along) * self.fall.map_or(1.0, |f| 1.0 - along(f))
    }
}

/// Clips end to end. Positions and ranges are frames of the result.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timeline {
    clips: Vec<Clip>,
    /// Where each clip starts, and the total length at the end.
    starts: Vec<u64>,
}

impl Timeline {
    pub fn new(clips: Vec<Clip>) -> Timeline {
        let clips: Vec<Clip> = clips.into_iter().filter(|c| !c.is_empty()).collect();
        let mut at = 0;
        let mut starts = vec![0];
        starts.extend(clips.iter().map(|c| {
            at += c.len();
            at
        }));
        Timeline { clips, starts }
    }

    pub fn clips(&self) -> &[Clip] {
        &self.clips
    }

    pub fn len(&self) -> u64 {
        self.starts.last().copied().unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }

    /// Where a clip starts.
    pub fn start(&self, clip: usize) -> u64 {
        self.starts[clip]
    }

    /// The clip playing at a position. The end belongs to the last clip.
    pub fn clip_at(&self, at: u64) -> Option<usize> {
        if self.clips.is_empty() {
            return None;
        }
        Some(self.starts.partition_point(|s| *s <= at).saturating_sub(1).min(self.clips.len() - 1))
    }

    /// Calls `f(clip, source range)` for every part of `range`, in order.
    pub fn each(&self, range: Range<u64>, mut f: impl FnMut(&Clip, Range<u64>)) {
        let end = range.end.min(self.len());
        let mut at = range.start;
        let Some(mut i) = self.clip_at(at) else { return };
        while at < end {
            let (c, start) = (&self.clips[i], self.starts[i]);
            let stop = end.min(start + c.len());
            f(c, c.from + (at - start)..c.from + (stop - start));
            at = stop;
            i += 1;
        }
    }

    /// The clips of a range, for the clipboard.
    pub fn slice(&self, range: Range<u64>) -> Vec<Clip> {
        let mut out = Vec::new();
        self.each(range, |c, r| out.push(Clip { from: r.start, to: r.end, ..*c }));
        out
    }

    pub fn remove(&self, range: Range<u64>) -> Timeline {
        self.replace(range, &[])
    }

    pub fn keep(&self, range: Range<u64>) -> Timeline {
        Timeline::new(self.slice(range))
    }

    /// Puts `clips` where `range` was. An empty range inserts.
    pub fn replace(&self, range: Range<u64>, clips: &[Clip]) -> Timeline {
        let mut out = self.slice(0..range.start);
        out.extend_from_slice(clips);
        out.extend(self.slice(range.end..self.len()));
        Timeline::new(out)
    }

    pub fn split(&self, at: u64) -> Timeline {
        self.replace(at..at, &[])
    }

    /// Changes the clips of a range; `f` also gets where in the range each one starts.
    fn change(&self, range: Range<u64>, f: impl Fn(&mut Clip, u64)) -> Timeline {
        let mut part = self.slice(range.clone());
        let mut at = 0;
        for c in &mut part {
            f(c, at);
            at += c.len();
        }
        self.replace(range, &part)
    }

    pub fn amplify(&self, range: Range<u64>, by: f32) -> Timeline {
        self.change(range, |c, _| c.gain = (c.gain * by).clamp(0.0, 16.0))
    }

    pub fn fade_in(&self, range: Range<u64>) -> Timeline {
        let n = (range.end - range.start) as i64;
        self.change(range, |c, at| {
            let a = c.from as i64 - at as i64;
            c.rise = Some((a, a + n));
        })
    }

    pub fn fade_out(&self, range: Range<u64>) -> Timeline {
        let n = (range.end - range.start) as i64;
        self.change(range, |c, at| {
            let a = c.from as i64 - at as i64;
            c.fall = Some((a, a + n));
        })
    }

    /// Takes source ranges (sorted, apart) out of every clip.
    pub fn without(&self, gone: &[Range<u64>]) -> Timeline {
        let mut out = Vec::new();
        for c in &self.clips {
            let mut from = c.from;
            for g in &gone[gone.partition_point(|g| g.end <= c.from)..] {
                if g.start >= c.to {
                    break;
                }
                if g.start > from {
                    out.push(Clip { from, to: g.start, ..*c });
                }
                from = from.max(g.end);
            }
            if from < c.to {
                out.push(Clip { from, ..*c });
            }
        }
        Timeline::new(out)
    }
}
