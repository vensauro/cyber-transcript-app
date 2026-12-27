//! Tells who speaks when, with NVIDIA's Nemotron 3 Diarization (up to eight people). What goes
//! around the network (features and the cache that remembers each voice) follows the
//! implementation in Hugging Face `transformers`, which is Apache-2.0.

use rten::{Model, NodeId};
use rten_tensor::NdTensor;
use rten_tensor::prelude::*;
use std::f64::consts::PI;
use std::ops::Range;
use std::path::Path;

/// People it can tell apart.
pub const PEOPLE: usize = 8;

/// The part that is too big for the executable: where it comes from, its size and its SHA-256.
pub const URL: &str = "https://huggingface.co/NealCaren/Nemotron-3-Diarization-ONNX/resolve/46642c09b3bd014c5ceb19d20524fa2f1dc27dee/step_int8.onnx";
pub const BYTES: u64 = 103_325_385;
pub const SHA256: &str = "1f18a5aed4909677d3618c9e6ed6e3003720b6d6e766f0f8b337aa4fcb0a9d2a";

const FFT: usize = 512;
const WINDOW: usize = 400;
/// Samples between two outputs: 10 ms.
const HOP: usize = 160;
const MELS: usize = 128;
const BINS: usize = FFT / 2 + 1;
/// Outputs for each frame inside the network.
const STACK: usize = 8;
const WIDTH: usize = 512;

// Frames of 80 ms. NVIDIA's settings for recordings.
const CHUNK: usize = 340;
const AHEAD: usize = 40;
const RECENT: usize = 40;
const MOVE: usize = 300;
const KEPT: usize = 264;

type Frame = [f32; WIDTH];
type Voices = [f32; PEOPLE];

pub struct Who {
    embed: Model,
    step: Model,
    ends: [(NodeId, NodeId); 2],
    mel: Mel,
    silence: Box<Frame>,
}

/// Who speaks, every 10 ms.
pub struct Heard(Vec<Voices>);

fn floats(b: &[u8]) -> Vec<f32> {
    b.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect()
}

struct Mel {
    filters: Vec<(usize, Vec<f32>)>,
    window: Vec<f64>,
    turn: Vec<(f64, f64)>,
}

impl Mel {
    fn new() -> Mel {
        let all = floats(include_bytes!("../../../vendor/nemotron-diar/mel_filters.bin"));
        let filters = all
            .as_chunks::<BINS>()
            .0
            .iter()
            .map(|row| {
                let first = row.iter().position(|v| *v != 0.0).unwrap_or(0);
                let last = row.iter().rposition(|v| *v != 0.0).map_or(first, |l| l + 1);
                (first, row[first..last].to_vec())
            })
            .collect();
        let window = (0..WINDOW).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / (WINDOW - 1) as f64).cos()).collect();
        let turn = (0..FFT / 2).map(|i| (-2.0 * PI * i as f64 / FFT as f64).sin_cos()).map(|(s, c)| (c, s)).collect();
        Mel { filters, window, turn }
    }

    fn fft(&self, x: &mut [(f64, f64); FFT]) {
        for i in 0..FFT {
            let j = i.reverse_bits() >> (usize::BITS - FFT.trailing_zeros());
            if j > i {
                x.swap(i, j);
            }
        }
        let mut half = 1;
        while half < FFT {
            for block in x.chunks_exact_mut(2 * half) {
                let (a, b) = block.split_at_mut(half);
                for (k, (a, b)) in a.iter_mut().zip(b).enumerate() {
                    let (c, s) = self.turn[k * (FFT / 2 / half)];
                    let t = (b.0 * c - b.1 * s, b.0 * s + b.1 * c);
                    *b = (a.0 - t.0, a.1 - t.1);
                    *a = (a.0 + t.0, a.1 + t.1);
                }
            }
            half *= 2;
        }
    }

    /// The samples that outputs `r` look at. May start before 0 and end past the audio.
    fn needs(r: &Range<usize>) -> Range<i64> {
        let (a, b) = (r.start as i64 * HOP as i64, r.end as i64 * HOP as i64);
        a - WINDOW as i64 / 2 - 1..b + WINDOW as i64 / 2
    }

    /// Features of outputs `r`. `x` holds the samples of [`Self::needs`].
    fn run(&self, x: &[f32], r: Range<usize>, out: &mut Vec<f32>) {
        for i in 0..r.len() {
            let x = &x[i * HOP..i * HOP + WINDOW + 1];
            let mut f = [(0.0, 0.0); FFT];
            for (k, w) in self.window.iter().enumerate() {
                f[k + (FFT - WINDOW) / 2].0 = f64::from(x[k + 1] - 0.97 * x[k]) * w;
            }
            self.fft(&mut f);
            for (first, row) in &self.filters {
                let e: f64 = row.iter().zip(&f[*first..]).map(|(w, (a, b))| f64::from(*w) * (a * a + b * b)).sum();
                out.push((e + 2f64.powi(-24)).ln() as f32);
            }
        }
    }
}

