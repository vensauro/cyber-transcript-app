//! The slow work of dubbing: translating lines, speaking them and writing the result. The window
//! runs it on the thread that has the models, and the `dub` command without a window.
//!
//! cyber-transcript dub talk.mp4 --to pt --out talk-pt.mp4 [--lang en] [--names "Ana, OmniVoice"]
//!     [--under] [--data folder]
//! Only for speech of people who agreed to have their voice cloned.

use crate::job;
use crate::speak::{BEST, Machine, load_voice};
use ct_audio::dub::{Piece, begins, lay};
use ct_audio::{Resampler, Wav, write_wav};
use ct_core::dub::{BRISK, budget, fit, natural, pace, sample};
use ct_core::library::{fold, now, write_whole};
use ct_core::{Dub, Library, Line, Made, Project, Voices, dub};
use ct_speech::LANGUAGES;
use ct_voice::{RATE, Speech, Voice};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

/// What a dub is made for.
pub struct Work {
    pub dir: PathBuf,
    pub project: Project,
    pub dub: Dub,
    /// Lines to do, by their id.
    pub ids: Vec<u32>,
}

pub enum Step {
    /// A model is being loaded.
    Loading,
    /// The part done of everything asked for.
    Part(f32),
    Said(u32, String),
    Made(u32, Made),
}

impl Work {
    fn wav(&self) -> Result<Wav, String> {
        Wav::open(self.dir.join(&self.project.audio)).map_err(|e| e.to_string())
    }
}

/// The language as the translator is told, with the kind that is spoken here.
pub fn language(code: &str) -> &str {
    match code {
        "pt" => "Brazilian Portuguese",
        "en" => "English",
        "es" => "Spanish",
        "it" => "Italian",
        c => c,
    }
}

/// Lines the translator sees of the recording at a time, and how many of those are not its own to do.
const VIEW: usize = 60;
const AROUND: usize = 10;

/// What the translator is told first. It stays the same for many lines, so the model reads it once.
fn system(from: &str, to: &str, names: &str, lines: &[Line], first: usize) -> String {
    let from = if from.is_empty() { "the original language" } else { language(from) };
    let names = job::split_names(names).join(", ");
    let names = if names.is_empty() { String::new() } else { format!("\nNames and special words in it: {names}.") };
    let mut s = format!(
        "You translate a video for dubbing, line by line, from {from} into {to}. An actor speaks your words in the time the original took.\n\
         Write how people really talk in {to}: natural, complete, never word for word. Keep the meaning, the tone, and all names.\n\
         Write numbers in words. The lines were heard by a machine: where a word makes no sense, translate what was surely meant.\n\
         Answer with the translation of the asked line only: no number, no quotes, no notes, no other lines.{names}\n\n\
         What is said in the video:\n",
        to = language(to),
    );
    for (i, l) in lines.iter().enumerate() {
        s += &format!("{}. Person {}: {}\n", first + i + 1, l.who + 1, l.text);
    }
    s
}

/// What the translator answered as a line that can be spoken.
fn tidy(answer: &str) -> String {
    let line = answer.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut s = line.trim_matches(['"', '“', '”', '«', '»', '*', ' ']);
    for label in ["Translation:", "Tradução:", "Line:"] {
        s = s.strip_prefix(label).unwrap_or(s).trim_start();
    }
    s.trim_matches(['"', '“', '”']).to_string()
}

