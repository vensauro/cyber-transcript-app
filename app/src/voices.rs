//! The Voices page: the saved voices, and text spoken in them.

use crate::models::Model;
use crate::speak::{self, BEST, FAST, Job, Order, Report};
use crate::theme::{Palette, is_dark};
use crate::ui::{button, card, choice, choices, icon, tool};
use crate::view::clock;
use ct_audio::{Mix, Player, Wav};
use ct_core::{Clip, Take, Takes, Timeline, Voices};
use ct_speech::LANGUAGES;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_pilot::Tag;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub enum VoicesEvent {
    Notice(SharedString),
    /// Speech to open in the editor: its sound and what to call it.
    Edit(Take, PathBuf),
    /// The user wants the model.
    Models,
}

/// Something that can be played, and deleted.
#[derive(Clone, Debug, PartialEq)]
enum Thing {
    Voice(String),
    Take(u64),
}

struct Row {
    name: String,
    text: SharedString,
    seconds: f64,
}

struct Work {
    began: Instant,
    /// Nothing while the model loads.
    part: Option<f32>,
    stop: Arc<AtomicBool>,
}

pub struct VoicesView {
    data: PathBuf,
    pub store: Arc<Voices>,
    takes: Arc<Takes>,
    rows: Vec<Row>,
    made: Vec<Take>,
    /// Only the newest listing may be shown.
    listing: u64,
    pub picked: Option<String>,
    pub say: Entity<TextareaState>,
    lang: &'static str,
    fast: bool,
    work: Option<Work>,
    jobs: Option<mpsc::Sender<Job>>,
    thread: Option<JoinHandle<()>>,
    pub naming: Option<(String, Entity<InputState>, Subscription)>,
    /// What waits for a second click to be deleted.
    sure: Option<Thing>,
    playing: Option<(Thing, Player)>,
    _enter: Subscription,
}

impl EventEmitter<VoicesEvent> for VoicesView {}