/// What the network remembers: the most telling frames of each person, and the newest frames.
#[derive(Default)]
struct Memory {
    kept: Vec<(Frame, Voices)>,
    recent: Vec<Frame>,
    /// Its frames are no longer in time order, so what was heard in them is not worked out anew.
    sorted: bool,
}

impl Memory {
    /// `input` went into the network and `heard` came out. `new` frames after the memory are done.
    fn update(&mut self, input: &[Frame], heard: &[Voices], new: usize, silence: &Frame) {
        let kept = self.kept.len();
        let end = kept + self.recent.len() + new;
        let waiting = end - kept;
        if !self.sorted {
            self.kept.iter_mut().zip(heard).for_each(|(k, h)| k.1 = *h);
        }
        let moved = if waiting > RECENT { MOVE.max(waiting - RECENT).min(waiting) } else { 0 };
        self.kept.extend((kept..kept + moved).map(|i| (input[i], heard[i])));
        self.recent = input[kept + moved..end].to_vec();
        if self.kept.len() > KEPT {
            self.kept = shrink(&self.kept, silence);
            self.sorted = true;
        }
    }
}

/// Keeps the clearest frames of each person, and one of silence for each.
fn shrink(all: &[(Frame, Voices)], silence: &Frame) -> Vec<(Frame, Voices)> {
    const SHARE: usize = KEPT / PEOPLE - 1;
    const LEAST: f32 = 0.25;
    let two = std::f32::consts::LN_2;
    let mut picks: Vec<(f32, usize, usize)> = vec![];
    for who in 0..PEOPLE {
        // Clear means: this person surely speaks and nobody else does.
        let mut scores: Vec<f32> = all
            .iter()
            .map(|(_, v)| {
                let others: f32 = v.iter().map(|p| (1.0 - p).max(LEAST).ln()).sum();
                let s = v[who].max(LEAST).ln() - (1.0 - v[who]).max(LEAST).ln() + others + two;
                if v[who] > 0.5 { s } else { f32::NEG_INFINITY }
            })
            .collect();
        if scores.iter().filter(|s| **s > 0.0).count() >= SHARE / 2 {
            scores.iter_mut().filter(|s| **s <= 0.0).for_each(|s| *s = f32::NEG_INFINITY);
        }
        scores.iter_mut().skip(KEPT).for_each(|s| *s += 0.05);
        // The best frames of everyone come before the rest of anyone.
        for (n, more) in [(SHARE * 3 / 4, 2.0 * two), (SHARE * 3 / 2, two)] {
            let mut order: Vec<usize> = (0..scores.len()).collect();
            order.sort_by(|a, b| scores[*b].total_cmp(&scores[*a]));
            order.iter().take(n).for_each(|i| scores[*i] += more);
        }
        picks.extend(scores.into_iter().chain([f32::INFINITY]).enumerate().map(|(i, s)| (s, who, i)));
    }
    picks.sort_by(|a, b| b.0.total_cmp(&a.0));
    picks.truncate(KEPT);
    // By person, then in time order. Places nobody fills hold silence, at the end.
    picks.sort_by_key(|p| (p.0 == f32::NEG_INFINITY, p.1, p.2));
    let quiet = (*silence, [0.0; PEOPLE]);
    picks.iter().map(|p| if p.0 == f32::NEG_INFINITY { quiet } else { all.get(p.2).copied().unwrap_or(quiet) }).collect()
}

