//! Transcript words, where the edit puts them, and the text formats they export to.

use crate::Timeline;
use serde::{Deserialize, Serialize};
use std::ops::Range;

/// A word with its place in the source, in frames.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Word {
    #[serde(rename = "w")]
    pub text: String,
    #[serde(rename = "a")]
    pub start: u64,
    #[serde(rename = "b")]
    pub end: u64,
    /// Written without a space before it.
    #[serde(rename = "j", default, skip_serializing_if = "std::ops::Not::not")]
    pub join: bool,
    /// Who says it: a place in the project's people, counted from 1. 0 when that is not known.
    #[serde(rename = "s", default, skip_serializing_if = "is_zero")]
    pub who: u8,
}

fn is_zero(n: &u8) -> bool {
    *n == 0
}

/// A word in the edited result. The same word appears twice when its audio was pasted twice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    pub word: usize,
    pub start: u64,
    pub end: u64,
}

/// The words heard in the result: those whose middle is still there. `words` are in time order,
/// except that people who talk at once keep their sentences whole.
pub fn place(t: &Timeline, words: &[Word]) -> Vec<Placed> {
    let mid = |w: &Word| w.start + (w.end.saturating_sub(w.start)) / 2;
    // Bounds that only grow, to find the words of a clip fast.
    let mut before: Vec<u64> = words.iter().map(mid).collect();
    let mut after = before.clone();
    for i in 1..before.len() {
        before[i] = before[i].max(before[i - 1]);
    }
    for i in (1..after.len()).rev() {
        after[i - 1] = after[i - 1].min(after[i]);
    }
    let mut out = Vec::new();
    for (i, c) in t.clips().iter().enumerate() {
        let first = before.partition_point(|m| *m < c.from);
        let end = after.partition_point(|m| *m < c.to);
        for (n, w) in words.iter().enumerate().take(end).skip(first) {
            if !(c.from..c.to).contains(&mid(w)) {
                continue;
            }
            let at = |f: u64| t.start(i) + f.clamp(c.from, c.to) - c.from;
            out.push(Placed { word: n, start: at(w.start), end: at(w.end) });
        }
    }
    out
}

pub fn ends_sentence(s: &str) -> bool {
    s.trim_end_matches(['"', '\'', ')', '”', '»']).ends_with(['.', '?', '!', '…'])
}

/// Splits the words into paragraphs: where someone else speaks, at pauses and where sentences end.
pub fn paragraphs(placed: &[Placed], words: &[Word], rate: u32) -> Vec<Range<usize>> {
    let rate = u64::from(rate);
    let mut out = Vec::new();
    let mut first = 0;
    for i in 1..=placed.len() {
        let end = i == placed.len() || {
            let gap = placed[i].start.saturating_sub(placed[i - 1].end);
            let stop = ends_sentence(&words[placed[i - 1].word].text);
            words[placed[i].word].who != words[placed[i - 1].word].who || gap > rate * 2 || (stop && (gap * 10 > rate * 7 || i - first >= 40)) || i - first >= 120
        };
        if end {
            out.push(first..i);
            first = i;
        }
    }
    out
}

/// What to cut to delete words `picked`: up to where the next word starts, so no gap is left, but
/// a real pause after them stays.
pub fn span(placed: &[Placed], picked: Range<usize>, rate: u32) -> Range<u64> {
    let part = &placed[picked.clone()];
    let first = part.iter().map(|p| p.start).min().unwrap_or(0);
    let last = part.iter().map(|p| p.end).max().unwrap_or(first);
    let end = match placed.get(picked.end) {
        Some(next) if next.start >= last && next.start - last < u64::from(rate) / 2 => next.start,
        _ => last,
    };
    first..end.max(first)
}

/// The words with a time inside `range`, as indices into `placed`.
pub fn inside(placed: &[Placed], range: &Range<u64>) -> Range<usize> {
    let mid = |p: &Placed| p.start + (p.end - p.start) / 2;
    let there = |p: &Placed| range.contains(&mid(p));
    match placed.iter().position(there) {
        Some(first) => first..placed.iter().rposition(there).map_or(first, |l| l + 1),
        None => 0..0,
    }
}

/// The words that lie whole inside a range, and the range without the half words at its edges.
/// Quiet up to 0.15 s stays before the first word and after the last.
pub fn whole(placed: &[Placed], range: &Range<u64>, rate: u32) -> (Range<usize>, Range<u64>) {
    let (slack, quiet) = (u64::from(rate) / 20, u64::from(rate) * 3 / 20);
    let there = |p: &Placed| p.start + slack >= range.start && p.end <= range.end + slack;
    let mut picked = inside(placed, range);
    while !picked.is_empty() && !there(&placed[picked.start]) {
        picked.start += 1;
    }
    while !picked.is_empty() && !there(&placed[picked.end - 1]) {
        picked.end -= 1;
    }
    if picked.is_empty() {
        return (picked, range.clone());
    }
    let before = picked.start.checked_sub(1).map_or(0, |i| placed[i].end);
    let after = placed.get(picked.end).map_or(u64::MAX, |p| p.start);
    let (first, last) = (placed[picked.start].start, placed[picked.end - 1].end);
    let start = first.saturating_sub(quiet).max(before.min(first)).max(range.start.min(first));
    let end = last.saturating_add(quiet).min(after.max(last)).min(range.end.max(last));
    (picked, start..end)
}

