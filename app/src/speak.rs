//! Speech in a cloned voice: the thread that makes it for the window, and the `speak` command.
//!
//! cyber-transcript speak --voice ref.wav --words ref.txt --text "…" --lang pt --out out.wav
//!     [--steps 32] [--seconds 4.5] [--device CPU] [--models folder]

use crate::models::Model;
use ct_audio::{Resampler, Wav, write_wav};
use ct_core::{Take, Takes};
use ct_llm::Writer;
use ct_voice::{Engine, RATE, Speech, Voice};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// Steps of refinement.
pub const BEST: u32 = 32;
pub const FAST: u32 = 12;

/// The model gives its graphics memory back after this long without work.
const IDLE: Duration = Duration::from_secs(120);

pub struct Order {
    /// The voice's sound, and what is said in it.
    pub sound: PathBuf,
    pub words: String,
    pub take: Take,
    pub steps: u32,
    pub stop: Arc<AtomicBool>,
}

pub enum Job {
    Speak(Order),
    /// Lets the graphics driver compile its programs, so the first speech does not wait for that.
    Warm,
    /// Lets go of the models and their files.
    Rest,
    /// Other work that needs the models, such as dubbing. It tells about itself.
    Do(Box<dyn FnOnce(&mut Machine) + Send>),
}

/// The models of the thread that speaks. Only one works at a time, so they fit a small graphics card.
pub struct Machine {
    data: PathBuf,
    engine: Option<Engine>,
    writer: Option<Writer>,
    /// Translates with this file instead.
    pub model: Option<PathBuf>,
}

impl Machine {
    pub fn new(data: &Path) -> Machine {
        Machine { data: data.into(), engine: None, writer: None, model: None }
    }

    /// The model that speaks, loaded when it is not there yet.
    pub fn engine(&mut self) -> Result<&mut Engine, String> {
        self.writer = None;
        if self.engine.is_none() {
            self.engine = Some(load_engine(&self.data, None)?);
        }
        self.engine.as_mut().ok_or_else(|| "no model".into())
    }

    /// The model that translates. `on` stops the loading by answering no: then there is none.
    pub fn writer(&mut self, mut on: impl FnMut() -> bool) -> Result<Option<&mut Writer>, String> {
        self.engine = None;
        if self.writer.is_none() {
            let file = self.model.clone().or_else(|| Model::Writer.files(&self.data)?.pop());
            let file = file.ok_or("the language model is not there. Download it under Models.")?;
            self.writer = start(&crate::engine::server(&self.data)?, &file, &mut on)?;
        }
        Ok(self.writer.as_mut())
    }

    /// Whether an engine opens the model and answers. `false` when stopped.
    pub fn try_engine(&mut self, server: &Path, on: impl FnMut() -> bool) -> Result<bool, String> {
        self.rest();
        let file = Model::Writer.files(&self.data).and_then(|mut f| f.pop()).ok_or("there is no language model to test it with")?;
        Ok(start(server, &file, on)?.is_some())
    }

    /// Gives the memory back. After a failure the next try then starts clean.
    pub fn rest(&mut self) {
        (self.engine, self.writer) = (None, None);
    }
}

/// Starts the engine with a model. Nothing when stopped.
fn start(server: &Path, file: &Path, mut on: impl FnMut() -> bool) -> Result<Option<Writer>, String> {
    let Some(mut w) = Writer::load(server, file, &mut on)? else { return Ok(None) };
    // The first time ever, the graphics driver compiles its programs here, for up to a minute.
    let said = w.ask("Translate into Spanish.", "Good morning, everyone.", 8, on)?;
    match said {
        Some(s) if s.is_empty() => Err("the engine opened the model but gave no answer".into()),
        said => Ok(said.map(|_| w)),
    }
}

pub enum Report {
    /// The part done.
    Part(f32),
    /// The speech, nothing when stopped, or why it failed.
    Done(Result<Option<Take>, String>),
}

pub fn load_voice(sound: &Path, words: &str) -> Result<Voice, String> {
    let wav = Wav::open(sound).map_err(|e| format!("{}: {e}", sound.display()))?;
    let r = Resampler::new(wav.rate(), RATE);
    Ok(Voice { audio: r.file(&wav, None, 0..r.len(wav.frames())), text: words.trim().to_owned() })
}

fn load_engine(data: &Path, device: Option<&str>) -> Result<Engine, String> {
    match Model::Voices.files(data).as_deref() {
        Some([model, codec]) => Engine::load(model, codec, device),
        _ => Err("the OmniVoice model is not there. Download it under Models.".into()),
    }
}