impl VoicesView {
    pub fn new(data: &Path, window: &mut Window, cx: &mut Context<Self>) -> VoicesView {
        let takes = Arc::new(Takes { dir: data.join("speech") });
        let (jobs, inbox) = mpsc::channel();
        let (outbox, reports) = async_channel::unbounded();
        let (folder, to) = (data.to_path_buf(), takes.clone());
        let thread = std::thread::Builder::new()
            .name("speak".into())
            .spawn(move || speak::work(&folder, &to, &inbox, |r| outbox.send_blocking(r).is_ok()))
            .expect("a thread");
        cx.spawn(async move |this, cx| {
            while let Ok(r) = reports.recv().await {
                if this.update(cx, |this, cx| this.report(r, cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
        let say = cx.new(|cx| TextareaState::new(window, cx).placeholder("Write what the voice should say"));
        let enter = cx.subscribe(&say, |this, _, e: &InputEvent, cx| match e {
            InputEvent::PressEnter { secondary: true, .. } => this.speak(cx),
            _ => cx.notify(),
        });
        let mut v = VoicesView {
            data: data.to_path_buf(),
            store: Arc::new(Voices { dir: data.join("voices") }),
            takes,
            rows: vec![],
            made: vec![],
            listing: 0,
            picked: None,
            say,
            lang: "",
            fast: false,
            work: None,
            jobs: Some(jobs),
            thread: Some(thread),
            naming: None,
            sure: None,
            playing: None,
            _enter: enter,
        };
        v.look(cx);
        v
    }

    /// Reads the voices and the speech again.
    pub fn look(&mut self, cx: &mut Context<Self>) {
        self.listing += 1;
        let (ticket, store, takes) = (self.listing, self.store.clone(), self.takes.clone());
        let work = cx.background_executor().spawn(async move {
            let rows = store.list().into_iter().filter_map(|v| {
                let seconds = Wav::open(store.sound(&v.name)).ok()?.seconds();
                Some(Row { name: v.name, text: v.text.into(), seconds })
            });
            (rows.collect::<Vec<_>>(), takes.list())
        });
        cx.spawn(async move |this, cx| {
            let (rows, made) = work.await;
            this.update(cx, |this, cx| {
                if this.listing == ticket {
                    if !rows.iter().any(|r| Some(&r.name) == this.picked.as_ref()) {
                        this.picked = rows.first().map(|r| r.name.clone());
                    }
                    (this.rows, this.made) = (rows, made);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn notice(&self, s: impl Into<SharedString>, cx: &mut Context<Self>) {
        cx.emit(VoicesEvent::Notice(s.into()));
    }

    pub fn busy(&self) -> bool {
        self.work.is_some()
    }

    /// The part done, and nothing while the model loads.
    pub fn part(&self) -> Option<f32> {
        self.work.as_ref()?.part
    }

    /// To give other work to the thread that has the models.
    pub fn sender(&self) -> mpsc::Sender<Job> {
        self.jobs.clone().expect("open until the window closes")
    }

    /// The model was just downloaded, or is about to be removed.
    pub fn tell(&self, job: Job) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(job);
        }
    }

    // Speaking.

    fn speak(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        if Model::Voices.files(&self.data).is_none() {
            return cx.emit(VoicesEvent::Models);
        }
        let text = self.say.read(cx).value().trim().to_string();
        if !text.chars().any(char::is_alphanumeric) {
            return self.notice("Write what the voice should say first.", cx);
        }
        let Some(v) = self.rows.iter().find(|r| Some(&r.name) == self.picked.as_ref()) else {
            return self.notice("Choose a voice first.", cx);
        };
        let stop = Arc::<AtomicBool>::default();
        let order = Order {
            sound: self.store.sound(&v.name),
            words: v.text.to_string(),
            take: Take { voice: v.name.clone(), text, lang: self.lang.into(), ..Default::default() },
            steps: if self.fast { FAST } else { BEST },
            stop: stop.clone(),
        };
        if self.jobs.as_ref().is_none_or(|j| j.send(Job::Speak(order)).is_err()) {
            return self.notice("Speaking stopped working. Start the app again.", cx);
        }
        self.work = Some(Work { began: Instant::now(), part: None, stop });
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(w) = &self.work {
            w.stop.store(true, Relaxed);
        }
        cx.notify();
    }

    fn report(&mut self, r: Report, cx: &mut Context<Self>) {
        match r {
            Report::Part(part) => {
                if let Some(w) = &mut self.work {
                    w.part = Some(part);
                }
            }
            Report::Done(done) => {
                self.work = None;
                match done {
                    Ok(Some(t)) => {
                        let id = t.id;
                        self.made.insert(0, t);
                        // Heard at once, unless something else plays.
                        if !self.is_playing() {
                            self.play(Thing::Take(id), cx);
                        }
                    }
                    Ok(None) => {}
                    Err(e) => self.notice(format!("Could not speak: {e}"), cx),
                }
            }
        }
        cx.notify();
    }

    /// Ends the work and waits a moment for it, because the window closes.
    pub fn close(&mut self) {
        self.playing = None;
        if let Some(w) = &self.work {
            w.stop.store(true, Relaxed);
        }
        self.jobs = None;
        if let Some(t) = self.thread.take() {
            let began = Instant::now();
            while !t.is_finished() && began.elapsed() < Duration::from_secs(2) {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    // Playing.

    fn is_playing(&self) -> bool {
        self.playing.as_ref().is_some_and(|p| p.1.is_playing())
    }

    fn sound(&self, thing: &Thing) -> PathBuf {
        match thing {
            Thing::Voice(name) => self.store.sound(name),
            Thing::Take(id) => self.takes.sound(*id),
        }
    }

    fn mix(&self, thing: &Thing) -> std::io::Result<Mix> {
        let wav = Wav::open(self.sound(thing))?;
        let timeline = Arc::new(Timeline::new(vec![Clip::new(0, wav.frames() as u64)]));
        Ok(Mix { wav: Arc::new(wav), timeline, tracks: false })
    }

    /// Plays from the start, or stops what plays already.
    fn play(&mut self, thing: Thing, cx: &mut Context<Self>) {
        let same = self.is_playing() && self.playing.as_ref().is_some_and(|p| p.0 == thing);
        self.playing = None;
        cx.notify();
        if same {
            return;
        }
        let started = self.mix(&thing).map_err(|e| e.to_string()).and_then(|mix| {
            let mut player = Player::new(mix.clone());
            player.play(0, 0..mix.timeline.len(), false).map(|()| player)
        });
        match started {
            Ok(player) => self.playing = Some((thing, player)),
            Err(e) => self.notice(format!("Could not play: {e}"), cx),
        }
    }

    // Files.

    fn delete(&mut self, thing: Thing, cx: &mut Context<Self>) {
        if self.sure.as_ref() != Some(&thing) {
            self.sure = Some(thing);
            return cx.notify();
        }
        self.sure = None;
        // Windows keeps a file while it is being played.
        self.playing = None;
        let done = match &thing {
            Thing::Voice(name) => self.store.delete(name),
            Thing::Take(id) => self.takes.delete(*id),
        };
        if let Err(e) = done {
            self.notice(format!("Could not delete: {e}"), cx);
        }
        self.look(cx);
        cx.notify();
    }

    fn rename(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name.clone()));
        input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.select_all(window, cx);
        });
        let on = cx.subscribe(&input, |this, _, e: &InputEvent, cx| match e {
            InputEvent::PressEnter { .. } => this.renamed(cx),
            InputEvent::Blur => {
                this.naming = None;
                cx.notify();
            }
            _ => {}
        });
        self.naming = Some((name, input, on));
        cx.notify();
    }

    fn renamed(&mut self, cx: &mut Context<Self>) {
        let Some((from, input, _)) = self.naming.take() else { return };
        self.playing = None;
        match self.store.rename(&from, &input.read(cx).value()) {
            Ok(to) => {
                if self.picked.as_ref() == Some(&from) {
                    self.picked = Some(to);
                }
            }
            Err(e) => self.notice(format!("Could not rename: {e}"), cx),
        }
        self.look(cx);
        cx.notify();
    }

    fn export(&mut self, take: &Take, kind: &'static str, cx: &mut Context<Self>) {
        let documents = std::env::home_dir().map(|h| h.join("Documents")).filter(|p| p.is_dir());
        let folder = documents.or_else(std::env::home_dir).unwrap_or_default();
        let asked = cx.prompt_for_new_path(&folder, Some(&format!("{}.{kind}", ct_core::voices::clean(&title(take)))));
        let id = take.id;
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut path))) = asked.await else { return };
            if path.extension().is_none_or(|e| !e.eq_ignore_ascii_case(kind)) {
                path = PathBuf::from(format!("{}.{kind}", path.display()));
            }
            this.update(cx, |this, cx| this.write(id, path, cx)).ok();
        })
        .detach();
    }

    /// Writes speech as MP3 or WAV, as the path ends.
    pub fn write(&mut self, id: u64, path: PathBuf, cx: &mut Context<Self>) {
        if path.parent() == Some(&self.takes.dir) || path.parent() == Some(&self.store.dir) {
            return self.notice("The app keeps its own files there. Choose another folder.", cx);
        }
        let mix = self.mix(&Thing::Take(id));
        let to = path.clone();
        let work = cx.background_executor().spawn(async move {
            let mix = mix?;
            mix.export(0..mix.timeline.len(), &to, |_| true)
        });
        cx.spawn(async move |this, cx| {
            let done = work.await;
            this.update(cx, |this, cx| match done {
                Ok(()) => this.notice(format!("Exported to {}", path.display()), cx),
                Err(e) => this.notice(format!("Could not export: {e}"), cx),
            })
            .ok();
        })
        .detach();
    }

    #[cfg(feature = "pilot")]
    pub fn pilot_state(&self) -> gpui_pilot::serde_json::Value {
        gpui_pilot::serde_json::json!({
            "voices": self.rows.iter().map(|r| gpui_pilot::serde_json::json!({ "name": r.name, "text": r.text.as_ref(), "seconds": r.seconds })).collect::<Vec<_>>(),
            "picked": self.picked,
            "speech": self.made.iter().map(|t| gpui_pilot::serde_json::json!({ "id": t.id, "voice": t.voice, "text": t.text, "seconds": t.seconds })).collect::<Vec<_>>(),
            "speaking": self.busy(),
            "part": self.part(),
            "playing": self.is_playing(),
        })
    }

    // Drawing.

    fn trash(&self, id: String, thing: Thing, p: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let asked = self.sure.as_ref() == Some(&thing);
        let b = if asked {
            button(id, "Delete", p, false).bg(p.error).text_color(p.on_accent)
        } else {
            tool(id, "icons/trash.svg", "Delete", false, true, p)
        };
        b.on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.delete(thing.clone(), cx);
        }))
    }

