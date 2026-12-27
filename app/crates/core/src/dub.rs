//! Dubbing: which lines a recording has, how much time each one gets, and what is kept of the work.
//! All positions are frames of the recording as it was imported, because a video keeps its length.

use crate::library::write_whole;
use crate::words::ends_sentence;
use crate::Word;
use serde::{Deserialize, Serialize};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::{fs, io};

/// Faster than this, in parts of the usual pace, sounds hurried.
pub const BRISK: f64 = 1.1;
/// Faster than this, words begin to get lost. In Portuguese a machine heard 1 word in 46 wrong at 17
/// letters a second, 3 at 19, 6 at 21 and 11 at 23.
pub const RUSHED: f64 = 1.2;
/// Speech is never squeezed more than this, even when it then runs into the next line.
const LIMIT: f64 = 1.3;
/// Letters a second ([`weight`]) that sound natural. People are kept within them.
const PACE: Range<f64> = 12.0..15.5;
/// Slower than this sounds dragged. A shorter line leaves a pause instead.
const CALM: f64 = 0.88;
/// Seconds a line may go on after the original one ended, when nobody speaks there.
const AFTER: f64 = 1.0;
/// Seconds left free before the next line.
const BREATH: f64 = 0.08;

/// Something said without a stop: what is translated, spoken and corrected as one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub id: u32,
    /// As [`Word::who`].
    pub who: u8,
    pub from: u64,
    pub to: u64,
    pub text: String,
    /// The translation. Empty when there is none yet.
    #[serde(default)]
    pub said: String,
    #[serde(default)]
    pub made: Option<Made>,
}

/// The sound made for a line.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Made {
    /// Name of the sound in the dub's folder.
    pub file: String,
    /// The words and the voice it was made from.
    pub said: String,
    pub voice: Option<String>,
    pub seconds: f64,
    /// How much faster than this person's usual pace it speaks.
    pub speed: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Dub {
    pub version: u32,
    /// Language it is dubbed into.
    pub to: String,
    pub lines: Vec<Line>,
    /// A saved voice for each person instead of their own, by [`Word::who`].
    #[serde(default)]
    pub cast: Vec<Option<String>>,
    /// The user says that everyone who speaks agreed to be cloned.
    #[serde(default)]
    pub agreed: bool,
    /// The original stays, quietly, under the new voices.
    #[serde(default)]
    pub under: bool,
}

/// Seconds for a line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    /// As long as the original.
    pub slot: f64,
    /// Until someone else speaks.
    pub most: f64,
}

impl Dub {
    /// Where a project keeps its dub into a language.
    pub fn folder(dir: &Path, to: &str) -> PathBuf {
        dir.join("dub").join(to)
    }

    /// The language worked on last.
    pub fn latest(dir: &Path) -> Option<String> {
        let all = fs::read_dir(dir.join("dub")).ok()?.flatten();
        let when = |e: &fs::DirEntry| fs::metadata(e.path().join("dub.json")).and_then(|m| m.modified()).ok();
        all.filter_map(|e| Some((when(&e)?, e.file_name().to_str()?.to_owned()))).max().map(|e| e.1)
    }

    pub fn load(dir: &Path, to: &str) -> io::Result<Option<Dub>> {
        let bytes = match fs::read(Dub::folder(dir, to).join("dub.json")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            b => b?,
        };
        let d: Dub = serde_json::from_slice(&bytes)?;
        if d.version > 1 {
            return Err(io::Error::other("this dub was made by a newer version of the app"));
        }
        // The names are only ever files of this folder.
        let plain = |m: &Made| Path::new(&m.file).components().count() == 1 && !m.file.contains(['/', '\\', ':']);
        if d.lines.iter().any(|l| l.from > l.to || l.made.as_ref().is_some_and(|m| !plain(m))) {
            return Err(io::Error::other("the dub file is damaged"));
        }
        Ok(Some(d))
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        let folder = Dub::folder(dir, &self.to);
        fs::create_dir_all(&folder)?;
        write_whole(&folder.join("dub.json"), &serde_json::to_vec(self)?)
    }

