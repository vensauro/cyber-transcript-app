//! `--bench <report>`: plays a fixed zoom and scroll over the open file and writes how long the
//! frames took. Phase 0 passes when a one-hour file holds the screen's refresh rate.

use crate::view::View;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const SECONDS: f64 = 12.0;

pub struct Bench {
    report: PathBuf,
    began: Option<Instant>,
    last: Instant,
    frames: Vec<f64>,
    paints: Vec<f64>,
    pub loaded: Duration,
}

impl Bench {
    pub fn new(report: PathBuf) -> Bench {
        Bench { report, began: None, last: Instant::now(), frames: vec![], paints: vec![], loaded: Duration::ZERO }
    }

    pub fn painted(&mut self, took: Duration) {
        if self.began.is_some() {
            self.paints.push(took.as_secs_f64() * 1e3);
        }
    }

    /// Moves the view for the next frame. True when the run is over and the report written.
    pub fn step(&mut self, v: &mut View) -> bool {
        let now = Instant::now();
        let began = *self.began.get_or_insert(now);
        let t = (now - began).as_secs_f64();
        if t > 0.5 {
            self.frames.push((now - self.last).as_secs_f64() * 1e3); // skip the first frames
        }
        self.last = now;
        let phase = t % 6.0;
        if phase < 2.0 {
            v.zoom(v.width * 0.4, 1.09);
        } else if phase < 4.0 {
            v.pan(28.0);
        } else {
            v.zoom(v.width * 0.6, 1.0 / 1.09);
        }
        if t < SECONDS {
            return false;
        }
        let line = |name: &str, x: &mut Vec<f64>| {
            x.sort_by(f64::total_cmp);
            let at = |q: f64| x[((x.len() - 1) as f64 * q) as usize];
            format!("{name}: n={} p50={:.2} p95={:.2} p99={:.2} max={:.2} ms\n", x.len(), at(0.5), at(0.95), at(0.99), at(1.0))
        };
        let slow = self.frames.iter().filter(|f| **f > 25.0).count();
        let mean = self.frames.iter().sum::<f64>() / self.frames.len() as f64;
        let text = format!(
            "width {:.0} px, open and build peaks {:.0} ms\nmean {:.1} fps, {slow} frames over 25 ms\n{}{}",
            v.width,
            self.loaded.as_secs_f64() * 1e3,
            1e3 / mean,
            line("frame interval", &mut self.frames),
            line("waveform paint", &mut self.paints)
        );
        if let Err(e) = std::fs::write(&self.report, text) {
            eprintln!("{e}");
        }
        true
    }
}
