//! Which part of the audio is on screen. Pure arithmetic, so zooming and scrolling can be tested.

/// Pixels from one bar to the next.
pub const STEP: f64 = 4.0;
/// Closest zoom: this many pixels for one frame.
const MAX_PX_PER_FRAME: f64 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// First frame on screen.
    pub start: f64,
    /// Frames in one pixel.
    pub fpp: f64,
    pub width: f64,
    pub frames: f64,
}

impl View {
    pub fn fit(frames: usize, width: f64) -> View {
        let frames = frames.max(1) as f64;
        View { start: 0.0, fpp: (frames / width.max(1.0)).max(1.0 / MAX_PX_PER_FRAME), width, frames }
    }

    pub fn is_fit(&self) -> bool {
        self.fpp >= self.widest() * 0.999
    }

    fn widest(&self) -> f64 {
        (self.frames / self.width.max(1.0)).max(1.0 / MAX_PX_PER_FRAME)
    }

    fn clamp(&mut self) {
        self.fpp = self.fpp.clamp(1.0 / MAX_PX_PER_FRAME, self.widest());
        self.start = self.start.clamp(0.0, (self.frames - self.width * self.fpp).max(0.0));
    }

    /// The window changed size. A whole-file view stays a whole-file view.
    pub fn resize(&mut self, width: f64) {
        let fit = self.is_fit();
        self.width = width.max(1.0);
        if fit {
            self.fpp = self.widest();
        }
        self.clamp();
    }

    /// The audio got longer or shorter. A whole-file view stays one.
    pub fn set_frames(&mut self, frames: u64) {
        let fit = self.is_fit();
        self.frames = frames.max(1) as f64;
        if fit {
            self.fpp = self.widest();
        }
        self.clamp();
    }

    pub fn frame_at(&self, x: f64) -> f64 {
        (self.start + x * self.fpp).clamp(0.0, self.frames)
    }

    pub fn x_of(&self, frame: f64) -> f64 {
        (frame - self.start) / self.fpp
    }

    /// Zooms by `factor` (above 1 goes closer) and keeps the frame under `x` where it is.
    pub fn zoom(&mut self, x: f64, factor: f64) {
        let anchor = self.start + x * self.fpp;
        self.fpp /= factor;
        self.fpp = self.fpp.clamp(1.0 / MAX_PX_PER_FRAME, self.widest());
        self.start = anchor - x * self.fpp;
        self.clamp();
    }

    pub fn pan(&mut self, px: f64) {
        self.start += px * self.fpp;
        self.clamp();
    }

    pub fn center(&mut self, frame: f64) {
        self.start = frame - self.width * self.fpp / 2.0;
        self.clamp();
    }

    /// Seconds between time labels at least `min_px` apart.
    pub fn tick(&self, rate: f64, min_px: f64) -> f64 {
        const STEPS: [f64; 20] = [
            0.001, 0.002, 0.005, 0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0,
            60.0, 120.0, 300.0, 600.0, 1800.0,
        ];
        let least = min_px * self.fpp / rate;
        STEPS.into_iter().find(|s| *s >= least).unwrap_or(3600.0 * (least / 3600.0).ceil())
    }
}

/// `1:02:03`, `2:03.4` or `0:03.456`, as precise as `step` needs.
pub fn clock(seconds: f64, step: f64) -> String {
    let digits = if step >= 1.0 { 0 } else if step >= 0.1 { 1 } else if step >= 0.01 { 2 } else { 3 };
    let scale = 10f64.powi(digits);
    let units = (seconds * scale).round() as u64;
    let (whole, part) = (units / scale as u64, units % scale as u64);
    let (h, m, s) = (whole / 3600, whole / 60 % 60, whole % 60);
    let mut out = if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") };
    if digits > 0 {
        out += &format!(".{part:0width$}", width = digits as usize);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_keeps_the_frame_under_the_pointer() {
        let mut v = View::fit(172_800_000, 1000.0);
        for _ in 0..40 {
            let before = v.frame_at(400.0);
            v.zoom(400.0, 1.3);
            assert!((v.frame_at(400.0) - before).abs() < 1e-3 * before);
        }
        assert!(v.fpp < 10.0);
    }

    #[test]
    fn stays_inside_the_file() {
        let mut v = View::fit(48_000, 800.0);
        v.zoom(0.0, 1e9);
        assert_eq!(v.fpp, 1.0 / 16.0);
        v.pan(1e12);
        assert!((v.frame_at(800.0) - 48_000.0).abs() < 1e-6);
        v.pan(-1e12);
        assert_eq!(v.start, 0.0);
        v.zoom(400.0, 1e-9);
        assert!(v.is_fit());
    }

    #[test]
    fn resize_keeps_the_whole_file_in_view() {
        let mut v = View::fit(48_000, 800.0);
        v.resize(1600.0);
        assert_eq!((v.is_fit(), v.fpp), (true, 30.0));
        v.zoom(0.0, 4.0);
        let close = v.fpp;
        v.resize(1000.0);
        assert_eq!(v.fpp, close);
    }

    #[test]
    fn clock_shows_what_the_step_needs() {
        assert_eq!(clock(3723.0, 60.0), "1:02:03");
        assert_eq!(clock(59.96, 0.1), "1:00.0");
        assert_eq!(clock(3.4561, 0.001), "0:03.456");
    }
}