    fn play_button(&self, id: String, thing: Thing, p: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let on = self.is_playing() && self.playing.as_ref().is_some_and(|x| x.0 == thing);
        tool(id, if on { "icons/pause.svg" } else { "icons/play.svg" }, if on { "Stop" } else { "Play" }, on, true, p).on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.play(thing.clone(), cx);
        }))
    }

    fn list(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let rows = self.rows.iter().enumerate().map(|(i, r)| {
            let on = self.picked.as_ref() == Some(&r.name);
            let (name, again) = (r.name.clone(), r.name.clone());
            let thing = Thing::Voice(r.name.clone());
            let asked = self.sure.as_ref() == Some(&thing);
            let naming = self.naming.as_ref().filter(|n| n.0 == r.name).map(|n| n.1.clone());
            div()
                .id(("voice", i))
                .group("voice")
                .h(px(48.0))
                .px(px(6.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .rounded(px(6.0))
                .when(on, |s| s.bg(p.selection))
                .when(!on, |s| s.hover(|s| s.bg(p.group)))
                .child(self.play_button(format!("play-voice-{i}"), thing.clone(), p, cx))
                .map(|s| match naming {
                    Some(input) => s.child(div().flex_1().child(Input::new(&input))),
                    None => s
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(div().truncate().child(r.name.clone()))
                                .child(div().text_size(px(11.0)).text_color(p.secondary).child(format!("{:.1} s", r.seconds))),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .when(!asked, |s| s.invisible().group_hover("voice", |s| s.visible()))
                                .child(tool(format!("rename-{i}"), "icons/pencil.svg", "Rename", false, true, p).on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.rename(again.clone(), window, cx);
                                })))
                                .child(self.trash(format!("delete-voice-{i}"), thing, p, cx)),
                        ),
                })
                .tag("voice", format!("voice-{i}"), r.name.clone())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.picked = Some(name.clone());
                    this.sure = None;
                    cx.notify();
                }))
        });
        let rows: Vec<_> = rows.collect();
        card(p).w(px(220.0)).flex_none().flex().flex_col().child(div().id("voices").flex_1().min_h_0().overflow_y_scroll().p(px(6.0)).flex().flex_col().gap(px(2.0)).children(rows)).child(
            div()
                .flex_none()
                .p(px(12.0))
                .border_t_1()
                .border_color(p.separator)
                .text_size(px(11.0))
                .text_color(p.secondary)
                .child("To add a voice, select a few seconds of one person in the editor."),
        )
    }

    fn composer(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let langs = [("", "Automatic")].into_iter().chain(LANGUAGES).map(|(code, name)| {
            choice("speak-language", name, self.lang == code, p).on_click(cx.listener(move |this, _, _, cx| {
                this.lang = code;
                cx.notify();
            }))
        });
        let langs = langs.collect();
        let speeds = [("Best", false), ("Fast", true)].map(|(name, fast)| {
            choice("quality", name, self.fast == fast, p).on_click(cx.listener(move |this, _, _, cx| {
                this.fast = fast;
                cx.notify();
            }))
        });
        let right = match &self.work {
            Some(w) => {
                let state = match w.part {
                    _ if w.stop.load(Relaxed) => "Stopping…".into(),
                    Some(part) => format!("{:.0}%", part * 100.0),
                    // The driver compiles its programs once after an update.
                    None if w.began.elapsed() > Duration::from_secs(4) => "Preparing the graphics card, only once…".into(),
                    None => "Loading the model…".into(),
                };
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(div().text_color(p.secondary).child(state))
                    .child(button("stop-speaking", "Cancel", p, false).on_click(cx.listener(|this, _, _, cx| this.cancel(cx))))
            }
            None if Model::Voices.files(&self.data).is_none() => div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(div().text_color(p.secondary).child("Needs a model"))
                .child(button("get-voices", "Open Models", p, true).on_click(cx.listener(|_, _, _, cx| cx.emit(VoicesEvent::Models)))),
            None => div().child(button("speak", "Speak", p, true).on_click(cx.listener(|this, _, _, cx| this.speak(cx)))),
        };
        card(p)
            .flex_none()
            .flex()
            .flex_col()
            .child(Textarea::new(&self.say).appearance(false).h(px(130.0)))
            .when_some(self.work.as_ref().map(|w| w.part.unwrap_or(0.0)), |s, part| s.child(div().h(px(2.0)).bg(p.control).child(div().h_full().w(relative(part)).bg(p.accent))))
            .child(
                div()
                    .p(px(10.0))
                    .border_t_1()
                    .border_color(p.separator)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(10.0))
                    .child(choices("languages", p, langs))
                    .child(choices("qualities", p, speeds.into()))
                    .child(right.flex_none().ml_auto()),
            )
    }

    fn speech(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        if self.made.is_empty() {
            return card(p).flex_1().min_h_0().flex().items_center().justify_center().text_color(p.secondary).child("What you make appears here.");
        }
        let rows = self.made.iter().enumerate().map(|(i, t)| {
            let (mp3, wav, edit) = (t.clone(), t.clone(), t.clone());
            div()
                .id(("take", t.id as usize))
                .px(px(8.0))
                .py(px(8.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .when(i > 0, |s| s.border_t_1().border_color(p.separator))
                .child(self.play_button(format!("play-{i}"), Thing::Take(t.id), p, cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(t.text.replace('\n', " ")))
                        .child(div().truncate().text_size(px(11.0)).text_color(p.secondary).child(format!("{}  ·  {}", t.voice, clock(t.seconds, 0.1)))),
                )
                .child(button(format!("mp3-{i}"), "MP3…", p, false).on_click(cx.listener(move |this, _, _, cx| this.export(&mp3, "mp3", cx))))
                .child(button(format!("wav-{i}"), "WAV…", p, false).on_click(cx.listener(move |this, _, _, cx| this.export(&wav, "wav", cx))))
                .child(tool(format!("edit-{i}"), "icons/audio-lines.svg", "Open in the editor", false, true, p).on_click(cx.listener(move |this, _, _, cx| {
                    this.playing = None;
                    cx.emit(VoicesEvent::Edit(edit.clone(), this.takes.sound(edit.id)));
                })))
                .child(self.trash(format!("delete-take-{i}"), Thing::Take(t.id), p, cx))
                .tag("speech", format!("speech-{i}"), t.text.clone())
        });
        let rows: Vec<_> = rows.collect();
        card(p).flex_1().min_h_0().child(div().id("speech").size_full().overflow_y_scroll().children(rows))
    }
}

/// What to call a recording made from speech: who says it, and how it begins.
pub fn title(t: &Take) -> String {
    let mut start: String = t.text.split_whitespace().take(6).collect::<Vec<_>>().join(" ").chars().take(40).collect();
    start.truncate(start.trim_end_matches(|c: char| !c.is_alphanumeric()).len());
    format!("{} - {start}", t.voice)
}

impl Render for VoicesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(is_dark(window.appearance()));
        if self.is_playing() {
            window.request_animation_frame();
        } else {
            self.playing = None;
        }
        let page = div().size_full().px(px(20.0)).pb(px(20.0)).flex().gap(px(12.0));
        if self.rows.is_empty() && self.made.is_empty() {
            let hint = |s: &'static str| div().text_size(px(11.0)).text_color(p.secondary).child(s);
            return page.child(
                card(p)
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(8.0))
                    .child(icon("icons/audio-waveform.svg", 24.0, p.secondary))
                    .child(div().text_color(p.secondary).child("No voices yet"))
                    .child(hint("Open a recording, select 5 to 15 seconds of one person, and choose New Voice."))
                    .child(hint("Only clone people who agreed to it. Everything stays on this computer.")),
            );
        }
        page.child(self.list(p, cx))
            .child(div().flex_1().min_w_0().flex().flex_col().gap(px(12.0)).child(self.composer(p, cx)).child(self.speech(p, cx)))
    }
}
