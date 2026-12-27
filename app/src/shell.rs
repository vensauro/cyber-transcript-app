//! The window: Hushpen's sidebar and toolbar around the views, and the work going on behind them.

#[cfg(feature = "pilot")]
mod pilot;
mod system;

use crate::bench::Bench;
use crate::dub::{DubEvent, DubView};
use crate::editor::{Editor, EditorEvent, Pane};
use crate::enhance::{self, Step, Want};
use crate::frame;
use crate::job::{self, Found, Heard};
use crate::models::{self, Model};
use crate::new_voice::{NewVoice, NewVoiceEvent};
use crate::recording::{RecordEvent, RecordView};
use crate::settings::{Settings, data_dir};
use crate::speak::Job;
use crate::theme::{self, Palette, ROW_HEIGHT, SIDEBAR_WIDTH, TOOLBAR_HEIGHT};
use crate::ui::{button, card, choice, choices, icon, tool};
use crate::view::clock;
use crate::voices::{VoicesEvent, VoicesView, title};
use ct_audio::{ENDINGS, Wav};
use ct_core::{Enhanced, Entry, Library, Place, Word, library::fold};
use ct_speech::LANGUAGES;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_pilot::Tag;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Start {
    pub file: Option<PathBuf>,
    pub report: Option<PathBuf>,
    pub data: Option<PathBuf>,
    pub pretend: Vec<PathBuf>,
}

#[derive(Clone, Copy, PartialEq)]
enum Area {
    Record,
    Editor,
    Voices,
    Library,
    Models,
    Settings,
}

const AREAS: [(Area, &str, &str); 6] = [
    (Area::Record, "Record", "icons/mic.svg"),
    (Area::Editor, "Editor", "icons/audio-lines.svg"),
    (Area::Voices, "Voices", "icons/audio-waveform.svg"),
    (Area::Library, "Library", "icons/library.svg"),
    (Area::Models, "Models", "icons/cpu.svg"),
    (Area::Settings, "Settings", "icons/settings.svg"),
];

/// A download going on.
struct Fetch {
    model: Model,
    part: f32,
    stop: Arc<AtomicBool>,
}

/// A transcription waiting or going on.
struct Listen {
    dir: PathBuf,
    name: SharedString,
    lang: String,
    words: Vec<Word>,
    part: Option<f32>,
    stop: Arc<AtomicBool>,
}

struct Order {
    dir: PathBuf,
    lang: String,
    names: String,
    /// The model that tells speakers apart.
    who: Option<PathBuf>,
    /// Words that are there already, when only the speakers are asked for.
    said: Option<Vec<Word>>,
    stop: Arc<AtomicBool>,
}

/// Work of the AI on a transcript, waiting or going on.
struct Help {
    dir: PathBuf,
    name: SharedString,
    want: Want,
    part: Option<f32>,
    stop: Arc<AtomicBool>,
}

enum Report {
    Heard(PathBuf, Heard),
    /// All the words, nothing when stopped, or why it failed.
    Done(PathBuf, Result<Option<Found>, String>),
    Helping(PathBuf, Want, Step),
    /// Whether it was done to the end, or why it failed.
    Helped(PathBuf, Want, Result<bool, String>),
}

pub struct Shell {
    area: Area,
    data: PathBuf,
    library: Arc<Library>,
    settings: Settings,
    entries: Rc<Vec<Entry>>,
    /// Only the newest listing and the newest file asked for may be shown.
    listing: u64,
    opening: u64,
    opening_name: Option<SharedString>,
    editor: Option<(Entity<Editor>, Subscription)>,
    record: Entity<RecordView>,
    voices: Entity<VoicesView>,
    dub: Entity<DubView>,
    /// The Voices area shows the dub, not the text to speech.
    dubbing: bool,
    /// The form for a voice from the selection in the editor.
    new_voice: Option<(Entity<NewVoice>, Subscription)>,
    fetches: Vec<Fetch>,
    /// The model whose removal waits for a second click.
    sure_model: Option<Model>,
    system: system::System,
    /// Files being brought in, with the seconds done and what stops them.
    importing: Vec<(u64, SharedString, f64, Arc<AtomicBool>)>,
    imports: u64,
    listens: Vec<Listen>,
    helps: Vec<Help>,
    orders: mpsc::Sender<Order>,
    outbox: async_channel::Sender<Report>,
    notice: Option<(SharedString, u64)>,
    notices: u64,
    /// The row whose deletion waits for a second click.
    sure: Option<PathBuf>,
    search: Entity<InputState>,
    names: Entity<InputState>,
    rows: UniformListScrollHandle,
    focus: FocusHandle,
    bench: Option<Rc<RefCell<Bench>>>,
    _subscriptions: Vec<Subscription>,
}

