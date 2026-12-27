//! Draws the waveform, the overview strip and the time ruler.

use crate::recording::speaker;
use crate::theme::{Palette, alpha};
use crate::view::{STEP, View, clock};
use ct_audio::{Mix, Peaks};
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

/// The edited result, ready to draw. Cheap to clone.
#[derive(Clone)]
pub struct Audio {
    pub mix: Mix,
    pub peaks: Arc<Peaks>,
}

/// What lies over the waveform. Positions are frames.
#[derive(Clone)]
pub struct Marks {
    pub selection: Option<(f64, f64)>,
    pub cursor: f64,
    /// The pointer, in pixels.
    pub hover: Option<f64>,
    /// Who speaks from where to where, in order.
    pub turns: Rc<Vec<(u64, u64, u8)>>,
}

/// Where an element was last drawn, for turning a pointer position into a frame.
pub type Place = Rc<Cell<Bounds<Pixels>>>;

fn rect(b: &Bounds<Pixels>, x: f64, y: f64, w: f64, h: f64) -> Bounds<Pixels> {
    Bounds::new(
        point(b.origin.x + px(x as f32), b.origin.y + px(y as f32)),
        size(px(w as f32), px(h as f32)),
    )
}

/// One rounded bar per [`STEP`] pixels. Bars sit on a grid of the file, not of the screen, so
/// they keep their shape while the view scrolls.
fn bars(
    audio: &Audio,
    view: &View,
    b: Bounds<Pixels>,
    window: &mut Window,
    color: impl Fn(f64) -> Rgba,
) {
    let height = f64::from(f32::from(b.size.height));
    let (mid, half) = (height / 2.0, height / 2.0 - 2.0);
    let per_bar = view.fpp * STEP;
    let first = (view.start / per_bar).floor() as i64;
    let count = (view.width / STEP).ceil() as i64 + 1;
    for i in first..first + count {
        let (from, to) = (i as f64 * per_bar, (i + 1) as f64 * per_bar);
        if from >= view.frames {
            break;
        }
        let p = audio.mix.peak(&audio.peaks, from as u64..(to as u64).max(from as u64 + 1));
        let (x, c) = (view.x_of(from), color((from + to) / 2.0));
        let mut bar = |up: f64, down: f64, c: Rgba| {
            let h = ((up + down) * half).max(2.0);
            let y = mid + (down - up) * half / 2.0 - h / 2.0;
            window.paint_quad(fill(rect(&b, x, y, STEP - 1.0, h), c).corner_radii(px(1.5)));
        };
        // The peak faded, and the loudness solid in front of it. Loudness is drawn on a curve,
        // as the ear hears it, or quiet speech would be a flat line.
        let (up, down) = (f64::from(p.max.clamp(0.0, 1.0)), f64::from((-p.min).clamp(0.0, 1.0)));
        let loud = f64::from(p.rms()).powf(0.6);
        bar(up, down, alpha(c, c.a * 0.3));
        bar(loud.min(up), loud.min(down), c);
    }
}

/// Every sample as a stem and a dot, once they are far enough apart to see.
fn samples(audio: &Audio, view: &View, b: Bounds<Pixels>, window: &mut Window, color: impl Fn(f64) -> Rgba) {
    let height = f64::from(f32::from(b.size.height));
    let (mid, half) = (height / 2.0, height / 2.0 - 4.0);
    let last = view.frame_at(view.width).ceil() as u64;
    for frame in view.start as u64..last.min(audio.mix.timeline.len()) {
        let x = view.x_of(frame as f64);
        let y = mid - f64::from(audio.mix.mono(frame).clamp(-1.0, 1.0)) * half;
        let c = color(frame as f64);
        window.paint_quad(fill(rect(&b, x, y.min(mid), 1.0, (y - mid).abs().max(1.0)), alpha(c, 0.4)));
        window.paint_quad(fill(rect(&b, x - 1.5, y - 2.0, 4.0, 4.0), c).corner_radii(px(2.0)));
    }
}

