//! The Dub page: a recording line by line, with its translation, and the new speech for it.

use crate::dubbing::{self, Step};
use crate::models::Model;
use crate::recording::speaker;
use crate::speak::{Job, Machine};
use crate::theme::{Palette, is_dark};
use crate::ui::{button, card, choice, choices, icon, tool};
use crate::view::clock;
use ct_audio::video::{Picture, picture};
use ct_audio::{Mix, Player, Wav};
use ct_core::dub::{RUSHED, fit, natural, pace};
use ct_core::{Clip, Dub, Library, Line, Project, Timeline, Voices, words::name};
use ct_speech::LANGUAGES;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_pilot::Tag;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

pub enum DubEvent {
    Notice(SharedString),
    /// The user wants a file to dub.
    Choose,
    /// This recording has no transcript yet.
    Listen(PathBuf, SharedString),
    /// A model is missing.
    Models,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Thing {
    /// The new speech of a line, and what was said there before.
    New(u32),
    Old(u32),
    All,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Translating,
    Speaking,
    Mixing,
    Exporting,
}

struct Doing {
    kind: Kind,
    began: Instant,
    /// Nothing while a model loads or other work goes first.
    part: Option<f32>,
    ids: Vec<u32>,
    stop: Arc<AtomicBool>,
}

struct Open {
    dir: PathBuf,
    project: Project,
    dub: Dub,
    wav: Arc<Wav>,
    /// The video it was imported from, and whether that can be written again.
    video: Picture,
    /// The edit made in the editor leaves parts out, which a dub does not.
    cut: bool,
    /// The dubbed sound, while nothing changed since it was made.
    mix: Option<PathBuf>,
    /// Letters a second of each person.
    paces: Vec<(u8, f64)>,
}

pub enum Report {
    Step(Step),
    Done(Result<bool, String>),
}

pub struct DubView {
    data: PathBuf,
    voices: Arc<Voices>,
    jobs: mpsc::Sender<Job>,
    outbox: async_channel::Sender<Report>,
    open: Option<Open>,
    /// Only the newest one asked for may be shown.
    opening: u64,
    opening_name: Option<SharedString>,
    /// Waits for its transcript.
    pub waiting: Option<(PathBuf, SharedString)>,
    doing: Option<Doing>,
    playing: Option<(Thing, Player)>,
    editing: Option<(u32, Entity<TextareaState>, Subscription)>,
    /// The person whose voice is being chosen, and the voices there are.
    casting: Option<(u8, Vec<String>)>,
    pub exporting: bool,
    list: ListState,
    dirty: bool,
}

impl EventEmitter<DubEvent> for DubView {}

/// What the sound of a dub is called while it is there to be heard.
const MIX: &str = "mix-";

impl DubView {
    pub fn new(data: &Path, voices: Arc<Voices>, jobs: mpsc::Sender<Job>, cx: &mut Context<Self>) -> DubView {
        let (outbox, reports) = async_channel::unbounded();
        cx.spawn(async move |this, cx| {
            while let Ok(r) = reports.recv().await {
                if this.update(cx, |this, cx| this.report(r, cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
        DubView {
            data: data.into(),
            voices,
            jobs,
            outbox,
            open: None,
            opening: 0,
            opening_name: None,
            waiting: None,
            doing: None,
            playing: None,
            editing: None,
            casting: None,
            exporting: false,
            list: ListState::new(0, ListAlignment::Top, px(400.0)),
            dirty: false,
        }
    }

    fn notice(&self, s: impl Into<SharedString>, cx: &mut Context<Self>) {
        cx.emit(DubEvent::Notice(s.into()));
    }

    pub fn dir(&self) -> Option<&PathBuf> {
        self.open.as_ref().map(|o| &o.dir)
    }

    pub fn name(&self) -> SharedString {
        self.open.as_ref().map_or("".into(), |o| o.project.name.clone().into())
    }

    /// What goes on, and the part of it that is done.
    pub fn busy(&self) -> Option<(&'static str, Option<f32>)> {
        let d = self.doing.as_ref()?;
        let what = match d.kind {
            Kind::Translating => "Translating",
            Kind::Speaking => "Dubbing",
            Kind::Mixing => "Mixing",
            Kind::Exporting => "Exporting",
        };
        Some((what, d.part))
    }

    // Opening.

    /// Shows a recording, or waits for its transcript.
    pub fn show(&mut self, dir: PathBuf, name: SharedString, to: Option<String>, cx: &mut Context<Self>) {
        if self.doing.is_some() {
            if self.dir() != Some(&dir) {
                self.notice("Another dub is being worked on. Wait for it, or cancel it first.", cx);
            }
            return;
        }
        self.close_open();
        self.waiting = None;
        self.opening += 1;
        self.opening_name = Some(name.clone());
        let ticket = self.opening;
        let from = dir.clone();
        let work = cx.background_executor().spawn(async move { open(&from, to) });
        cx.spawn(async move |this, cx| {
            let done = work.await;
            this.update(cx, |this, cx| {
                if this.opening != ticket {
                    return;
                }
                this.opening_name = None;
                match done {
                    Ok(Some(o)) => {
                        this.list.reset(o.dub.lines.len());
                        this.open = Some(o);
                    }
                    Ok(None) => {
                        this.waiting = Some((dir.clone(), name.clone()));
                        cx.emit(DubEvent::Listen(dir, name));
                    }
                    Err(e) => this.notice(format!("Could not open: {e}"), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn close_open(&mut self) {
        self.save();
        self.playing = None;
        self.editing = None;
        self.casting = None;
        self.exporting = false;
        self.open = None;
    }

    /// A project is about to be deleted.
    pub fn forget(&mut self, dir: &Path, cx: &mut Context<Self>) {
        if self.waiting.as_ref().is_some_and(|w| w.0 == dir) {
            self.waiting = None;
        }
        if self.dir().is_some_and(|d| d == dir) {
            self.cancel(cx);
            self.dirty = false;
            self.close_open();
        }
        cx.notify();
    }

    fn save(&mut self) {
        if std::mem::take(&mut self.dirty)
            && let Some(o) = &self.open
            && let Err(e) = o.dub.save(&o.dir)
        {
            eprintln!("{e}");
        }
    }

    /// Something changed. Writes it soon, once for changes in quick succession.
    fn touch(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if std::mem::replace(&mut self.dirty, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            let Ok(Some((dir, dub))) = this.update(cx, |this, _| {
                let o = this.open.as_ref().filter(|_| this.dirty)?;
                let now = (o.dir.clone(), o.dub.clone());
                this.dirty = false;
                Some(now)
            }) else {
                return;
            };
            let done = cx.background_executor().spawn(async move { dub.save(&dir) }).await;
            if let Err(e) = done {
                this.update(cx, |this, cx| this.notice(format!("Could not save: {e}"), cx)).ok();
            }
        })
        .detach();
    }

    /// The window closes.
    pub fn close(&mut self) {
        if let Some(d) = &self.doing {
            d.stop.store(true, Relaxed);
        }
        self.save();
        self.playing = None;
        // The thread with the models ends when nobody can ask it any more.
        self.jobs = mpsc::channel().0;
    }

    // Working.

    /// Lines without a translation, and lines whose speech is missing or old.
    fn left(&self) -> (Vec<u32>, Vec<u32>) {
        let Some(o) = &self.open else { return Default::default() };
        let ids = |f: &dyn Fn(&Line) -> bool| o.dub.lines.iter().filter(|l| f(l)).map(|l| l.id).collect();
        (ids(&|l| l.said.is_empty()), ids(&|l| !l.said.is_empty() && !o.dub.fresh(l)))
    }

    fn start(&mut self, kind: Kind, ids: Vec<u32>, cx: &mut Context<Self>) -> Option<Arc<AtomicBool>> {
        if self.doing.is_some() || self.open.is_none() {
            return None;
        }
        let stop = Arc::<AtomicBool>::default();
        self.doing = Some(Doing { kind, began: Instant::now(), part: None, ids, stop: stop.clone() });
        cx.notify();
        Some(stop)
    }

    fn work(&self, ids: Vec<u32>) -> Option<dubbing::Work> {
        let o = self.open.as_ref()?;
        Some(dubbing::Work { dir: o.dir.clone(), project: o.project.clone(), dub: o.dub.clone(), ids })
    }

    /// Runs on the thread that has the models.
    fn send(&mut self, stop: Arc<AtomicBool>, f: impl FnOnce(&mut Machine, &mut dyn FnMut(Step) -> bool) -> Result<bool, String> + Send + 'static, cx: &mut Context<Self>) {
        let outbox = self.outbox.clone();
        let job = Job::Do(Box::new(move |m| {
            let done = if stop.load(Relaxed) { Ok(false) } else { f(m, &mut |s| outbox.send_blocking(Report::Step(s)).is_ok() && !stop.load(Relaxed)) };
            if done.is_err() {
                m.rest();
            }
            let _ = outbox.send_blocking(Report::Done(done));
        }));
        if self.jobs.send(job).is_err() {
            self.doing = None;
            self.notice("Dubbing stopped working. Start the app again.", cx);
        }
    }

    pub fn translate(&mut self, names: String, cx: &mut Context<Self>) {
        self.edited(cx);
        let ids = self.left().0;
        if ids.is_empty() {
            return;
        }
        if Model::Writer.files(&self.data).is_none() || crate::engine::server(&self.data).is_err() {
            return cx.emit(DubEvent::Models);
        }
        let (Some(mut work), Some(stop)) = (self.work(ids.clone()), self.start(Kind::Translating, ids, cx)) else { return };
        self.send(stop, move |m, on| dubbing::translate(m, &mut work, &names, on), cx);
    }

    fn speak(&mut self, ids: Vec<u32>, cx: &mut Context<Self>) {
        self.edited(cx);
        let Some(o) = &self.open else { return };
        if ids.is_empty() {
            return;
        }
        if Model::Voices.files(&self.data).is_none() {
            return cx.emit(DubEvent::Models);
        }
        let own = o.dub.lines.iter().any(|l| ids.contains(&l.id) && o.dub.voice(l.who).is_none());
        if own && !o.dub.agreed {
            return self.notice("A voice can only be cloned with the person's agreement. Tick the box, or choose saved voices.", cx);
        }
        let voices = self.voices.clone();
        let (Some(work), Some(stop)) = (self.work(ids.clone()), self.start(Kind::Speaking, ids, cx)) else { return };
        self.send(stop, move |m, on| dubbing::speak(m, &work, &voices, on), cx);
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = &self.doing {
            d.stop.store(true, Relaxed);
        }
        cx.notify();
    }

    fn report(&mut self, r: Report, cx: &mut Context<Self>) {
        match r {
            Report::Step(Step::Loading) => {}
            Report::Step(Step::Part(part)) => {
                if let Some(d) = &mut self.doing {
                    d.part = Some(part);
                }
            }
            Report::Step(Step::Said(id, said)) => {
                // What was written by hand meanwhile stays.
                if let Some(l) = self.line(id).filter(|l| l.said.is_empty()) {
                    l.said = said;
                    self.changed(id, cx);
                }
            }
            Report::Step(Step::Made(id, made)) => {
                if let Some(l) = self.line(id) {
                    let old = l.made.replace(made);
                    if let (Some(old), Some(o)) = (old, &self.open) {
                        let _ = std::fs::remove_file(Dub::folder(&o.dir, &o.dub.to).join(old.file));
                    }
                    self.changed(id, cx);
                }
            }
            Report::Done(done) => {
                let one = self.doing.take().filter(|d| d.kind == Kind::Speaking && d.ids.len() == 1).map(|d| d.ids[0]);
                match done {
                    // A single line is heard at once.
                    Ok(true) => {
                        if let Some(id) = one.filter(|_| !self.is_playing()) {
                            self.play(Thing::New(id), cx);
                        }
                    }
                    Ok(false) => {}
                    Err(e) => self.notice(format!("Could not dub: {e}"), cx),
                }
            }
        }
        cx.notify();
    }

    fn line(&mut self, id: u32) -> Option<&mut Line> {
        self.open.as_mut()?.dub.lines.iter_mut().find(|l| l.id == id)
    }

    /// A line has other words or another sound: it may be taller, and the whole must be mixed anew.
    fn changed(&mut self, id: u32, cx: &mut Context<Self>) {
        if let Some(o) = &mut self.open {
            o.mix = None;
            if let Some(i) = o.dub.lines.iter().position(|l| l.id == id) {
                self.list.splice(i..i + 1, 1);
            }
        }
        self.touch(cx);
    }

    // Correcting.

    fn edit(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.edited(cx);
        let Some(said) = self.line(id).map(|l| l.said.clone()) else { return };
        let input = cx.new(|cx| TextareaState::new(window, cx).placeholder("Write what should be said").default_value(said));
        input.update(cx, |i, cx| i.focus(window, cx));
        let on = cx.subscribe(&input, |this, _, e: &InputEvent, cx| match e {
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.edited(cx),
            _ => cx.notify(),
        });
        self.editing = Some((id, input, on));
        self.changed_height(id);
        cx.notify();
    }

    fn changed_height(&self, id: u32) {
        if let Some(i) = self.open.as_ref().and_then(|o| o.dub.lines.iter().position(|l| l.id == id)) {
            self.list.splice(i..i + 1, 1);
        }
    }

    /// Keeps what was written.
    fn edited(&mut self, cx: &mut Context<Self>) {
        let Some((id, input, _)) = self.editing.take() else { return };
        let said = input.read(cx).value().split_whitespace().collect::<Vec<_>>().join(" ");
        self.changed_height(id);
        if let Some(l) = self.line(id).filter(|l| l.said != said) {
            l.said = said;
            if l.said.is_empty() {
                l.made = None;
            }
            self.changed(id, cx);
        }
        cx.notify();
    }

    fn cast(&mut self, who: u8, voice: Option<String>, cx: &mut Context<Self>) {
        self.casting = None;
        if let Some(o) = &mut self.open {
            o.dub.cast(who, voice);
        }
        self.touch(cx);
    }

    // Playing.

    fn is_playing(&self) -> bool {
        self.playing.as_ref().is_some_and(|p| p.1.is_playing())
    }

    fn play(&mut self, thing: Thing, cx: &mut Context<Self>) {
        let same = self.is_playing() && self.playing.as_ref().is_some_and(|p| p.0 == thing);
        self.playing = None;
        cx.notify();
        if same {
            return;
        }
        let Some(o) = &self.open else { return };
        let of = |id: u32| o.dub.lines.iter().find(|l| l.id == id);
        let whole = |wav: Wav| {
            let n = wav.frames() as u64;
            (Arc::new(wav), 0..n)
        };
        let sound: std::io::Result<(Arc<Wav>, Range<u64>)> = match thing {
            Thing::Old(id) => match of(id) {
                Some(l) => Ok((o.wav.clone(), l.from..l.to)),
                None => return,
            },
            Thing::New(id) => match of(id).and_then(|l| l.made.as_ref()) {
                Some(m) => Wav::open(Dub::folder(&o.dir, &o.dub.to).join(&m.file)).map(whole),
                None => return,
            },
            Thing::All => match &o.mix {
                Some(m) => Wav::open(m).map(whole),
                None => return self.mix(cx),
            },
        };
        let tracks = o.project.tracks && matches!(thing, Thing::Old(_));
        let started = sound.map_err(|e| e.to_string()).and_then(|(wav, range)| {
            let timeline = Arc::new(Timeline::new(vec![Clip::new(0, wav.frames() as u64)]));
            let mut player = Player::new(Mix { wav, timeline, tracks });
            player.play(range.start, range, false).map(|()| player)
        });
        match started {
            Ok(player) => self.playing = Some((thing, player)),
            Err(e) => self.notice(format!("Could not play: {e}"), cx),
        }
    }

    /// The place in the recording that is heard while the whole dub plays.
    fn at(&self) -> Option<u64> {
        self.playing.as_ref().filter(|p| p.0 == Thing::All && p.1.is_playing()).map(|p| p.1.at())
    }

    /// Runs beside the window and tells how far it is.
    fn behind<T: Send + 'static>(
        &mut self,
        kind: Kind,
        f: impl FnOnce(&dyn Fn(f32) -> bool) -> std::io::Result<T> + Send + 'static,
        then: impl FnOnce(&mut Self, std::io::Result<T>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(stop) = self.start(kind, vec![], cx) else { return };
        let (tell, told) = async_channel::unbounded();
        let halt = stop.clone();
        let work = cx.background_executor().spawn(async move {
            let last = std::cell::Cell::new(Instant::now());
            f(&|part| {
                if last.get().elapsed() > Duration::from_millis(100) {
                    last.set(Instant::now());
                    let _ = tell.try_send(part);
                }
                !halt.load(Relaxed)
            })
        });
        cx.spawn(async move |this, cx| {
            while let Ok(part) = told.recv().await {
                this.update(cx, |this, cx| {
                    if let Some(d) = &mut this.doing {
                        d.part = Some(part);
                    }
                    cx.notify();
                })
                .ok();
            }
            let done = work.await;
            this.update(cx, |this, cx| {
                this.doing = None;
                if !stop.load(Relaxed) {
                    then(this, done, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Mixes the whole dub, then plays it.
    fn mix(&mut self, cx: &mut Context<Self>) {
        let Some(o) = &self.open else { return };
        let (dir, project, dub) = (o.dir.clone(), o.project.clone(), o.dub.clone());
        let out = Dub::folder(&dir, &dub.to).join(format!("{MIX}{}.wav", ct_core::library::now()));
        let to = out.clone();
        let kept = o.dub.clone();
        self.behind(
            Kind::Mixing,
            move |go| {
                sweep(&dir, &dub);
                dubbing::sound(&dir, &project, &dub, &to, go)
            },
            move |this, done, cx| match done {
                Ok(()) => {
                    if let Some(o) = this.open.as_mut().filter(|o| o.dub == kept) {
                        o.mix = Some(out);
                        this.play(Thing::All, cx);
                    }
                }
                Err(e) => this.notice(format!("Could not mix: {e}"), cx),
            },
            cx,
        );
    }

    // Files.

    fn ask_path(&mut self, kind: &str, cx: &mut Context<Self>) {
        self.exporting = false;
        cx.notify();
        let Some(o) = &self.open else { return };
        let data = self.data.clone();
        let beside = o.project.origin.parent().filter(|p| p.is_dir() && !p.starts_with(&data));
        let documents = std::env::home_dir().map(|h| h.join("Documents")).filter(|p| p.is_dir());
        let folder = beside.map(Path::to_path_buf).or(documents).or_else(std::env::home_dir).unwrap_or_default();
        let kind = kind.to_string();
        let asked = cx.prompt_for_new_path(&folder, Some(&format!("{} ({}).{kind}", o.project.name, o.dub.to)));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut path))) = asked.await else { return };
            if path.extension().is_none_or(|e| !e.eq_ignore_ascii_case(&kind)) {
                path = PathBuf::from(format!("{}.{kind}", path.display()));
            }
            this.update(cx, |this, cx| this.write(path, cx)).ok();
        })
        .detach();
    }

    /// Writes the dub as the path ends: a video, MP3, WAV or SRT.
    pub fn write(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.edited(cx);
        let Some(o) = &self.open else { return };
        let (dir, project, dub) = (o.dir.clone(), o.project.clone(), o.dub.clone());
        let same = |p: &Path| p.canonicalize().is_ok_and(|a| path.canonicalize().is_ok_and(|b| a == b));
        if same(&project.origin) || same(&dir.join(&project.audio)) {
            return self.notice("That is the original recording. Choose another name.", cx);
        }
        let to = path.clone();
        self.behind(
            Kind::Exporting,
            move |go| dubbing::export(&dir, &project, &dub, &to, go),
            move |this, done, cx| match done {
                Ok(()) => this.notice(format!("Exported to {}", path.display()), cx),
                Err(e) => this.notice(format!("Could not export: {e}"), cx),
            },
            cx,
        );
    }

    #[cfg(feature = "pilot")]
    pub fn pilot_state(&self) -> gpui_pilot::serde_json::Value {
        use gpui_pilot::serde_json::json;
        let left = self.left();
        json!({
            "open": self.open.as_ref().map(|o| json!({
                "name": o.project.name, "to": o.dub.to, "video": o.video == Picture::Copied, "stuck": matches!(o.video, Picture::Stuck(_)), "agreed": o.dub.agreed, "under": o.dub.under,
                "cast": o.dub.cast,
                "lines": o.dub.lines.iter().map(|l| json!({
                    "id": l.id, "who": l.who, "from": l.from as f64 / f64::from(o.project.rate), "to": l.to as f64 / f64::from(o.project.rate), "text": l.text, "said": l.said,
                    "made": l.made.as_ref().map(|m| json!({ "file": m.file, "seconds": m.seconds, "speed": m.speed })), "fresh": o.dub.fresh(l),
                })).collect::<Vec<_>>(),
            })),
            "to_translate": left.0.len(),
            "to_speak": left.1.len(),
            "waiting": self.waiting.is_some(),
            "doing": self.busy().map(|b| b.0),
            "part": self.busy().and_then(|b| b.1),
            "playing": self.is_playing(),
        })
    }

    #[cfg(feature = "pilot")]
    pub fn pilot_line(&self) -> Option<Entity<TextareaState>> {
        self.editing.as_ref().map(|e| e.1.clone())
    }

    // Drawing.

    /// How fast a line would have to be spoken.
    fn speed(&self, i: usize, said: &str) -> f64 {
        let Some(o) = &self.open else { return 1.0 };
        let l = &o.dub.lines[i];
        let pace = o.paces.iter().find(|p| p.0 == l.who).map_or(14.0, |p| p.1);
        fit(natural(said, pace), o.dub.room(i, o.project.rate, o.project.frames)).1
    }

    fn head(&self, o: &Open, p: Palette, cx: &mut Context<Self>) -> Div {
        let idle = self.doing.is_none();
        let langs = LANGUAGES.into_iter().filter(|l| l.0 != o.project.lang).map(|(code, label)| {
            choice("dub-language", label, o.dub.to == code, p).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(o) = this.open.as_ref().filter(|o| o.dub.to != code && this.doing.is_none()) {
                    let (dir, name) = (o.dir.clone(), o.project.name.clone().into());
                    this.show(dir, name, Some(code.into()), cx);
                }
            }))
        });
        let langs: Vec<_> = langs.collect();
        let under = [("Silent", false), ("Quiet", true)].map(|(label, under)| {
            choice("original", label, o.dub.under == under, p).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(o) = &mut this.open {
                    o.dub.under = under;
                    o.mix = None;
                }
                this.touch(cx);
            }))
        });
        let people = o.dub.people();
        let several = people.len() > 1;
        let chips = people.into_iter().map(|who| {
            let known = name(who, &o.project.people).filter(|_| several).unwrap_or("Voice".into());
            let voice = o.dub.voice(who).cloned().unwrap_or("their own".into());
            div()
                .id(("cast", usize::from(who)))
                .relative()
                .h(px(24.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .rounded(px(5.0))
                .bg(p.control)
                .hover(|s| s.opacity(0.85))
                .child(div().size(px(7.0)).rounded_full().bg(speaker(who, p)))
                .child(format!("{known}: {voice}"))
                .tag("button", format!("cast-{who}"), format!("{known}: {voice}"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.casting = match this.casting.take() {
                        Some(_) => None,
                        None => Some((who, this.voices.list().into_iter().map(|v| v.name).collect())),
                    };
                    cx.notify();
                }))
                .when_some(self.casting.as_ref().filter(|c| c.0 == who), |s, (_, all)| s.child(self.cast_menu(who, all, p, cx)))
        });
        let chips: Vec<_> = chips.collect();
        let label = |s: &'static str| div().text_size(px(11.0)).text_color(p.secondary).child(s);
        let own = o.dub.people().iter().any(|w| o.dub.voice(*w).is_none());
        div().rounded(px(8.0)).bg(p.group).border_1().border_color(p.separator)
            .flex_none()
            .p(px(10.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(label("Into"))
                    .child(choices("dub-languages", p, langs).when(!idle, |s| s.opacity(0.5)))
                    .child(label("Original under the voices"))
                    .child(choices("originals", p, under.into())),
            )
            .child(div().flex().flex_wrap().items_center().gap(px(8.0)).child(label("Spoken by")).children(chips))
            .when(own, |s| {
                s.child(
                    div()
                        .child(Checkbox::new("dub-agreed").label("Everyone who speaks here agreed to have their voice cloned").checked(o.dub.agreed).on_click(cx.listener(|this, on: &bool, _, cx| {
                            if let Some(o) = &mut this.open {
                                o.dub.agreed = *on;
                            }
                            this.touch(cx);
                        })))
                        .tag("checkbox", "dub-agreed", "Everyone who speaks here agreed to have their voice cloned"),
                )
            })
            .when_some(if let Picture::Stuck(why) = o.video { Some(why) } else { None }, |s, why| s.child(label(why).tag("text", "no-video", why)))
            .when(o.cut, |s| s.child(label("The dub covers the whole recording, with the parts that were cut in the editor.")))
    }

    fn cast_menu(&self, who: u8, all: &[String], p: Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let row = |i: usize, label: String, voice: Option<String>, cx: &mut Context<Self>| {
            div()
                .id(("voice-choice", i))
                .h(px(26.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .rounded(px(5.0))
                .hover(|s| s.bg(p.control))
                .child(div().truncate().child(label.clone()))
                .tag("button", format!("voice-choice-{i}"), label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.cast(who, voice.clone(), cx);
                }))
        };
        let mut rows = vec![row(0, "Their own voice".into(), None, cx)];
        rows.extend(all.iter().enumerate().map(|(i, v)| row(i + 1, v.clone(), Some(v.clone()), cx)));
        deferred(self.menu("cast-menu", p, cx).top(px(28.0)).left_0().max_h(px(260.0)).overflow_y_scroll().children(rows))
    }

    fn menu(&self, id: &'static str, p: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id(id)
            .absolute()
            .w(px(220.0))
            .p(px(6.0))
            .rounded(px(8.0))
            .bg(if p.content == Palette::of(true).content { rgba(0x323234FF) } else { rgba(0xFFFFFFFF) })
            .border_1()
            .border_color(p.separator)
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                (this.casting, this.exporting) = (None, false);
                cx.notify();
            }))
    }

    fn export_menu(&self, o: &Open, p: Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let video = ct_audio::video::ending(&o.project.origin);
        let mut kinds = vec![("mp3", "icons/audio-lines.svg", "Audio, MP3"), ("wav", "icons/audio-lines.svg", "Audio, WAV"), ("srt", "icons/file-text.svg", "Subtitles, SRT")];
        if o.video == Picture::Copied {
            kinds.insert(0, (video, "icons/play.svg", "Video with the new sound"));
        }
        let rows = kinds.into_iter().map(|(kind, path, label)| {
            div()
                .id(kind)
                .h(px(28.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .rounded(px(5.0))
                .hover(|s| s.bg(p.control))
                .child(icon(path, 14.0, p.secondary))
                .child(label)
                .tag("button", format!("dub-{kind}"), label)
                .on_click(cx.listener(move |this, _, _, cx| this.ask_path(kind, cx)))
        });
        let rows: Vec<_> = rows.collect();
        deferred(self.menu("dub-export", p, cx).top_0().right(px(20.0)).children(rows))
    }

    /// What to do next, or what goes on.
    pub fn actions(&self, names: String, p: Palette, cx: &mut Context<Self>) -> Div {
        let bar = div().flex().items_center().gap(px(8.0));
        let Some(o) = &self.open else { return bar };
        if let Some(d) = &self.doing {
            let state: SharedString = match (d.kind, d.part) {
                _ if d.stop.load(Relaxed) => "Stopping…".into(),
                (_, Some(part)) => format!("{} {:.0}%", self.busy().map_or("", |b| b.0), part * 100.0).into(),
                (Kind::Translating | Kind::Speaking, None) if d.began.elapsed() > Duration::from_secs(8) => "Preparing the graphics card…".into(),
                (Kind::Translating | Kind::Speaking, None) => "Loading the model…".into(),
                _ => "Starting…".into(),
            };
            return bar
                .child(div().text_color(p.secondary).child(state))
                .child(button("stop-dub", "Cancel", p, false).on_click(cx.listener(|this, _, _, cx| this.cancel(cx))));
        }
        let (texts, sounds) = self.left();
        let made = o.dub.lines.iter().any(|l| l.made.is_some());
        let count = |verb: &str, n: usize| if n == o.dub.lines.len() { verb.to_string() } else { format!("{verb} {n} {}", if n == 1 { "Line" } else { "Lines" }) };
        let playing = self.at().is_some();
        let speak = sounds.clone();
        bar.when(made, |s| {
            s.child(
                tool("play-dub", if playing { "icons/pause.svg" } else { "icons/play.svg" }, if playing { "Stop" } else { "Hear the whole dub" }, playing, true, p)
                    .on_click(cx.listener(|this, _, _, cx| this.play(Thing::All, cx))),
            )
        })
        .when(!texts.is_empty(), |s| s.child(button("translate", count("Translate", texts.len()), p, true).on_click(cx.listener(move |this, _, _, cx| this.translate(names.clone(), cx)))))
        .when(!sounds.is_empty(), |s| s.child(button("speak-dub", count("Speak", sounds.len()), p, texts.is_empty()).on_click(cx.listener(move |this, _, _, cx| this.speak(speak.clone(), cx)))))
        .when(o.dub.lines.iter().any(|l| !l.said.is_empty()), |s| {
            s.child(button("export-dub", "Export…", p, texts.is_empty() && sounds.is_empty()).on_click(cx.listener(|this, _, _, cx| {
                this.exporting = !this.exporting;
                cx.notify();
            })))
        })
    }

    fn row(&self, i: usize, now: Option<u64>, p: Palette, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let _ = window;
        let Some((o, l)) = self.open.as_ref().and_then(|o| Some((o, o.dub.lines.get(i)?))) else { return div().into_any_element() };
        let id = l.id;
        let editing = self.editing.as_ref().filter(|e| e.0 == id).map(|e| e.1.clone());
        let said = editing.as_ref().map_or_else(|| l.said.clone(), |e| e.read(cx).value().to_string());
        let speed = if said.trim().is_empty() { 1.0 } else { self.speed(i, said.trim()) };
        let turn = i == 0 || o.dub.lines[i - 1].who != l.who;
        let who = name(l.who, &o.project.people).filter(|_| turn);
        let doing = self.doing.as_ref().is_some_and(|d| d.kind == Kind::Speaking && d.ids.contains(&id)) && !o.dub.fresh(l);
        let state = match &l.made {
            _ if speed > RUSHED + 0.005 => Some(("Too long, shorten it", p.error)),
            _ if doing => Some(("Waiting", p.secondary)),
            Some(_) if !o.dub.fresh(l) => Some(("Changed, speak it again", p.secondary)),
            _ => None,
        };
        let heard = now.is_some_and(|at| (l.from..l.to).contains(&at));
        let on = |t: Thing| self.is_playing() && self.playing.as_ref().is_some_and(|x| x.0 == t);
        let (old, new) = (on(Thing::Old(id)), on(Thing::New(id)));
        let ready = self.doing.is_none() && !l.said.is_empty();
        div()
            .w_full()
            .px(px(12.0))
            .py(px(8.0))
            .flex()
            .gap(px(10.0))
            .when(i > 0, |s| s.border_t_1().border_color(p.separator))
            .when(heard, |s| s.bg(p.selection))
            .child(div().w(px(44.0)).flex_none().pt(px(2.0)).text_size(px(11.0)).text_color(p.secondary).child(clock(l.from as f64 / f64::from(o.project.rate), 1.0)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when_some(who, |s, n| s.child(div().text_size(px(11.0)).text_color(speaker(l.who, p)).child(n)))
                    .child(div().text_size(px(12.0)).line_height(px(18.0)).text_color(p.secondary).child(l.text.clone()))
                    .child(match editing {
                        Some(input) => div().mt(px(2.0)).rounded(px(5.0)).border_1().border_color(p.accent).child(Textarea::new(&input).appearance(false).h(px(64.0))).into_any_element(),
                        None => div()
                            .id(("said", id as usize))
                            .cursor(CursorStyle::IBeam)
                            .text_size(px(14.0))
                            .line_height(px(21.0))
                            .rounded(px(4.0))
                            .hover(|s| s.bg(p.control))
                            .child(if l.said.is_empty() { div().text_color(p.secondary).child("Not translated") } else { div().child(l.said.clone()) })
                            .tag("line", format!("line-{i}"), l.said.clone())
                            .on_click(cx.listener(move |this, _, window, cx| this.edit(id, window, cx)))
                            .into_any_element(),
                    })
                    .when_some(state, |s, (text, color)| s.child(div().text_size(px(11.0)).text_color(color).child(text))),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_start()
                    .child(tool(format!("old-{i}"), if old { "icons/pause.svg" } else { "icons/volume-1.svg" }, "Hear the original", old, true, p).on_click(cx.listener(move |this, _, _, cx| this.play(Thing::Old(id), cx))))
                    .child(
                        tool(format!("new-{i}"), if new { "icons/pause.svg" } else { "icons/play.svg" }, "Hear the dub", new, l.made.is_some(), p)
                            .on_click(cx.listener(move |this, _, _, cx| this.play(Thing::New(id), cx))),
                    )
                    .child(tool(format!("again-{i}"), "icons/repeat.svg", "Speak this line again", false, ready, p).on_click(cx.listener(move |this, _, _, cx| {
                        if this.doing.is_none() {
                            this.speak(vec![id], cx);
                        }
                    }))),
            )
            .into_any_element()
    }

    fn message(&self, text: impl Into<SharedString>, ask: bool, p: Palette, cx: &mut Context<Self>) -> Div {
        let hint = |s: &'static str| div().text_size(px(11.0)).text_color(p.secondary).child(s);
        card(p)
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .child(icon("icons/languages.svg", 24.0, p.secondary))
            .child(div().text_color(p.secondary).child(text.into()))
            .when(ask, |s| {
                s.child(hint("A video or a sound, or choose Dub on a recording in the editor."))
                    .child(hint("Only dub people who agreed to have their voice cloned. Everything stays on this computer."))
                    .child(div().pt(px(6.0)).child(button("choose-dub", "Choose a File…", p, true).on_click(cx.listener(|_, _, _, cx| cx.emit(DubEvent::Choose)))))
            })
    }
}

/// Takes away sounds that no line uses any more.
fn sweep(dir: &Path, dub: &Dub) {
    for e in std::fs::read_dir(Dub::folder(dir, &dub.to)).into_iter().flatten().flatten() {
        let file = e.file_name();
        let Some(name) = file.to_str().filter(|n| n.ends_with(".wav") || n.ends_with(".part")) else { continue };
        if !dub.lines.iter().any(|l| l.made.as_ref().is_some_and(|m| m.file == name)) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Reads what is needed to dub. Nothing when there is no transcript yet.
fn open(dir: &Path, to: Option<String>) -> std::io::Result<Option<Open>> {
    let project = Library::load(dir)?;
    if !project.transcribed {
        return Ok(None);
    }
    let wav = Wav::open(dir.join(&project.audio))?;
    let known = |l: &String| *l != project.lang && LANGUAGES.iter().any(|k| k.0 == l);
    let to = to.or_else(|| Dub::latest(dir)).filter(known).unwrap_or_else(|| if project.lang == "pt" { "en".into() } else { "pt".into() });
    let mut dub = Dub::load(dir, &to)?.unwrap_or_else(|| Dub { version: 1, to, ..Default::default() });
    dub.renew(&project.words, project.rate);
    if dub.lines.is_empty() {
        return Err(std::io::Error::other("nobody speaks in this recording"));
    }
    for l in &mut dub.lines {
        l.made = l.made.take().filter(|m| Dub::folder(dir, &dub.to).join(&m.file).is_file());
    }
    sweep(dir, &dub);
    let paces = dub.people().into_iter().map(|w| (w, pace(&dub.lines, w, project.rate))).collect();
    let cut = project.clips.iter().map(Clip::len).sum::<u64>() != project.frames;
    let video = picture(&project.origin);
    Ok(Some(Open { dir: dir.into(), project, dub, wav: Arc::new(wav), video, cut, mix: None, paces }))
}

impl Render for DubView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(is_dark(window.appearance()));
        if self.is_playing() {
            window.request_animation_frame();
        } else {
            self.playing = None;
        }
        let page = div().size_full().relative().px(px(20.0)).pb(px(20.0)).flex().flex_col().gap(px(12.0));
        let Some(o) = &self.open else {
            return page.child(match (&self.opening_name, &self.waiting) {
                (Some(n), _) => self.message(format!("Opening {n}…"), false, p, cx),
                (_, Some((_, n))) => self.message(format!("Transcribing {n}. It opens here when that is done."), false, p, cx),
                _ => self.message("Nothing to dub yet", true, p, cx),
            });
        };
        let part = self.doing.as_ref().map(|d| d.part.unwrap_or(0.0));
        let now = self.at();
        page.child(self.head(o, p, cx))
            .child(
                card(p)
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .when_some(part, |s, part| s.child(div().absolute().top_0().left_0().right_0().h(px(2.0)).bg(p.control).child(div().h_full().w(relative(part)).bg(p.accent))))
                    .child(list(self.list.clone(), cx.processor(move |this, i, window, cx| this.row(i, now, p, window, cx))).size_full())
                    .vertical_scrollbar(&self.list),
            )
            .when(self.exporting, |s| s.child(self.export_menu(o, p, cx)))
    }
}