/// Translates lines, each with those around it, as long as the time allows. `on` stops the work by
/// answering no: then the result is `false`.
pub fn translate(m: &mut Machine, w: &mut Work, names: &str, mut on: impl FnMut(Step) -> bool) -> Result<bool, String> {
    if !on(Step::Loading) {
        return Ok(false);
    }
    let Some(writer) = m.writer(|| on(Step::Loading))? else { return Ok(false) };
    let (rate, frames) = (w.project.rate, w.project.frames);
    let all = w.ids.len().max(1) as f32;
    let (mut told, mut view) = (String::new(), usize::MAX);
    for (n, id) in w.ids.clone().into_iter().enumerate() {
        if !on(Step::Part(n as f32 / all)) {
            return Ok(false);
        }
        let Some(i) = w.dub.lines.iter().position(|l| l.id == id) else { continue };
        let lines = &w.dub.lines;
        let own = VIEW - 2 * AROUND;
        if view != i / own {
            view = i / own;
            let first = (view * own).saturating_sub(AROUND);
            told = system(&w.project.lang, &w.dub.to, names, &lines[first..(view * own + own + AROUND).min(lines.len())], first);
        }
        let (room, pace) = (w.dub.room(i, rate, frames), pace(lines, lines[i].who, rate));
        let most = budget(room, pace);
        let mut ask = String::new();
        for (k, l) in lines.iter().enumerate().take(i).skip(i.saturating_sub(5)).filter(|(_, l)| !l.said.is_empty()) {
            ask += &format!("You translated line {} as: {}\n", k + 1, l.said);
        }
        ask += &format!("Translate line {}: {}", i + 1, lines[i].text);
        let mut best: Option<(f64, String)> = None;
        for _ in 0..3 {
            let Some(answer) = writer.ask(&told, &ask, 400, || on(Step::Part(n as f32 / all)))? else { return Ok(false) };
            let said = tidy(&answer);
            if !said.chars().any(char::is_alphanumeric) {
                continue;
            }
            let speed = fit(natural(&said, pace), room).1;
            let length = said.chars().count();
            if best.as_ref().is_none_or(|b| speed < b.0) {
                best = Some((speed, said.clone()));
            }
            if speed <= BRISK + 0.02 {
                break;
            }
            ask += &format!(
                "\n\nYour answer was: {said}\nThat has {length} characters, too many to say in time. Say the same in fewer words, in at most {most} characters. It must stay correct and natural: drop filler and what matters least, not the point."
            );
        }
        let said = best.map_or(String::new(), |b| b.1);
        w.dub.lines[i].said.clone_from(&said);
        if !on(Step::Said(id, said)) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Someone's own voice, from where they speak alone in the recording.
pub fn own_voice(w: &Work, wav: &Wav, who: u8) -> Result<Voice, String> {
    let lines = &w.dub.lines;
    let mut from = sample(lines, who, w.project.rate);
    if from.is_empty() {
        // Never alone: the longest line has to do.
        from.extend((0..lines.len()).filter(|i| lines[*i].who == who).max_by_key(|i| lines[*i].to - lines[*i].from));
    }
    let channel = w.project.tracks.then_some(usize::from(who != 1));
    let r = Resampler::new(wav.rate(), RATE);
    let at = |f: u64, spare: f64| ((f as f64 / f64::from(wav.rate()) + spare).max(0.0) * f64::from(RATE)) as usize;
    let (mut audio, mut text) = (vec![], String::new());
    for l in from.iter().map(|i| &lines[*i]) {
        if !audio.is_empty() {
            audio.extend([0.0; RATE as usize / 5]);
            text.push(' ');
        }
        audio.extend(r.file(wav, channel, at(l.from, -0.05)..at(l.to, 0.08)));
        text += &l.text;
    }
    if audio.len() < RATE as usize / 2 {
        return Err("someone speaks too little to be cloned. Choose a saved voice for them.".into());
    }
    Ok(Voice { audio, text })
}

/// The part of the words that speech recognition does not hear back. Nothing when it does not know
/// the language.
fn unheard(x: &[f32], text: &str, lang: &str) -> Option<f32> {
    LANGUAGES.iter().find(|l| l.0 == lang)?;
    let plain = |s: &str| -> Vec<String> { fold(s).split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect() };
    let want = plain(text);
    // It needs a moment of silence around the words.
    let quiet = vec![0.0; RATE as usize * 3 / 10];
    let x = ct_audio::resample(&[&quiet[..], x, &quiet[..]].concat(), RATE, ct_speech::RATE);
    let mut heard = String::new();
    let whole = ct_speech::transcribe(x.len(), |r| x[r].to_vec(), lang, &[], |e| {
        if let ct_speech::Event::Words(w, _) = e {
            w.iter().for_each(|w| {
                heard.push(' ');
                heard += &w.text;
            });
        }
        true
    });
    whole.ok()?;
    Some(wrong(&want, &plain(&heard)) as f32 / want.len().max(1) as f32)
}

/// Words to change to make one text the other.
fn wrong(a: &[String], b: &[String]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut corner = std::mem::replace(&mut row[0], i);
        for j in 1..=b.len() {
            let same = corner + usize::from(a[i - 1] != b[j - 1]);
            corner = row[j];
            row[j] = same.min(row[j] + 1).min(row[j - 1] + 1);
        }
    }
    row[b.len()]
}

/// Speaks lines in the voices of their people, each as long as its time allows.
pub fn speak(m: &mut Machine, w: &Work, voices: &Voices, mut on: impl FnMut(Step) -> bool) -> Result<bool, String> {
    if !on(Step::Loading) {
        return Ok(false);
    }
    let engine = m.engine()?;
    let (wav, folder) = (w.wav()?, Dub::folder(&w.dir, &w.dub.to));
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let mut known: HashMap<u8, Voice> = HashMap::new();
    let all = w.ids.len().max(1) as f32;
    for (n, id) in w.ids.iter().enumerate() {
        let Some(i) = w.dub.lines.iter().position(|l| l.id == *id && !l.said.trim().is_empty()) else { continue };
        let l = &w.dub.lines[i];
        let own = w.dub.voice(l.who);
        let voice = match known.entry(l.who) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => e.insert(match own {
                Some(name) => {
                    let v = voices.list().into_iter().find(|v| v.name == *name).ok_or_else(|| format!("the voice {name} is not there any more"))?;
                    load_voice(&voices.sound(name), &v.text)?
                }
                None => own_voice(w, &wav, l.who)?,
            }),
        };
        let pace = pace(&w.dub.lines, l.who, w.project.rate);
        let (seconds, speed) = fit(natural(&l.said, pace), w.dub.room(i, w.project.rate, w.project.frames));
        let mut best: Option<(f32, Vec<f32>)> = None;
        // Now and then a line comes out with a word lost. Another try costs a second.
        for turn in 0..3u64 {
            let s = Speech { text: &l.said, lang: &w.dub.to, steps: BEST, seconds: Some(seconds as f32), seed: now().wrapping_mul(31) + u64::from(*id) + turn * 7919 };
            let done = engine.speak(voice, &s, |part| on(Step::Part((n as f32 + part * 0.95) / all)))?;
            let Some(x) = done else { return Ok(false) };
            let bad = unheard(&x, &l.said, &w.dub.to).unwrap_or(0.0);
            if best.as_ref().is_none_or(|b| bad < b.0) {
                best = Some((bad, x));
            }
            if best.as_ref().is_some_and(|b| b.0 <= 0.15) {
                break;
            }
        }
        let Some((_, x)) = best else { continue };
        let file = format!("{id}-{}.wav", stamp());
        write_wav(folder.join(&file), &x, RATE).map_err(|e| format!("could not save the speech: {e}"))?;
        let made = Made { file, said: l.said.clone(), voice: own.cloned(), seconds: x.len() as f64 / f64::from(RATE), speed };
        if !on(Step::Made(*id, made)) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn stamp() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis())
}

