//! The slow work of a recording: import and transcription. Runs on a background thread.

use ct_audio::{Echo, Imported, Mix, Peaks, Resampler, Wav, fit, import, resample, silences};
use ct_core::{Clip, Library, Project, Timeline, Word, library, words};
use ct_speech::{Event, who::Who};
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Brings a file into the library and returns its folder. The file itself is only read. `ffmpeg` are the
/// programs to try first for files the app cannot read.
pub fn bring_in(lib: &Library, path: &Path, ffmpeg: &[PathBuf], go: impl Fn(f64) -> bool) -> io::Result<PathBuf> {
    let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    start(lib, path, name, |to| {
        Ok(match import(path, to, ffmpeg, go)? {
            Imported::AsItIs => (std::path::absolute(path)?, false),
            how => ("audio.wav".into(), how == Imported::InTime),
        })
    })
}

/// Makes a recording of its own out of speech made here, which can then be deleted.
pub fn adopt(lib: &Library, sound: &Path, name: String) -> io::Result<PathBuf> {
    start(lib, sound, name, |to| std::fs::copy(sound, to).map(|_| ("audio.wav".into(), false)))
}

/// Makes a project. `fetch` may write the sound to the path it is given, and tells where it is and whether it
/// begins with the video.
fn start(lib: &Library, origin: &Path, name: String, fetch: impl FnOnce(&Path) -> io::Result<(PathBuf, bool)>) -> io::Result<PathBuf> {
    let dir = lib.folder()?;
    let lock = dir.join("lock");
    let made = (|| {
        // Held until all is there, so what is left of an import that broke off can be told from one going on.
        let held = std::fs::File::create(&lock)?;
        held.try_lock()?;
        let (audio, in_time) = fetch(&dir.join("audio.wav"))?;
        let wav = Wav::open(dir.join(&audio))?;
        if wav.frames() == 0 {
            return Err(io::Error::other("the file has no sound"));
        }
        let frames = wav.frames() as u64;
        let p = Project {
            version: 1,
            name,
            audio,
            origin: std::path::absolute(origin)?,
            in_time,
            created: library::now(),
            rate: wav.rate(),
            frames,
            clips: vec![Clip::new(0, frames)],
            ..Default::default()
        };
        Library::save(&dir, &p)
    })();
    let _ = std::fs::remove_file(&lock);
    match made {
        Ok(()) => Ok(dir),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir); // made by this call
            Err(e)
        }
    }
}

pub enum Heard {
    Language(String, f32),
    /// New words and the part done.
    Words(Vec<Word>, f32),
    /// The part done, when the words come only at the end.
    Part(f32),
}

/// A transcript.
pub struct Found {
    pub words: Vec<Word>,
    pub people: Vec<String>,
    pub lang: String,
    /// Only the speakers were asked for.
    pub asked: bool,
}

/// Transcribes a whole file or one channel of it. `on` gets the words as they come; the words
/// returned are the same, with better times. `None`: stopped by `on`.
pub fn transcribe(
    wav: &Wav,
    channel: Option<usize>,
    lang: &str,
    names: &str,
    mut on: impl FnMut(Heard) -> bool,
) -> Result<Option<Vec<Word>>, String> {
    let r = Resampler::new(wav.rate(), ct_speech::RATE);
    let n = r.len(wav.frames());
    let names = split_names(names);
    let (rate, frames) = (f64::from(wav.rate()), wav.frames() as u64);
    let (mut last, mut all) = (0, vec![]);
    // The microphone of two tracks may also hear the computer.
    let (mut echo, mut next) = (Echo::default(), 0);
    let sound = |range: std::ops::Range<usize>| {
        let mut x = r.file(wav, channel, range.clone());
        if channel == Some(0) {
            if next != range.start {
                echo = Echo::default();
            }
            next = range.end;
            echo.clean(&mut x, &r.file(wav, Some(1), range));
        }
        x
    };
    let whole = ct_speech::transcribe(n, sound, lang, &names, |e| match e {
        Event::Language(l, p) => on(Heard::Language(l, p)),
        Event::Words(w, at) => {
            let words = w.into_iter().map(|w| {
                // Word times only go forward, which the editor relies on.
                let start = ((f64::from(w.start) * rate) as u64).clamp(last, frames);
                let end = ((f64::from(w.end) * rate) as u64).clamp(start, frames);
                last = start;
                Word { text: w.text, start, end, join: w.join, who: 0 }
            });
            let words: Vec<Word> = words.collect();
            all.extend_from_slice(&words);
            on(Heard::Words(words, (f64::from(at) * rate / frames.max(1) as f64).min(1.0) as f32))
        }
    })?;
    Ok(whole.then(|| {
        fit(wav, channel, &mut all);
        all
    }))
}