impl Who {
    /// `path` is the file from [`URL`].
    pub fn load(path: &Path) -> Result<Who, String> {
        let bad = |e: &dyn std::fmt::Display| format!("The speaker model could not be loaded: {e}");
        let embed = Model::load_static_slice(include_bytes!("../../../vendor/nemotron-diar/embed.onnx")).map_err(|e| bad(&e))?;
        // SAFETY: the file is only ever replaced whole, by renaming.
        let step = unsafe { Model::load_mmap(path) }.map_err(|e| bad(&e))?;
        let ends = |m: &Model| Some((*m.input_ids().first()?, *m.output_ids().first()?));
        let ends = [ends(&embed), ends(&step)].map(|e| e.ok_or_else(|| bad(&"it is empty")));
        let [a, b] = ends;
        let silence = floats(include_bytes!("../../../vendor/nemotron-diar/silence_embeds.bin"));
        let silence = Box::new(silence.try_into().map_err(|_| bad(&"wrong silence"))?);
        Ok(Who { ends: [a?, b?], embed, step, mel: Mel::new(), silence })
    }

    fn run(&self, m: usize, x: Vec<f32>, width: usize) -> Result<Vec<f32>, String> {
        let model = [&self.embed, &self.step][m];
        let x = NdTensor::from_data([1, x.len() / width, width], x);
        let out = model.run(vec![(self.ends[m].0, x.into())], &[self.ends[m].1], None).map_err(|e| e.to_string())?;
        let out: NdTensor<f32, 3> = out.into_iter().next().ok_or("no answer")?.try_into().map_err(|_| "a strange answer")?;
        Ok(out.to_vec())
    }

    /// Listens to `samples` samples at [`crate::RATE`], asking `audio` for them piece by piece.
    /// `on` gets the part done and stops the work by answering no: then the result is `None`.
    pub fn listen(
        &self,
        samples: usize,
        mut audio: impl FnMut(Range<usize>) -> Vec<f32>,
        mut on: impl FnMut(f32) -> bool,
    ) -> Result<Option<Heard>, String> {
        let outputs = samples / HOP;
        let frames = outputs.div_ceil(STACK);
        let mut memory = Memory::default();
        let mut heard = Vec::with_capacity(outputs);
        let mut start = 0;
        while start < frames {
            let end = (start + CHUNK).min(frames);
            let r = start * STACK..((end + AHEAD) * STACK).min(outputs);
            let need = Mel::needs(&r);
            let mut x = vec![0.0; (0 - need.start).max(0) as usize];
            x.extend(audio(need.start.max(0) as usize..(need.end as usize).min(samples)));
            x.resize((need.end - need.start) as usize, 0.0);
            let mut features = Vec::with_capacity(r.len() * MELS);
            self.mel.run(&x, r, &mut features);

            let mut input: Vec<Frame> = memory.kept.iter().map(|k| k.0).chain(memory.recent.iter().copied()).collect();
            let old = input.len();
            input.extend_from_slice(self.run(0, features, MELS)?.as_chunks::<WIDTH>().0);
            let out = self.run(1, input.as_flattened().to_vec(), WIDTH)?;
            let voices: Vec<Voices> =
                out.as_chunks::<PEOPLE>().0.iter().map(|v| v.map(|x| 1.0 / (1.0 + (-x).exp()))).collect();
            if voices.len() != input.len() * STACK {
                return Err("The speaker model gave a strange answer.".into());
            }
            let mean: Vec<Voices> = voices
                .as_chunks::<STACK>()
                .0
                .iter()
                .map(|c| std::array::from_fn(|w| c.iter().map(|v| v[w]).sum::<f32>() / STACK as f32))
                .collect();
            memory.update(&input, &mean, end - start, &self.silence);
            heard.extend_from_slice(&voices[old * STACK..(old + end - start) * STACK]);
            start = end;
            if !on(end as f32 / frames as f32) {
                return Ok(None);
            }
        }
        heard.truncate(outputs);
        Ok(Some(Heard(heard)))
    }
}