/// Seconds the new speech has to wait, or to hurry when negative, so both voices begin together. The
/// words' times come from the transcription, which can be off by half a second.
fn late(wav: &Wav, p: &Project, l: &Line, sound: &Path) -> Option<f64> {
    let begins = |w: &Wav, channel, frames: std::ops::Range<u64>| {
        let r = Resampler::new(w.rate(), RATE);
        let at = |f: u64| (f as f64 / f64::from(w.rate()) * f64::from(RATE)) as usize;
        begins(&r.file(w, channel, at(frames.start)..at(frames.end)), RATE)
    };
    let new = Wav::open(sound).ok()?;
    let new = begins(&new, None, 0..new.frames() as u64)?;
    let old = begins(wav, p.tracks.then_some(usize::from(l.who != 1)), l.from..l.to)?;
    Some((old - new).clamp(-0.3, 0.6))
}

/// Writes the dubbed sound of the whole recording. A line without new speech keeps its old one.
pub fn sound(dir: &Path, p: &Project, d: &Dub, out: &Path, go: impl Fn(f32) -> bool) -> io::Result<()> {
    let wav = Wav::open(dir.join(&p.audio))?;
    let made: Vec<(&Line, &Made)> = d.lines.iter().filter_map(|l| Some((l, l.made.as_ref()?))).collect();
    let spoken = made.iter().map(|(l, _)| l.from..l.to).collect();
    let rate = f64::from(p.rate);
    let pieces: Vec<Piece> = made
        .iter()
        .map(|(l, m)| {
            let sound = Dub::folder(dir, &d.to).join(&m.file);
            let next = d.lines.iter().map(|n| n.from).filter(|f| *f > l.from).min().unwrap_or(p.frames);
            let free = next as f64 / rate - l.from as f64 / rate - m.seconds;
            let late = late(&wav, p, l, &sound).unwrap_or(0.0).min(free.max(0.0));
            Piece { at: (l.from as f64 + late * rate).max(0.0) as u64, sound }
        })
        .collect();
    lay(&wav, p.tracks, spoken, &pieces, d.under, out, go)
}