pub fn split_names(names: &str) -> Vec<&str> {
    names.split([',', '\n', ';']).map(str::trim).filter(|s| !s.is_empty()).collect()
}

/// Finds who says each word and numbers them from `first`. Returns how many people speak, or
/// `None` when stopped.
pub fn tell_apart(
    who: &Who,
    wav: &Wav,
    channel: Option<usize>,
    words: &mut [Word],
    first: u8,
    on: impl FnMut(f32) -> bool,
) -> Result<Option<usize>, String> {
    let r = Resampler::new(wav.rate(), ct_speech::RATE);
    let Some(heard) = who.listen(r.len(wav.frames()), |range| r.file(wav, channel, range), on)? else { return Ok(None) };
    let rate = wav.rate() as f32;
    let said: Vec<_> = words.iter().map(|w| (w.start as f32 / rate, w.end as f32 / rate, words::ends_sentence(&w.text))).collect();
    let who = heard.say(&said);
    let n = who.iter().max().map_or(0, |m| m + 1);
    words.iter_mut().zip(who).for_each(|(w, p)| w.who = first + p as u8);
    Ok(Some(n))
}

/// Tells speakers apart in a transcript that is there already.
pub fn speakers(p: &Project, wav: &Wav, mut words: Vec<Word>, model: &Path, mut on: impl FnMut(Heard) -> bool) -> Result<Option<Found>, String> {
    let who = Who::load(model)?;
    let mut far: Vec<Word> = words.iter().filter(|w| !p.tracks || w.who != 1).cloned().collect();
    let (channel, first) = if p.tracks { (Some(1), 2) } else { (None, 1) };
    let Some(n) = tell_apart(&who, wav, channel, &mut far, first, |d| on(Heard::Part(d)))? else { return Ok(None) };
    let mut people = p.people.clone();
    if n > 1 {
        let mut far = far.into_iter();
        words.iter_mut().filter(|w| !p.tracks || w.who != 1).for_each(|w| w.who = far.next().map_or(w.who, |f| f.who));
        people.truncate(usize::from(first) - 1);
        people.extend(number(n));
    }
    Ok(Some(Found { words, people, lang: p.lang.clone(), asked: true }))
}

/// Takes away what imports left that the end of the app or the computer broke off.
fn sweep(dir: &Path) {
    let lock = dir.join("lock");
    let free = || std::fs::File::open(&lock).is_ok_and(|f| f.try_lock().is_ok());
    if dir.extension().is_none() && !dir.join("project.json").exists() && free() {
        ["audio.part", "audio.wav", "lock"].iter().for_each(|f| _ = std::fs::remove_file(dir.join(f)));
        let _ = std::fs::remove_dir(dir); // only when nothing else is in it
    }
}

