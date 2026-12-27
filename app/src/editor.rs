//! The editor: the waveform and the transcript are two views of one selection. Cutting either cuts
//! both, and the recording itself never changes.

#[cfg(feature = "pilot")]
mod pilot;
mod review;

use crate::bench::Bench;
use crate::enhance::Want;
use crate::job::{self, Found, Sample, Sound};
use crate::recording::speaker;
use crate::theme::{Palette, alpha, is_dark};
use crate::ui::{button, card, icon, tool};
use crate::view::{View, clock};
use crate::waveform::{Audio, Marks, Place, overview, ruler, waveform};
use ct_audio::{Mix, Player};
use ct_core::words::{correct, inside, is_filler, name, paragraphs, place, span, text, whole};
use ct_core::{Clip, Enhanced, History, Library, Placed, Project, State, Timeline, Word};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_pilot::Tag;
use std::cell::RefCell;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

pub use review::Pane;
use review::Review;

#[derive(Clone, Copy)]
enum Drag {
    /// Selecting on the waveform, from this frame.
    Wave(f64),
    /// Selecting in the text, from this word.
    Text(usize),
    Overview,
}

/// A paragraph ready to show.
struct Para {
    words: Range<usize>,
    text: SharedString,
    /// Who speaks, and whether someone else did before.
    who: u8,
    turn: bool,
    /// Where each word starts in `text`.
    at: Vec<usize>,
}

pub enum EditorEvent {
    /// The user asks for a new transcript.
    Transcribe,
    /// Something worth a line at the bottom of the window.
    Notice(SharedString),
    /// The user asks who speaks in the words that are there.
    Speakers,
    /// The user wants a voice made from this.
    Voice(Sample),
    /// The user asks the AI for corrections or notes, or that it stops.
    Enhance(Want),
    Enough(Want),
    Saved,
}

pub struct Editor {
    pub dir: PathBuf,
    project: Project,
    history: History,
    audio: Audio,
    player: Player,
    view: View,
    cursor: u64,
    selection: Option<Range<u64>>,
    hover: Option<f64>,
    drag: Option<Drag>,
    again: bool,
    speed: f32,
    board: Vec<Clip>,
    placed: Rc<Vec<Placed>>,
    paras: Rc<Vec<Para>>,
    turns: Rc<Vec<(u64, u64, u8)>>,
    list: ListState,
    /// The paragraph being heard, to scroll only when it changes.
    heard: Option<usize>,
    fixing: Option<(Range<usize>, Entity<InputState>, Subscription)>,
    /// The paragraph whose speaker is being named, with the field for the name.
    naming: Option<(usize, Entity<InputState>, Subscription)>,
    exporting: bool,
    /// What the lower half shows, and what the AI made of this recording.
    pub pane: Pane,
    review: Review,
    /// Part done of a transcription going on.
    pub progress: Option<f32>,
    wave: Place,
    strip: Place,
    pub focus: FocusHandle,
    dirty: bool,
    saving: bool,
    pub bench: Option<Rc<RefCell<Bench>>>,
}

impl EventEmitter<EditorEvent> for Editor {}

const SPEEDS: [f32; 6] = [1.0, 1.25, 1.5, 2.0, 0.5, 0.75];

impl Editor {
    pub fn new(dir: PathBuf, project: Project, sound: Sound, cx: &mut Context<Self>) -> Editor {
        let timeline = Arc::new(Timeline::new(project.clips.clone()));
        let words = Arc::new(project.words.clone());
        let mix = Mix { wav: sound.wav, timeline: timeline.clone(), tracks: project.tracks };
        let mut e = Editor {
            view: View::fit(timeline.len() as usize, 1.0),
            player: Player::new(mix.clone()),
            audio: Audio { mix, peaks: Arc::new(sound.peaks) },
            history: History::new(State { timeline, words }),
            project,
            cursor: 0,
            selection: None,
            hover: None,
            drag: None,
            again: false,
            speed: 1.0,
            board: vec![],
            placed: Rc::default(),
            paras: Rc::default(),
            turns: Rc::default(),
            list: ListState::new(0, ListAlignment::Top, px(400.0)),
            heard: None,
            fixing: None,
            naming: None,
            exporting: false,
            pane: Pane::Text,
            review: Review::load(&dir),
            progress: None,
            wave: Place::default(),
            strip: Place::default(),
            focus: cx.focus_handle(),
            dirty: false,
            saving: false,
            bench: None,
            dir,
        };
        e.lay_text();
        e
    }

    pub fn name(&self) -> SharedString {
        self.project.name.clone().into()
    }

    pub fn needs_words(&self) -> bool {
        !self.project.transcribed && self.progress.is_none()
    }

    /// Words are there, but not who says them.
    pub fn needs_people(&self) -> bool {
        let none = self.project.people.len() < if self.project.tracks { 3 } else { 1 };
        none && !self.placed.is_empty() && self.project.transcribed && self.progress.is_none()
    }

    pub fn all_words(&self) -> Vec<Word> {
        self.words().to_vec()
    }

    pub fn can_undo(&self) -> (bool, bool) {
        (self.history.can_undo(), self.history.can_redo())
    }

    fn rate(&self) -> u32 {
        self.audio.mix.wav.rate()
    }

    fn timeline(&self) -> &Arc<Timeline> {
        &self.history.now().timeline
    }

    fn words(&self) -> &Arc<Vec<Word>> {
        &self.history.now().words
    }

    fn seconds(&self, frames: u64) -> f64 {
        frames as f64 / f64::from(self.rate())
    }

    fn notice(&self, s: impl Into<SharedString>, cx: &mut Context<Self>) {
        cx.emit(EditorEvent::Notice(s.into()));
    }

