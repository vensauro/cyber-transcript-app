//! Records a meeting: the microphone and the computer's sound, with the text while people speak.

use crate::job;
use crate::theme::{Palette, alpha, is_dark};
use crate::ui::{button, card, icon};
use crate::view::clock;
use ct_audio::{RECORD_RATE, Recorder, Source};
use ct_core::words::{name, paragraphs, place, text, weave, without_echo};
use ct_core::{Clip, Library, Project, Timeline, Word, library};
use ct_speech::live::{Live, Said};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_pilot::Tag;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum From {
    #[default]
    Both,
    Microphone,
    Computer,
}

impl From {
    fn sources(self) -> &'static [Source] {
        match self {
            From::Both => &[Source::Microphone, Source::Computer],
            From::Microphone => &[Source::Microphone],
            From::Computer => &[Source::Computer],
        }
    }
}

pub enum RecordEvent {
    /// The button was pressed. The window answers with [`RecordView::start`].
    Start,
    From(From),
    Notice(SharedString),
    /// A recording is complete, in this folder.
    Done(PathBuf, SharedString),
}

struct Rec {
    dir: PathBuf,
    recorder: Recorder,
    live: Live,
    /// Tells other running copies of the app that this folder is in use.
    lock: File,
    /// Ends when the last words are in.
    words: Task<()>,
    loudest: [f32; 2],
    levels: [f32; 2],
}

/// The text so far.
#[derive(Default)]
struct Text {
    lang: String,
    tracks: [Vec<Word>; 2],
    open: [String; 2],
}

pub struct RecordView {
    library: Arc<Library>,
    pub from: From,
    /// Files that play the part of the devices, for tests.
    pretend: Vec<PathBuf>,
    rec: Option<Rec>,
    name: SharedString,
    /// Between a click and what it does, with what to say meanwhile.
    busy: Option<&'static str>,
    text: Text,
    lines: Rc<Vec<(u8, u64, SharedString, bool)>>,
    list: ListState,
    /// The discard button waits for a second click.
    sure: bool,
    devices: Vec<(Source, SharedString)>,
}

impl EventEmitter<RecordEvent> for RecordView {}

fn frames(seconds: f32) -> u64 {
    (f64::from(seconds) * f64::from(RECORD_RATE)) as u64
}

impl RecordView {
    pub fn new(library: Arc<Library>, from: From, pretend: Vec<PathBuf>, cx: &mut Context<Self>) -> RecordView {
        let list = ListState::new(0, ListAlignment::Top, px(300.0));
        list.set_follow_mode(FollowMode::Tail);
        let mut v = RecordView {
            library,
            from,
            pretend,
            rec: None,
            name: "".into(),
            busy: None,
            text: Text::default(),
            lines: Rc::default(),
            list,
            sure: false,
            devices: vec![],
        };
        v.look(cx);
        v
    }