pub fn waveform(
    audio: Audio,
    view: View,
    Marks { selection, cursor, hover, turns }: Marks,
    p: Palette,
    place: Place,
    painted: impl Fn(std::time::Duration) + 'static,
) -> impl IntoElement {
    canvas(
        move |b, _, _| place.set(b),
        move |b, (), window, _| {
            let began = std::time::Instant::now();
            let height = f64::from(f32::from(b.size.height));
            window.with_content_mask(Some(ContentMask { bounds: b }), |window| {
                window.paint_quad(fill(rect(&b, 0.0, height / 2.0, view.width, 1.0), p.separator));
                if let Some((from, to)) = selection {
                    let (x0, x1) = (view.x_of(from).max(-2.0), view.x_of(to).min(view.width + 2.0));
                    if x1 > x0 {
                        window.paint_quad(fill(rect(&b, x0, 0.0, x1 - x0, height), alpha(p.accent, 0.14)));
                        for x in [x0, x1 - 1.0] {
                            window.paint_quad(fill(rect(&b, x, 0.0, 1.0, height), p.accent));
                        }
                    }
                }
                let color = |f: f64| match selection {
                    Some((from, to)) if f >= from && f < to => p.accent,
                    _ => p.wave,
                };
                if view.fpp < 0.25 {
                    samples(&audio, &view, b, window, color);
                } else {
                    bars(&audio, &view, b, window, color);
                }
                // Who speaks, as a line in their color at the bottom.
                let end = view.frame_at(view.width) as u64;
                for (from, to, who) in turns.iter().filter(|t| t.1 as f64 >= view.start && t.0 <= end) {
                    let (x0, x1) = (view.x_of(*from as f64).max(-2.0), view.x_of(*to as f64).min(view.width + 2.0));
                    window.paint_quad(fill(rect(&b, x0, height - 3.0, (x1 - x0).max(1.0), 3.0), speaker(*who, p)));
                }
                // Where one clip ends and the next begins.
                let t = &audio.mix.timeline;
                let first = t.clip_at(view.start as u64).unwrap_or(0) + 1;
                let mut last = f64::MIN;
                for i in first..t.clips().len() {
                    let x = view.x_of(t.start(i) as f64);
                    if x > view.width {
                        break;
                    }
                    if x - last >= 6.0 {
                        window.paint_quad(fill(rect(&b, x, 0.0, 1.0, height), alpha(p.label, 0.3)));
                        last = x;
                    }
                }
                window.paint_quad(fill(rect(&b, view.x_of(cursor) - 0.5, 0.0, 2.0, height), p.label));
                if let Some(x) = hover {
                    window.paint_quad(fill(rect(&b, x, 0.0, 1.0, height), alpha(p.label, 0.45)));
                }
            });
            painted(began.elapsed());
        },
    )
    .size_full()
}

/// The whole file in a thin strip, with the visible part marked.
pub fn overview(audio: Audio, view: View, cursor: f64, p: Palette, place: Place) -> impl IntoElement {
    canvas(
        move |b, _, _| place.set(b),
        move |b, (), window, _| {
            let width = f64::from(f32::from(b.size.width));
            let height = f64::from(f32::from(b.size.height));
            let whole = View::fit(audio.mix.timeline.len() as usize, width);
            window.with_content_mask(Some(ContentMask { bounds: b }), |window| {
                let shown = (view.start, view.start + view.width * view.fpp);
                bars(&audio, &whole, b, window, |f| {
                    alpha(p.wave, if f >= shown.0 && f <= shown.1 { 0.9 } else { 0.35 })
                });
                window.paint_quad(fill(rect(&b, whole.x_of(cursor), 0.0, 1.0, height), p.label));
                if !view.is_fit() {
                    let x = whole.x_of(shown.0);
                    let w = (whole.x_of(shown.1) - x).max(4.0);
                    window.paint_quad(
                        fill(rect(&b, x.min(width - w), 0.0, w, height), alpha(p.label, 0.08))
                            .corner_radii(px(4.0))
                            .border_widths(px(1.0))
                            .border_color(alpha(p.label, 0.35)),
                    );
                }
            });
        },
    )
    .size_full()
}

pub fn ruler(view: &View, rate: u32, p: Palette) -> Div {
    let rate = f64::from(rate);
    let step = view.tick(rate, 84.0);
    let first = (view.start / rate / step).ceil() as i64;
    let last = (view.frame_at(view.width) / rate / step).floor() as i64;
    div().relative().h(px(20.0)).w_full().overflow_hidden().text_size(px(11.0)).text_color(p.secondary).children(
        (first..=last).map(|i| {
            let t = i as f64 * step;
            div()
                .absolute()
                .left(px(view.x_of(t * rate) as f32))
                .top_0()
                .h_full()
                .pl(px(4.0))
                .border_l_1()
                .border_color(p.separator)
                .child(clock(t, step))
        }),
    )
}