/// Recordings whose transcript was never finished, because the app or the computer stopped. One
/// that broke off gets its length from the sound that was saved.
pub fn unfinished(lib: &Library) -> Vec<(PathBuf, String)> {
    let mut out = vec![];
    for dir in std::fs::read_dir(&lib.dir).into_iter().flatten().flatten().map(|e| e.path()) {
        sweep(&dir);
        let Some(mut p) = Library::load(&dir).ok().filter(|p| p.unfinished && dir.extension().is_none()) else { continue };
        // Another copy of the app may be recording it right now.
        let lock = dir.join("lock");
        if std::fs::File::open(&lock).is_ok_and(|f| f.try_lock().is_err()) {
            continue;
        }
        if p.frames == 0 {
            let Ok(n) = Wav::open(dir.join(&p.audio)).map(|w| w.frames() as u64) else { continue };
            if n == 0 {
                let _ = lib.delete(&dir); // it broke off before any sound
                continue;
            }
            p.frames = n;
            p.clips = vec![Clip::new(0, n)];
            if Library::save(&dir, &p).is_err() {
                continue;
            }
        }
        let _ = std::fs::remove_file(lock);
        out.push((dir, p.name));
    }
    out
}

fn number(n: usize) -> Vec<String> {
    (1..=n).map(|i| format!("Speaker {i}")).collect()
}

/// Makes the whole transcript of a project, with who speaks when the model for that is there.
pub fn listen(
    p: &Project,
    wav: &Wav,
    lang: &str,
    names: &str,
    model: Option<&Path>,
    mut on: impl FnMut(Heard) -> bool,
) -> Result<Option<Found>, String> {
    let who = model.map(Who::load).transpose()?;
    let mut found = String::from(lang);
    if !p.tracks {
        let words = transcribe(wav, None, lang, names, |h| {
            if let Heard::Language(l, _) = &h {
                found.clone_from(l);
            }
            on(h)
        })?;
        let Some(mut words) = words else { return Ok(None) };
        let mut people = 0;
        if let Some(who) = &who
            && !words.is_empty()
        {
            match tell_apart(who, wav, None, &mut words, 1, |d| on(Heard::Part(d)))? {
                Some(n) => people = n,
                None => return Ok(None),
            }
        }
        if people < 2 {
            words.iter_mut().for_each(|w| w.who = 0); // nobody to tell apart
            people = 0;
        }
        return Ok(Some(Found { words, people: number(people), lang: found, asked: false }));
    }

    // The microphone is one person. The computer may be many.
    let share = if who.is_some() { 0.46 } else { 0.5 };
    let mut track = |channel: usize, from: f32, lang: &str, found: &mut String| {
        let mut unsure = false;
        let words = transcribe(wav, Some(channel), lang, names, |h| match h {
            // A track with little speech goes by the language of the other one.
            Heard::Language(_, sure) if sure < 0.9 && !found.is_empty() && lang.is_empty() => {
                unsure = true;
                false
            }
            Heard::Language(l, _) => {
                if found.is_empty() {
                    *found = l;
                }
                true
            }
            Heard::Words(_, d) | Heard::Part(d) => on(Heard::Part(from + d * share)),
        });
        (words, unsure)
    };
    let (Some(mut far), _) = ({
        let (w, u) = track(1, 0.0, lang, &mut found);
        (w?, u)
    }) else {
        return Ok(None);
    };
    let (near, unsure) = track(0, share, lang, &mut found);
    let mut near = near?;
    if unsure {
        let known = found.clone();
        near = track(0, share, &known, &mut found).0?;
    }
    let Some(mut near) = near else { return Ok(None) };
    let mut others = vec!["Others".to_string()];
    far.iter_mut().for_each(|w| w.who = 2);
    if let Some(who) = &who
        && !far.is_empty()
    {
        match tell_apart(who, wav, Some(1), &mut far, 2, |d| on(Heard::Part(2.0 * share + d * (1.0 - 2.0 * share))))? {
            Some(n) if n > 1 => others = number(n),
            Some(_) => {}
            None => return Ok(None),
        }
    }
    near.iter_mut().for_each(|w| w.who = 1);
    let near = words::without_echo(&near, &far, wav.rate());
    let people = [vec!["Me".to_string()], others].concat();
    Ok(Some(Found { words: words::weave(&near, &far, wav.rate()), people, lang: found, asked: false }))
}

