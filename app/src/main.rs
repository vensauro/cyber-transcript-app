#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod bench;
mod dub;
mod dubbing;
mod editor;
mod engine;
mod ffmpeg;
mod enhance;
mod files;
mod frame;
mod icons;
mod job;
mod menu;
mod models;
mod new_voice;
mod recording;
mod remove;
mod settings;
mod shell;
mod speak;
mod theme;
mod ui;
mod view;
mod voices;
mod waveform;

use gpui_kit::*;
use std::borrow::Cow;
use std::path::PathBuf;

fn main() {
    let mut words = std::env::args_os().skip(1).map(|w| w.to_string_lossy().into_owned());
    let first = words.next();
    if first.as_deref() == Some(ct_llm::END) {
        return words.next().and_then(|n| n.parse().ok()).into_iter().for_each(ct_llm::end);
    }
    let command = match first.as_deref() {
        Some("speak") => Some(speak::run as fn(Vec<String>) -> Result<(), String>),
        Some("dub") => Some(dubbing::command as _),
        Some("enhance") => Some(enhance::command as _),
        Some("transcribe") => Some(job::command as _),
        _ => None,
    };
    std::thread::spawn(|| remove::sweep(&std::env::temp_dir()));
    if let Some(run) = command {
        if let Err(e) = run(words.collect()) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    let mut start = shell::Start::default();
    let mut args = std::env::args_os().skip(1);
    while let Some(a) = args.next() {
        if a == "--bench" {
            start.report = args.next().map(PathBuf::from); // where to write the result
        } else if a == "--data" {
            start.data = args.next().map(PathBuf::from); // instead of the usual folder
        } else if a == "--pretend" {
            start.pretend.extend(args.next().map(PathBuf::from)); // a file instead of a device, for tests
        } else {
            start.file = Some(PathBuf::from(a));
        }
    }
    gpui_kit::application().with_assets(icons::Icons).run(move |cx| {
        gpui_kit::init(cx);
        cx.text_system()
            .add_fonts(vec![
                Cow::Borrowed(include_bytes!("../assets/fonts/Inter-Medium.ttf").as_slice()),
                Cow::Borrowed(include_bytes!("../assets/fonts/Inter-SemiBold.ttf").as_slice()),
            ])
            .expect("the bundled fonts load");
        theme::apply(theme::is_dark(cx.window_appearance()), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1180.0), px(720.0)), cx))),
            window_min_size: Some(size(px(760.0), px(480.0))),
            // Linux: the desktop is asked to leave the frame to the app (see `frame`).
            window_decorations: Some(WindowDecorations::Client),
            titlebar: Some(TitlebarOptions {
                title: Some("Cyber Transcript".into()),
                appears_transparent: true,
                traffic_light_position: None,
            }),
            // Driven by an agent, it leaves the keyboard to whoever works in another window.
            focus: !gpui_pilot::active(),
            ..Default::default()
        };
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| shell::Shell::new(start, window, cx))
        })
        .detach_and_log_err(cx);
        cx.on_app_quit(|_| {
            ct_llm::end_all();
            async {}
        })
        .detach();
    });
}