pub fn text(placed: &[Placed], words: &[Word]) -> String {
    let mut out = String::new();
    for p in placed {
        let w = &words[p.word];
        if !out.is_empty() && !w.join {
            out.push(' ');
        }
        out += &w.text;
    }
    out
}

/// Hesitations with no meaning of their own. "um" is left alone in Portuguese, where it is "a".
pub fn is_filler(text: &str, lang: &str) -> bool {
    let w: String = text.chars().filter(|c| c.is_alphabetic()).flat_map(char::to_lowercase).collect();
    match lang.split(['-', '_']).next().unwrap_or("") {
        "pt" => matches!(w.as_str(), "ahn" | "ãhn" | "hã" | "ãh" | "ah" | "ãn" | "hum" | "humm" | "hmm" | "hm" | "uhm" | "éé" | "ééé" | "eh" | "ehh"),
        "es" => matches!(w.as_str(), "eh" | "ehh" | "em" | "ehm" | "mmm" | "hmm" | "ah"),
        "it" => matches!(w.as_str(), "ehm" | "uhm" | "mmm" | "hmm" | "eh" | "ah"),
        _ => matches!(w.as_str(), "uh" | "uhh" | "um" | "umm" | "uhm" | "er" | "erm" | "hmm" | "hm" | "mm" | "ah"),
    }
}

/// Subtitle lines: at most 84 letters or 6 seconds, broken at sentences and pauses.
fn cues(placed: &[Placed], words: &[Word], rate: u32) -> Vec<(u64, u64, u8, String)> {
    let mut out = Vec::new();
    let mut first = 0;
    for i in 1..=placed.len() {
        let full = i == placed.len() || {
            let line = text(&placed[first..=i], words).chars().count();
            let gap = placed[i].start.saturating_sub(placed[i - 1].end);
            line > 84
                || words[placed[i].word].who != words[placed[first].word].who
                || placed[i].end.saturating_sub(placed[first].start) > u64::from(rate) * 6
                || gap * 10 > u64::from(rate) * 8
                || ends_sentence(&words[placed[i - 1].word].text)
        };
        if full {
            out.push((placed[first].start, placed[i - 1].end, words[placed[first].word].who, text(&placed[first..i], words)));
            first = i;
        }
    }
    out.sort_by_key(|c| c.0);
    out
}

