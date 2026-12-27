//! What gpui-pilot tells agents and scripts that drive the app. Only in builds with the `pilot` feature.

use super::*;
use gpui_pilot::serde_json::{Value, json};

impl Shell {
    pub fn pilot(&self, window: &Window, cx: &mut Context<Self>) {
        fn editor<R>(app: &Shell, cx: &App, f: impl FnOnce(&Editor) -> R) -> Result<R, String> {
            app.editor.as_ref().map(|e| f(e.0.read(cx))).ok_or("no recording is open".into())
        }
        fn path(args: &Value) -> Result<PathBuf, String> {
            args["path"].as_str().map(PathBuf::from).ok_or("`path` is missing".into())
        }
        // It is told to quit, which skips what closing the window does.
        cx.on_app_quit(|app, cx| {
            app.close(cx);
            async {}
        })
        .detach();
        gpui_pilot::Pilot::new(&cx.entity())
            .state(|app, _, cx| {
                json!({
                    "area": AREAS.iter().find(|a| a.0 == app.area).map(|a| a.1),
                    "library": app.entries.iter().map(|e| &e.name).collect::<Vec<_>>(),
                    "importing": app.importing.iter().map(|i| i.1.as_str()).collect::<Vec<_>>(),
                    "transcribing": app.listens.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(),
                    "opening": app.opening_name.as_ref().map(|n| n.as_str()),
                    "notice": app.notice.as_ref().map(|n| n.0.as_str()),
                    "editor": editor(app, cx, Editor::pilot_state).ok(),
                })
            })
            .field("search", |app, _| (app.area == Area::Library).then(|| app.search.clone()))
            .field("names", |app, _| (app.area == Area::Settings).then(|| app.names.clone()))
            .field("correction", |app, cx| editor(app, cx, Editor::pilot_correction).ok()?)
            .field("speaker", |app, cx| editor(app, cx, Editor::pilot_speaker).ok()?)
            .command("import", "Bring in an audio or video file, without the system's dialog: {path}", |app, args, window, cx| {
                app.bring_in(vec![path(args)?], window, cx);
                Ok(json!({}))
            })
            .command("export", "Write the selection or everything, as its ending says (mp3, wav, txt, srt, vtt): {path}", |app, args, _, cx| {
                let (path, e) = (path(args)?, app.editor.as_ref().ok_or("no recording is open")?.0.clone());
                e.update(cx, |e, cx| e.write(path, false, cx));
                Ok(json!({}))
            })
            .command("transcript", "The whole text, by paragraph, with times in seconds", |app, _, _, cx| {
                editor(app, cx, Editor::pilot_transcript)
            })
            .target("time", "Seconds on the waveform: time:2.5", |app, at, _, cx| {
                let at = at.parse().map_err(|_| format!("{at:?} is not a number of seconds"))?;
                editor(app, cx, |e| e.pilot_time(at))?
            })
            .target("word", "A word in the transcript, by its text or its number: word:hello, word:12", |app, word, _, cx| {
                editor(app, cx, |e| e.pilot_word(word))?
            })
            .serve(window, cx);
    }
}