fn day(seconds: u64) -> String {
    use chrono::{DateTime, Local};
    DateTime::from_timestamp(seconds as i64, 0).map_or(String::new(), |t| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
}

/// Transcribes one recording after the other, for as long as the app runs.
fn listen(orders: mpsc::Receiver<Order>, reports: async_channel::Sender<Report>) {
    for o in orders {
        let done = (|| {
            if o.stop.load(Relaxed) {
                return Ok(None);
            }
            let p = Library::load(&o.dir).map_err(|e| e.to_string())?;
            let wav = Wav::open(o.dir.join(&p.audio)).map_err(|e| e.to_string())?;
            let on = |h| !o.stop.load(Relaxed) && reports.send_blocking(Report::Heard(o.dir.clone(), h)).is_ok();
            match (o.said, &o.who) {
                (Some(words), Some(who)) => job::speakers(&p, &wav, words, who, on),
                (_, who) => job::listen(&p, &wav, &o.lang, &o.names, who.as_deref(), on),
            }
        })();
        if reports.send_blocking(Report::Done(o.dir, done)).is_err() {
            return;
        }
    }
}

/// A line of a settings page.
fn row(p: Palette, label: &'static str, hint: impl Into<SharedString>, first: bool) -> Div {
    div()
        .min_h(px(ROW_HEIGHT))
        .px(px(12.0))
        .py(px(8.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .when(!first, |s| s.border_t_1().border_color(p.separator))
        .child(div().min_w_0().child(label).child(div().text_size(px(11.0)).text_color(p.secondary).child(hint.into())))
}

impl Shell {
    pub fn new(start: Start, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let data = start.data.or_else(data_dir).unwrap_or_else(|| PathBuf::from("data"));
        let library = Arc::new(Library { dir: data.join("library"), old: data.join("archives") });
        let settings = Settings::load(&data);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search every transcript"));
        let names = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Ana, Lobão, OmniVoice").default_value(settings.names.clone())
        });
        let record = cx.new(|cx| RecordView::new(library.clone(), settings.from, start.pretend, cx));
        let voices = cx.new(|cx| VoicesView::new(&data, window, cx));
        let dub = {
            let (store, jobs) = (voices.read(cx).store.clone(), voices.read(cx).sender());
            cx.new(|cx| DubView::new(&data, store, jobs, cx))
        };
        let subscriptions = vec![
            cx.subscribe_in(&dub, window, |this, _, e: &DubEvent, window, cx| match e {
                DubEvent::Notice(s) => this.say(s.clone(), cx),
                DubEvent::Choose => this.choose(true, window, cx),
                DubEvent::Listen(dir, name) => this.transcribe(dir.clone(), name.clone(), cx),
                DubEvent::Models => {
                    this.area = Area::Models;
                    this.say("Dubbing needs the AI engine and the language model to translate, and OmniVoice to speak. Download them here once.", cx);
                }
            }),
            cx.observe(&dub, |_, _, cx| cx.notify()),
            cx.subscribe_in(&voices, window, |this, _, e: &VoicesEvent, window, cx| match e {
                VoicesEvent::Notice(s) => this.say(s.clone(), cx),
                VoicesEvent::Models => {
                    this.area = Area::Models;
                    cx.notify();
                }
                VoicesEvent::Edit(take, sound) => this.edit_speech(title(take), take.lang.clone(), sound.clone(), window, cx),
            }),
            cx.observe(&voices, |_, _, cx| cx.notify()),
            cx.subscribe_in(&record, window, |this, record, e: &RecordEvent, window, cx| match e {
                RecordEvent::Start => {
                    let (lang, names) = (this.settings.lang.clone(), this.settings.names.clone());
                    record.update(cx, |r, cx| r.start(&lang, &names, cx));
                }
                RecordEvent::From(from) => {
                    this.settings.from = *from;
                    this.keep_settings(cx);
                }
                RecordEvent::Notice(s) => this.say(s.clone(), cx),
                RecordEvent::Done(dir, name) => {
                    this.list(cx);
                    this.transcribe(dir.clone(), name.clone(), cx);
                    // Whoever moved on to other work is not pulled away from it.
                    if this.area == Area::Record {
                        this.open(dir.clone(), name.clone(), window, cx);
                    }
                }
            }),
            cx.observe(&record, |_, _, cx| cx.notify()),
            cx.observe_window_appearance(window, |_, window, cx| {
                theme::apply(theme::is_dark(window.appearance()), cx);
                cx.notify();
            }),
            cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify()),
            cx.subscribe(&names, |this, names, e: &InputEvent, cx| {
                if let InputEvent::Change = e {
                    this.settings.names = names.read(cx).value().to_string();
                    this.keep_settings(cx);
                }
            }),
        ];
        let (orders, inbox) = mpsc::channel();
        let (outbox, reports) = async_channel::unbounded();
        let tell = outbox.clone();
        std::thread::Builder::new().name("listen".into()).spawn(move || listen(inbox, tell)).expect("a thread");
        cx.spawn(async move |this, cx| {
            while let Ok(r) = reports.recv().await {
                if this.update(cx, |this, cx| this.report(r, cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
        let me = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            me.update(cx, |this, cx| this.close(cx)).ok();
            true
        });
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut shell = Shell {
            area: if start.file.is_some() { Area::Editor } else { Area::Library },
            data,
            library,
            settings,
            entries: Rc::default(),
            listing: 0,
            opening: 0,
            opening_name: None,
            editor: None,
            record,
            voices,
            dub,
            dubbing: false,
            new_voice: None,
            fetches: vec![],
            sure_model: None,
            system: Default::default(),
            importing: vec![],
            imports: 0,
            listens: vec![],
            helps: vec![],
            orders,
            outbox,
            notice: None,
            notices: 0,
            sure: None,
            search,
            names,
            rows: UniformListScrollHandle::new(),
            focus,
            bench: start.report.map(|r| Rc::new(RefCell::new(Bench::new(r)))),
            _subscriptions: subscriptions,
        };
        #[cfg(feature = "pilot")]
        shell.pilot(window, cx);
        shell.list(cx);
        shell.recover(cx);
        let data = shell.data.clone();
        std::thread::spawn(move || crate::ffmpeg::sweep(&data));
        if let Some(file) = start.file {
            shell.bring_in(vec![file], false, window, cx);
        }
        shell
    }

    fn say(&mut self, s: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.notices += 1;
        let ticket = self.notices;
        self.notice = Some((s.into(), ticket));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(6)).await;
            this.update(cx, |this, cx| {
                if this.notice.as_ref().is_some_and(|n| n.1 == ticket) {
                    this.notice = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn keep_settings(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = self.settings.save(&self.data) {
            self.say(format!("Could not save the settings: {e}"), cx);
        }
        cx.notify();
    }

    /// What must not be lost when the window closes.
    fn close(&mut self, cx: &mut Context<Self>) {
        self.helps.iter().for_each(|h| h.stop.store(true, Relaxed));
        // An import or a download takes away what it wrote so far. That takes a moment.
        self.importing.iter().for_each(|i| i.3.store(true, Relaxed));
        self.system.fitting.iter().for_each(|f| f.stop.store(true, Relaxed));
        let until = Instant::now() + Duration::from_secs(2);
        let works = || self.importing.iter().any(|i| Arc::strong_count(&i.3) > 1) || self.system.fitting.iter().any(|f| Arc::strong_count(&f.works) > 1);
        while works() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        self.record.update(cx, |r, _| r.close());
        self.dub.update(cx, |d, _| d.close());
        self.voices.update(cx, |v, _| v.close());
        self.close_editor(cx);
    }

    /// Goes on with recordings that were left without their transcript.
    fn recover(&mut self, cx: &mut Context<Self>) {
        let library = self.library.clone();
        let work = cx.background_executor().spawn(async move { job::unfinished(&library) });
        cx.spawn(async move |this, cx| {
            let left = work.await;
            this.update(cx, |this, cx| {
                if !left.is_empty() {
                    this.list(cx);
                }
                for (dir, name) in left {
                    this.transcribe(dir, name.into(), cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Reads the library again.
    fn list(&mut self, cx: &mut Context<Self>) {
        self.listing += 1;
        let (ticket, library) = (self.listing, self.library.clone());
        let work = cx.background_executor().spawn(async move { library.list() });
        cx.spawn(async move |this, cx| {
            let entries = work.await;
            this.update(cx, |this, cx| {
                if this.listing == ticket {
                    this.entries = Rc::new(entries);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    // Bringing files in.

    /// Asks for files, to edit or to dub.
    fn choose(&mut self, dub: bool, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: !dub,
            prompt: Some("Import".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                this.update_in(cx, |this, window, cx| this.bring_in(paths, dub, window, cx)).ok();
            }
        })
        .detach();
    }

    /// Imports files one after the other. The first one opens; all are transcribed.
    fn bring_in(&mut self, paths: Vec<PathBuf>, dub: bool, window: &mut Window, cx: &mut Context<Self>) {
        for (i, path) in paths.into_iter().enumerate() {
            let name: SharedString = path.file_name().unwrap_or_default().to_string_lossy().into_owned().into();
            self.imports += 1;
            let id = self.imports;
            let stop = Arc::<AtomicBool>::default();
            self.importing.push((id, name.clone(), 0.0, stop.clone()));
            if i == 0 && !dub {
                self.area = Area::Editor;
                self.opening += 1;
                self.opening_name = Some(name.clone());
            }
            let ticket = self.opening;
            let (library, data) = (self.library.clone(), self.data.clone());
            let (tell, told) = async_channel::unbounded();
            let work = cx.background_executor().spawn(async move {
                let path = std::path::absolute(&path)?;
                if !path.is_file() {
                    return Err(std::io::Error::other("the file was not found"));
                }
                if let Some(dir) = library.made_from(&path) {
                    return Ok((dir, None));
                }
                let last = std::cell::Cell::new(Instant::now());
                let dir = job::bring_in(&library, &path, &crate::ffmpeg::first(&data), |s| {
                    if last.get().elapsed() > Duration::from_millis(150) {
                        last.set(Instant::now());
                        let _ = tell.try_send(s);
                    }
                    !stop.load(Relaxed)
                })?;
                Ok((dir, Some(ct_audio::video::sounds(&path).unwrap_or(1))))
            });
            cx.spawn_in(window, async move |this, cx| {
                while let Ok(s) = told.recv().await {
                    this.update(cx, |this, cx| {
                        if let Some(r) = this.importing.iter_mut().find(|r| r.0 == id) {
                            r.2 = s;
                        }
                        cx.notify();
                    })
                    .ok();
                }
                let done = work.await;
                this.update_in(cx, |this, window, cx| {
                    this.importing.retain(|r| r.0 != id);
                    let mine = i == 0 && this.opening == ticket;
                    match done {
                        Ok((dir, new)) => {
                            if let Some(sounds) = new {
                                if sounds > 1 {
                                    this.say(format!("{name} has {sounds} sound tracks. The main one was taken."), cx);
                                }
                                this.list(cx);
                                if this.bench.is_none() {
                                    this.transcribe(dir.clone(), name.clone(), cx);
                                }
                            }
                            if dub {
                                this.show_dub(dir, name, cx);
                            } else if mine {
                                this.open(dir, name, window, cx);
                            }
                        }
                        Err(e) => {
                            if mine && !dub {
                                this.opening_name = None;
                            }
                            if ct_audio::ffmpeg::is_missing(&e) {
                                this.show_settings(cx);
                            }
                            if e.kind() != std::io::ErrorKind::Interrupted {
                                this.say(format!("{name}: {e}"), cx);
                            }
                        }
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    /// Shows a recording line by line, to dub it.
    fn show_dub(&mut self, dir: PathBuf, name: SharedString, cx: &mut Context<Self>) {
        (self.area, self.dubbing) = (Area::Voices, true);
        // Corrections made a moment ago count.
        self.in_editor(&dir, cx, |e, _| e.flush());
        self.dub.update(cx, |d, cx| d.show(dir, name, None, cx));
        cx.notify();
    }

    // The editor.

    fn close_editor(&mut self, cx: &mut Context<Self>) {
        self.new_voice = None;
        if let Some((e, _)) = self.editor.take() {
            e.update(cx, |e, _| e.close());
        }
    }

    fn open(&mut self, dir: PathBuf, name: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.area = Area::Editor;
        self.sure = None;
        if let Some((e, _)) = &self.editor
            && e.read(cx).dir == dir
        {
            self.opening_name = None;
            let focus = e.read(cx).focus.clone();
            focus.focus(window, cx);
            return cx.notify();
        }
        self.close_editor(cx);
        self.opening += 1;
        self.opening_name = Some(name);
        let ticket = self.opening;
        let began = Instant::now();
        let from = dir.clone();
        let work = cx.background_executor().spawn(async move { job::open(&from) });
        cx.spawn_in(window, async move |this, cx| {
            let opened = work.await;
            this.update_in(cx, |this, window, cx| {
                if this.opening != ticket {
                    return;
                }
                this.opening_name = None;
                let (project, sound) = match opened {
                    Ok(o) => o,
                    Err(e) => return this.say(format!("Could not open: {e}"), cx),
                };
                let editor = cx.new(|cx| Editor::new(dir.clone(), project, sound, cx));
                if let Some(l) = this.listens.iter().find(|l| l.dir == dir) {
                    editor.update(cx, |e, cx| {
                        e.progress = Some(0.0);
                        if let Some(part) = l.part {
                            // Words that come only at the end leave the ones there in place.
                            if l.lang.is_empty() {
                                e.progress = Some(part);
                            } else {
                                e.hearing(l.lang.clone(), cx);
                                e.heard(&l.words, part, cx);
                            }
                        }
                    });
                }
                for h in this.helps.iter().filter(|h| h.dir == dir) {
                    editor.update(cx, |e, _| e.goes_on(h.want, h.part));
                }
                if let Some(b) = &this.bench {
                    b.borrow_mut().loaded = began.elapsed();
                    editor.update(cx, |e, _| e.bench = Some(b.clone()));
                }
                let on = cx.subscribe_in(&editor, window, |this, editor, e: &EditorEvent, window, cx| match e {
                    EditorEvent::Notice(s) => this.say(s.clone(), cx),
                    EditorEvent::Saved => this.list(cx),
                    EditorEvent::Speakers => this.find_speakers(editor, cx),
                    EditorEvent::Voice(sample) => this.ask_voice(sample.clone(), window, cx),
                    EditorEvent::Enhance(want) => this.enhance(editor, *want, cx),
                    EditorEvent::Enough(want) => {
                        let dir = editor.read(cx).dir.clone();
                        this.helps.iter().filter(|h| h.dir == dir && h.want == *want).for_each(|h| h.stop.store(true, Relaxed));
                    }
                    EditorEvent::Transcribe => {
                        let (dir, name) = (editor.read(cx).dir.clone(), editor.read(cx).name());
                        this.transcribe(dir, name, cx);
                    }
                });
                let focus = editor.read(cx).focus.clone();
                focus.focus(window, cx);
                this.editor = Some((editor, on));
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Shows the form for a new voice over the editor.
    fn ask_voice(&mut self, sample: job::Sample, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.voices.read(cx).store.clone();
        let form = cx.new(|cx| NewVoice::new(store, sample, window, cx));
        let on = cx.subscribe_in(&form, window, |this, _, e: &NewVoiceEvent, window, cx| {
            this.new_voice = None;
            match e {
                NewVoiceEvent::Closed => {
                    if let Some((e, _)) = &this.editor {
                        let focus = e.read(cx).focus.clone();
                        focus.focus(window, cx);
                    }
                }
                NewVoiceEvent::Saved(name) => {
                    (this.area, this.dubbing) = (Area::Voices, false);
                    this.voices.update(cx, |v, cx| {
                        v.picked = Some(name.clone());
                        v.say.update(cx, |s, cx| s.focus(window, cx));
                        v.look(cx);
                    });
                }
            }
            cx.notify();
        });
        self.new_voice = Some((form, on));
        cx.notify();
    }

    /// Opens speech that was made here as a recording of its own.
    fn edit_speech(&mut self, name: String, lang: String, sound: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let library = self.library.clone();
        let called: SharedString = name.clone().into();
        let work = cx.background_executor().spawn(async move {
            match library.made_from(&sound) {
                Some(dir) => Ok((dir, false)),
                None => job::adopt(&library, &sound, name).map(|dir| (dir, true)),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = work.await;
            this.update_in(cx, |this, window, cx| match done {
                Ok((dir, new)) => {
                    if new {
                        this.list(cx);
                        let lang = if lang.is_empty() { this.settings.lang.clone() } else { lang };
                        this.order(dir.clone(), called.clone(), lang, None, cx);
                    }
                    this.open(dir, called, window, cx);
                }
                Err(e) => this.say(format!("Could not open: {e}"), cx),
            })
            .ok();
        })
        .detach();
    }

    fn open_entry(&mut self, e: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        match &e.place {
            Place::Project(dir) => self.open(dir.clone(), e.name.clone().into(), window, cx),
            Place::Old(wav) => self.bring_in(vec![wav.clone()], false, window, cx),
        }
    }

    fn delete(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.sure = None;
        if self.editor.as_ref().is_some_and(|(e, _)| e.read(cx).dir == dir) {
            self.close_editor(cx);
        }
        self.dub.update(cx, |d, cx| d.forget(&dir, cx));
        for l in self.listens.iter().filter(|l| l.dir == dir) {
            l.stop.store(true, Relaxed);
        }
        self.helps.iter().filter(|h| h.dir == dir).for_each(|h| h.stop.store(true, Relaxed));
        let library = self.library.clone();
        cx.spawn(async move |this, cx| {
            // Windows keeps a file while anything still reads it.
            let mut done = Ok(());
            for _ in 0..40 {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                done = library.delete(&dir);
                if done.is_ok() {
                    break;
                }
            }
            this.update(cx, |this, cx| {
                if let Err(e) = done {
                    this.say(format!("Could not delete: {e}"), cx);
                }
                this.list(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    // Transcribing.

    fn find_speakers(&mut self, editor: &Entity<Editor>, cx: &mut Context<Self>) {
        if models::speakers(&self.data).is_none() {
            self.area = Area::Models;
            return self.say("Telling speakers apart needs a model. Download it here once.", cx);
        }
        let e = editor.read(cx);
        let (dir, name, words) = (e.dir.clone(), e.name(), e.all_words());
        self.order(dir, name, self.settings.lang.clone(), Some(words), cx);
    }

    fn transcribe(&mut self, dir: PathBuf, name: SharedString, cx: &mut Context<Self>) {
        self.order(dir, name, self.settings.lang.clone(), None, cx);
    }

    fn order(&mut self, dir: PathBuf, name: SharedString, lang: String, said: Option<Vec<Word>>, cx: &mut Context<Self>) {
        if self.listens.iter().any(|l| l.dir == dir) {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let order = Order {
            dir: dir.clone(),
            lang,
            names: self.settings.names.clone(),
            who: models::speakers(&self.data),
            said,
            stop: stop.clone(),
        };
        if self.orders.send(order).is_err() {
            return self.say("Transcription stopped working. Start the app again.", cx);
        }
        self.in_editor(&dir, cx, |e, cx| {
            e.progress = Some(0.0);
            cx.notify();
        });
        self.listens.push(Listen { dir, name, lang: String::new(), words: vec![], part: None, stop });
        cx.notify();
    }

    /// Has the AI look through a recording, on the thread that has the models.
    fn enhance(&mut self, editor: &Entity<Editor>, want: Want, cx: &mut Context<Self>) {
        let (dir, name) = (editor.read(cx).dir.clone(), editor.read(cx).name());
        if self.helps.iter().any(|h| h.dir == dir && h.want == want) {
            return;
        }
        if Model::Writer.files(&self.data).is_none() || crate::engine::server(&self.data).is_err() {
            self.area = Area::Models;
            return self.say("Corrections and notes need the AI engine and the language model. Download them here once.", cx);
        }
        let work = editor.read(cx).for_ai(self.settings.names.clone());
        let stop = Arc::<AtomicBool>::default();
        let (outbox, halt, from) = (self.outbox.clone(), stop.clone(), dir.clone());
        let job = Job::Do(Box::new(move |m| {
            let on = |s| outbox.send_blocking(Report::Helping(from.clone(), want, s)).is_ok() && !halt.load(Relaxed);
            let done = match want {
                _ if halt.load(Relaxed) => Ok(false),
                Want::Corrections => enhance::check(m, &work, on),
                Want::Notes => enhance::note(m, &work, &mut vec![], &on).map(|n| n.is_some_and(|n| on(Step::Written(n)))),
            };
            if done.is_err() {
                m.rest();
            }
            let _ = outbox.send_blocking(Report::Helped(from, want, done));
        }));
        if self.voices.read(cx).sender().send(job).is_err() {
            return self.say("The AI stopped working. Start the app again.", cx);
        }
        editor.update(cx, |e, cx| e.enhancing(want, cx));
        self.helps.push(Help { dir, name, want, part: None, stop });
        cx.notify();
    }

    /// Changes what the AI made of a recording that is not open.
    fn in_file(&mut self, dir: &Path, name: &str, f: impl FnOnce(&mut Enhanced), cx: &mut Context<Self>) {
        // It may have been deleted meanwhile.
        if !dir.join("project.json").is_file() {
            return;
        }
        let done = Enhanced::load(dir).and_then(|mut e| {
            f(&mut e);
            e.save(dir)
        });
        if let Err(e) = done {
            self.say(format!("{name}: could not save what the AI found: {e}"), cx);
        }
    }

    fn in_editor(&self, dir: &Path, cx: &mut Context<Self>, f: impl FnOnce(&mut Editor, &mut Context<Editor>)) -> bool {
        match &self.editor {
            Some((e, _)) if e.read(cx).dir == dir => {
                e.update(cx, f);
                true
            }
            _ => false,
        }
    }

    fn report(&mut self, r: Report, cx: &mut Context<Self>) {
        match r {
            Report::Heard(dir, Heard::Language(lang, sure)) => {
                if let Some(l) = self.listens.iter_mut().find(|l| l.dir == dir) {
                    l.lang = lang.clone();
                    l.part = Some(0.0);
                }
                if sure < 0.5 {
                    self.say("The language is hard to tell. If the text looks wrong, choose it in Settings.", cx);
                }
                self.in_editor(&dir, cx, |e, cx| e.hearing(lang, cx));
            }
            Report::Heard(dir, Heard::Words(words, part)) => {
                self.in_editor(&dir, cx, |e, cx| e.heard(&words, part, cx));
                if let Some(l) = self.listens.iter_mut().find(|l| l.dir == dir) {
                    l.words.extend(words);
                    l.part = Some(part);
                }
            }
            Report::Heard(dir, Heard::Part(part)) => {
                self.in_editor(&dir, cx, |e, cx| {
                    e.progress = Some(part);
                    cx.notify();
                });
                if let Some(l) = self.listens.iter_mut().find(|l| l.dir == dir) {
                    l.part = Some(part);
                }
            }
            Report::Helping(dir, want, step) => {
                let Some(h) = self.helps.iter_mut().find(|h| h.dir == dir && h.want == want) else { return };
                if let Step::Part(part) = step {
                    h.part = Some(part);
                }
                let name = h.name.clone();
                if self.in_editor(&dir, cx, |_, _| ()) {
                    self.in_editor(&dir, cx, |e, cx| e.enhanced(want, step, cx));
                } else {
                    match step {
                        Step::Found(some) if !some.is_empty() => self.in_file(&dir, &name, |e| some.into_iter().for_each(|c| e.propose(c)), cx),
                        Step::Written(notes) => self.in_file(&dir, &name, |e| e.notes = Some(notes), cx),
                        _ => {}
                    }
                }
            }
            Report::Helped(dir, want, done) => {
                let Some(i) = self.helps.iter().position(|h| h.dir == dir && h.want == want) else { return };
                let h = self.helps.remove(i);
                let whole = matches!(done, Ok(true));
                let shown = self.in_editor(&dir, cx, |e, cx| e.enhanced_all(want, whole, cx));
                if !shown && whole && want == Want::Corrections {
                    self.in_file(&dir, &h.name, Enhanced::finish, cx);
                }
                match done {
                    Err(e) => self.say(format!("{}: {e}", h.name), cx),
                    // Whoever moved on is told.
                    Ok(true) if self.area != Area::Editor || !shown => {
                        let what = if want == Want::Notes { "the notes are written" } else { "the corrections are ready" };
                        self.say(format!("{}: {what}.", h.name), cx);
                    }
                    _ => {}
                }
            }
            Report::Done(dir, done) => {
                let Some(i) = self.listens.iter().position(|l| l.dir == dir) else { return };
                let l = self.listens.remove(i);
                let good = matches!(done, Ok(Some(_)));
                match done {
                    Ok(Some(found)) => {
                        if found.asked && found.people.len() < 2 {
                            self.say("Only one person speaks here.", cx);
                        }
                        if self.in_editor(&dir, cx, |_, _| ()) {
                            self.in_editor(&dir, cx, |e, cx| e.heard_all(found, cx));
                        } else {
                            let saved = Library::load(&dir).and_then(|mut p| {
                                p.finish(found.lang, found.people);
                                if !found.asked {
                                    let mut e = Enhanced::load(&dir)?;
                                    e.forget();
                                    e.save(&dir)?;
                                }
                                p.words = found.words;
                                Library::save(&dir, &p)
                            });
                            if let Err(e) = saved {
                                self.say(format!("{}: could not save the transcript: {e}", l.name), cx);
                            }
                        }
                    }
                    Ok(None) => {
                        self.in_editor(&dir, cx, |e, _| e.progress = None);
                    }
                    Err(e) => {
                        self.in_editor(&dir, cx, |e, _| e.progress = None);
                        self.say(format!("{}: {e}", l.name), cx);
                    }
                }
                // A dub that waited for the words opens, wherever the user is now.
                if let Some((_, name)) = self.dub.read(cx).waiting.clone().filter(|w| w.0 == dir) {
                    if good {
                        self.in_editor(&dir, cx, |e, _| e.flush());
                        self.dub.update(cx, |d, cx| d.show(dir, name, None, cx));
                    } else {
                        self.dub.update(cx, |d, _| d.waiting = None);
                    }
                }
                self.list(cx);
            }
        }
        cx.notify();
    }

    // Drawing.

    fn sidebar(&self, p: Palette, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let items = AREAS.map(|(area, name, path)| {
            let on = self.area == area;
            div()
                .id(name)
                .h(px(28.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .rounded(px(6.0))
                .when(on, |s| s.bg(p.selection))
                .when(!on, |s| s.hover(|s| s.bg(theme::alpha(p.selection, p.selection.a * 0.6))))
                .child(icon(path, 16.0, if on { p.label } else { p.secondary }))
                .child(name)
                .tag("area", name, name)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.area = area;
                    this.sure_model = None;
                    match area {
                        Area::Settings => this.look_for_ffmpeg(cx),
                        Area::Record => this.record.update(cx, |r, cx| r.look(cx)),
                        Area::Voices => this.voices.update(cx, |v, cx| v.look(cx)),
                        _ => {}
                    }
                    let focus = match &this.editor {
                        Some((e, _)) if area == Area::Editor => e.read(cx).focus.clone(),
                        _ => this.focus.clone(),
                    };
                    focus.focus(window, cx);
                    cx.notify();
                }))
        });
        // What goes on, whatever view is open.
        let recording = self.record.read(cx).seconds().map(|s| {
            div()
                .id("recording")
                .px(px(8.0))
                .py(px(6.0))
                .rounded(px(6.0))
                .bg(p.group)
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(11.0))
                .child(div().size(px(7.0)).rounded_full().bg(p.error))
                .child(format!("Recording {}", clock(s, 1.0)))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.area = Area::Record;
                    cx.notify();
                }))
        });
        let imports: Vec<_> = self.importing.iter().take(5).map(|(id, name, s, stop)| {
            let id = *id;
            let state = if stop.load(Relaxed) { "Stopping…".into() } else { format!("Importing {}", clock(*s, 1.0)) };
            div()
                .px(px(8.0))
                .py(px(6.0))
                .rounded(px(6.0))
                .bg(p.group)
                .text_size(px(11.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(div().flex_1().min_w_0().child(div().truncate().child(name.clone())).child(div().text_color(p.secondary).child(state)))
                .child(button(format!("stop-import-{id}"), "Cancel", p, false).h(px(20.0)).px(px(8.0)).on_click(cx.listener(move |this, _, _, cx| {
                    this.importing.iter().filter(|i| i.0 == id).for_each(|i| i.3.store(true, Relaxed));
                    cx.notify();
                })))
        }).collect();
        let listens = self.listens.iter().map(|l| {
            let state = l.part.map_or("Waiting".into(), |p| format!("Transcribing {:.0}%", p * 100.0));
            (l.name.clone(), state, l.part)
        });
        let voices = self.voices.read(cx);
        let speaks = voices.busy().then(|| {
            let state = voices.part().map_or("Loading the model".into(), |p| format!("Speaking {:.0}%", p * 100.0));
            ("New speech".into(), state, voices.part())
        });
        let dub = self.dub.read(cx);
        let dubs = dub.busy().map(|(what, part)| (dub.name(), part.map_or("Waiting".into(), |p| format!("{what} {:.0}%", p * 100.0)), part));
        let helps = self.helps.iter().map(|h| (h.name.clone(), h.part.map_or("Waiting".into(), |p| format!("{} {:.0}%", h.want.doing(), p * 100.0)), h.part));
        let gets = self.fetches.iter().map(|f| (system::name_of(f.model).into(), format!("Downloading {:.0}%", f.part * 100.0), Some(f.part)));
        let fits = self.system.fitting.iter().map(|f| (f.of.into(), f.part.map_or(f.what.into(), |p| format!("{} {:.0}%", f.what, p * 100.0)), f.part));
        let work = listens.chain(speaks).chain(dubs).chain(helps).chain(gets).chain(fits).take(5).map(|(name, state, part)| {
            div()
                .px(px(8.0))
                .py(px(6.0))
                .rounded(px(6.0))
                .bg(p.group)
                .text_size(px(11.0))
                .child(div().truncate().child(name))
                .child(div().text_color(p.secondary).child(state))
                .when_some(part, |s, part| {
                    s.child(div().mt(px(4.0)).h(px(2.0)).rounded(px(1.0)).bg(p.control).child(div().h_full().w(relative(part)).rounded(px(1.0)).bg(p.accent)))
                })
        });
        let work: Vec<_> = work.collect();
        div()
            .w(px(SIDEBAR_WIDTH))
            .flex_none()
            .h_full()
            .bg(p.sidebar)
            .flex()
            .flex_col()
            .child(
                frame::drags(div(), window)
                    .h(px(TOOLBAR_HEIGHT))
                    .flex_none()
                    .px(px(16.0))
                    .flex()
                    .items_center()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Cyber Transcript"),
            )
            .child(div().px(px(8.0)).flex().flex_col().gap(px(2.0)).children(items))
            .child(div().flex_1())
            .child(div().p(px(8.0)).flex().flex_col().gap(px(4.0)).children(imports).children(work).children(recording))
    }

    fn toolbar(&self, p: Palette, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let title = AREAS.iter().find(|a| a.0 == self.area).map_or("", |a| a.1);
        let editor = self.editor.as_ref().map(|e| e.0.clone()).filter(|_| self.area == Area::Editor);
        let dub = Some(self.dub.clone()).filter(|_| self.area == Area::Voices && self.dubbing);
        let name = match (&editor, &dub) {
            (Some(e), _) => e.read(cx).name(),
            (_, Some(d)) => d.read(cx).name(),
            _ => "".into(),
        };
        let modes = [("Text to Speech", false), ("Dub", true)].map(|(label, on)| {
            choice("mode", label, self.dubbing == on, p).on_click(cx.listener(move |this, _, _, cx| {
                this.dubbing = on;
                cx.notify();
            }))
        });
        // Both switches stand where the window is dragged by. Without `occlude`, Windows keeps their clicks.
        let modes = (self.area == Area::Voices).then(|| choices("modes", p, modes.into()).occlude());
        let panes = editor.as_ref().map(|e| {
            let now = e.read(cx).pane;
            let all = [("Transcript", Pane::Text), ("Corrections", Pane::Corrections), ("Notes", Pane::Notes)].map(|(label, pane)| {
                let e = e.clone();
                choice("pane", label, now == pane, p).on_click(move |_, _, cx| {
                    e.update(cx, |e, cx| {
                        e.pane = pane;
                        cx.notify();
                    });
                    cx.refresh_windows();
                })
            });
            choices("panes", p, all.into()).occlude()
        });
        let names = self.settings.names.clone();
        let actions = dub.filter(|d| d.read(cx).dir().is_some()).map(|d| d.update(cx, |d, cx| d.actions(names, p, cx)));
        let again = self.area == Area::Voices && self.dubbing && self.dub.read(cx).dir().is_some() && self.dub.read(cx).busy().is_none();
        let max = if window.is_maximized() { "icons/window-restore.svg" } else { "icons/window-maximize.svg" };
        let control = |id: &'static str, path, area| {
            let close = area == WindowControlArea::Close;
            div()
                .id(id)
                .w(px(44.0))
                .h(px(34.0))
                .flex()
                .items_center()
                .justify_center()
                .window_control_area(area)
                .hover(|s| s.bg(if close { rgba(0xE81123FF) } else { p.control }))
                .child(icon(path, 14.0, p.label))
        };
        div()
            .h(px(TOOLBAR_HEIGHT))
            .flex_none()
            .pl(px(20.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                frame::drags(div(), window)
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .children(modes)
                    .children(panes)
                    .child(div().min_w_0().truncate().text_color(p.secondary).child(name)),
            )
            .children(actions)
            .when(again, |s| s.child(button("import-dub", "Other File…", p, false).on_click(cx.listener(|this, _, w, cx| this.choose(true, w, cx)))))
            .when_some(editor, |s, e| {
                let me = cx.entity();
                let (dir, called) = (e.read(cx).dir.clone(), e.read(cx).name());
                let (undo, redo) = e.read(cx).can_undo();
                let (a, b, c, d) = (e.clone(), e.clone(), e.clone(), e.clone());
                s.when(e.read(cx).needs_words(), |s| {
                    s.child(button("listen", "Transcribe", p, false).on_click(move |_, _, cx| d.update(cx, |_, cx| cx.emit(EditorEvent::Transcribe))))
                })
                .when(e.read(cx).needs_people(), |s| {
                    let e = e.clone();
                    s.child(button("speakers", "Find Speakers", p, false).on_click(move |_, _, cx| e.update(cx, |_, cx| cx.emit(EditorEvent::Speakers))))
                })
                .child(tool("undo", "icons/undo-2.svg", "Undo (Ctrl+Z)", false, undo, p).on_click(move |_, _, cx| a.update(cx, |e, cx| e.undo(cx))))
                .child(tool("redo", "icons/redo-2.svg", "Redo (Ctrl+Y)", false, redo, p).on_click(move |_, _, cx| b.update(cx, |e, cx| e.redo(cx))))
                .child(button("dub", "Dub…", p, false).on_click(move |_, _, cx| me.update(cx, |this, cx| this.show_dub(dir.clone(), called.clone(), cx))))
                .child(button("export", "Export…", p, true).on_click(move |_, _, cx| c.update(cx, |e, cx| e.toggle_export(cx))))
            })
            .when(matches!(self.area, Area::Editor | Area::Library), |s| {
                s.child(button("import", "Import…", p, false).on_click(cx.listener(|this, _, w, cx| this.choose(false, w, cx))))
            })
            .when(frame::is_ours(window), |s| {
                s.child(
                    div()
                        .h_full()
                        .flex()
                        .items_start()
                        .child(control("min", "icons/window-minimize.svg", WindowControlArea::Min).on_click(|_, w, _| w.minimize_window()))
                        .child(control("max", max, WindowControlArea::Max).on_click(|_, w, _| w.zoom_window()))
                        .child(control("close", "icons/window-close.svg", WindowControlArea::Close).on_click(cx.listener(|this, _, w, cx| {
                            this.close(cx);
                            w.remove_window();
                        }))),
                )
            })
    }

    fn message(&self, p: Palette, text: impl Into<SharedString>, hint: &'static str, ask: bool, cx: &mut Context<Self>) -> Div {
        div().flex_1().p(px(20.0)).pt_0().child(
            card(p)
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .child(div().text_color(p.secondary).child(text.into()))
                .when(!hint.is_empty(), |s| s.child(div().text_size(px(11.0)).text_color(p.secondary).child(hint)))
                .when(ask, |s| {
                    s.child(div().pt(px(6.0)).child(button("choose", "Choose Files…", p, true).on_click(cx.listener(|this, _, w, cx| this.choose(false, w, cx)))))
                }),
        )
    }

    fn library(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        const ROW: f32 = 58.0;
        const HINT: &str = "Audio and video: MP3, M4A, WAV, Opus, FLAC, MP4, MKV and more. With ffmpeg also AVI, WMV and others. The originals are never changed.";
        if self.entries.is_empty() {
            return self.message(p, "Drop recordings here", HINT, true, cx);
        }
        let query = fold(self.search.read(cx).value().trim());
        let found: Rc<Vec<(usize, SharedString)>> =
            Rc::new(self.entries.iter().enumerate().filter_map(|(i, e)| Some((i, e.find(&query)?.into()))).collect());
        let (entries, rows, sure) = (self.entries.clone(), found.clone(), self.sure.clone());
        let me = cx.entity();
        div()
            .flex_1()
            .min_h_0()
            .px(px(20.0))
            .pb(px(20.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(div().flex_none().child(Input::new(&self.search).prefix(icon("icons/search.svg", 14.0, p.secondary)).cleanable(true)))
            .child(
                card(p).flex_1().min_h_0().relative().when(found.is_empty(), |s| {
                    s.flex().items_center().justify_center().child(div().text_color(p.secondary).child("Nothing found."))
                }).child(
                    uniform_list("rows", found.len(), move |range, _, _| {
                        range
                            .map(|row| {
                                let (index, near) = &rows[row];
                                let e = &entries[*index];
                                let (open, shown) = (e.clone(), me.clone());
                                let dir = match &e.place {
                                    Place::Project(d) => Some(d.clone()),
                                    Place::Old(_) => None,
                                };
                                let asked = dir.is_some() && dir == sure;
                                let me = me.clone();
                                div()
                                    .id(row)
                                    .group("row")
                                    .h(px(ROW))
                                    .w_full()
                                    .px(px(12.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(12.0))
                                    .border_b_1()
                                    .border_color(p.separator)
                                    .hover(|s| s.bg(p.group))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .child(div().truncate().child(e.name.clone()))
                                            .child(div().truncate().text_size(px(11.0)).text_color(p.secondary).child(if near.is_empty() { "No text yet".into() } else { near.clone() })),
                                    )
                                    .when_some(dir, |s, dir| {
                                        s.child(
                                            div()
                                                .id("delete")
                                                .h(px(24.0))
                                                .px(px(6.0))
                                                .flex()
                                                .items_center()
                                                .rounded(px(5.0))
                                                .when(!asked, |s| s.invisible().group_hover("row", |s| s.visible()).child(icon("icons/trash.svg", 14.0, p.secondary)))
                                                .when(asked, |s| s.bg(p.error).text_color(p.on_accent).child("Delete edits and transcript"))
                                                .hover(|s| s.opacity(0.8))
                                                .tag("button", format!("delete-{row}"), if asked { "Delete edits and transcript" } else { "Delete" })
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    let dir = dir.clone();
                                                    me.update(cx, |this, cx| {
                                                        if asked {
                                                            this.delete(dir, cx);
                                                        } else {
                                                            this.sure = Some(dir);
                                                            cx.notify();
                                                        }
                                                    });
                                                }),
                                        )
                                    })
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(px(11.0))
                                            .text_color(p.secondary)
                                            .flex()
                                            .flex_col()
                                            .items_end()
                                            .child(day(e.created))
                                            .child(if e.seconds > 0.0 { clock(e.seconds, 1.0) } else { "Old app".into() }),
                                    )
                                    .tag("recording", format!("row-{row}"), e.name.clone())
                                    .on_click(move |_, window, cx| shown.update(cx, |this, cx| this.open_entry(&open, window, cx)))
                            })
                            .collect::<Vec<_>>()
                    })
                    .track_scroll(&self.rows)
                    .size_full(),
                )
                .vertical_scrollbar(&self.rows),
            )
    }

    fn get_model(&mut self, model: Model, cx: &mut Context<Self>) {
        if self.fetches.iter().any(|f| f.model == model) {
            return;
        }
        let stop = Arc::<AtomicBool>::default();
        self.fetches.push(Fetch { model, part: 0.0, stop: stop.clone() });
        let (data, halt) = (self.data.clone(), stop.clone());
        let (tell, told) = async_channel::unbounded();
        let work = cx.background_executor().spawn(async move {
            let mut last = Instant::now();
            model.get(&data, |part| {
                if last.elapsed() > Duration::from_millis(100) {
                    last = Instant::now();
                    let _ = tell.try_send(part);
                }
                !halt.load(Relaxed)
            })
        });
        cx.spawn(async move |this, cx| {
            while let Ok(part) = told.recv().await {
                this.update(cx, |this, cx| {
                    if let Some(f) = this.fetches.iter_mut().find(|f| f.model == model) {
                        f.part = part;
                    }
                    cx.notify();
                })
                .ok();
            }
            let done = work.await;
            this.update(cx, |this, cx| {
                this.fetches.retain(|f| f.model != model);
                match (done, model) {
                    (Ok(()), Model::Speakers) => this.say("New transcripts now show who speaks. For older ones use Find Speakers in the editor.", cx),
                    (Ok(()), Model::Voices) => {
                        this.voices.read(cx).tell(Job::Warm);
                        this.say("Voices can speak now.", cx);
                    }
                    (Ok(()), Model::Writer) => this.say("The AI can now correct transcripts, write notes and translate dubs.", cx),
                    (Err(_), _) if stop.load(Relaxed) => {}
                    (Err(e), _) => this.say(format!("Could not download: {e}"), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn remove_model(&mut self, model: Model, cx: &mut Context<Self>) {
        if self.sure_model.take() != Some(model) {
            self.sure_model = Some(model);
            return cx.notify();
        }
        if model != Model::Speakers {
            if self.voices.read(cx).busy() || self.dub.read(cx).busy().is_some() || !self.helps.is_empty() {
                return self.say("It is working right now. Try again after that.", cx);
            }
            self.voices.read(cx).tell(Job::Rest);
        }
        let data = self.data.clone();
        cx.spawn(async move |this, cx| {
            // Windows keeps the files until the model is unloaded.
            let mut done = Ok(());
            for _ in 0..40 {
                done = model.remove(&data);
                if done.is_ok() {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(100)).await;
            }
            this.update(cx, |this, cx| {
                if let Err(e) = done {
                    this.say(format!("Could not remove it: {e}"), cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn models(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let buttons = |model: Model, id: &str, cx: &mut Context<Self>| {
            if let Some(f) = self.fetches.iter().find(|f| f.model == model) {
                let stop = f.stop.clone();
                return div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(div().text_color(p.secondary).child(format!("{:.0}%", f.part * 100.0)))
                    .child(button(format!("stop-{id}"), "Cancel", p, false).on_click(move |_, _, _| stop.store(true, Relaxed)));
            }
            let missing = model.missing(&self.data);
            if missing > 0 {
                return div().child(
                    button(format!("get-{id}"), format!("Download, {} MB", missing / 1_000_000), p, true)
                        .on_click(cx.listener(move |this, _, _, cx| this.get_model(model, cx))),
                );
            }
            if model.is_borrowed(&self.data) {
                return div().text_color(p.secondary).child("From your models folder");
            }
            let asked = self.sure_model == Some(model);
            div().child(
                button(format!("remove-{id}"), if asked { "Remove from this computer" } else { "Remove" }, p, false)
                    .when(asked, |s| s.bg(p.error).text_color(p.on_accent))
                    .on_click(cx.listener(move |this, _, _, cx| this.remove_model(model, cx))),
            )
        };
        let speakers = buttons(Model::Speakers, "speakers", cx).flex_none();
        let voices = buttons(Model::Voices, "omnivoice", cx).flex_none();
        let writer = buttons(Model::Writer, "writer", cx).flex_none();
        let engine = self.engine_row(p, false, cx);
        div().flex_1().px(px(20.0)).child(
            card(p)
                .child(row(p, "Transcription", "tinyasr. Portuguese, English, Spanish and Italian.", true).child(div().flex_none().text_color(p.secondary).child("Inside the app")))
                .child(row(p, "Who speaks", "Nemotron 3 Diarization by NVIDIA. Tells up to eight people apart, on this computer.", false).child(speakers))
                .child(row(p, "Voices", "OmniVoice by k2-fsa. Speaks in a cloned voice, on this computer. Not for commercial use.", false).child(voices))
                .child(row(p, "Writing", crate::models::WRITER_ABOUT, false).child(writer))
                .child(engine),
        )
    }

    fn settings(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let langs = [("", "Automatic")].into_iter().chain(LANGUAGES).map(|(code, name)| {
            let on = self.settings.lang == code;
            div()
                .id(name)
                .h(px(22.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .rounded(px(4.0))
                .when(on, |s| s.bg(p.accent).text_color(p.on_accent))
                .child(name)
                .tag("language", name, name)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.lang = code.into();
                    this.keep_settings(cx);
                }))
        });
        let langs: Vec<_> = langs.collect();
        div().flex_1().px(px(20.0)).child(
            card(p)
                .child(row(p, "Language", "What new recordings are transcribed in. One language for each recording.", true).child(
                    div().flex_none().p(px(1.0)).flex().rounded(px(5.0)).bg(p.control).children(langs),
                ))
                .child(row(p, "Names and special words", "Written right more often when listed here, with commas between.", false).child(
                    div().w(px(320.0)).flex_none().child(Input::new(&self.names)),
                ))
                .child(row(p, "Library folder", "Edits and transcripts. Original recordings stay where they are.", false).child(
                    button("folder", "Show", p, false).on_click(cx.listener(|this, _, _, cx| {
                        let _ = std::fs::create_dir_all(&this.library.dir);
                        cx.reveal_path(&this.library.dir);
                    })),
                )),
        )
        .child(self.system_rows(p, cx))
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(theme::is_dark(window.appearance()));
        let body = match self.area {
            Area::Editor => match (&self.opening_name, &self.editor) {
                (Some(name), _) => self.message(p, format!("Opening {name}…"), "", false, cx),
                (None, Some((e, _))) => div().flex_1().min_h_0().child(e.clone()),
                (None, None) => self.message(p, "Drop a recording here", "Or choose one in the Library.", true, cx),
            },
            Area::Library => self.library(p, cx),
            Area::Settings => self.settings(p, cx),
            Area::Record => div().flex_1().min_h_0().child(self.record.clone()),
            Area::Models => self.models(p, cx),
            Area::Voices if self.dubbing => div().flex_1().min_h_0().child(self.dub.clone()),
            Area::Voices => div().flex_1().min_h_0().child(self.voices.clone()),
        };
        div()
            .size_full()
            .relative()
            .flex()
            .bg(p.content)
            .text_color(p.label)
            .font_family(theme::FONT)
            .font_weight(FontWeight::MEDIUM)
            .text_size(px(13.0))
            .track_focus(&self.focus)
            // A click beside the editor, as on its toolbar, leaves the keyboard with it.
            .on_any_mouse_down(cx.listener(|this, _, window, cx| {
                if this.area == Area::Editor
                    && let Some((e, _)) = &this.editor
                    && !window.default_prevented()
                {
                    let focus = e.read(cx).focus.clone();
                    focus.focus(window, cx);
                    window.prevent_default();
                }
            }))
            .on_drop(cx.listener(|this, files: &ExternalPaths, window, cx| {
                let known = |p: &PathBuf| p.extension().is_some_and(|e| ENDINGS.iter().any(|k| e.eq_ignore_ascii_case(k)));
                let (mut good, bad): (Vec<_>, Vec<_>) = files.paths().iter().cloned().partition(known);
                if !bad.is_empty() {
                    this.say(format!("{} files are not audio or video and were left out.", bad.len()), cx);
                }
                if !good.is_empty() {
                    // What is dropped on the dub page is dubbed.
                    let dub = this.area == Area::Voices && this.dubbing;
                    if dub {
                        good.truncate(1);
                    }
                    this.bring_in(good, dub, window, cx);
                }
            }))
            .child(self.sidebar(p, window, cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(self.toolbar(p, window, cx))
                    .child(body)
                    .when_some(self.new_voice.as_ref().filter(|_| self.area == Area::Editor), |s, (form, _)| s.child(form.clone())),
            )
            .children(self.leaving(p, cx))
            .when_some(self.notice.clone(), |s, (text, _)| {
                // Hushpen's floating dark pill.
                s.child(
                    div().absolute().bottom(px(44.0)).left(px(SIDEBAR_WIDTH)).right_0().flex().justify_center().child(
                        div()
                            .max_w(px(640.0))
                            .px(px(14.0))
                            .py(px(7.0))
                            .rounded(px(16.0))
                            .bg(rgba(0x000000E6))
                            .border_1()
                            .border_color(rgba(0xFFFFFF2E))
                            .text_color(rgba(0xFFFFFFE6))
                            .child(text),
                    ),
                )
            })
    }
}