impl Heard {
    /// Who speaks most between two times, and how sure that is.
    fn at(&self, from: f32, to: f32) -> (usize, f32) {
        let i = |t: f32| ((t * 100.0).max(0.0) as usize).min(self.0.len());
        let part = &self.0[i(from).min(self.0.len().saturating_sub(1))..i(to).max((i(from) + 1).min(self.0.len()))];
        let sum = |w: usize| part.iter().map(|v| v[w]).sum::<f32>() / part.len().max(1) as f32;
        (0..PEOPLE).map(|w| (w, sum(w))).max_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or((0, 0.0))
    }

    /// The person who says each word. `words`: start, end, and whether a sentence ends there.
    /// People are numbered from 0 in the order they first speak.
    pub fn say(&self, words: &[(f32, f32, bool)]) -> Vec<usize> {
        let mut who: Vec<usize> = vec![];
        for &(a, b, _) in words {
            let mut best = self.at(a, b);
            // Word times are rough: look a little around when it seems nobody speaks.
            for more in [0.25, 0.5, 1.0] {
                if best.1 < 0.2 {
                    best = self.at(a - more, b + more);
                }
            }
            who.push(if best.1 < 0.05 { who.last().copied().unwrap_or(best.0) } else { best.0 });
        }
        // Word times are rough, so a change close to the end of a sentence belongs at that end.
        for i in 1..who.len() {
            let (old, new) = (who[i - 1], who[i]);
            if old == new || words[i - 1].2 {
                continue;
            }
            for d in 1..=2 {
                if i > d && words[i - 1 - d].2 && who[i - d..i].iter().all(|w| *w == old) {
                    who[i - d..i].fill(new);
                    break;
                }
                if i + d <= who.len() && words[i + d - 1].2 && who[i..i + d].iter().all(|w| *w == new) {
                    who[i..i + d].fill(old);
                    break;
                }
            }
        }
        // One stray word inside someone's sentence is theirs too.
        for i in 1..who.len().saturating_sub(1) {
            if who[i - 1] == who[i + 1] && who[i] != who[i - 1] && !words[i - 1].2 && !words[i].2 {
                who[i] = who[i - 1];
            }
        }
        let mut order = vec![];
        who.iter_mut().for_each(|w| {
            let n = order.iter().position(|o| o == w).unwrap_or_else(|| {
                order.push(*w);
                order.len() - 1
            });
            *w = n;
        });
        who
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_move_to_the_end_of_a_sentence() {
        // Person 1 until 1.0 s, person 0 after. The words' times are 0.2 s late.
        let h = Heard((0..200).map(|i| std::array::from_fn(|w| if w == usize::from(i < 100) { 0.9 } else { 0.0 })).collect());
        let w = |i: usize, end| (i as f32 * 0.3 + 0.2, i as f32 * 0.3 + 0.45, end);
        let words = [w(0, false), w(1, false), w(2, false), w(3, true), w(4, false), w(5, false)];
        assert_eq!(h.say(&words), [0, 0, 0, 0, 1, 1]);
    }

    #[test]
    fn the_memory_keeps_everyone() {
        let frames: Vec<(Frame, Voices)> = (0..400)
            .map(|i| ([i as f32; WIDTH], std::array::from_fn(|w| if w == usize::from(i > 380) { 0.99 } else { 0.01 })))
            .collect();
        let kept = shrink(&frames, &[-1.0; WIDTH]);
        assert_eq!(kept.len(), KEPT);
        assert_eq!(kept.iter().filter(|k| k.0[0] > 380.0).count(), 19);
    }
}
