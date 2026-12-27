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
                    "voices": app.voices.read(cx).pilot_state(),
                    "dub": app.dub.read(cx).pilot_state(),
                    "new_voice": app.new_voice.as_ref().map(|f| json!({ "agreed": f.0.read(cx).agreed, "trouble": f.0.read(cx).trouble.as_ref().map(|t| t.as_str()) })),
                    "fetching": app.fetches.iter().map(|f| f.part).collect::<Vec<_>>(),
                    "system": app.pilot_system(),
                    "notice": app.notice.as_ref().map(|n| n.0.as_str()),
                    "editor": editor(app, cx, Editor::pilot_state).ok(),
                })
            })
            .field("search", |app, _| (app.area == Area::Library).then(|| app.search.clone()))
            .field("names", |app, _| (app.area == Area::Settings).then(|| app.names.clone()))
            .field("correction", |app, cx| editor(app, cx, Editor::pilot_correction).ok()?)
            .field("speaker", |app, cx| editor(app, cx, Editor::pilot_speaker).ok()?)
            .field("say", |app, cx| (app.area == Area::Voices).then(|| app.voices.read(cx).say.clone()))
            .field("line", |app, cx| app.dub.read(cx).pilot_line())
            .field("rename", |app, cx| app.voices.read(cx).naming.as_ref().map(|n| n.1.clone()))
            .field("voice-name", |app, cx| app.new_voice.as_ref().map(|f| f.0.read(cx).name.clone()))
            .field("voice-text", |app, cx| app.new_voice.as_ref().map(|f| f.0.read(cx).text.clone()))
            .command("export-speech", "Write speech made with a voice, as its ending says (mp3, wav): {id, path}", |app, args, _, cx| {
                let (path, id) = (path(args)?, args["id"].as_u64().ok_or("`id` is missing")?);
                app.voices.update(cx, |v, cx| v.write(id, path, cx));
                Ok(json!({}))
            })
            .command("export-dub", "Write the dub, as its ending says (mp4, mkv, mp3, wav, srt): {path}", |app, args, _, cx| {
                let path = path(args)?;
                app.dub.update(cx, |d, cx| d.write(path, cx));
                Ok(json!({}))
            })
            .command("import", "Bring in an audio or video file, without the system's dialog, to edit or to dub: {path, dub}", |app, args, window, cx| {
                app.bring_in(vec![path(args)?], args["dub"].as_bool().unwrap_or(false), window, cx);
                Ok(json!({}))
            })
            .command("models-folder", "Use the models in a folder, without the system's dialog; no path for LM Studio's: {path}", |app, args, _, cx| {
                app.use_models(path(args).ok(), cx);
                Ok(json!({}))
            })
            .command("ffmpeg", "Use an ffmpeg program, without the system's dialog; no path for the one that is found: {path}", |app, args, _, cx| {
                app.use_ffmpeg(path(args).ok(), cx);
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