fn stamp(frame: u64, rate: u32, comma: char) -> String {
    let ms = (frame * 1000 + u64::from(rate) / 2) / u64::from(rate);
    format!("{:02}:{:02}:{:02}{comma}{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

/// The name of a speaker, or nothing when it is not known who speaks.
pub fn name(who: u8, people: &[String]) -> Option<String> {
    let i = usize::from(who).checked_sub(1)?;
    Some(people.get(i).filter(|n| !n.is_empty()).cloned().unwrap_or_else(|| format!("Speaker {who}")))
}

fn named(who: u8, people: &[String], text: &str) -> String {
    name(who, people).map_or(text.into(), |n| format!("{n}: {text}"))
}

pub fn txt(placed: &[Placed], words: &[Word], people: &[String], rate: u32) -> String {
    let mut out = String::new();
    let mut last = 0;
    for r in paragraphs(placed, words, rate) {
        let who = words[placed[r.start].word].who;
        let line = text(&placed[r], words);
        // The name stands where someone begins to speak, not on each of their paragraphs.
        out += &if who == last { line } else { named(who, people, &line) };
        out += "\n\n";
        last = who;
    }
    out.trim_end().to_owned() + "\n"
}

pub fn srt(placed: &[Placed], words: &[Word], people: &[String], rate: u32) -> String {
    let mut out = String::new();
    for (i, (a, b, who, t)) in cues(placed, words, rate).into_iter().enumerate() {
        out += &format!("{}\n{} --> {}\n{}\n\n", i + 1, stamp(a, rate, ','), stamp(b, rate, ','), named(who, people, &t));
    }
    out
}

pub fn vtt(placed: &[Placed], words: &[Word], people: &[String], rate: u32) -> String {
    let mut out = String::from("WEBVTT\n\n");
    for (a, b, who, t) in cues(placed, words, rate) {
        let voice = name(who, people).map_or(String::new(), |n| format!("<v {}>", n.replace(['<', '>', '&', '\n'], " ")));
        out += &format!("{} --> {}\n{voice}{t}\n\n", stamp(a, rate, '.'), stamp(b, rate, '.'));
    }
    out
}

/// Where each sentence or pause ends in the words of one track.
fn sentences(words: &[Word], rate: u32) -> Vec<Range<usize>> {
    let mut out = vec![];
    let mut first = 0;
    for i in 1..=words.len() {
        if i == words.len() || ends_sentence(&words[i - 1].text) || words[i].start.saturating_sub(words[i - 1].end) * 10 > u64::from(rate) * 6 {
            out.push(first..i);
            first = i;
        }
    }
    out
}

/// Puts the words of two tracks in one order: sentence by sentence, by when each begins.
pub fn weave(a: &[Word], b: &[Word], rate: u32) -> Vec<Word> {
    let mut parts: Vec<&[Word]> = [a, b].into_iter().flat_map(|w| sentences(w, rate).into_iter().map(|r| &w[r])).collect();
    parts.sort_by_key(|p| p[0].start);
    parts.concat()
}

/// Whether two words sound alike enough to be the same one, heard badly.
fn alike(a: &[char], b: &[char]) -> bool {
    if a == b {
        return !a.is_empty();
    }
    let (n, m) = (a.len(), b.len());
    if n.max(m) < 4 || n.abs_diff(m) > 2 {
        return false;
    }
    let mut row: Vec<usize> = (0..=m).collect();
    for i in 1..=n {
        let mut corner = std::mem::replace(&mut row[0], i);
        for j in 1..=m {
            let same = corner + usize::from(a[i - 1] != b[j - 1]);
            corner = row[j];
            row[j] = same.min(row[j] + 1).min(row[j - 1] + 1);
        }
    }
    row[m] * 3 <= n.max(m)
}

/// Without headphones the microphone also hears the computer. This leaves out what the microphone
/// heard when the computer said the same at the same time.
pub fn without_echo(mic: &[Word], computer: &[Word], rate: u32) -> Vec<Word> {
    let plain = |w: &Word| -> Vec<char> { crate::library::fold(&w.text).chars().filter(|c| c.is_alphanumeric()).collect() };
    let near = u64::from(rate) * 12 / 10;
    let said: Vec<Vec<char>> = computer.iter().map(plain).collect();
    let same: Vec<bool> = mic
        .iter()
        .map(|w| {
            let from = computer.partition_point(|c| c.start + near < w.start);
            let to = computer.partition_point(|c| c.start <= w.start + near);
            let w = plain(w);
            said[from.min(to)..to].iter().any(|c| alike(&w, c))
        })
        .collect();
    let parts = sentences(mic, rate);
    let count = |r: &Range<usize>| same[r.clone()].iter().filter(|s| **s).count();
    // Two people may well say "yes" at once: one short match alone proves nothing.
    if !parts.iter().any(|r| count(r) >= 4 && count(r) * 10 >= r.len() * 7) {
        return mic.to_vec();
    }
    let mut out = vec![];
    let mut gone = false;
    for r in parts {
        // A short answer that matches is an echo only when it follows one.
        gone = count(&r) * 10 >= r.len() * 6 && (r.len() >= 3 || gone);
        if gone {
            continue;
        }
        // An echo before or after one's own words, without a pause between.
        let mut i = r.start;
        while i < r.end {
            let run = same[i..r.end].iter().take_while(|s| **s).count();
            if run >= 4 {
                i += run;
            } else {
                out.extend_from_slice(&mic[i..i + run.max(1)]);
                i += run.max(1);
            }
        }
    }
    out
}

/// Rewrites words `range` as `text`. Their time is shared out by length when the count changes.
pub fn correct(words: &[Word], range: Range<usize>, text: &str) -> Vec<Word> {
    let old = &words[range.clone()];
    let new: Vec<&str> = text.split_whitespace().collect();
    let mut out = words[..range.start].to_vec();
    if let (Some(first), Some(last)) = (old.first(), old.last()) {
        if new.len() == old.len() && !old[1..].iter().any(|w| w.join) {
            out.extend(old.iter().zip(new).map(|(w, t)| Word { text: t.into(), ..w.clone() }));
        } else {
            let letters = |s: &str| s.chars().count() as u64 + 1;
            let total: u64 = new.iter().map(|t| letters(t)).sum::<u64>().max(1);
            let span = last.end.saturating_sub(first.start);
            let mut done = 0;
            for (i, t) in new.into_iter().enumerate() {
                let start = first.start + span * done / total;
                done += letters(t);
                out.push(Word { text: t.into(), start, end: first.start + span * done / total, join: i == 0 && first.join, who: first.who });
            }
        }
    }
    out.extend_from_slice(&words[range.end..]);
    out
}