    /// Finds the names of the devices.
    pub fn look(&mut self, cx: &mut Context<Self>) {
        let work = cx.background_executor().spawn(async {
            [Source::Microphone, Source::Computer].map(|s| (s, ct_audio::device_name(s).map_or("None found".into(), SharedString::from)))
        });
        cx.spawn(async move |this, cx| {
            let found = work.await;
            this.update(cx, |this, cx| {
                this.devices = found.to_vec();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The seconds recorded, while a recording goes on.
    pub fn seconds(&self) -> Option<f64> {
        self.rec.as_ref().map(|r| r.recorder.seconds())
    }

    fn notice(&self, s: impl Into<SharedString>, cx: &mut Context<Self>) {
        cx.emit(RecordEvent::Notice(s.into()));
    }

    // Recording.

    pub fn start(&mut self, lang: &str, names: &str, cx: &mut Context<Self>) {
        if self.rec.is_some() || self.busy.is_some() {
            return;
        }
        self.busy = Some("Starting…");
        self.sure = false;
        self.text = Text { lang: lang.into(), ..Default::default() };
        self.lay_text();
        let tracks = self.from.sources().len();
        self.name = chrono::Local::now().format(if tracks == 2 { "Meeting %Y-%m-%d %H.%M" } else { "Recording %Y-%m-%d %H.%M" }).to_string().into();

        let (tell, said) = async_channel::unbounded();
        let (lang, names) = (lang.to_owned(), names.to_owned());
        let (library, from, pretend, name) = (self.library.clone(), self.from, self.pretend.clone(), self.name.to_string());
        let work = cx.background_executor().spawn(async move {
            let dir = library.folder().map_err(|e| e.to_string())?;
            let made: Result<_, String> = (|| {
                let lock = File::create(dir.join("lock")).map_err(|e| e.to_string())?;
                lock.lock().map_err(|e| e.to_string())?;
                let p = Project {
                    version: 1,
                    name,
                    audio: "audio.wav".into(),
                    origin: dir.join("audio.wav"),
                    created: library::now(),
                    rate: RECORD_RATE,
                    tracks: tracks == 2,
                    unfinished: true,
                    ..Default::default()
                };
                Library::save(&dir, &p).map_err(|e| e.to_string())?;
                let live = Live::start(tracks, &lang, &job::split_names(&names), move |s| {
                    let _ = tell.send_blocking(s);
                });
                let input = live.input();
                let mut flows: Vec<_> = (0..tracks).map(|_| ct_audio::Flow::new(RECORD_RATE, ct_speech::RATE)).collect();
                // The computer's sound comes second, and cleans the microphone's.
                let (mut echo, mut near) = (ct_audio::Echo::default(), vec![]);
                let heard = move |i: usize, x: &[f32]| {
                    let mut x = flows[i].push(x);
                    if tracks == 2 {
                        if i == 0 {
                            near = x;
                            return;
                        }
                        echo.clean(&mut near, &x);
                        let _ = input.send((0, std::mem::take(&mut near)));
                    }
                    let _ = input.send((i, std::mem::take(&mut x)));
                };
                let path = dir.join("audio.wav");
                let recorder = if pretend.is_empty() {
                    Recorder::start(&path, from.sources(), heard)?
                } else {
                    let tapes = pretend.iter().take(tracks).map(|p| ct_audio::pretend(p)).collect::<Result<_, _>>()?;
                    Recorder::with(&path, tapes, heard)?
                };
                Ok((recorder, live, lock))
            })();
            match made {
                Ok((recorder, live, lock)) => Ok((dir, recorder, live, lock)),
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&dir); // made just now, and empty
                    Err(e)
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let made = work.await;
            this.update(cx, |this, cx| {
                this.busy = None;
                match made {
                    Ok((dir, recorder, live, lock)) => {
                        let words = cx.spawn(async move |this, cx| {
                            while let Ok(s) = said.recv().await {
                                if this.update(cx, |this: &mut Self, cx| this.said(s, cx)).is_err() {
                                    return;
                                }
                            }
                        });
                        this.rec = Some(Rec { dir, recorder, live, lock, words, loudest: [0.0; 2], levels: [0.0; 2] });
                        this.watch(cx);
                    }
                    Err(e) => this.notice(format!("Could not record: {e}"), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Keeps the meters and the clock moving, and sees when the recording ended by itself.
    fn watch(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(66)).await;
                let on = this.update(cx, |this, cx| {
                    let Some(r) = &mut this.rec else { return false };
                    for i in 0..this.from.sources().len() {
                        let now = r.recorder.level(i);
                        r.levels[i] = now.max(r.levels[i] * 0.8);
                        r.loudest[i] = r.loudest[i].max(now);
                    }
                    if let Some(e) = r.recorder.trouble() {
                        this.notice(format!("Recording stopped: {e}. What was recorded is kept."), cx);
                        this.stop(true, cx);
                        return false;
                    }
                    cx.notify();
                    true
                });
                if !on.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    fn said(&mut self, s: Said, cx: &mut Context<Self>) {
        match s {
            Said::Language(l) => self.text.lang = l,
            Said::Words(i, new) => {
                let new = new.into_iter().map(|w| Word { text: w.text, start: frames(w.start), end: frames(w.end), join: w.join, who: 0 });
                self.text.tracks[i].extend(new);
                self.lay_text();
            }
            Said::Open(i, s) => {
                self.text.open[i] = s;
                self.lay_text();
            }
            Said::Skipped => self.notice("The computer is busy, so the live text skips a part. The recording is complete, and so will be its transcript.", cx),
            Said::Failed(e) => self.notice(format!("No live text: {e}. The recording goes on."), cx),
        }
        cx.notify();
    }

    fn words(&self) -> Vec<Word> {
        let t = &self.text.tracks;
        if self.from != From::Both {
            return t[0].clone();
        }
        let say = |who| move |mut w: Word| {
            w.who = who;
            w
        };
        let near = without_echo(&t[0], &t[1], RECORD_RATE);
        let near: Vec<Word> = near.into_iter().map(say(1)).collect();
        let far: Vec<Word> = t[1].iter().cloned().map(say(2)).collect();
        weave(&near, &far, RECORD_RATE)
    }

    fn lay_text(&mut self) {
        let words = self.words();
        let end = words.iter().map(|w| w.end).max().unwrap_or(0);
        let whole = Timeline::new(vec![Clip::new(0, end + 1)]);
        let placed = place(&whole, &words);
        let mut lines: Vec<(u8, u64, SharedString, bool)> = paragraphs(&placed, &words, RECORD_RATE)
            .into_iter()
            .map(|r| (words[placed[r.start].word].who, placed[r.start].start, text(&placed[r], &words).into(), true))
            .collect();
        let both = self.from == From::Both;
        for (i, open) in self.text.open.iter().enumerate() {
            // The microphone hears the computer without headphones: do not show that twice.
            let echo = both && i == 0 && {
                let far = library::fold(&format!("{} {}", lines.iter().rev().take(4).filter(|l| l.0 == 2).map(|l| l.2.as_ref()).collect::<Vec<_>>().join(" "), self.text.open[1]));
                let far: Vec<&str> = far.split_whitespace().collect();
                let own = library::fold(open);
                let own: Vec<&str> = own.split_whitespace().collect();
                own.len() >= 3 && own.iter().filter(|w| far.contains(w)).count() * 10 >= own.len() * 6
            };
            if !open.is_empty() && !echo {
                lines.push((if both { i as u8 + 1 } else { 0 }, u64::MAX, open.clone().into(), false));
            }
        }
        // Only what changed is laid out again, so reading further up is not disturbed.
        let same = self.lines.iter().zip(&lines).take_while(|(a, b)| a == b).count();
        self.list.splice(same..self.lines.len(), lines.len() - same);
        self.lines = Rc::new(lines);
    }

    /// Ends the recording, and keeps it or deletes it.
    fn stop(&mut self, keep: bool, cx: &mut Context<Self>) {
        let Some(Rec { dir, recorder, live, lock, words, .. }) = self.rec.take() else { return };
        self.sure = false;
        self.busy = Some("Finishing…");
        let work = cx.background_executor().spawn(async move {
            let frames = recorder.stop();
            live.finish();
            frames
        });
        cx.spawn(async move |this, cx| {
            let frames = work.await;
            words.await;
            this.update(cx, |this, cx| {
                this.busy = None;
                cx.notify();
                let kept = match (keep, frames) {
                    (true, Ok(0)) => Err("Nothing was recorded.".to_string()),
                    (true, Ok(n)) => this.keep(&dir, n).map(|()| true).map_err(|e| format!("Could not save the recording: {e}. It is in {}", dir.display())),
                    // The sound is on the disk. The next start of the app picks it up.
                    (true, Err(e)) => Err(format!("The recording did not end well: {e}. It is in {}", dir.display())),
                    (false, _) => Ok(false),
                };
                drop(lock);
                let _ = std::fs::remove_file(dir.join("lock"));
                match kept {
                    Ok(true) => cx.emit(RecordEvent::Done(dir, this.name.clone())),
                    Ok(false) => {
                        if let Err(e) = this.library.delete(&dir) {
                            this.notice(format!("Could not delete the recording: {e}"), cx);
                        }
                    }
                    Err(e) => this.notice(e, cx),
                }
                this.text = Text::default();
                this.lay_text();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Writes the project with the live text. The careful transcript replaces that later.
    fn keep(&self, dir: &std::path::Path, n: u64) -> std::io::Result<()> {
        let mut p = Library::load(dir)?;
        p.frames = n;
        p.clips = vec![Clip::new(0, n)];
        p.words = self.words();
        p.words.iter_mut().for_each(|w| (w.start, w.end) = (w.start.min(n), w.end.min(n)));
        if self.from == From::Both {
            p.people = vec!["Me".into(), "Others".into()];
        }
        p.lang.clone_from(&self.text.lang);
        Library::save(dir, &p)
    }

    /// Ends and saves the recording at once, because the window closes.
    pub fn close(&mut self) {
        if let Some(r) = self.rec.take() {
            if let Err(e) = r.recorder.stop().and_then(|n| self.keep(&r.dir, n)) {
                eprintln!("{e}");
            }
            drop(r.lock);
            let _ = std::fs::remove_file(r.dir.join("lock"));
        }
    }

    // Drawing.

    fn meter(&self, i: usize, p: Palette) -> Div {
        let level = self.rec.as_ref().map_or(0.0, |r| r.levels[i]);
        // -60 dB to 0 dB.
        let part = (1.0 + level.max(1e-6).log10() / 3.0).clamp(0.0, 1.0);
        let color = if level > 0.98 { p.error } else { p.accent };
        div().w(px(180.0)).h(px(4.0)).rounded(px(2.0)).bg(p.control).child(div().h_full().w(relative(part)).rounded(px(2.0)).bg(color))
    }

    fn sources(&self, p: Palette) -> Vec<Div> {
        let rows = self.from.sources().iter().enumerate().map(|(i, s)| {
            let (path, label) = match s {
                Source::Microphone => ("icons/mic.svg", "Microphone"),
                Source::Computer => ("icons/volume-2.svg", "Computer sound"),
            };
            let device = self.devices.iter().find(|d| d.0 == *s).map(|d| d.1.clone()).unwrap_or_default();
            let gone = self.rec.as_ref().is_some_and(|r| r.recorder.is_missing(i));
            let still = self.rec.as_ref().is_some_and(|r| *s == Source::Microphone && r.loudest[i] < 1e-4 && r.recorder.seconds() > 6.0);
            let (note, bad) = match (gone, still) {
                (true, _) => ("Device gone. Waiting for another one.".into(), true),
                (_, true) => (SharedString::from("Only silence so far. Is it muted?"), true),
                _ => (device, false),
            };
            div()
                .h(px(34.0))
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(icon(path, 14.0, p.secondary))
                .child(div().w(px(110.0)).flex_none().child(label))
                .child(self.meter(i, p))
                .child(div().min_w_0().truncate().text_size(px(11.0)).text_color(if bad { p.error } else { p.secondary }).child(note))
        });
        rows.collect()
    }

    fn controls(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let choice = [(From::Both, "Meeting"), (From::Microphone, "Microphone"), (From::Computer, "Computer sound")].map(|(from, label)| {
            let on = self.from == from;
            div()
                .id(label)
                .h(px(22.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .rounded(px(4.0))
                .when(on, |s| s.bg(p.accent).text_color(p.on_accent))
                .child(label)
                .tag("source", label, label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.from = from;
                    cx.emit(RecordEvent::From(from));
                    cx.notify();
                }))
        });
        let line = div().flex().items_center().gap(px(12.0));
        match (&self.rec, self.busy) {
            (_, Some(what)) => line.child(div().h(px(28.0)).flex().items_center().text_color(p.secondary).child(what)),
            (Some(r), _) => line
                .child(div().size(px(9.0)).rounded_full().bg(p.error))
                .child(div().min_w(px(84.0)).text_size(px(20.0)).font_weight(FontWeight::SEMIBOLD).child(clock(r.recorder.seconds(), 1.0)))
                .child(div().flex_1())
                .child(
                    button("discard", if self.sure { "Delete this recording" } else { "Discard" }, p, false)
                        .when(self.sure, |s| s.bg(p.error).text_color(p.on_accent))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.sure {
                                this.stop(false, cx);
                            } else {
                                this.sure = true;
                                cx.notify();
                            }
                        })),
                )
                .child(button("stop", "Stop", p, true).on_click(cx.listener(|this, _, _, cx| this.stop(true, cx)))),
            _ => line
                .child(div().p(px(1.0)).flex().rounded(px(5.0)).bg(p.control).children(choice))
                .child(div().flex_1())
                .child(button("record", "Record", p, true).on_click(cx.listener(|_, _, _, cx| cx.emit(RecordEvent::Start)))),
        }
    }

    fn live_text(&self, p: Palette) -> Div {
        let hint = |text: &'static str, more: &'static str| {
            card(p)
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .text_color(p.secondary)
                .child(text)
                .child(div().text_size(px(11.0)).child(more))
        };
        if self.lines.is_empty() {
            return match (&self.rec, self.from) {
                (Some(_), _) => hint("Listening…", "Text appears a few seconds after someone speaks."),
                (_, From::Both) => hint("Records you and the others apart", "Works with any call app. Nothing leaves this computer. About 700 MB an hour."),
                (_, From::Microphone) => hint("Records what the microphone hears", "Nothing leaves this computer. About 350 MB an hour."),
                (_, From::Computer) => hint("Records everything the computer plays", "Nothing leaves this computer. About 350 MB an hour."),
            };
        }
        let lines = self.lines.clone();
        let people = ["Me".to_string(), "Others".into()];
        card(p)
            .flex_1()
            .min_h_0()
            .relative()
            .child(
                list(self.list.clone(), move |i, _, _| {
                    let Some((who, at, text, sure)) = lines.get(i) else { return div().into_any_element() };
                    let new = i == 0 || lines[i - 1].0 != *who;
                    let when = if *at == u64::MAX { "".into() } else { clock(*at as f64 / f64::from(RECORD_RATE), 1.0) };
                    div()
                        .w_full()
                        .px(px(16.0))
                        .pt(px(if i == 0 { 14.0 } else { 0.0 }))
                        .pb(px(10.0))
                        .flex()
                        .gap(px(12.0))
                        .child(div().w(px(52.0)).flex_none().pt(px(2.0)).text_size(px(11.0)).text_color(p.secondary).child(when))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(14.0))
                                .line_height(px(22.0))
                                .when_some(name(*who, &people).filter(|_| new), |s, n| {
                                    s.child(div().text_size(px(11.0)).line_height(px(16.0)).text_color(speaker(*who, p)).child(n))
                                })
                                .child(div().when(!sure, |s| s.text_color(alpha(p.label, 0.5))).child(text.clone())),
                        )
                        .into_any_element()
                })
                .size_full(),
            )
            .vertical_scrollbar(&self.list)
    }
}

/// A color for each speaker.
pub fn speaker(who: u8, p: Palette) -> Rgba {
    const COLORS: [u32; 7] = [0xE08A00FF, 0x2FA84FFF, 0xAF52DEFF, 0xFF2D55FF, 0x14A3A8FF, 0x8E7CFFFF, 0xA2845EFF];
    if who <= 1 { p.accent } else { rgba(COLORS[usize::from(who - 2) % COLORS.len()]) }
}

impl Render for RecordView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(is_dark(window.appearance()));
        div()
            .size_full()
            .px(px(20.0))
            .pb(px(20.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                card(p)
                    .flex_none()
                    .px(px(16.0))
                    .py(px(12.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(self.controls(p, cx))
                    .child(div().flex().flex_col().children(self.sources(p))),
            )
            .child(self.live_text(p))
    }
}
