//! What touches the computer itself: the AI engine, the folder of other apps' models, the entry in the
//! Start menu, and the removal of everything.

use super::*;
use crate::engine::{self, Engine, Package};
use crate::remove::{self, Item};
use crate::{menu, models as store};
use gpui_kit::component::checkbox::Checkbox;

/// Work on the engine that goes on.
pub struct Fitting {
    pub what: &'static str,
    pub part: Option<f32>,
    stop: Arc<AtomicBool>,
}

/// The removal, from its first question on.
#[derive(Default)]
pub struct Leaving {
    /// What there is, and whether it goes. Nothing while it is being counted.
    items: Option<Vec<(Item, bool)>>,
    going: bool,
    trouble: Option<SharedString>,
}

#[derive(Default)]
pub struct System {
    pub fitting: Option<Fitting>,
    newer: Option<Package>,
    /// The removal of the engine waits for a second click.
    sure: bool,
    pub leaving: Option<Leaving>,
}

/// Bytes as people read them.
fn amount(bytes: u64) -> String {
    match bytes {
        0..1_000 => format!("{bytes} bytes"),
        1_000..1_000_000 => format!("{} KB", bytes / 1_000),
        1_000_000..1_000_000_000 => format!("{} MB", bytes / 1_000_000),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

fn hint(p: Palette, text: impl Into<SharedString>) -> Div {
    div().text_size(px(11.0)).text_color(p.secondary).child(text.into())
}

impl Shell {
    /// Whether models work right now, so nothing under them may change.
    fn models_busy(&self, cx: &Context<Self>) -> bool {
        self.voices.read(cx).busy() || self.dub.read(cx).busy().is_some() || !self.helps.is_empty()
    }

    // The engine.

    /// Does work for the engine beside the window, and tells how far it is.
    fn fit<T: Send + 'static>(
        &mut self,
        what: &'static str,
        cx: &mut Context<Self>,
        work: impl FnOnce(&Path, &mut dyn FnMut(f32) -> bool) -> Result<T, String> + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        if self.system.fitting.is_some() {
            return;
        }
        self.system.sure = false;
        let stop = Arc::<AtomicBool>::default();
        self.system.fitting = Some(Fitting { what, part: None, stop: stop.clone() });
        let (data, halt) = (self.data.clone(), stop.clone());
        let (tell, told) = async_channel::unbounded();
        let work = cx.background_executor().spawn(async move {
            let mut last = Instant::now();
            work(&data, &mut |part| {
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
                    if let Some(f) = &mut this.system.fitting {
                        f.part = Some(part);
                    }
                    cx.notify();
                })
                .ok();
            }
            let done = work.await;
            this.update(cx, |this, cx| {
                this.system.fitting = None;
                match done {
                    Ok(x) => then(this, x, cx),
                    Err(_) if stop.load(Relaxed) => {}
                    Err(e) => this.say(format!("The AI engine: {e}"), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn get_engine(&mut self, cx: &mut Context<Self>) {
        let work = |data: &Path, on: &mut dyn FnMut(f32) -> bool| engine::get(data, &engine::tested(), on).and_then(|v| Engine::switch(data, v));
        self.fit("Downloading", cx, work, |this, (), cx| {
            let more = if Model::Writer.files(&this.data).is_none() { " It still needs the language model above." } else { "" };
            this.say(format!("The AI engine is ready.{more}"), cx);
        });
    }

    fn look_for_engine(&mut self, cx: &mut Context<Self>) {
        let Some(e) = Engine::load(&self.data) else { return };
        self.fit(
            "Checking",
            cx,
            move |_, _| engine::newer(&e.used.tag),
            |this, found, cx| {
                if found.is_none() {
                    this.say("The AI engine is the newest stable version.", cx);
                }
                this.system.newer = found;
            },
        );
    }

    /// Downloads a newer engine, and uses it only when it opens the model and answers.
    fn update_engine(&mut self, to: Package, cx: &mut Context<Self>) {
        if Model::Writer.files(&self.data).is_none() {
            return self.say("A new engine is tested with the language model. Download that first.", cx);
        }
        if self.models_busy(cx) {
            return self.say("It is working right now. Try again after that.", cx);
        }
        let jobs = self.voices.read(cx).sender();
        let name = to.name.clone();
        let work = move |data: &Path, on: &mut dyn FnMut(f32) -> bool| {
            let v = engine::get(data, &to, &mut *on)?;
            let server = v.server(data).ok_or("a part of it is gone, perhaps taken by an antivirus.")?;
            let (tell, told) = mpsc::channel();
            let halt = Arc::<AtomicBool>::default();
            let stop = halt.clone();
            let test = Job::Do(Box::new(move |m| {
                let done = m.try_engine(&server, || !stop.load(Relaxed));
                m.rest();
                let _ = tell.send(done);
            }));
            jobs.send(test).map_err(|_| "it could not be tested")?;
            let good = loop {
                match told.recv_timeout(Duration::from_millis(100)) {
                    Ok(done) => break done,
                    Err(mpsc::RecvTimeoutError::Timeout) if on(1.0) => {}
                    Err(mpsc::RecvTimeoutError::Timeout) => halt.store(true, Relaxed),
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        break Err("it could not be tested".into());
                    }
                }
            };
            match good {
                Ok(true) => Engine::switch(data, v),
                Ok(false) => {
                    engine::drop_version(data);
                    Err("stopped".into())
                }
                Err(e) => {
                    engine::drop_version(data);
                    Err(format!("the new version did not pass its test, so the one before stays. {e}"))
                }
            }
        };
        self.fit("Updating", cx, work, move |this, (), cx| {
            this.system.newer = None;
            this.say(format!("The AI engine is now version {name}. You can go back to the one before."), cx);
        });
    }

    /// Changes the files of the engine once nothing runs from them.
    fn change_engine(&mut self, what: &'static str, f: impl FnOnce(&Path) -> Result<(), String> + Send + 'static, cx: &mut Context<Self>) {
        if self.models_busy(cx) {
            return self.say("It is working right now. Try again after that.", cx);
        }
        self.system.newer = None;
        let (tell, told) = mpsc::channel::<()>();
        self.voices.read(cx).tell(Job::Do(Box::new(move |m| {
            m.rest();
            let _ = tell.send(());
        })));
        let work = move |data: &Path, _: &mut dyn FnMut(f32) -> bool| {
            let _ = told.recv_timeout(Duration::from_secs(20));
            f(data)
        };
        self.fit(what, cx, work, |this, (), cx| match Engine::load(&this.data) {
            Some(e) => this.say(format!("The AI engine is now version {}.", e.used.name), cx),
            None => this.say("The AI engine is gone from this computer.", cx),
        });
    }

    pub fn engine_row(&self, p: Palette, first: bool, cx: &mut Context<Self>) -> Div {
        let now = Engine::load(&self.data);
        let whole = now.as_ref().is_some_and(|e| e.used.server(&self.data).is_some());
        let about = match &now {
            Some(e) => format!("llama.cpp {} ({}), {}. Runs the language model, as a program of its own.", e.used.name, e.used.tag, amount(e.used.bytes())),
            None => "llama.cpp by ggml.ai. Runs the language model, as a program of its own.".into(),
        };
        let side = div().flex_none().flex().items_center().gap(px(8.0));
        let side = if let Some(f) = &self.system.fitting {
            let stop = f.stop.clone();
            let text = f.part.map_or(format!("{}…", f.what), |x| if x < 1.0 { format!("{:.0}%", x * 100.0) } else { "Testing…".into() });
            side.child(div().text_color(p.secondary).child(text))
                .when(f.part.is_some(), |s| s.child(button("stop-engine", "Cancel", p, false).on_click(move |_, _, _| stop.store(true, Relaxed))))
        } else if let Some(e) = now.filter(|_| whole) {
            let newer = self.system.newer.clone();
            let sure = self.system.sure;
            side.when_some(e.before.filter(|v| v.server(&self.data).is_some()), |s, v| {
                s.child(
                    button("engine-back", format!("{} {}", if engine::number(&v.tag) > engine::number(&e.used.tag) { "Use" } else { "Go Back to" }, v.name), p, false)
                        .on_click(cx.listener(|this, _, _, cx| this.change_engine("Changing", Engine::back, cx))),
                )
            })
            .map(|s| match newer {
                Some(n) => {
                    let label = format!("Update to {}, {}", n.name, amount(n.bytes));
                    s.child(button("engine-update", label, p, true).on_click(cx.listener(move |this, _, _, cx| this.update_engine(n.clone(), cx))))
                }
                None => s.child(button("engine-look", "Check for Update", p, false).on_click(cx.listener(|this, _, _, cx| this.look_for_engine(cx)))),
            })
            .child(
                button("remove-engine", if sure { "Remove from this computer" } else { "Remove" }, p, false).when(sure, |s| s.bg(p.error).text_color(p.on_accent)).on_click(
                    cx.listener(|this, _, _, cx| {
                        if std::mem::replace(&mut this.system.sure, true) {
                            this.system.sure = false;
                            this.change_engine("Removing", |data| engine::remove(data).map_err(|e| format!("could not remove it: {e}")), cx);
                        }
                        cx.notify();
                    }),
                ),
            )
        } else {
            let label = if now_is_damaged(&self.data) { "Download Again" } else { "Download" };
            side.child(button("get-engine", format!("{label}, {}", amount(engine::tested().bytes)), p, true).on_click(cx.listener(|this, _, _, cx| this.get_engine(cx))))
        };
        row(p, "AI engine", about, first).child(side)
    }

    // Settings.

    fn choose_models(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Use this folder".into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = paths.await
                && let Some(dir) = paths.pop()
            {
                this.update(cx, |this, cx| this.use_models(Some(dir), cx)).ok();
            }
        })
        .detach();
    }

    pub fn use_models(&mut self, dir: Option<PathBuf>, cx: &mut Context<Self>) {
        self.settings.models = dir;
        self.keep_settings(cx);
        // The next work finds its files anew.
        self.voices.read(cx).tell(Job::Rest);
        let found: Vec<_> = Model::ALL.into_iter().filter(|m| m.is_borrowed(&self.data)).map(name_of).collect();
        if self.settings.models.is_some() {
            self.say(if found.is_empty() { "No model this app can use is in that folder.".into() } else { format!("Found there: {}.", found.join(", ")) }, cx);
        }
    }

    pub fn system_rows(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let chosen = self.settings.models.is_some();
        let folder = store::folder(&self.data);
        let shown = match &folder {
            Some(f) if chosen => f.display().to_string(),
            Some(f) => format!("{} (from LM Studio)", f.display()),
            None => "None. LM Studio was not found on this computer.".into(),
        };
        let there = menu::is_there();
        let place = if cfg!(windows) { "Start menu" } else { "app menu" };
        let app = if there { format!("It is in the {place}.") } else { format!("One program, without an installer. Install puts it in the {place}, from where it is now.") };
        card(p)
            .mt(px(12.0))
            .child(
                row(p, "Folder of downloaded models", format!("Models here are used where they are, and never changed or removed. {shown}"), true).child(
                    div()
                        .flex_none()
                        .flex()
                        .gap(px(8.0))
                        .when(chosen, |s| s.child(button("models-auto", "Automatic", p, false).on_click(cx.listener(|this, _, _, cx| this.use_models(None, cx)))))
                        .child(button("models-folder", "Choose…", p, false).on_click(cx.listener(|this, _, _, cx| this.choose_models(cx)))),
                ),
            )
            .child(
                row(p, "This app", app, false).child(
                    div()
                        .flex_none()
                        .flex()
                        .gap(px(8.0))
                        .child(button("install", if there { format!("Take out of the {place}") } else { "Install".into() }, p, !there).on_click(cx.listener(
                            move |this, _, _, cx| {
                                let done = if there { menu::uninstall() } else { menu::install() };
                                match done {
                                    Ok(()) if there => cx.notify(),
                                    Ok(()) => this.say(format!("Cyber Transcript is in the {place} now."), cx),
                                    Err(e) => this.say(format!("Could not change the {place}: {e}"), cx),
                                }
                            },
                        )))
                        .child(button("remove-app", "Remove Cyber Transcript…", p, false).on_click(cx.listener(|this, _, _, cx| this.ask_to_leave(cx)))),
                ),
            )
    }

    // Leaving.

    fn ask_to_leave(&mut self, cx: &mut Context<Self>) {
        self.system.leaving = Some(Leaving::default());
        let data = self.data.clone();
        // A big library takes a moment to count.
        let work = cx.background_executor().spawn(async move { remove::items(&data, &std::env::temp_dir()) });
        cx.spawn(async move |this, cx| {
            let items = work.await;
            this.update(cx, |this, cx| {
                if let Some(l) = &mut this.system.leaving {
                    l.items = Some(items.into_iter().map(|i| (i.clone(), !i.own)).collect());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn leave(&mut self, cx: &mut Context<Self>) {
        let busy = self.models_busy(cx)
            || self.record.read(cx).seconds().is_some()
            || self.system.fitting.is_some()
            || !(self.fetches.is_empty() && self.listens.is_empty() && self.importing.is_empty());
        let Some(l) = &mut self.system.leaving else { return };
        let Some(items) = l.items.as_ref().filter(|_| !l.going) else { return };
        if busy && l.trouble.is_none() {
            return self.say("The app is still recording, downloading or working. Stop that first.", cx);
        }
        let items: Vec<Item> = items.iter().filter(|i| i.1).map(|i| i.0.clone()).collect();
        (l.going, l.trouble) = (true, None);
        // Everything is saved and lets go of its files, as when the window closes.
        self.close(cx);
        // A model that was used a moment ago is still open.
        let (tell, told) = mpsc::channel::<()>();
        self.voices.read(cx).tell(Job::Do(Box::new(move |m| {
            m.rest();
            let _ = tell.send(());
        })));
        let data = self.data.clone();
        let work = cx.background_executor().spawn(async move {
            let _ = told.recv_timeout(Duration::from_secs(20));
            remove::remove(&items, &data)?;
            let exe = remove::program().ok_or("the app does not know where its program is")?;
            remove::remove_program(&exe).map_err(|e| format!("{}: {e}", exe.display()))
        });
        cx.spawn(async move |this, cx| {
            let done = work.await;
            this.update(cx, |this, cx| match done {
                Ok(()) => cx.quit(),
                Err(e) => {
                    if let Some(l) = &mut this.system.leaving {
                        (l.going, l.trouble) = (false, Some(e.into()));
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The question before the removal, over the whole window.
    pub fn leaving(&self, p: Palette, cx: &mut Context<Self>) -> Option<Div> {
        let l = self.system.leaving.as_ref()?;
        let line = |item: &Item| {
            let place = |p: &PathBuf| hint_path(p);
            let more = item.paths.len().saturating_sub(3);
            div()
                .flex_1()
                .min_w_0()
                .child(item.what)
                .children(item.paths.iter().take(3).map(|x| hint(p, place(x))))
                .when(more > 0, |s| s.child(hint(p, format!("and {more} more"))))
        };
        let size = |n: u64| div().flex_none().text_color(p.secondary).child(amount(n));
        let list = |own: bool, cx: &mut Context<Self>| -> Vec<Stateful<Div>> {
            let all = l.items.iter().flatten().enumerate().filter(|(_, i)| i.0.own == own);
            all.map(|(n, (item, on))| {
                let on = *on;
                let s = div().id(("leave", n)).px(px(12.0)).py(px(6.0)).flex().items_start().gap(px(10.0)).border_t_1().border_color(p.separator);
                let s = s.when(own, |s| {
                    let tick = Checkbox::new(("leave-tick", n)).checked(on).on_click(cx.listener(move |this, on: &bool, _, cx| {
                        if let Some(i) = this.system.leaving.as_mut().filter(|l| !l.going).and_then(|l| l.items.as_mut()).and_then(|i| i.get_mut(n)) {
                            i.1 = *on;
                        }
                        cx.notify();
                    }));
                    s.child(div().flex_none().child(tick).tag("checkbox", format!("leave-{n}"), item.what))
                });
                s.child(line(item)).child(size(item.bytes))
            })
            .collect()
        };
        let (apps, own) = (list(false, cx), list(true, cx));
        let program = remove::program();
        let title = |text: &'static str| div().px(px(12.0)).py(px(8.0)).font_weight(FontWeight::SEMIBOLD).child(text);
        let stays: Vec<&str> = l.items.iter().flatten().filter(|i| !i.1).map(|i| i.0.what).collect();
        let stays = if stays.is_empty() {
            "None of your recordings or voices stay on this computer.".into()
        } else {
            format!("This stays: {}, in {}.", stays.join("; "), self.data.display())
        };
        let also = "Models of other apps, such as LM Studio, stay too, and so do files you exported or imported.";
        let body = div()
            .id("leaving-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(card(p).child(title("This is deleted")).children(apps).when_some(program, |s, exe| {
                let bytes = remove::size(&exe);
                s.child(
                    div()
                        .px(px(12.0))
                        .py(px(6.0))
                        .flex()
                        .gap(px(10.0))
                        .border_t_1()
                        .border_color(p.separator)
                        .child(div().flex_1().min_w_0().child("The program itself").child(hint(p, hint_path(&exe))))
                        .child(size(bytes)),
                )
            }))
            .when(!own.is_empty(), |s| s.child(card(p).mt(px(12.0)).child(title("Your own work. Tick what should be deleted too. It cannot be brought back.")).children(own)))
            .child(div().pt(px(10.0)).child(hint(p, stays)).child(hint(p, also)));
        let total: u64 = l.items.iter().flatten().filter(|i| i.1).map(|i| i.0.bytes).sum::<u64>() + remove::program().map_or(0, |exe| remove::size(&exe));
        let own_too = l.items.iter().flatten().any(|i| i.1 && i.0.own);
        let (ready, begun) = (l.items.is_some() && !l.going, l.going || l.trouble.is_some());
        let label = if l.going {
            "Removing…".into()
        } else if own_too {
            format!("Delete My Work Too, {}, and Quit", amount(total))
        } else {
            format!("Remove {} and Quit", amount(total))
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(p.content)
                .p(px(24.0))
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(div().text_size(px(17.0)).font_weight(FontWeight::SEMIBOLD).child("Remove Cyber Transcript from this computer?"))
                .child(if l.items.is_some() { body } else { body.child("Looking at what there is…") })
                .when_some(l.trouble.clone(), |s, e| {
                    s.child(div().text_color(p.error).child("Some things could not be deleted. Close whatever uses them and try again.").child(hint(p, e)))
                })
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.0))
                        .map(|s| {
                            if begun {
                                s.when(!l.going, |s| s.child(button("leave-close", "Quit", p, false).on_click(|_, _, cx| cx.quit())))
                            } else {
                                s.child(button("leave-cancel", "Cancel", p, false).on_click(cx.listener(|this, _, _, cx| {
                                    this.system.leaving = None;
                                    cx.notify();
                                })))
                            }
                        })
                        .child(
                            button("leave-now", label, p, false)
                                .bg(p.error)
                                .text_color(p.on_accent)
                                .when(!ready, |s| s.opacity(0.5))
                                .on_click(cx.listener(|this, _, _, cx| this.leave(cx))),
                        ),
                ),
        )
    }

    #[cfg(feature = "pilot")]
    pub fn pilot_system(&self) -> gpui_pilot::serde_json::Value {
        use gpui_pilot::serde_json::json;
        let l = self.system.leaving.as_ref();
        json!({
            "engine": Engine::load(&self.data).map(|e| e.used.tag),
            "before": Engine::load(&self.data).and_then(|e| e.before).map(|v| v.tag),
            "fitting": self.system.fitting.as_ref().map(|f| (f.what, f.part)),
            "newer": self.system.newer.as_ref().map(|n| n.tag.clone()),
            "leaving": l.and_then(|l| l.items.as_ref()).map(|i| i.iter().map(|(i, on)| (i.what, i.bytes, *on)).collect::<Vec<_>>()),
            "trouble": l.and_then(|l| l.trouble.as_ref()).map(|t| t.as_str()),
        })
    }
}

/// Whether an engine was downloaded but not all of it is there any more.
fn now_is_damaged(data: &Path) -> bool {
    Engine::load(data).is_some()
}

fn hint_path(p: &Path) -> String {
    p.display().to_string()
}

pub fn name_of(m: Model) -> &'static str {
    match m {
        Model::Voices => "OmniVoice",
        Model::Speakers => "Speaker model",
        Model::Writer => "Language model",
    }
}
