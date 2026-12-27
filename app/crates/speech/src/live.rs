//! Text while people speak, from up to two tracks. It is for reading along: the recording is
//! transcribed again, more carefully, once it is complete. So when the computer cannot keep up,
//! this skips ahead instead of falling behind.

use crate::{LANGUAGES, RATE, Word, engine};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

pub enum Said {
    Language(String),
    /// Words of a track that are final.
    Words(usize, Vec<Word>),
    /// The end of what a track says, which may still change. Replaces the one before.
    Open(usize, String),
    /// The computer is too slow, and some seconds are missing from the live text.
    Skipped,
    Failed(String),
}

pub struct Live {
    audio: Option<Sender<(usize, Vec<f32>)>>,
    thread: Option<JoinHandle<()>>,
}

/// Sound is handled in pieces of this length.
const PIECE: usize = RATE as usize / 5;
/// Falling behind by more than this skips ahead.
const BEHIND: usize = RATE as usize * 20;

struct Track {
    session: Option<tinyasr::Session<'static>>,
    wait: Vec<f32>,
    /// Samples already handled, and where the session began.
    done: usize,
    start: usize,
    open: String,
}

struct Work {
    tracks: Vec<Track>,
    lang: String,
    names: Vec<String>,
    said: Box<dyn FnMut(Said) + Send>,
}

impl Work {
    fn session(&self) -> Result<tinyasr::Session<'static>, String> {
        let began = std::time::Instant::now();
        let clock = Box::new(move || began.elapsed().as_secs_f64());
        let o = tinyasr::Options { clock: Some(clock), low_cpu: true, ..Default::default() };
        let mut s = tinyasr::Session::new(&engine()?.asr, &self.lang, o)?;
        let names: Vec<&str> = self.names.iter().map(String::as_str).collect();
        s.set_context_phrases(&names, tinyasr::DEFAULT_CONTEXT_SCORE);
        Ok(s)
    }

    /// Finds the language in what is waiting. Until then nothing is thrown away but old silence.
    fn find_language(&mut self) -> Result<bool, String> {
        let known = LANGUAGES.map(|l| l.0);
        let e = engine()?;
        let mut best: Option<(String, f32)> = None;
        for t in &mut self.tracks {
            let long = t.wait.len() > RATE as usize * 15;
            match e.lid.detect(&t.wait, &known) {
                Some((l, p)) if (p > 0.9 || long) && best.as_ref().is_none_or(|b| b.1 < p) => best = Some((l, p)),
                None if long => {
                    let old = t.wait.len() - RATE as usize * 2;
                    t.wait.drain(..old);
                    t.done += old;
                }
                _ => {}
            }
        }
        if let Some((l, _)) = best {
            self.lang.clone_from(&l);
            (self.said)(Said::Language(l));
        }
        Ok(!self.lang.is_empty())
    }

    fn tell(&mut self, i: usize, events: Vec<tinyasr::Event>) {
        let t = &mut self.tracks[i];
        let from = t.start as f32 / RATE as f32;
        for e in events {
            match e {
                tinyasr::Event::Commit(w) if !w.is_empty() => {
                    let words = w.into_iter().map(|w| Word { text: w.text, start: w.start + from, end: w.end + from, join: w.join });
                    (self.said)(Said::Words(i, words.collect()));
                }
                tinyasr::Event::Partial { open, tail } => {
                    let mut text = String::new();
                    for w in open.iter().chain(&tail) {
                        if !text.is_empty() && !w.join {
                            text.push(' ');
                        }
                        text += &w.text;
                    }
                    if text != t.open {
                        t.open.clone_from(&text);
                        (self.said)(Said::Open(i, text));
                    }
                }
                _ => {}
            }
        }
    }

    fn end(&mut self, i: usize) {
        if let Some(mut s) = self.tracks[i].session.take() {
            let last = s.finish();
            self.tell(i, last);
        }
        if !std::mem::take(&mut self.tracks[i].open).is_empty() {
            (self.said)(Said::Open(i, String::new()));
        }
    }

    fn run(&mut self, audio: &Receiver<(usize, Vec<f32>)>) -> Result<(), String> {
        let mut tried = 0;
        engine()?;
        while let Ok(first) = audio.recv() {
            for (i, x) in [first].into_iter().chain(audio.try_iter()) {
                self.tracks[i].wait.extend(x);
            }
            if self.lang.is_empty() {
                let have = self.tracks.iter().map(|t| t.done + t.wait.len()).max().unwrap_or(0);
                if have < tried + 3 * RATE as usize {
                    continue;
                }
                tried = have;
                if !self.find_language()? {
                    continue;
                }
            }
            // Track by track in short pieces, so neither waits long for the other.
            for i in 0..self.tracks.len() {
                if self.tracks[i].wait.len() > BEHIND && self.tracks[i].session.is_some() {
                    self.end(i);
                    let t = &mut self.tracks[i];
                    let old = t.wait.len() - RATE as usize;
                    t.wait.drain(..old);
                    t.done += old;
                    (self.said)(Said::Skipped);
                }
                if self.tracks[i].session.is_none() {
                    let s = self.session()?;
                    let t = &mut self.tracks[i];
                    (t.session, t.start) = (Some(s), t.done);
                }
                let n = self.tracks[i].wait.len().min(PIECE * 25) / PIECE * PIECE;
                if n == 0 {
                    continue;
                }
                let t = &mut self.tracks[i];
                let x: Vec<f32> = t.wait.drain(..n).collect();
                t.done += n;
                let events = t.session.as_mut().map(|s| s.push(&x)).unwrap_or_default();
                self.tell(i, events);
            }
        }
        for i in 0..self.tracks.len() {
            let t = &mut self.tracks[i];
            let x = std::mem::take(&mut t.wait);
            if let Some(s) = t.session.as_mut().filter(|_| x.len() < BEHIND) {
                let events = s.push(&x);
                self.tell(i, events);
            }
            self.end(i);
        }
        Ok(())
    }
}

impl Live {
    /// An empty `lang` finds it. `said` is called on another thread.
    pub fn start(tracks: usize, lang: &str, names: &[&str], said: impl FnMut(Said) + Send + 'static) -> Live {
        let (audio, inbox) = channel();
        let (lang, names) = (lang.to_owned(), names.iter().map(|n| n.to_string()).collect());
        let run = move || {
            let track = |_| Track { session: None, wait: vec![], done: 0, start: 0, open: String::new() };
            let mut work = Work { tracks: (0..tracks).map(track).collect(), lang, names, said: Box::new(said) };
            if let Err(e) = work.run(&inbox) {
                (work.said)(Said::Failed(e));
            }
        };
        let thread = std::thread::Builder::new().name("live".into()).spawn(run).ok();
        Live { audio: Some(audio), thread }
    }

    /// A way to give it the sound of each track, at [`RATE`].
    pub fn input(&self) -> Sender<(usize, Vec<f32>)> {
        self.audio.clone().unwrap_or_else(|| channel().0)
    }

    /// Waits for the last words. Every input must be gone.
    pub fn finish(mut self) {
        self.audio = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