    /// The voice someone speaks in: a saved one, or their own when there is none.
    pub fn voice(&self, who: u8) -> Option<&String> {
        self.cast.get(usize::from(who))?.as_ref()
    }

    pub fn cast(&mut self, who: u8, voice: Option<String>) {
        let i = usize::from(who);
        if self.cast.len() <= i {
            self.cast.resize(i + 1, None);
        }
        self.cast[i] = voice;
    }

    /// The people who speak, in the order they first do.
    pub fn people(&self) -> Vec<u8> {
        let mut out = vec![];
        for l in &self.lines {
            if !out.contains(&l.who) {
                out.push(l.who);
            }
        }
        out
    }

    /// Whether a line's sound is what its words and voice ask for.
    pub fn fresh(&self, l: &Line) -> bool {
        l.made.as_ref().is_some_and(|m| m.said == l.said && m.voice.as_ref() == self.voice(l.who))
    }

    /// Takes the lines of a corrected transcript. Lines that did not change keep what was made.
    pub fn renew(&mut self, words: &[Word], rate: u32) {
        let mut old = std::mem::take(&mut self.lines);
        let mut next = old.iter().map(|l| l.id + 1).max().unwrap_or(0);
        self.lines = split(words, rate);
        for l in &mut self.lines {
            let same = |o: &Line| o.text == l.text && o.who == l.who && o.from.abs_diff(l.from) < u64::from(rate) / 2;
            match old.iter().position(same) {
                Some(i) => {
                    let o = old.swap_remove(i);
                    // Another length needs another sound.
                    let kept = (o.to - o.from).abs_diff(l.to - l.from) < u64::from(rate) / 5;
                    (l.id, l.said, l.made) = (o.id, o.said, o.made.filter(|_| kept));
                }
                None => {
                    l.id = next;
                    next += 1;
                }
            }
        }
    }

    /// The time a line has in a recording of `frames`.
    pub fn room(&self, i: usize, rate: u32, frames: u64) -> Room {
        let l = &self.lines[i];
        let sec = |f: u64| f as f64 / f64::from(rate);
        let slot = sec(l.to - l.from).max(0.3);
        let next = self.lines.iter().enumerate().filter(|(k, o)| *k != i && (o.from, *k) > (l.from, i)).map(|(_, o)| o.from).min();
        // People who talked at once may do so again.
        let end = next.unwrap_or(frames).max(l.to);
        let most = (sec(end.saturating_sub(l.from)) - if next.is_some() { BREATH } else { 0.0 }).clamp(slot, slot + AFTER);
        Room { slot, most }
    }
}

/// How long the letters of a text take to say, in letters. OmniVoice counts the same way.
pub fn weight(text: &str) -> f64 {
    let one = |c: char| match c {
        c if c.is_numeric() => 3.5,
        c if c.is_alphabetic() => 1.0,
        c if c.is_whitespace() => 0.2,
        _ => 0.5,
    };
    text.chars().map(one).sum()
}

/// How long to make a line that would naturally take `natural` seconds, and how much faster than
/// that it then is.
pub fn fit(natural: f64, room: Room) -> (f64, f64) {
    let seconds = if natural <= room.slot {
        (natural / CALM).min(room.slot)
    } else {
        // A little faster first, then into the pause after it, then faster still.
        (natural / BRISK).clamp(room.slot, room.most).max(natural / LIMIT)
    };
    (seconds, natural / seconds)
}