/// Cuts pauses longer than 0.6 s down to 0.25 s. Words are never touched, however quiet.
pub fn without_pauses(t: &Timeline, wav: &Wav, peaks: &Peaks, said: &[Word]) -> Timeline {
    let mut quiet = silences(wav, peaks, 0.6, 0.25);
    for w in said {
        let i = quiet.partition_point(|q| q.end <= w.start);
        let mut k = i;
        while k < quiet.len() && quiet[k].start < w.end {
            let q = quiet[k].clone();
            let parts = [q.start..w.start.max(q.start), w.end.min(q.end)..q.end];
            let parts: Vec<_> = parts.into_iter().filter(|p| p.end > p.start).collect();
            let n = parts.len();
            quiet.splice(k..=k, parts);
            k += n.max(1);
            if n == 0 {
                k -= 1;
            }
        }
    }
    let least = u64::from(wav.rate()) / 5;
    quiet.retain(|q| q.end - q.start >= least);
    t.without(&quiet)
}

/// `transcribe <file> [--lang pt] [--names "Ana, OmniVoice"] [--speakers] [--tracks]
/// [--out text.srt]`, without a window. `--tracks`: left is the microphone, right the computer.
pub fn command(args: Vec<String>) -> Result<(), String> {
    let (mut file, mut lang, mut names, mut out) = (None, String::new(), String::new(), None);
    let (mut tracks, mut speakers) = (false, false);
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--lang" => lang = value()?,
            "--names" => names = value()?,
            "--tracks" => tracks = true,
            "--speakers" => speakers = true,
            "--out" => out = Some(PathBuf::from(value()?)),
            _ => file = Some(PathBuf::from(a)),
        }
    }
    let file = file.ok_or("which file?")?;
    let model = if speakers { Some(crate::models::speakers(&crate::settings::data_dir().ok_or("no data folder")?).ok_or("get the speaker model first, under Models in the app")?) } else { None };
    let out = out.unwrap_or_else(|| file.with_extension("txt"));
    let temp = std::env::temp_dir().join(format!("cyber-transcript-{}.wav", std::process::id()));
    let ffmpeg = crate::settings::data_dir().map(|d| crate::ffmpeg::first(&d)).unwrap_or_default();
    let converted = import(&file, &temp, &ffmpeg, |_| true).map_err(|e| e.to_string())? != Imported::AsItIs;
    let wav = Wav::open(if converted { &temp } else { &file }).map_err(|e| e.to_string());
    let done = wav.and_then(|wav| {
        let p = Project { tracks, ..Default::default() };
        let all = listen(&p, &wav, &lang, &names, model.as_deref(), |_| true)?.ok_or("stopped")?;
        let t = Timeline::new(vec![Clip::new(0, wav.frames() as u64)]);
        let (placed, rate) = (words::place(&t, &all.words), wav.rate());
        let text = as_text(&out, &placed, &all.words, &all.people, rate);
        library::write_whole(&out, text.as_bytes()).map_err(|e| e.to_string())
    });
    if converted {
        let _ = std::fs::remove_file(temp);
    }
    done
}

/// The transcript in the format the file name asks for.
pub fn as_text(path: &Path, placed: &[ct_core::Placed], said: &[Word], people: &[String], rate: u32) -> String {
    match path.extension().map(|e| e.to_ascii_lowercase()) {
        Some(e) if e == "srt" => words::srt(placed, said, people, rate),
        Some(e) if e == "vtt" => words::vtt(placed, said, people, rate),
        _ => words::txt(placed, said, people, rate),
    }
}