/// The translation as subtitles.
pub fn subtitles(p: &Project, d: &Dub) -> String {
    let stamp = |f: u64| {
        let ms = f * 1000 / u64::from(p.rate.max(1));
        format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
    };
    let mut out = String::new();
    for (i, l) in d.lines.iter().filter(|l| !l.said.is_empty()).enumerate() {
        out += &format!("{}\n{} --> {}\n{}\n\n", i + 1, stamp(l.from), stamp(l.to), l.said);
    }
    out
}

/// The languages as a video names them.
const LETTERS: [(&str, &str); 4] = [("pt", "por"), ("en", "eng"), ("es", "spa"), ("it", "ita")];

/// Why the dub of `file` cannot be written to `out`. Asked before the long work.
fn refuse(file: &Path, out: &Path) -> Option<String> {
    use ct_audio::video::{Picture, picture};
    let ends = |all: &[&str]| out.extension().is_some_and(|x| all.iter().any(|e| x.eq_ignore_ascii_case(e)));
    if ends(&["mp3", "wav", "srt"]) || !file.is_file() {
        return None;
    }
    if !ends(&["mp4", "m4v", "mov", "mkv"]) {
        return Some("a dub is written as mp4, mov, mkv, mp3, wav or srt, by the ending of --out".into());
    }
    match picture(file) {
        Picture::Copied => None,
        Picture::None => Some("there is no picture in that file. End --out with .mp3 or .wav".into()),
        Picture::Stuck(why) => Some(format!("{why} End --out with .mp3, .wav or .srt.")),
    }
}

/// Writes a dub as its path ends: MP3 or WAV for the sound, SRT for the text, otherwise the video
/// it was imported from with the new sound.
pub fn export(dir: &Path, p: &Project, d: &Dub, out: &Path, go: impl Fn(f32) -> bool) -> io::Result<()> {
    let ends = |e: &str| out.extension().is_some_and(|x| x.eq_ignore_ascii_case(e));
    if ends("srt") {
        return write_whole(out, subtitles(p, d).as_bytes());
    }
    let mixed = Dub::folder(dir, &d.to).join("export.wav");
    let done = sound(dir, p, d, &mixed, |x| go(x * 0.5)).and_then(|()| {
        let rest = |x: f32| go(0.5 + x * 0.5);
        if ends("wav") || ends("mp3") {
            let wav = Wav::open(&mixed)?;
            let timeline = ct_core::Timeline::new(vec![ct_core::Clip::new(0, wav.frames() as u64)]);
            let mix = ct_audio::Mix { wav: wav.into(), timeline: timeline.into(), tracks: false };
            mix.export(0..mix.timeline.len(), out, rest)
        } else {
            ct_audio::video::with_sound(&p.origin, &Wav::open(&mixed)?, p.in_time, LETTERS.iter().find(|l| l.0 == d.to).map_or("und", |l| l.1), out, rest)
        }
    });
    let _ = std::fs::remove_file(mixed);
    done
}

