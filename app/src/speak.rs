//! `speak`: clones a voice without opening a window. Writes the audio and, next to it, a report.
//!
//! cyber-transcript speak --voice ref.wav --words ref.txt --text "…" --lang pt --out out.wav
//!     [--steps 32] [--seconds 4.5] [--device CPU] [--models folder]

use ct_audio::{Wav, resample, write_wav};
use ct_voice::{Engine, RATE, Speech, Voice};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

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
    let wav = Wav::open(need("voice")?).map_err(|e| e.to_string())?;
    let mono: Vec<f32> = (0..wav.frames()).map(|i| wav.mono(i)).collect();
    let words = std::fs::read_to_string(need("words")?).map_err(|e| e.to_string())?;
    let voice = Voice { audio: resample(&mono, wav.rate(), RATE), text: words.trim().to_owned() };
    let models = o.get("models").map(PathBuf::from).or_else(|| Some(crate::settings::data_dir()?.join("models"))).ok_or("no models folder")?;
    let number = |k: &str| o.get(k).map(|v| v.parse::<f32>().map_err(|_| format!("--{k} is not a number"))).transpose();

    let t = Instant::now();
    let mut engine = Engine::load(
        &models.join("omnivoice-base-Q8_0.gguf"),
        &models.join("omnivoice-tokenizer-Q8_0.gguf"),
        o.get("device").map(String::as_str),
    )?;
    let loaded = t.elapsed().as_secs_f32();
    let s = Speech {
        text: need("text")?,
        lang: o.get("lang").map_or("", String::as_str),
        steps: number("steps")?.unwrap_or(32.0) as u32,
        seconds: number("seconds")?,
    };
    let mut report = format!("load {loaded:.2} s\n");
    // Twice: the first run also compiles the GPU programs.
    for run in ["first", "second"] {
        let t = Instant::now();
        let audio = engine.speak(&voice, &s)?;
        let (took, length) = (t.elapsed().as_secs_f32(), audio.len() as f32 / RATE as f32);
        report += &format!("{run}: {length:.3} s of speech in {took:.2} s = {:.1}x realtime\n", length / took);
        write_wav(out, &audio, RATE).map_err(|e| e.to_string())?;
    }
    Ok(report)
}