/// Letters a second someone speaks at in the recording, within what sounds natural.
pub fn pace(lines: &[Line], who: u8, rate: u32) -> f64 {
    let long = lines.iter().filter(|l| l.who == who && l.to - l.from >= u64::from(rate));
    let (letters, frames) = long.fold((0.0, 0), |(w, n), l| (w + weight(&l.text), n + l.to - l.from));
    if frames == 0 { 14.0 } else { (letters * f64::from(rate) / frames as f64).clamp(PACE.start, PACE.end) }
}

/// Seconds a text naturally takes. Even one word needs a moment to begin and to end.
pub fn natural(text: &str, pace: f64) -> f64 {
    weight(text) / pace + 0.15
}

/// How many characters fit into a line without hurry.
pub fn budget(room: Room, pace: f64) -> usize {
    // A little over the original's time may go into the pause after it. Spaces weigh less than letters.
    let seconds = (room.slot * BRISK).max((room.slot * BRISK + room.most) / 2.0).min(room.most * BRISK);
    (((seconds - 0.15) * pace / 0.87) as usize).max(6)
}

/// The words of a recording as lines to dub: sentences, without long pauses inside. Bits too short
/// to speak well alone go with their neighbour.
pub fn split(words: &[Word], rate: u32) -> Vec<Line> {
    let sec = |f: u64| f as f64 / f64::from(rate);
    let gap = |a: &Word, b: &Word| sec(b.start.saturating_sub(a.end));
    let long = |r: &Range<usize>| sec(words[r.end - 1].end.saturating_sub(words[r.start].start));
    let mut parts: Vec<Range<usize>> = vec![];
    let mut first = 0;
    for i in 1..=words.len() {
        let end = i == words.len() || {
            let (a, b) = (&words[i - 1], &words[i]);
            // A sentence never goes on for minutes: a recording without full stops would.
            a.who != b.who || ends_sentence(&a.text) || gap(a, b) > 0.9 || (long(&(first..i)) > 9.0 && (gap(a, b) > 0.25 || a.text.ends_with([',', ';', ':']))) || long(&(first..i)) > 14.0
        };
        if end {
            parts.push(first..i);
            first = i;
        }
    }
    let mut joined: Vec<Range<usize>> = vec![];
    for r in parts {
        if let Some(l) = joined.last_mut() {
            let (a, b) = (&words[l.end - 1], &words[r.start]);
            if a.who == b.who && gap(a, b) < 0.5 && long(l).min(long(&r)) < 1.3 && long(&(l.start..r.end)) < 9.0 {
                l.end = r.end;
                continue;
            }
        }
        joined.push(r);
    }
    joined
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            let w = &words[r];
            let mut text = String::new();
            for x in w {
                if !text.is_empty() && !x.join {
                    text.push(' ');
                }
                text += &x.text;
            }
            Line { id: i as u32, who: w[0].who, from: w[0].start, to: w.iter().map(|x| x.end).max().unwrap_or(0).max(w[0].start), text, ..Default::default() }
        })
        .collect()
}

/// The parts of the recording to clone someone from, in time order, about ten seconds together:
/// their longest stretches in which nobody else speaks. Empty when they never speak alone.
pub fn sample(lines: &[Line], who: u8, rate: u32) -> Vec<usize> {
    let sec = |l: &Line| (l.to - l.from) as f64 / f64::from(rate);
    let alone = |l: &Line| !lines.iter().any(|o| o.who != who && o.from < l.to && l.from < o.to);
    let mut all: Vec<usize> = (0..lines.len()).filter(|i| lines[*i].who == who && sec(&lines[*i]) >= 0.8 && alone(&lines[*i])).collect();
    // Longest first; of equal ones the earliest.
    all.sort_by(|a, b| sec(&lines[*b]).total_cmp(&sec(&lines[*a])));
    let (mut out, mut total) = (vec![], 0.0);
    for i in all {
        let s = sec(&lines[i]);
        if total + s <= 14.0 || out.is_empty() {
            out.push(i);
            total += s;
        }
        if total >= 8.0 {
            break;
        }
    }
    out.sort_unstable();
    out
}