pub fn command(args: Vec<String>) -> Result<(), String> {
    let (mut file, mut o) = (None, HashMap::new());
    let mut under = false;
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.strip_prefix("--") {
            Some("under") => under = true,
            Some(k) => {
                o.insert(k.to_owned(), it.next().ok_or_else(|| format!("{a} needs a value"))?);
            }
            None => file = Some(PathBuf::from(a)),
        }
    }
    let get = |k: &str| o.get(k).cloned().unwrap_or_default();
    let (file, out) = (file.ok_or("which file?")?, PathBuf::from(o.get("out").ok_or("--out is missing")?));
    if let Some(why) = refuse(&file, &out) {
        return Err(why);
    }
    let to = o.get("to").cloned().unwrap_or("pt".into());
    let data = o.get("data").map(PathBuf::from).or_else(crate::settings::data_dir).ok_or("no data folder")?;
    // Its own library, which goes away after.
    let temp = std::env::temp_dir().join(format!("cyber-transcript-dub-{}", std::process::id()));
    let lib = Library { dir: temp.join("library"), old: temp.join("old") };
    let mut report = String::new();
    let mut clock = std::time::Instant::now();
    let mut lap = |report: &mut String, what: &str| {
        *report += &format!("{what}: {:.1} s\n", clock.elapsed().as_secs_f32());
        clock = std::time::Instant::now();
    };
    let done = (|| {
        let e = |e: io::Error| e.to_string();
        let dir = job::bring_in(&lib, &file, &crate::ffmpeg::first(&data), |_| true).map_err(e)?;
        let (mut p, _) = job::open(&dir).map_err(e)?;
        let wav = Wav::open(dir.join(&p.audio)).map_err(e)?;
        lap(&mut report, "import");
        let who = crate::models::speakers(&data);
        let found = job::listen(&p, &wav, &get("lang"), &get("names"), who.as_deref(), |_| true)?.ok_or("stopped")?;
        p.finish(found.lang, found.people);
        p.words = found.words;
        lap(&mut report, "transcribe");
        let lines = dub::split(&p.words, p.rate);
        if lines.is_empty() {
            return Err("nobody speaks in it".to_string());
        }
        let ids: Vec<u32> = lines.iter().map(|l| l.id).collect();
        let mut w = Work { dir: dir.clone(), project: p, dub: Dub { version: 1, to, lines, under, agreed: true, ..Default::default() }, ids };
        let mut m = Machine::new(&data);
        m.model = o.get("model").map(PathBuf::from);
        translate(&mut m, &mut w, &get("names"), |_| true)?;
        lap(&mut report, "translate");
        let mut made = HashMap::new();
        speak(&mut m, &w, &Voices { dir: data.join("voices") }, |s| {
            if let Step::Made(id, m) = s {
                made.insert(id, m);
            }
            true
        })?;
        w.dub.lines.iter_mut().for_each(|l| l.made = made.remove(&l.id));
        lap(&mut report, "speak");
        export(&dir, &w.project, &w.dub, &out, |_| true).map_err(e)?;
        lap(&mut report, "export");
        let rate = f64::from(w.project.rate);
        for l in &w.dub.lines {
            let (seconds, speed) = l.made.as_ref().map_or((0.0, 0.0), |m| (m.seconds, m.speed));
            report += &format!("{:.2}-{:.2} who {} | {} | {} | {seconds:.2} s at {speed:.2}\n", l.from as f64 / rate, l.to as f64 / rate, l.who, l.text, l.said);
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(temp);
    let text = report + &done.as_ref().err().map_or(String::new(), |e| format!("failed: {e}\n"));
    std::fs::write(out.with_extension("txt"), text).map_err(|e| e.to_string())?;
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_become_plain_lines() {
        assert_eq!(tidy(" \"Olá,\n tudo bem?\" "), "Olá, tudo bem?");
        assert_eq!(tidy("Tradução: “Oi.”"), "Oi.");
        assert_eq!(tidy("Ele disse \"não\" e saiu."), "Ele disse \"não\" e saiu.");
    }

    #[test]
    fn what_cannot_be_written_is_said_first() {
        let file = std::env::temp_dir().join(format!("ct-refuse-{}.avi", std::process::id()));
        std::fs::write(&file, b"RIFF\0\0\0\0AVI LIST").unwrap();
        let ask = |out: &str| refuse(&file, Path::new(out));
        assert!(ask("a.mp4").unwrap().starts_with("Only MP4"));
        assert!(ask("a.avi").unwrap().contains("--out"));
        assert_eq!((ask("a.MP3"), ask("a.srt")), (None, None));
        assert!(refuse(Path::new("Cargo.toml"), Path::new("a.mkv")).unwrap().contains("no picture"));
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn a_dub_is_written_in_every_form() {
        let dir = std::env::temp_dir().join(format!("ct-dubbing-{}", std::process::id()));
        std::fs::create_dir_all(Dub::folder(&dir, "pt")).unwrap();
        write_wav(dir.join("audio.wav"), &[0.1; 32_000], 16_000).unwrap();
        write_wav(Dub::folder(&dir, "pt").join("0.wav"), &[0.2; 12_000], RATE).unwrap();
        let line = |id, from, to, said: &str, made: bool| Line { id, from, to, text: "x".into(), said: said.into(), made: made.then(|| Made { file: "0.wav".into(), ..Default::default() }), ..Default::default() };
        let d = Dub { to: "pt".into(), lines: vec![line(0, 8_000, 16_000, "Olá.", true), line(1, 20_000, 24_000, "", false)], ..Default::default() };
        let p = Project { audio: "audio.wav".into(), rate: 16_000, frames: 32_000, ..Default::default() };
        let out = dir.join("out.wav");
        export(&dir, &p, &d, &out, |_| true).unwrap();
        let w = Wav::open(&out).unwrap();
        assert_eq!(w.frames(), 32_000);
        assert!((w.mono(22_000) - 0.1).abs() < 0.001); // a line without a dub stays
        assert!(!Dub::folder(&dir, "pt").join("export.wav").exists());
        assert_eq!(subtitles(&p, &d), "1\n00:00:00,500 --> 00:00:01,000\nOlá.\n\n");
        drop(w);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
