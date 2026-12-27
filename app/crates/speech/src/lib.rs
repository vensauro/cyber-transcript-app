//! Speech to text with tinyasr. The models are inside the executable.

pub mod live;
pub mod who;

use flate2::read::GzDecoder;
use std::io::Read;
use std::ops::Range;
use std::sync::OnceLock;
use tinyasr::lid;

/// Sample rate of the audio to transcribe, which is mono.
pub const RATE: u32 = tinyasr::SAMPLE_RATE;

/// The languages inside, with their names.
pub const LANGUAGES: [(&str, &str); 4] = [("pt", "Português"), ("en", "English"), ("es", "Español"), ("it", "Italiano")];

struct Engine {
    asr: tinyasr::Models,
    lid: lid::Model,
}

#[derive(Clone, Debug)]
pub struct Word {
    pub text: String,
    /// Seconds from the start.
    pub start: f32,
    pub end: f32,
    pub join: bool,
}

pub enum Event {
    /// The language it goes on in, and how sure that is (1 when it was chosen by the user).
    Language(String, f32),
    /// More words, and the seconds done.
    Words(Vec<Word>, f32),
}

fn unpack(b: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    GzDecoder::new(b).read_to_end(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Loads the models now, so the first use does not wait for them.
pub fn warm_up() {
    let _ = engine();
}

/// Loads the models at first use, and keeps them.
fn engine() -> Result<&'static Engine, String> {
    static ENGINE: OnceLock<Result<Engine, String>> = OnceLock::new();
    ENGINE
        .get_or_init(|| {
            macro_rules! model {
                ($name:literal) => {
                    unpack(include_bytes!(concat!("../../../vendor/tinyasr/models/", $name, ".gz")))?
                };
            }
            let vad = model!("silero_vad.onnx");
            // Half the processor's threads: these are its real cores, and the window stays smooth.
            let threads = std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 8);
            let mut asr = tinyasr::Models::load(tinyasr::Files { asr: &model!("en-es-it-pt.tzf"), vad: &vad })?;
            asr.set_threads(threads);
            let mut lid = lid::Model::from_bytes(&model!("tinylid.bin"))?;
            lid.set_vad(&vad)?;
            lid.set_threads(threads);
            Ok(Engine { asr, lid })
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// Transcribes `samples` samples, asking `audio` for them piece by piece. An empty `lang` finds
/// the language. `names` are words to expect. `on` stops the work by answering no: then the
/// result is `false`.
pub fn transcribe(
    samples: usize,
    mut audio: impl FnMut(Range<usize>) -> Vec<f32>,
    lang: &str,
    names: &[&str],
    mut on: impl FnMut(Event) -> bool,
) -> Result<bool, String> {
    const PIECE: usize = RATE as usize * 20;
    let e = engine()?;
    let mut at = 0;
    let mut lang = lang.to_owned();
    if lang.is_empty() {
        // The first minute with speech decides.
        let known = LANGUAGES.map(|l| l.0);
        let mut sure = 0.0;
        while at < samples {
            let end = (at + 3 * PIECE).min(samples);
            if let Some((l, p)) = e.lid.detect(&audio(at..end), &known) {
                (lang, sure) = (l, p);
                break;
            }
            at = end;
        }
        if lang.is_empty() {
            return Ok(true); // nobody speaks
        }
        if !on(Event::Language(lang.clone(), sure)) {
            return Ok(false);
        }
        at = 0;
    } else if !on(Event::Language(lang.clone(), 1.0)) {
        return Ok(false);
    }
    let mut t = tinyasr::Transcription::new(&e.asr, &lang, tinyasr::DEFAULT_BEAM)?;
    t.set_context_phrases(names, tinyasr::DEFAULT_CONTEXT_SCORE);
    while at < samples {
        let end = (at + PIECE).min(samples);
        t.push(&audio(at..end));
        at = end;
        if at == samples {
            t.finish();
        }
        while let Some(words) = t.next() {
            let words = words.into_iter().map(|w| Word { text: w.text, start: w.start, end: w.end, join: w.join });
            if !on(Event::Words(words.collect(), t.position())) {
                return Ok(false);
            }
        }
        if !on(Event::Words(vec![], t.position())) {
            return Ok(false);
        }
    }
    Ok(true)
}