/// Part of a recording to make a voice from.
#[derive(Clone)]
pub struct Sample {
    pub mix: Mix,
    pub range: Range<u64>,
    /// The track to take when each has another person, or all.
    pub channel: Option<usize>,
    /// What is said in it, and who says it, as far as that is known.
    pub text: String,
    pub name: String,
}

impl Sample {
    pub fn seconds(&self) -> f64 {
        (self.range.end - self.range.start) as f64 / f64::from(self.mix.wav.rate())
    }

    /// The edited sound as the voice model wants it.
    pub fn sound(&self) -> Vec<f32> {
        let mix = Mix { tracks: false, ..self.mix.clone() };
        let ch = mix.channels();
        let mut all = vec![0.0; (self.range.end - self.range.start) as usize * ch];
        mix.read(self.range.start, &mut all);
        let one = |f: &[f32]| self.channel.map_or_else(|| f.iter().sum::<f32>() / ch as f32, |c| f[c]);
        let x: Vec<f32> = all.chunks_exact(ch).map(one).collect();
        resample(&x, mix.wav.rate(), ct_voice::RATE)
    }
}

/// What the editor needs of a project's sound.
pub struct Sound {
    pub wav: Arc<Wav>,
    pub peaks: Peaks,
}

pub fn open(dir: &Path) -> io::Result<(Project, Sound)> {
    let p = Library::load(dir)?;
    let audio = dir.join(&p.audio);
    let wav = Wav::open(&audio).map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", audio.display())))?;
    if (wav.frames() as u64) < p.frames || wav.rate() != p.rate {
        return Err(io::Error::other(format!("{} is not the recording it was", audio.display())));
    }
    let peaks = Peaks::build(&wav);
    Ok((p, Sound { wav: Arc::new(wav), peaks }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recording_that_broke_off_comes_back() {
        let root = std::env::temp_dir().join(format!("ct-broken-{}", std::process::id()));
        let lib = Library { dir: root.join("library"), old: root.join("old") };
        let make = |sound: usize| {
            let dir = lib.folder().unwrap();
            let p = Project { version: 1, name: sound.to_string(), audio: "audio.wav".into(), rate: 48_000, unfinished: true, ..Default::default() };
            Library::save(&dir, &p).unwrap();
            let mut w = ct_audio::WavWriter::create(dir.join("audio.wav"), 48_000, 2).unwrap();
            w.write(&vec![0.1; sound * 2]).unwrap();
            w.save(false).unwrap();
            std::mem::forget(w); // the app died
            let lock = std::fs::File::create(dir.join("lock")).unwrap();
            (dir, lock)
        };
        let (good, _) = make(48_000);
        let (empty, _) = make(0);
        let (busy, lock) = make(4_800);
        lock.lock().unwrap();
        let found = unfinished(&lib);
        assert_eq!(found, [(good.clone(), "48000".to_string())]);
        let p = Library::load(&good).unwrap();
        assert!(p.frames == 48_000 && p.clips.len() == 1 && !good.join("lock").exists());
        assert_eq!(Library::load(&busy).unwrap().frames, 0);
        assert!(lib.list().len() == 1 && (cfg!(windows) || !empty.exists()));
        drop(lock);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_import_that_broke_off_leaves_nothing() {
        let root = std::env::temp_dir().join(format!("ct-import-{}", std::process::id()));
        let lib = Library { dir: root.join("library"), old: root.join("old") };
        let make = || {
            let dir = lib.folder().unwrap();
            std::fs::write(dir.join("audio.part"), b"RIFF").unwrap();
            let lock = std::fs::File::create(dir.join("lock")).unwrap();
            (dir, lock)
        };
        let (gone, _) = make();
        let (busy, lock) = make();
        lock.lock().unwrap();
        let (theirs, _) = make();
        std::fs::write(theirs.join("notes.txt"), b"x").unwrap();
        assert!(unfinished(&lib).is_empty());
        assert!(!gone.exists() && busy.join("audio.part").exists() && theirs.join("notes.txt").exists());
        drop(lock);

        // Stopped, or not a sound: nothing is left either. What works leaves no lock.
        let count = || std::fs::read_dir(&lib.dir).unwrap().count();
        let (before, wav) = (count(), root.join("a.wav"));
        ct_audio::write_wav(&wav, &[0.1; 48_000], 48_000).unwrap();
        assert!(bring_in(&lib, &root.join("none.avi"), &[], |_| true).is_err());
        assert_eq!(count(), before);
        let dir = bring_in(&lib, &wav, &[], |_| true).unwrap();
        assert!(!dir.join("lock").exists() && !Library::load(&dir).unwrap().in_time);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_sample_takes_one_track_of_the_edit() {
        let p = std::env::temp_dir().join(format!("ct-sample-{}.wav", std::process::id()));
        let mut w = ct_audio::WavWriter::create(&p, 48_000, 2).unwrap();
        w.write(&[0.5, -0.25].repeat(48_000)).unwrap();
        w.finish().unwrap();
        let timeline = Timeline::new(vec![Clip::new(0, 48_000)]).remove(10_000..20_000);
        let mix = Mix { wav: Arc::new(Wav::open(&p).unwrap()), timeline: Arc::new(timeline), tracks: true };
        let sample = |channel| Sample { mix: mix.clone(), range: 14_000..38_000, channel, text: "".into(), name: "".into() };
        for (channel, level) in [(Some(0), 0.5), (Some(1), -0.25), (None, 0.125)] {
            let x = sample(channel).sound();
            assert_eq!(x.len(), 12_000);
            assert!((x[6_000] - level).abs() < 0.01, "{channel:?}: {}", x[6_000]);
        }
        assert_eq!(sample(None).seconds(), 0.5);
        drop(mix);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn speech_becomes_a_recording_of_its_own() {
        let root = std::env::temp_dir().join(format!("ct-adopt-{}", std::process::id()));
        let lib = Library { dir: root.join("library"), old: root.join("old") };
        std::fs::create_dir_all(&root).unwrap();
        let sound = root.join("1.wav");
        ct_audio::write_wav(&sound, &[0.1; 2_400], 24_000).unwrap();
        let dir = adopt(&lib, &sound, "Ana: Olá".into()).unwrap();
        assert_eq!(lib.made_from(&sound), Some(dir.clone()));
        std::fs::remove_file(&sound).unwrap();
        let (p, _) = open(&dir).unwrap();
        assert_eq!((p.name.as_str(), p.frames, p.transcribed), ("Ana: Olá", 2_400, false));
        assert!(adopt(&lib, &sound, "gone".into()).is_err());
        assert_eq!(lib.list().len(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn pauses_go_and_words_stay() {
        let p = std::env::temp_dir().join(format!("ct-pauses-{}.wav", std::process::id()));
        let x: Vec<f32> = (0..96_000)
            .map(|i| if (16_000..80_000).contains(&i) { 0.0 } else { 0.5 * (i as f32 * 0.1).sin() })
            .collect();
        ct_audio::write_wav(&p, &x, 16_000).unwrap();
        let wav = Wav::open(&p).unwrap();
        let peaks = Peaks::build(&wav);
        let t = Timeline::new(vec![Clip::new(0, 96_000)]);
        let short = without_pauses(&t, &wav, &peaks, &[]);
        assert!((short.len() as f64 / 16_000.0 - 2.25).abs() < 0.1, "{}", short.len());
        let quiet = Word { text: "psiu".into(), start: 40_000, end: 48_000, ..Default::default() };
        let kept = without_pauses(&t, &wav, &peaks, std::slice::from_ref(&quiet));
        assert_eq!(kept.len(), short.len() + 8_000);
        assert!(kept.clips().iter().any(|c| c.from <= 40_000 && c.to >= 48_000) || {
            let p = words::place(&kept, &[quiet]);
            p[0].end - p[0].start == 8_000
        });
    }
}
