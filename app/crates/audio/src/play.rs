//! Plays the edited result, at any speed without changing the pitch.

use crate::Mix;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, Stream, StreamConfig};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

struct Orders {
    mix: Mix,
    speed: f32,
    /// Plays only this, and again from its start when `again`.
    range: Range<u64>,
    again: bool,
    /// Changes whenever the sound must start over at `seek`.
    turn: u64,
    seek: u64,
}

struct Shared {
    orders: Mutex<Orders>,
    at: AtomicU64,
    playing: AtomicBool,
    broken: AtomicBool,
}

pub struct Player {
    shared: Arc<Shared>,
    stream: Option<Stream>,
}

impl Player {
    pub fn new(mix: Mix) -> Player {
        let range = 0..mix.timeline.len();
        let orders = Mutex::new(Orders { mix, speed: 1.0, range, again: false, turn: 0, seek: 0 });
        let (at, playing, broken) = (AtomicU64::new(0), AtomicBool::new(false), AtomicBool::new(false));
        Player { shared: Arc::new(Shared { orders, at, playing, broken }), stream: None }
    }

    fn order(&self, f: impl FnOnce(&mut Orders)) {
        f(&mut self.shared.orders.lock().unwrap_or_else(|e| e.into_inner()));
    }

    /// The position being heard.
    pub fn at(&self) -> u64 {
        self.shared.at.load(Relaxed)
    }

    pub fn is_playing(&self) -> bool {
        self.stream.is_some() && self.shared.playing.load(Relaxed) && !self.shared.broken.load(Relaxed)
    }

    /// The edit changed. Stops, unless told where in the new result to go on.
    pub fn set(&mut self, mix: Mix, at: u64) {
        let len = mix.timeline.len();
        let at = at.min(len);
        self.order(|o| {
            o.mix = mix;
            o.range = 0..len;
            o.again = false;
            o.seek = at;
            o.turn += 1;
        });
        self.shared.at.store(at, Relaxed);
    }

    pub fn seek(&mut self, at: u64) {
        self.order(|o| {
            o.seek = at.min(o.mix.timeline.len());
            o.turn += 1;
        });
        self.shared.at.store(at, Relaxed);
    }

    pub fn speed(&mut self, speed: f32) {
        self.order(|o| o.speed = speed.clamp(0.25, 4.0));
    }

    /// Plays from `at` to the end of `range`, over and over when `again`.
    pub fn play(&mut self, at: u64, range: Range<u64>, again: bool) -> Result<(), String> {
        self.order(|o| {
            o.range = range;
            o.again = again;
            o.seek = at;
            o.turn += 1;
        });
        self.shared.at.store(at, Relaxed);
        self.shared.playing.store(true, Relaxed);
        if self.stream.is_none() || self.shared.broken.swap(false, Relaxed) {
            self.stream = None;
            self.stream = Some(open(&self.shared).inspect_err(|_| self.shared.playing.store(false, Relaxed))?);
        }
        Ok(())
    }

    pub fn pause(&mut self) {
        self.shared.playing.store(false, Relaxed);
        self.stream = None;
    }

    /// Lets the sound device go once playing has ended by itself.
    pub fn rest(&mut self) {
        if !self.is_playing() {
            self.stream = None;
        }
    }
}

fn open(shared: &Arc<Shared>) -> Result<Stream, String> {
    let device = cpal::default_host().default_output_device().ok_or("No speakers or headphones found.")?;
    let c = device.default_output_config().map_err(|e| e.to_string())?;
    let config: StreamConfig = c.config();
    match c.sample_format() {
        SampleFormat::F32 => start::<f32>(&device, config, shared),
        SampleFormat::I16 => start::<i16>(&device, config, shared),
        SampleFormat::I32 => start::<i32>(&device, config, shared),
        SampleFormat::U8 => start::<u8>(&device, config, shared),
        f => Err(format!("The sound device wants {f}, which is not supported.")),
    }
}