    /// Works out the paragraphs again, keeping the scroll position.
    fn lay_text(&mut self) {
        let State { timeline, words } = self.history.now().clone();
        let placed = place(&timeline, &words);
        let paras: Vec<Para> = paragraphs(&placed, &words, self.rate())
            .into_iter()
            .map(|r| {
                let (mut text, mut at) = (String::new(), Vec::with_capacity(r.len()));
                for p in &placed[r.clone()] {
                    let w = &words[p.word];
                    if !text.is_empty() && !w.join {
                        text.push(' ');
                    }
                    at.push(text.len());
                    text += &w.text;
                }
                let who = words[placed[r.start].word].who;
                let turn = who != 0 && (r.start == 0 || words[placed[r.start - 1].word].who != who);
                Para { words: r, text: text.into(), who, turn, at }
            })
            .collect();
        let top = self.list.logical_scroll_top();
        self.list.reset(paras.len());
        if top.item_ix < paras.len() {
            self.list.scroll_to(top);
        }
        let turn = |p: &Para| {
            let said = &placed[p.words.clone()];
            (p.who != 0).then(|| (said.iter().map(|w| w.start).min().unwrap_or(0), said.iter().map(|w| w.end).max().unwrap_or(0), p.who))
        };
        self.turns = Rc::new(paras.iter().filter_map(turn).collect());
        self.placed = Rc::new(placed);
        self.paras = Rc::new(paras);
        self.heard = None;
        self.lay_review();
    }

    /// Shows and plays the state the history is at now.
    fn refresh(&mut self, cursor: u64, cx: &mut Context<Self>) {
        let timeline = self.timeline().clone();
        self.cursor = cursor.min(timeline.len());
        self.view.set_frames(timeline.len());
        self.audio.mix.timeline = timeline;
        self.player.set(self.audio.mix.clone(), self.cursor);
        self.fixing = None;
        self.naming = None;
        self.lay_text();
        self.touch(cx);
    }