/// Speaks one order after the other, for as long as the app runs.
pub fn work(data: &Path, takes: &Takes, jobs: &mpsc::Receiver<Job>, tell: impl Fn(Report) -> bool) {
    let mut m = Machine::new(data);
    loop {
        let wait = if m.engine.is_some() || m.writer.is_some() { IDLE } else { Duration::MAX };
        let job = match jobs.recv_timeout(wait) {
            Ok(j) => j,
            Err(mpsc::RecvTimeoutError::Timeout) => Job::Rest,
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        match job {
            Job::Rest => m.rest(),
            Job::Do(f) => f(&mut m),
            Job::Warm => {
                let hum = (0..RATE * 2).map(|i| 0.1 * (i as f32 * 0.05).sin()).collect();
                let s = Speech { text: "Hello.", lang: "en", steps: 2, seconds: None, seed: 0 };
                if let Ok(e) = m.engine() {
                    let _ = e.speak(&Voice { audio: hum, text: "Hm.".into() }, &s, |_| true);
                }
            }
            Job::Speak(o) => {
                let go = || !o.stop.load(Relaxed);
                let done = (|| {
                    if !go() {
                        return Ok(None);
                    }
                    let e = m.engine()?;
                    let voice = load_voice(&o.sound, &o.words)?;
                    // The time is as good as any number: the same text comes out new each time.
                    let s = Speech { text: &o.take.text, lang: &o.take.lang, steps: o.steps, seconds: None, seed: ct_core::library::now() };
                    let Some(x) = e.speak(&voice, &s, |part| tell(Report::Part(part)) && go())? else { return Ok(None) };
                    let take = Take { seconds: x.len() as f64 / f64::from(RATE), ..o.take.clone() };
                    takes.add(take, |p| write_wav(p, &x, RATE)).map(Some).map_err(|e| format!("could not save the speech: {e}"))
                })();
                if done.is_err() {
                    m.rest();
                }
                if !tell(Report::Done(done)) {
                    return;
                }
            }
        }
    }
}

pub fn run(args: Vec<String>) -> Result<(), String> {
    let mut o = HashMap::new();
    let mut it = args.into_iter();
    while let Some(k) = it.next() {
        let name = k.strip_prefix("--").ok_or_else(|| format!("unexpected {k}"))?.to_owned();
        o.insert(name, it.next().ok_or_else(|| format!("{k} needs a value"))?);
    }
    let need = |k: &str| o.get(k).ok_or_else(|| format!("--{k} is missing"));
    let out = PathBuf::from(need("out")?);
    let result = speak(&o, &need, &out);
    let report = out.with_extension("txt");
    let text = result.clone().unwrap_or_else(|e| format!("failed: {e}\n"));
    std::fs::write(&report, text).map_err(|e| e.to_string())?;
    result.map(|_| ())
}

fn speak<'a>(
    o: &'a HashMap<String, String>,
    need: &dyn Fn(&str) -> Result<&'a String, String>,
    out: &PathBuf,
) -> Result<String, String> {
    let words = std::fs::read_to_string(need("words")?).map_err(|e| e.to_string())?;
    let voice = load_voice(Path::new(need("voice")?), &words)?;
    let number = |k: &str| o.get(k).map(|v| v.parse::<f32>().map_err(|_| format!("--{k} is not a number"))).transpose();
    let device = o.get("device").map(String::as_str);

    let t = Instant::now();
    let mut engine = match o.get("models").map(PathBuf::from) {
        Some(m) => Engine::load(&m.join("omnivoice-base-Q8_0.gguf"), &m.join("omnivoice-tokenizer-Q8_0.gguf"), device),
        None => load_engine(&crate::settings::data_dir().ok_or("no data folder")?, device),
    }?;
    let loaded = t.elapsed().as_secs_f32();
    let s = Speech {
        text: need("text")?,
        lang: o.get("lang").map_or("", String::as_str),
        steps: number("steps")?.unwrap_or(BEST as f32) as u32,
        seconds: number("seconds")?,
        seed: number("seed")?.unwrap_or(42.0) as u64,
    };
    let mut report = format!("load {loaded:.2} s\n");
    // Twice: the first run also compiles the GPU programs.
    for run in ["first", "second"] {
        let t = Instant::now();
        let audio = engine.speak(&voice, &s, |_| true)?.ok_or("stopped")?;
        let (took, length) = (t.elapsed().as_secs_f32(), audio.len() as f32 / RATE as f32);
        report += &format!("{run}: {length:.3} s of speech in {took:.2} s = {:.1}x realtime\n", length / took);
        write_wav(out, &audio, RATE).map_err(|e| e.to_string())?;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs the model and a voice: `CT_VOICE_DATA=folder cargo test -- --ignored speaks`, with `models` and `voices` in it.
    #[test]
    #[ignore = "needs the OmniVoice model"]
    fn warms_speaks_stops_and_rests() {
        let data = PathBuf::from(std::env::var_os("CT_VOICE_DATA").expect("CT_VOICE_DATA"));
        let voices = ct_core::Voices { dir: data.join("voices") };
        let voice = voices.list().into_iter().next().expect("a voice");
        let dir = std::env::temp_dir().join(format!("ct-speak-{}", std::process::id()));
        let takes = Takes { dir: dir.clone() };
        let order = |id: u64, stop: bool| {
            let take = Take { id, voice: voice.name.clone(), text: "Uma frase curta.".into(), lang: "pt".into(), seconds: 0.0 };
            let stop = Arc::new(AtomicBool::new(stop));
            Job::Speak(Order { sound: voices.sound(&voice.name), words: voice.text.clone(), take, steps: FAST, stop })
        };
        let (send, jobs) = mpsc::channel();
        for job in [Job::Warm, order(1, false), order(2, true), Job::Rest, order(3, false)] {
            send.send(job).unwrap();
        }
        drop(send);
        let done = std::cell::RefCell::new(Vec::new());
        work(&data, &takes, &jobs, |r| {
            if let Report::Done(d) = r {
                done.borrow_mut().push(d.unwrap().map(|t| t.seconds > 0.5));
            }
            true
        });
        assert_eq!(*done.borrow(), [Some(true), None, Some(true)]);
        assert_eq!(takes.list().len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