fn start<T: SizedSample + FromSample<f32>>(d: &cpal::Device, c: StreamConfig, shared: &Arc<Shared>) -> Result<Stream, String> {
    let (ch, rate) = (c.channels as usize, c.sample_rate);
    let (s, broken) = (shared.clone(), shared.clone());
    let mut engine = Engine::default();
    let mut buf = Vec::new();
    let stream = d
        .build_output_stream(
            c,
            move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
                buf.resize(out.len() / ch * 2, 0.0);
                engine.fill(&s, rate, &mut buf);
                for (o, [l, r]) in out.chunks_exact_mut(ch).zip(buf.as_chunks::<2>().0) {
                    for (i, o) in o.iter_mut().enumerate() {
                        let v = if ch == 1 { (l + r) / 2.0 } else { [*l, *r].get(i).copied().unwrap_or(0.0) };
                        *o = T::from_sample(v.clamp(-1.0, 1.0));
                    }
                }
            },
            move |_| broken.broken.store(true, Relaxed),
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

/// Makes stereo audio at the device's rate.
#[derive(Default)]
struct Engine {
    turn: Option<u64>,
    /// Stereo at the project's rate, and how far into it the output is, in frames.
    buf: Vec<[f32; 2]>,
    /// Position in the result of each block in `buf`: (first frame in buf, position, speed).
    marks: Vec<(usize, u64, f64)>,
    into: f64,
    /// Next position to read.
    head: u64,
    /// The sound that would have followed the last block, to blend the next one into.
    tail: Vec<[f32; 2]>,
    scratch: Vec<f32>,
}

fn stereo(mix: &Mix, at: u64, n: usize, scratch: &mut Vec<f32>) -> Vec<[f32; 2]> {
    let ch = mix.channels();
    scratch.resize(n * ch, 0.0);
    mix.read(at, scratch);
    scratch.chunks_exact(ch).map(|f| if ch == 1 { [f[0]; 2] } else { [f[0], f[1]] }).collect()
}

impl Engine {
    /// Adds the next 20 ms to `buf`. False at the end.
    fn more(&mut self, o: &Orders) -> bool {
        let end = o.range.end.min(o.mix.timeline.len());
        if self.head >= end {
            if !o.again || o.range.start >= end {
                return false;
            }
            self.head = o.range.start;
            self.tail.clear();
        }
        let hop = (o.mix.wav.rate() / 50).max(1) as usize;
        self.marks.push((self.buf.len(), self.head, f64::from(o.speed)));
        if (o.speed - 1.0).abs() < 1e-3 {
            let n = hop.min((end - self.head) as usize);
            let mut x = stereo(&o.mix, self.head, n, &mut self.scratch);
            blend(&self.tail, &mut x);
            self.tail.clear();
            self.buf.extend(x);
            self.head += n as u64;
            return true;
        }
        // Speech repeats itself every few milliseconds. Jump to where it best continues what was
        // just heard, and blend over.
        let reach = hop / 2;
        let from = self.head.saturating_sub(reach as u64);
        let x = stereo(&o.mix, from, 2 * hop + 2 * reach, &mut self.scratch);
        let best = if self.tail.is_empty() {
            (self.head - from) as usize
        } else {
            let score = |d: usize| {
                let (mut dot, mut own) = (0.0, 1e-6);
                for (a, b) in self.tail.iter().zip(&x[d..]).step_by(4) {
                    let (a, b) = (a[0] + a[1], b[0] + b[1]);
                    dot += a * b;
                    own += b * b;
                }
                dot / own.sqrt()
            };
            (0..2 * reach).step_by(2).map(|d| (d, score(d))).max_by(|a, b| a.1.total_cmp(&b.1)).map_or(0, |b| b.0)
        };
        let mut block = x[best..best + hop].to_vec();
        blend(&self.tail, &mut block);
        self.buf.extend(block);
        self.tail = x[best + hop..best + 2 * hop].to_vec();
        self.head += (hop as f64 * f64::from(o.speed)) as u64;
        true
    }

    fn fill(&mut self, s: &Shared, rate: u32, out: &mut [f32]) {
        out.fill(0.0);
        if !s.playing.load(Relaxed) {
            return;
        }
        let o = s.orders.lock().unwrap_or_else(|e| e.into_inner());
        if self.turn != Some(o.turn) {
            *self = Engine { turn: Some(o.turn), head: o.seek, scratch: std::mem::take(&mut self.scratch), ..Engine::default() };
        }
        let step = f64::from(o.mix.wav.rate()) / f64::from(rate);
        for out in out.as_chunks_mut::<2>().0 {
            while self.into + 3.0 > self.buf.len() as f64 && self.more(&o) {}
            let i = self.into as usize;
            if i >= self.buf.len() {
                s.playing.store(false, Relaxed);
                break;
            }
            let f = (self.into - i as f64) as f32;
            let get = |k: usize| self.buf[k.min(self.buf.len() - 1)];
            let (a, b, c, d) = (get(i.saturating_sub(1)), get(i), get(i + 1), get(i + 2));
            for k in 0..2 {
                // Catmull-Rom: smooth enough between two sound card rates.
                out[k] = b[k]
                    + 0.5 * f * (c[k] - a[k] + f * (2.0 * a[k] - 5.0 * b[k] + 4.0 * c[k] - d[k] + f * (3.0 * (b[k] - c[k]) + d[k] - a[k])));
            }
            self.into += step;
        }
        let i = self.into as usize;
        let mark = self.marks.partition_point(|m| m.0 <= i).saturating_sub(1);
        if let Some(&(first, at, speed)) = self.marks.get(mark) {
            let end = o.range.end.min(o.mix.timeline.len());
            s.at.store((at + ((self.into - first as f64) * speed) as u64).min(end), Relaxed);
            // Drop what was heard, but a frame.
            let gone = first.min(i.saturating_sub(1));
            self.buf.drain(..gone);
            self.into -= gone as f64;
            self.marks.drain(..mark);
            self.marks.iter_mut().for_each(|m| m.0 = m.0.saturating_sub(gone));
        }
    }
}

fn blend(tail: &[[f32; 2]], x: &mut [[f32; 2]]) {
    let n = tail.len().min(x.len());
    for (i, (t, x)) in tail.iter().zip(x.iter_mut()).enumerate() {
        let w = i as f32 / n as f32;
        for k in 0..2 {
            x[k] = t[k] * (1.0 - w) + x[k] * w;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Wav, write_wav};
    use ct_core::{Clip, Timeline};

    fn shared(speed: f32, range: Range<u64>, again: bool) -> Shared {
        let p = std::env::temp_dir().join(format!("ct-play-{}-{speed}-{}-{again}.wav", std::process::id(), range.end));
        let tone: Vec<f32> = (0..48_000).map(|i| 0.5 * (i as f32 * std::f32::consts::TAU * 200.0 / 48_000.0).sin()).collect();
        write_wav(&p, &tone, 48_000).unwrap();
        let mix = Mix { wav: Arc::new(Wav::open(&p).unwrap()), timeline: Arc::new(Timeline::new(vec![Clip::new(0, 48_000)])), tracks: false };
        let seek = range.start;
        Shared {
            orders: Mutex::new(Orders { mix, speed, range, again, turn: 1, seek }),
            at: AtomicU64::new(0),
            playing: AtomicBool::new(true),
            broken: AtomicBool::new(false),
        }
    }

    /// Plays until it stops or `most` seconds passed. Returns the left channel at 44.1 kHz.
    fn run(s: &Shared, most: f64) -> Vec<f32> {
        let (mut e, mut all, mut buf) = (Engine::default(), vec![], vec![0.0; 882]);
        while s.playing.load(Relaxed) && (all.len() as f64) < most * 44_100.0 {
            let before = s.at.load(Relaxed);
            e.fill(s, 44_100, &mut buf);
            assert!(s.at.load(Relaxed) >= before || s.orders.lock().unwrap().again);
            all.extend(buf.iter().step_by(2));
        }
        all
    }

    #[test]
    fn keeps_the_pitch_at_every_speed() {
        for speed in [1.0, 1.5, 2.0, 0.5] {
            let s = shared(speed, 0..48_000, false);
            let got = run(&s, 9.0);
            let seconds = got.len() as f32 / 44_100.0;
            assert!((seconds - 1.0 / speed).abs() < 0.06, "{seconds} s at {speed}");
            assert!(s.at.load(Relaxed) > 47_000);
            let body = &got[2000..got.len() - 4000];
            let crossings = body.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f32;
            let hz = crossings / (body.len() as f32 / 44_100.0);
            assert!((hz - 200.0).abs() < 6.0, "{hz} Hz at {speed}");
            assert!(body.windows(2).all(|w| (w[0] - w[1]).abs() < 0.03), "a click at {speed}");
        }
    }

    #[test]
    fn loops_a_range_and_stops_at_its_end() {
        let s = shared(1.0, 4_800..9_600, true);
        run(&s, 2.0);
        assert!(s.playing.load(Relaxed) && (4_800..=9_600).contains(&s.at.load(Relaxed)));
        let s = shared(1.0, 4_800..9_600, false);
        let n = run(&s, 2.0).len();
        assert!(!s.playing.load(Relaxed) && n < 6_000);
    }
}