    /// Writes the project soon. Edits in quick succession are written once.
    fn touch(&mut self, cx: &mut Context<Self>) {
        self.dirty = true;
        cx.notify();
        if self.saving {
            return;
        }
        self.saving = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(400)).await;
                let Ok(Some((dir, p, ai))) = this.update(cx, |this, _| {
                    if !std::mem::take(&mut this.dirty) {
                        this.saving = false;
                        return None;
                    }
                    Some((this.dir.clone(), this.snapshot(), this.review.changed()))
                }) else {
                    return;
                };
                let done = cx.background_executor().spawn(async move { Library::save(&dir, &p).and_then(|()| ai.map_or(Ok(()), |a| a.save(&dir))) }).await;
                this.update(cx, |this, cx| match done {
                    Ok(()) => cx.emit(EditorEvent::Saved),
                    Err(e) => this.notice(format!("Could not save: {e}"), cx),
                })
                .ok();
            }
        })
        .detach();
    }

    fn snapshot(&self) -> Project {
        Project { words: self.words().to_vec(), clips: self.timeline().clips().to_vec(), ..self.project.clone() }
    }

    /// Before another recording opens or the window closes.
    pub fn close(&mut self) {
        self.player.pause();
        self.flush();
    }

    /// Writes what was not written yet, at once.
    pub fn flush(&mut self) {
        if std::mem::take(&mut self.dirty) || self.saving {
            let ai = self.review.changed();
            if let Err(e) = Library::save(&self.dir, &self.snapshot()).and_then(|()| ai.map_or(Ok(()), |a| a.save(&self.dir))) {
                eprintln!("{e}");
            }
        }
    }

    // Transcription, reported by the window.

    pub fn hearing(&mut self, lang: String, cx: &mut Context<Self>) {
        self.project.lang = lang;
        self.history.transcribed(Arc::default());
        self.lay_text();
        cx.notify();
    }

    pub fn heard(&mut self, new: &[Word], part: f32, cx: &mut Context<Self>) {
        self.progress = Some(part);
        if !new.is_empty() {
            let mut all = self.words().to_vec();
            all.extend_from_slice(new);
            self.history.transcribed(Arc::new(all));
            self.lay_text();
        }
        cx.notify();
    }

    pub fn heard_all(&mut self, found: Found, cx: &mut Context<Self>) {
        self.progress = None;
        self.naming = None;
        self.project.finish(found.lang, found.people);
        if !found.asked {
            self.review.forget();
        }
        self.history.transcribed(Arc::new(found.words));
        self.lay_text();
        self.touch(cx);
    }

    // Edits.

    fn cut_to(&mut self, t: Timeline, cursor: u64, cx: &mut Context<Self>) -> bool {
        let changed = self.history.cut(t);
        if changed {
            self.refresh(cursor, cx);
        }
        changed
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if self.history.undo() {
            self.selection = None;
            self.refresh(self.cursor, cx);
        }
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        if self.history.redo() {
            self.selection = None;
            self.refresh(self.cursor, cx);
        }
    }

    fn picked(&self, cx: &mut Context<Self>) -> Option<Range<u64>> {
        let s = self.selection.clone().filter(|s| s.end > s.start);
        if s.is_none() {
            self.notice("Select words or a part of the waveform first.", cx);
        }
        s
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.picked(cx) else { return };
        self.selection = None;
        self.cut_to(self.timeline().remove(s.clone()), s.start, cx);
    }

    fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(s) = self.picked(cx) else { return false };
        self.board = self.timeline().slice(s.clone());
        let said = text(&self.placed[inside(&self.placed, &s)], self.words());
        cx.write_to_clipboard(ClipboardItem::new_string(said));
        self.notice(format!("Copied {:.1} s of audio and its text.", self.seconds(s.end - s.start)), cx);
        true
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        if self.board.is_empty() {
            return self.notice("Copy a part of this recording first.", cx);
        }
        let to = self.selection.take().unwrap_or(self.cursor..self.cursor);
        let n: u64 = self.board.iter().map(Clip::len).sum();
        if self.cut_to(self.timeline().replace(to.clone(), &self.board), to.start, cx) {
            self.selection = Some(to.start..to.start + n);
        }
    }

    fn trim(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.picked(cx) else { return };
        self.selection = None;
        self.cut_to(self.timeline().keep(s), 0, cx);
    }

    fn split(&mut self, cx: &mut Context<Self>) {
        let at = self.cursor;
        self.cut_to(self.timeline().split(at), at, cx);
    }

    /// Changes the volume of the selection, or of everything.
    fn shape(&mut self, whole: bool, f: impl Fn(&Timeline, Range<u64>) -> Timeline, cx: &mut Context<Self>) {
        let range = match &self.selection {
            Some(s) => s.clone(),
            None if whole => 0..self.timeline().len(),
            None => {
                self.picked(cx);
                return;
            }
        };
        self.cut_to(f(self.timeline(), range), self.cursor, cx);
    }

    fn drop_pauses(&mut self, cx: &mut Context<Self>) {
        let State { timeline, words } = self.history.now().clone();
        let audio = self.audio.clone();
        let before = timeline.clone();
        let work = cx.background_executor().spawn(async move {
            job::without_pauses(&timeline, &audio.mix.wav, &audio.peaks, &words)
        });
        cx.spawn(async move |this, cx| {
            let after = work.await;
            this.update(cx, |this, cx| {
                if !Arc::ptr_eq(&before, this.timeline()) {
                    return; // edited meanwhile
                }
                let less = this.seconds(before.len() - after.len());
                this.selection = None;
                if this.cut_to(after, 0, cx) {
                    this.notice(format!("Pauses removed: {} shorter. Ctrl+Z brings them back.", clock(less, 0.1)), cx);
                } else {
                    this.notice("No long pauses found.", cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn drop_fillers(&mut self, cx: &mut Context<Self>) {
        let words = self.words().clone();
        let found: Vec<usize> =
            (0..self.placed.len()).filter(|i| is_filler(&words[self.placed[*i].word].text, &self.project.lang)).collect();
        let mut t = Timeline::clone(self.timeline());
        for i in found.iter().rev() {
            t = t.remove(span(&self.placed, *i..*i + 1, self.rate()));
        }
        self.selection = None;
        if self.cut_to(t, 0, cx) {
            self.notice(format!("{} filler words removed. Ctrl+Z brings them back.", found.len()), cx);
        } else {
            self.notice("No filler words found.", cx);
        }
    }

    /// Hands the selection over to make a voice from.
    fn voice(&mut self, cx: &mut Context<Self>) {
        let Some(picked) = self.picked(cx) else { return };
        if self.progress.is_some() {
            return self.notice("A voice needs the words said. Wait for the transcript to finish.", cx);
        }
        let (said, range) = whole(&self.placed, &picked, self.rate());
        let seconds = self.seconds(range.end - range.start);
        if !(3.0..=30.0).contains(&seconds) {
            return self.notice(format!("{seconds:.1} seconds selected. Select 3 to 30 seconds. 5 to 15 work best."), cx);
        }
        let words = self.words();
        let mut who: Vec<u8> = self.placed[said.clone()].iter().map(|p| words[p.word].who).collect();
        who.sort_unstable();
        who.dedup();
        if who.len() > 1 {
            return self.notice("More than one person speaks here. Select only one.", cx);
        }
        let who = who.first().copied().unwrap_or(0);
        let known = self.project.people.get(usize::from(who).wrapping_sub(1)).filter(|n| !["Me", "Others"].contains(&n.as_str()) && !n.starts_with("Speaker "));
        cx.emit(EditorEvent::Voice(Sample {
            mix: self.audio.mix.clone(),
            range,
            channel: (self.project.tracks && who > 0).then_some(usize::from(who > 1)),
            text: text(&self.placed[said], words),
            name: known.cloned().unwrap_or_default(),
        }));
    }

    /// Opens a field to correct the selected words.
    fn fix(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.progress.is_some() {
            return self.notice("Words can be corrected once the transcript is done.", cx);
        }
        let at = self.cursor;
        let picked = match &self.selection {
            Some(s) => inside(&self.placed, s),
            None => match self.placed.iter().position(|p| at >= p.start && at <= p.end) {
                Some(i) => i..i + 1,
                None => 0..0,
            },
        };
        if picked.is_empty() {
            return self.notice("Select the words to correct first.", cx);
        }
        let (first, last) = (self.placed[picked.start].word, self.placed[picked.end - 1].word);
        if last < first || last - first + 1 != picked.len() {
            return self.notice("These words come from different places. Correct them one at a time.", cx);
        }
        let said = text(&self.placed[picked], self.words());
        let input = cx.new(|cx| InputState::new(window, cx).default_value(said));
        input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.select_all(window, cx);
        });
        let on = cx.subscribe_in(&input, window, |this, _, e: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = e {
                this.fixed(window, cx);
            }
        });
        self.naming = None;
        self.fixing = Some((first..last + 1, input, on));
        cx.notify();
    }

    fn fixed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((range, input, _)) = self.fixing.take() {
            let new = correct(self.words(), range, &input.read(cx).value());
            if self.history.rewrite(new) {
                self.lay_text();
                self.touch(cx);
            }
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Opens a field to name who speaks in a paragraph.
    fn name_who(&mut self, para: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.progress.is_some() {
            return self.notice("Speakers can be named once the transcript is done.", cx);
        }
        let Some(who) = self.paras.get(para).map(|p| p.who) else { return };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name(who, &self.project.people).unwrap_or_default()));
        input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.select_all(window, cx);
        });
        let on = cx.subscribe_in(&input, window, |this, _, e: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = e {
                this.named(window, cx);
            }
        });
        self.fixing = None;
        self.naming = Some((para, input, on));
        cx.notify();
    }

    fn named(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((para, input, _)) = self.naming.take()
            && let Some(who) = self.paras.get(para).map(|p| usize::from(p.who)).filter(|w| *w > 0)
        {
            let new = input.read(cx).value().trim().to_string();
            let people = &mut self.project.people;
            if people.len() < who {
                people.resize(who, String::new());
            }
            if !new.is_empty() && people[who - 1] != new {
                people[who - 1] = new;
                self.touch(cx);
            }
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Gives what someone said, up to the next person, to someone else. 0 is a new person.
    fn give(&mut self, to: u8, window: &mut Window, cx: &mut Context<Self>) {
        let Some((para, ..)) = self.naming.take() else { return };
        self.focus.focus(window, cx);
        let paras = self.paras.clone();
        let Some(first) = paras.get(para) else { return };
        let to = if to == 0 {
            self.project.people.push(format!("Speaker {}", self.project.people.len() + 1));
            self.project.people.len() as u8
        } else {
            to
        };
        let end = paras[para..].iter().take_while(|p| p.who == first.who).last().map_or(first.words.end, |p| p.words.end);
        let mut words = self.words().to_vec();
        for p in &self.placed[first.words.start..end] {
            words[p.word].who = to;
        }
        if self.history.rewrite(words) {
            self.lay_text();
            self.touch(cx);
        }
        cx.notify();
    }

    // Playing.

    fn play(&mut self, cx: &mut Context<Self>) {
        if self.player.is_playing() {
            self.player.pause();
            return cx.notify();
        }
        let len = self.timeline().len();
        let (from, range) = match self.selection.clone() {
            Some(s) => (s.start, s),
            None if self.cursor + 1 >= len => (0, 0..len),
            None => (self.cursor, 0..len),
        };
        if let Err(e) = self.player.play(from, range, self.again) {
            self.notice(format!("Could not play: {e}"), cx);
        }
        cx.notify();
    }

    fn go(&mut self, at: u64, cx: &mut Context<Self>) {
        self.cursor = at.min(self.timeline().len());
        if self.player.is_playing() {
            let len = self.timeline().len();
            let _ = self.player.play(self.cursor, 0..len, false);
        } else {
            self.player.seek(self.cursor);
        }
        self.reveal();
        cx.notify();
    }

    /// Scrolls the waveform so the cursor is in it.
    fn reveal(&mut self) {
        let x = self.view.x_of(self.cursor as f64);
        if x < 0.0 || x > self.view.width {
            self.view.center(self.cursor as f64 + self.view.width * self.view.fpp * 0.4);
        }
    }

    /// Follows the sound while it plays.
    fn follow(&mut self) {
        self.cursor = self.player.at();
        if self.drag.is_some() {
            return;
        }
        self.reveal();
        let word = self.word_at(self.cursor);
        let para = word.map(|w| self.paras.partition_point(|p| p.words.end <= w));
        if para != self.heard {
            self.heard = para;
            if let Some(i) = para {
                self.list.scroll_to_reveal_item(i);
            }
        }
    }

    /// The last word that began before a position.
    fn word_at(&self, at: u64) -> Option<usize> {
        self.placed.partition_point(|p| p.start <= at).checked_sub(1)
    }

    // Pointer and keys.

    fn x_in(place: &Place, at: Point<Pixels>) -> f64 {
        f64::from(f32::from(at.x - place.get().origin.x))
    }

    fn jump(&mut self, at: Point<Pixels>) {
        let width = f64::from(f32::from(self.strip.get().size.width)).max(1.0);
        self.view.center(Self::x_in(&self.strip, at) / width * self.view.frames);
    }

    fn select(&mut self, a: u64, b: u64) {
        let r = a.min(b)..a.max(b);
        self.selection = (!r.is_empty()).then_some(r);
    }

    fn select_words(&mut self, a: usize, b: usize) {
        let s = span(&self.placed, a.min(b)..a.max(b) + 1, self.rate());
        self.cursor = s.start;
        self.selection = Some(s);
    }

    fn wave_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let at = self.view.frame_at(Self::x_in(&self.wave, e.position));
        if e.click_count == 2 {
            // A double click takes the whole clip between two splits.
            if let Some(i) = self.timeline().clip_at(at as u64) {
                let start = self.timeline().start(i);
                self.selection = Some(start..start + self.timeline().clips()[i].len());
            }
            return cx.notify();
        }
        if e.modifiers.shift {
            let from = self.selection.as_ref().map_or(self.cursor, |s| if (at as u64) < s.start { s.end } else { s.start });
            self.select(from, at as u64);
            self.drag = Some(Drag::Wave(from as f64));
            return cx.notify();
        }
        self.selection = None;
        self.drag = Some(Drag::Wave(at));
        self.go(at as u64, cx);
    }

    fn moved(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        if e.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
        }
        let before = self.hover;
        match self.drag {
            Some(Drag::Wave(from)) => {
                let x = Self::x_in(&self.wave, e.position);
                // Past the edge the waveform scrolls along.
                self.view.pan(if x < 0.0 { x / 4.0 } else { (x - self.view.width).max(0.0) / 4.0 });
                let to = self.view.frame_at(x);
                if (to - from).abs() > 2.0 * self.view.fpp {
                    self.select(from as u64, to as u64);
                }
            }
            Some(Drag::Overview) => self.jump(e.position),
            _ => {}
        }
        self.hover = self.wave.get().contains(&e.position).then(|| Self::x_in(&self.wave, e.position));
        if self.drag.is_some() || self.hover != before {
            cx.notify();
        }
    }

    fn scrolled(&mut self, e: &ScrollEvent, cx: &mut Context<Self>) {
        let d = e.delta.pixel_delta(px(40.0));
        let (dx, dy) = (f64::from(f32::from(d.x)), f64::from(f32::from(d.y)));
        if e.modifiers.control || e.modifiers.platform {
            self.view.zoom(Self::x_in(&self.wave, e.position), (dy / 240.0).exp());
        } else {
            self.view.pan(-(if dx.abs() > dy.abs() { dx } else { dy }));
        }
        cx.notify();
    }

    fn text_down(&mut self, word: usize, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        if e.click_count == 2 {
            self.select_words(word, word);
            self.drag = Some(Drag::Text(word));
        } else if e.modifiers.shift {
            let from = match &self.selection {
                Some(s) => inside(&self.placed, s).start,
                None => self.word_at(self.cursor).unwrap_or(0),
            };
            self.select_words(from, word);
            self.drag = Some(Drag::Text(from));
        } else {
            self.selection = None;
            self.drag = Some(Drag::Text(word));
            self.go(self.placed[word].start, cx);
        }
        cx.notify();
    }

    fn text_over(&mut self, word: usize, cx: &mut Context<Self>) {
        let Some(Drag::Text(from)) = self.drag else { return };
        if word != from || self.selection.is_some() {
            self.select_words(from, word);
            cx.notify();
        }
    }

    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let at = self.cursor;
        let second = u64::from(self.rate());
        let to = if self.placed.is_empty() {
            if forward { at + second } else { at.saturating_sub(second) }
        } else if forward {
            self.placed.iter().map(|p| p.start).find(|s| *s > at).unwrap_or(self.timeline().len())
        } else {
            self.placed.iter().rev().map(|p| p.start).find(|s| *s < at).unwrap_or(0)
        };
        self.selection = None;
        self.go(to, cx);
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) {
            // Typing in the correction field.
            if e.keystroke.key == "escape" && (self.fixing.take().is_some() || self.naming.take().is_some()) {
                self.focus.focus(window, cx);
                cx.notify();
            }
            return;
        }
        let mid = self.view.width / 2.0;
        let m = e.keystroke.modifiers;
        let len = self.timeline().len();
        match (e.keystroke.key.as_str(), m.secondary(cx)) {
            ("space", _) => self.play(cx),
            ("s", false) => self.split(cx),
            ("l", false) => self.again = !self.again,
            ("i", false) => {
                let end = self.selection.as_ref().map_or(len, |s| s.end);
                self.select(self.cursor, end.max(self.cursor));
            }
            ("o", false) => {
                let start = self.selection.as_ref().map_or(0, |s| s.start);
                self.select(start.min(self.cursor), self.cursor);
            }
            ("delete" | "backspace", _) => self.delete(cx),
            ("x", true) => {
                if self.copy(cx) {
                    self.delete(cx);
                }
            }
            ("c", true) => {
                self.copy(cx);
            }
            ("v", true) => self.paste(cx),
            ("z", true) if m.shift => self.redo(cx),
            ("z", true) => self.undo(cx),
            ("y", true) => self.redo(cx),
            ("a", true) => self.select(0, len),
            ("e", true) => self.exporting = !self.exporting,
            ("f2" | "enter", _) => return self.fix(window, cx),
            ("=" | "+", _) => self.view.zoom(mid, 1.5),
            ("-", _) => self.view.zoom(mid, 1.0 / 1.5),
            ("0", _) => self.view.zoom(mid, 1e-12),
            ("left", _) => self.step(false, cx),
            ("right", _) => self.step(true, cx),
            ("home", _) => self.go(0, cx),
            ("end", _) => self.go(len, cx),
            ("escape", _) => {
                self.selection = None;
                self.exporting = false;
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    // Export.

    pub fn toggle_export(&mut self, cx: &mut Context<Self>) {
        self.exporting = !self.exporting;
        cx.notify();
    }

    /// Asks where, then writes the selection or everything as `kind` (a file ending).
    fn export(&mut self, kind: &'static str, cx: &mut Context<Self>) {
        self.exporting = false;
        cx.notify();
        // Beside the original, but not among the files of the old app.
        let data = self.dir.parent().and_then(Path::parent);
        let beside = self.project.origin.parent().filter(|p| p.is_dir() && data.is_none_or(|d| !p.starts_with(d)));
        let documents = std::env::home_dir().map(|h| h.join("Documents")).filter(|p| p.is_dir());
        let folder = beside.map(Path::to_path_buf).or(documents).or_else(std::env::home_dir).unwrap_or_default();
        let name = format!("{}{}.{kind}", self.project.name, if self.selection.is_some() { " (part)" } else { "" });
        let asked = cx.prompt_for_new_path(&folder, Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut path))) = asked.await else { return };
            if path.extension().is_none_or(|e| !e.eq_ignore_ascii_case(kind)) {
                path = PathBuf::from(format!("{}.{kind}", path.display()));
            }
            this.update(cx, |this, cx| this.write(path, false, cx)).ok();
        })
        .detach();
    }

    /// Writes the selection or everything. With `copy` the file then goes to the clipboard.
    pub fn write(&mut self, path: PathBuf, copy: bool, cx: &mut Context<Self>) {
        // Never over the recording itself.
        if [self.dir.join(&self.project.audio), self.project.origin.clone()].iter().any(|p| same_file(p, &path)) {
            return self.notice("That is the original recording. Choose another name.", cx);
        }
        let whole = 0..self.timeline().len();
        let range = self.selection.clone().unwrap_or(whole);
        let (mix, words, rate) = (self.audio.mix.clone(), self.words().clone(), self.rate());
        let people = self.project.people.clone();
        let notes = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("md")).then(|| self.notes_text());
        self.notice("Exporting…", cx);
        let to = path.clone();
        let work = cx.background_executor().spawn(async move {
            let sound = to.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav") || e.eq_ignore_ascii_case("mp3"));
            if sound {
                mix.export(range, &to, |_| true)?;
            } else if let Some(notes) = notes {
                ct_core::library::write_whole(&to, notes.as_bytes())?;
            } else {
                // The part as a result of its own, so its times start at zero.
                let part = mix.timeline.keep(range);
                let text = job::as_text(&to, &place(&part, &words), &words, &people, rate);
                ct_core::library::write_whole(&to, text.as_bytes())?;
            }
            std::io::Result::Ok(())
        });
        cx.spawn(async move |this, cx| {
            let done = work.await;
            this.update(cx, |this, cx| {
                let copied = if copy && done.is_ok() { crate::files::copy(&path) } else { Ok(()) };
                match (done, copied) {
                    (Err(e), _) => this.notice(format!("Could not export: {e}"), cx),
                    (_, Err(e)) => this.notice(format!("Could not copy: {e}"), cx),
                    _ if copy => this.notice("Copied as an audio file. Paste it in a chat or a folder.", cx),
                    _ => this.notice(format!("Exported to {}", path.display()), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn copy_file(&mut self, cx: &mut Context<Self>) {
        self.exporting = false;
        let dir = std::env::temp_dir().join(crate::remove::COPIES);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return self.notice(format!("Could not copy: {e}"), cx);
        }
        let name: String = self.project.name.chars().filter(|c| !r#"<>:"/\|?*"#.contains(*c)).collect();
        self.write(dir.join(format!("{name}.mp3")), true, cx);
    }

    // Drawing.

    fn tools(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let some = self.selection.is_some();
        let playing = self.player.is_playing();
        let gap = || div().w(px(1.0)).h(px(16.0)).mx(px(4.0)).flex_none().bg(p.separator);
        let label = self.speed.to_string() + "×";
        div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(2.0))
            .child(
                tool("play", if playing { "icons/pause.svg" } else { "icons/play.svg" }, "Play or pause (Space)", false, true, p)
                    .on_click(cx.listener(|this, _, _, cx| this.play(cx))),
            )
            .child(tool("loop", "icons/repeat.svg", "Repeat (L)", self.again, true, p).on_click(cx.listener(|this, _, _, cx| {
                this.again = !this.again;
                cx.notify();
            })))
            .child(
                div()
                    .id("speed")
                    .h(px(28.0))
                    .min_w(px(44.0))
                    .px(px(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.0))
                    .hover(|s| s.bg(p.control))
                    .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("Playback speed").build(w, cx))
                    .child(label.clone())
                    .tag("button", "speed", label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let i = SPEEDS.iter().position(|s| *s == this.speed).unwrap_or(0);
                        this.speed = SPEEDS[(i + 1) % SPEEDS.len()];
                        this.player.speed(this.speed);
                        cx.notify();
                    })),
            )
            .child(div().px(px(6.0)).w(px(150.0)).flex_none().text_color(p.secondary).child(format!(
                "{} / {}",
                clock(self.seconds(self.cursor), 0.1),
                clock(self.seconds(self.timeline().len()), 1.0)
            )))
            .child(gap())
            .child(tool("cut", "icons/scissors.svg", "Cut out the selection (Del)", false, some, p).on_click(cx.listener(|this, _, _, cx| this.delete(cx))))
            .child(tool("trim", "icons/crop.svg", "Keep only the selection", false, some, p).on_click(cx.listener(|this, _, _, cx| this.trim(cx))))
            .child(tool("split", "icons/square-split-horizontal.svg", "Split at the cursor (S)", false, true, p).on_click(cx.listener(|this, _, _, cx| this.split(cx))))
            .child(tool("fix", "icons/pencil.svg", "Correct the words (Enter)", false, !self.placed.is_empty(), p).on_click(cx.listener(|this, _, w, cx| this.fix(w, cx))))
            .child(gap())
            .child(tool("in", "icons/trending-up.svg", "Fade in", false, some, p).on_click(cx.listener(|this, _, _, cx| this.shape(false, Timeline::fade_in, cx))))
            .child(tool("out", "icons/trending-down.svg", "Fade out", false, some, p).on_click(cx.listener(|this, _, _, cx| this.shape(false, Timeline::fade_out, cx))))
            .child(tool("softer", "icons/volume-1.svg", "Quieter, 3 dB", false, true, p).on_click(cx.listener(|this, _, _, cx| this.shape(true, |t, r| t.amplify(r, 0.707_95), cx))))
            .child(tool("louder", "icons/volume-2.svg", "Louder, 3 dB", false, true, p).on_click(cx.listener(|this, _, _, cx| this.shape(true, |t, r| t.amplify(r, 1.412_54), cx))))
            .child(div().flex_1())
            .child(button("new-voice", "New Voice…", p, false).when(!some, |s| s.opacity(0.5)).on_click(cx.listener(|this, _, _, cx| this.voice(cx))))
            .child(div().w(px(6.0)))
            .child(button("pauses", "Remove Pauses", p, false).on_click(cx.listener(|this, _, _, cx| this.drop_pauses(cx))))
            .child(div().w(px(6.0)))
            .child(button("fillers", "Remove Fillers", p, false).on_click(cx.listener(|this, _, _, cx| this.drop_fillers(cx))))
    }

    fn export_menu(&self, p: Palette, dark: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let part = self.selection.is_some();
        let row = |id: &'static str, path: &'static str, label: &'static str| {
            div()
                .id(id)
                .h(px(28.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .rounded(px(5.0))
                .hover(|s| s.bg(p.control))
                .child(icon(path, 14.0, p.secondary))
                .child(label)
                .tag("button", id, label)
        };
        let audio = "icons/audio-lines.svg";
        let file = "icons/file-text.svg";
        deferred(
            div()
                .absolute()
                .top_0()
                .right(px(20.0))
                .w(px(220.0))
                .p(px(6.0))
                .rounded(px(8.0))
                .bg(rgba(if dark { 0x323234FF } else { 0xFFFFFFFF }))
                .border_1()
                .border_color(p.separator)
                .shadow_lg()
                .occlude()
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.exporting = false;
                    cx.notify();
                }))
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(4.0))
                        .text_size(px(11.0))
                        .text_color(p.secondary)
                        .child(if part { "Only the selection" } else { "The whole recording" }),
                )
                .child(row("mp3", audio, "Audio, MP3").on_click(cx.listener(|this, _, _, cx| this.export("mp3", cx))))
                .child(row("wav", audio, "Audio, WAV").on_click(cx.listener(|this, _, _, cx| this.export("wav", cx))))
                .child(row("txt", file, "Text").on_click(cx.listener(|this, _, _, cx| this.export("txt", cx))))
                .child(row("srt", file, "Subtitles, SRT").on_click(cx.listener(|this, _, _, cx| this.export("srt", cx))))
                .child(row("vtt", file, "Subtitles, VTT").on_click(cx.listener(|this, _, _, cx| this.export("vtt", cx))))
                .when(self.has_notes(), |s| s.child(row("md", file, "Notes, Markdown").on_click(cx.listener(|this, _, _, cx| this.export("md", cx)))))
                .when(cfg!(windows), |s| {
                    s.child(row("copy-file", "icons/copy.svg", "Copy as Audio File").on_click(cx.listener(|this, _, _, cx| this.copy_file(cx))))
                }),
        )
    }

    fn transcript(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        if self.paras.is_empty() {
            let (line, ask) = match self.progress {
                Some(_) => ("Listening…", false),
                None if self.timeline().is_empty() => ("Everything was cut out. Ctrl+Z brings it back.", false),
                None if self.project.transcribed => ("No speech here.", true),
                None => ("No transcript yet.", true),
            };
            return card(p).flex_1().min_h_0().flex().flex_col().items_center().justify_center().gap(px(12.0)).child(div().text_color(p.secondary).child(line)).when(ask, |s| {
                s.child(button("ask", "Transcribe", p, true).on_click(cx.listener(|_, _, _, cx| cx.emit(EditorEvent::Transcribe))))
            });
        }
        #[cfg(feature = "pilot")]
        pilot::begin_text();
        let (paras, placed) = (self.paras.clone(), self.placed.clone());
        let picked = self.selection.as_ref().map(|s| inside(&self.placed, s)).unwrap_or_default();
        let now = self.word_at(self.cursor).filter(|_| self.player.is_playing() || self.selection.is_none());
        let rate = f64::from(self.rate());
        let people = self.project.people.clone();
        let me = cx.entity();
        card(p).flex_1().min_h_0().relative().child(
            list(self.list.clone(), move |i, _, _| {
                let Some(para) = paras.get(i) else { return div().into_any_element() };
                let first = para.words.start;
                let bytes = |w: Range<usize>| {
                    let (a, b) = (w.start.max(first), w.end.min(para.words.end));
                    (a < b).then(|| para.at[a - first]..para.at.get(b - first).map_or(para.text.len(), |next| next - usize::from(para.text.as_bytes()[next - 1] == b' ')))
                };
                let chosen = bytes(picked.clone());
                let mut marks = vec![];
                if let Some(r) = &chosen {
                    marks.push((r.clone(), HighlightStyle { background_color: Some(alpha(p.accent, 0.35).into()), ..Default::default() }));
                }
                if let Some(r) = now.and_then(|w| bytes(w..w + 1))
                    && chosen.as_ref().is_none_or(|c| r.end <= c.start || r.start >= c.end)
                {
                    marks.push((r, HighlightStyle { color: Some(p.accent.into()), ..Default::default() }));
                    marks.sort_by_key(|m| m.0.start);
                }
                let styled = StyledText::new(para.text.clone()).with_highlights(marks);
                let layout = styled.layout().clone();
                #[cfg(feature = "pilot")]
                pilot::drew_text(i, &layout);
                let (paras, over) = (paras.clone(), layout.clone());
                let word = move |layout: &TextLayout, at: Point<Pixels>| {
                    let byte = layout.index_for_position(at).unwrap_or_else(|near| near);
                    let para = &paras[i];
                    para.words.start + para.at.partition_point(|a| *a <= byte).saturating_sub(1)
                };
                let word2 = word.clone();
                let (me, me2, me3) = (me.clone(), me.clone(), me.clone());
                let who = para.who;
                let label = name(who, &people).filter(|_| para.turn);
                div()
                    .w_full()
                    .px(px(16.0))
                    .pt(px(if i == 0 { 14.0 } else { 0.0 }))
                    .pb(px(12.0))
                    .flex()
                    .gap(px(12.0))
                    .child(
                        div()
                            .w(px(52.0))
                            .flex_none()
                            .pt(px(2.0))
                            .text_size(px(11.0))
                            .text_color(p.secondary)
                            .child(clock(placed[first].start as f64 / rate, 1.0)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when_some(label, |s, n| {
                                s.child(
                                    div().flex().child(
                                        div()
                                            .id(("who", i))
                                            .text_size(px(11.0))
                                            .line_height(px(18.0))
                                            .text_color(speaker(who, p))
                                            .cursor_pointer()
                                            .hover(|s| s.opacity(0.7))
                                            .child(n.clone())
                                            .tag("speaker", format!("who-{i}"), n)
                                            .on_click(move |_, window, cx| me3.update(cx, |this, cx| this.name_who(i, window, cx))),
                                    ),
                                )
                            })
                            .child(div()
                            .cursor(CursorStyle::IBeam)
                            .text_size(px(14.0))
                            .line_height(px(22.0))
                            .on_mouse_down(MouseButton::Left, move |e, window, cx| {
                                let w = word(&layout, e.position);
                                me.update(cx, |this, cx| this.text_down(w, e, window, cx));
                            })
                            .on_mouse_move(move |e, _, cx| {
                                if e.pressed_button == Some(MouseButton::Left) {
                                    let w = word2(&over, e.position);
                                    me2.update(cx, |this, cx| this.text_over(w, cx));
                                }
                            })
                            .child(styled)
                            .tag("paragraph", format!("paragraph-{i}"), para.text.clone())),
                    )
                    .into_any_element()
            })
            .size_full(),
        )
        .vertical_scrollbar(&self.list)
    }

    fn footer(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let line = div().flex_none().h(px(24.0)).px(px(4.0)).flex().items_center().gap(px(8.0)).text_size(px(11.0)).text_color(p.secondary);
        if let Some((_, input, _)) = &self.fixing {
            return line
                .child("Correct")
                .child(div().flex_1().child(Input::new(input)))
                .child(button("fixed", "Done", p, true).on_click(cx.listener(|this, _, w, cx| this.fixed(w, cx))));
        }
        if let Some((para, input, _)) = &self.naming {
            let who = self.paras.get(*para).map_or(0, |p| p.who);
            let others = (1..=self.project.people.len() as u8).filter(|w| *w != who).filter_map(|w| Some((w, name(w, &self.project.people)?)));
            let others = others.chain((self.project.people.len() < 250).then(|| (0, "Someone new".to_string())));
            let chips = others.map(|(w, n)| {
                div()
                    .id(("person", usize::from(w)))
                    .flex_none()
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(5.0))
                    .bg(p.control)
                    .hover(|s| s.opacity(0.7))
                    .child(n.clone())
                    .tag("button", format!("person-{w}"), n)
                    .on_click(cx.listener(move |this, _, window, cx| this.give(w, window, cx)))
            });
            let chips: Vec<_> = chips.collect();
            return line
                .child("Name")
                .child(div().w(px(220.0)).flex_none().child(Input::new(input)))
                .child(button("named", "Done", p, true).on_click(cx.listener(|this, _, w, cx| this.named(w, cx))))
                .child("or this part was said by")
                .child(div().id("people").flex_1().min_w_0().flex().gap(px(6.0)).overflow_x_scroll().children(chips));
        }
        let left = match &self.selection {
            Some(s) => format!(
                "Selected {} – {}  ({:.2} s)   ·   Del cuts it out   ·   Ctrl+C copies   ·   Space plays it",
                clock(self.seconds(s.start), 0.01),
                clock(self.seconds(s.end), 0.01),
                self.seconds(s.end - s.start)
            ),
            None => "Drag over words or the waveform to select   ·   Ctrl + scroll zooms   ·   S splits   ·   Enter corrects a word".into(),
        };
        line.justify_between()
            .child(div().min_w_0().truncate().child(left))
            .when_some(self.progress, |s, part| s.child(format!("Transcribing {:.0}%", part * 100.0)))
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = is_dark(window.appearance());
        let p = Palette::of(dark);
        if self.player.is_playing() {
            self.follow();
            window.request_animation_frame();
        } else {
            self.player.rest();
        }
        // The width is known once the waveform was laid out; draw again when it changed.
        let width = f64::from(f32::from(self.wave.get().size.width));
        if width > 0.0 {
            self.view.resize(width);
        }
        let place = self.wave.clone();
        let me = cx.entity().downgrade();
        window.on_next_frame(move |_, cx| {
            if f64::from(f32::from(place.get().size.width)) != width {
                me.update(cx, |_, cx| cx.notify()).ok();
            }
        });
        let bench = self.bench.clone();
        if let Some(b) = &self.bench {
            if width > 0.0 && b.borrow_mut().step(&mut self.view) {
                cx.quit();
            }
            window.request_animation_frame();
        }
        let marks = Marks {
            selection: self.selection.as_ref().map(|s| (s.start as f64, s.end as f64)),
            cursor: self.cursor as f64,
            hover: self.hover,
            turns: self.turns.clone(),
        };
        div()
            .size_full()
            .relative()
            .px(px(20.0))
            .pb(px(8.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e, w, cx| this.key(e, w, cx)))
            .on_mouse_move(cx.listener(|this, e, _, cx| this.moved(e, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.drag = None))
            .child(
                card(p)
                    .h(relative(0.34))
                    .min_h(px(120.0))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .child(ruler(&self.view, self.rate(), p))
                    .child(
                        div()
                            .id("wave")
                            .flex_1()
                            .min_h_0()
                            .cursor(CursorStyle::IBeam)
                            .on_mouse_down(MouseButton::Left, cx.listener(|this, e, w, cx| this.wave_down(e, w, cx)))
                            .on_scroll(cx.listener(|this, e, _, cx| this.scrolled(e, cx)))
                            .child(waveform(self.audio.clone(), self.view, marks, p, self.wave.clone(), move |took| {
                                if let Some(b) = &bench {
                                    b.borrow_mut().painted(took);
                                }
                            }))
                            .tag("waveform", "wave", ""),
                    ),
            )
            .child(
                card(p)
                    .id("overview")
                    .h(px(36.0))
                    .flex_none()
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, e: &MouseDownEvent, _, cx| {
                        this.drag = Some(Drag::Overview);
                        this.jump(e.position);
                        cx.notify();
                    }))
                    .child(overview(self.audio.clone(), self.view, self.cursor as f64, p, self.strip.clone()))
                    .tag("overview", "overview", ""),
            )
            .child(self.tools(p, cx))
            .child(match self.pane {
                Pane::Text => self.transcript(p, cx),
                Pane::Corrections => self.corrections(p, cx),
                Pane::Notes => self.notes(p, cx),
            })
            .child(self.footer(p, cx))
            .when(self.exporting, |s| s.child(self.export_menu(p, dark, cx)))
    }
}
