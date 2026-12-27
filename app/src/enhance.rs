//! The slow work of the AI on a transcript: finding misheard words and writing notes. The window runs
//! it on the thread that has the models, and the `enhance` command without a window.
//!
//! cyber-transcript enhance talk.mp4 --out talk.txt [--lang pt] [--names "Ana, OmniVoice"]
//!     [--speakers] [--data folder] [--model file.gguf]
//! Writes the corrected text to talk.txt, what changed to talk.changes.txt and the notes to
//! talk.notes.md. The file may also be the folder of a recording in the library, which stays as it is.

use crate::job;
use crate::speak::Machine;
use ct_core::enhance::{self, apply, compare, lines, text};
use ct_core::{Change, Item, Notes, Word, words::name};
use std::ops::Range;

/// What the AI is given to read.
pub struct Work {
    /// The words that are still in the edit, in order.
    pub words: Vec<Word>,
    pub people: Vec<String>,
    pub lang: String,
    pub names: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Want {
    Corrections,
    Notes,
}

impl Want {
    /// What the window says while it goes on.
    pub fn doing(self) -> &'static str {
        match self {
            Want::Corrections => "Correcting",
            Want::Notes => "Writing notes",
        }
    }
}

pub enum Step {
    Loading,
    /// The part done.
    Part(f32),
    /// Corrections found so far, and those left out because they cannot be what was said.
    Found(Vec<Change>),
    Doubted(Change, &'static str),
    /// The notes, all at once.
    Written(Notes),
}

fn language(code: &str) -> &str {
    if code.is_empty() { "the language it is in" } else { crate::dubbing::language(code) }
}

/// Words the model reads at once around the lines it corrects, and words it corrects at once.
const VIEW: usize = 1400;
const TURN: usize = 180;

fn rules(w: &Work) -> String {
    let names = job::split_names(&w.names).join(", ");
    let names = if names.is_empty() { String::new() } else { format!("\n- These names and special words are likely, spelt exactly so: {names}. Use one only where the text sounds like it.") };
    format!(
        "You proofread a transcript in {} that a speech recogniser made. It sometimes writes a wrong word that sounds like the right one.\n\
         Repair only what was misheard:\n\
         - Where a word makes no sense, write the word that sounds almost the same and was surely said.\n\
         - Repair names, punctuation and capital letters.{names}\n\
         - Never improve the style or the grammar. People speak loosely: keep repetitions, slang, fillers and unfinished sentences.\n\
         - Never add, drop, move or summarise words, and never change numbers.\n\
         - If you are not sure, leave it as it is. Most lines need no change.",
        language(&w.lang)
    )
}

fn block(w: &Work, all: &[Range<usize>], first: usize) -> String {
    all.iter().enumerate().map(|(i, r)| format!("{}. {}\n", first + i + 1, text(&w.words[r.clone()]))).collect()
}

/// Looks for misheard words. `on` stops the work by answering no: then the result is `false`.
pub fn check(m: &mut Machine, w: &Work, mut on: impl FnMut(Step) -> bool) -> Result<bool, String> {
    if !on(Step::Loading) {
        return Ok(false);
    }
    let Some(writer) = m.writer(|| on(Step::Loading))? else { return Ok(false) };
    let all = lines(&w.words);
    let (mut first, mut view) = (0, 0..0);
    let mut told = String::new();
    while first < all.len() {
        let done = all[first].start as f32 / w.words.len() as f32;
        if !on(Step::Part(done)) {
            return Ok(false);
        }
        let mut end = first + 1;
        while end < all.len() && all[end].end - all[first].start <= TURN {
            end += 1;
        }
        // What is around tells what was meant. It stays the same for several turns, so the model reads it once.
        if end > view.end || (view.end < all.len() && all[view.end - 1].end - all[end - 1].end < TURN) {
            let from = all[first].start.saturating_sub(VIEW / 4);
            let a = all.partition_point(|r| r.start < from);
            let b = all.partition_point(|r| r.end <= from + VIEW).max(end);
            view = a..b;
            told = format!("{}\n\nThe transcript:\n{}", rules(w), block(w, &all[view.clone()], a));
        }
        let ask = format!("Write lines {} to {} again, each with its number, repaired where needed and otherwise exactly the same. Write nothing else.\n\n{}", first + 1, end, block(w, &all[first..end], first));
        let words = all[end - 1].end - all[first].start;
        let Some(answer) = writer.ask(&told, &ask, words * 4 + 100, || on(Step::Part(done)))? else { return Ok(false) };
        let mut found = vec![];
        for l in answer.lines() {
            let Some((n, new)) = l.trim().split_once(". ") else { continue };
            // Lines it was not asked for are not its to change.
            let Some(r) = n.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).filter(|n| (first..end).contains(n)).map(|n| all[n].clone()) else { continue };
            // It likes to mark code and titles.
            for c in compare(&w.words[r], &new.replace(['`', '*'], "")) {
                match c.doubt() {
                    None => found.push(c),
                    Some(why) => _ = on(Step::Doubted(c, why)),
                }
            }
        }
        if !on(Step::Found(found)) {
            return Ok(false);
        }
        first = end;
    }
    Ok(true)
}

/// Words the model reads at once to write notes, and how many of those before it were read already.
const PART: usize = 2400;
const AGAIN: usize = 100;
/// Subjects in a summary.
const MOST: usize = 12;

#[derive(Clone, Copy)]
enum Kind {
    Topic,
    Decision,
    Action,
}

/// What is asked for, and what is asked about each answer to be sure of it.
const ASKS: [(Kind, &str, &str); 3] = [
    (Kind::Topic, "What did they talk about? Write one to six lines, only the subjects that matter most, each as: line number | what was said about it, in one sentence", ""),
    (
        Kind::Decision,
        "What did they agree on or settle? A wish, a question, an idea or an opinion is not a decision. Write each decision once, as: line number | the decision\nState it in one short sentence of your own that is clear to someone who was not there. Do not quote.",
        "Did they agree on this, or did one say it and nobody objected?",
    ),
    (
        Kind::Action,
        "What will someone do after this conversation, because they said they will, or were asked to and accepted? Write each task once, as: line number | who will do it, by name, or ? | the task, and until when if that was said\nStart the task with a verb and make it clear to someone who was not there. Do not quote.",
        "Did someone say they will do this, or was asked to and did not refuse?",
    ),
];

/// A note without the speakers in it: the number in "Speaker 2" is not one that was said.
fn bare(note: &str, people: &[String]) -> String {
    (1..=people.len()).filter_map(|i| name(i as u8, people)).fold(note.to_owned(), |n, p| n.replace(&p, " "))
}

/// Writes the notes. Nothing when stopped. `doubted` counts what was left out because the transcript
/// does not say it.
pub fn note(m: &mut Machine, w: &Work, doubted: &mut Vec<String>, mut on: impl FnMut(Step) -> bool) -> Result<Option<Notes>, String> {
    if !on(Step::Loading) {
        return Ok(None);
    }
    let Some(writer) = m.writer(|| on(Step::Loading))? else { return Ok(None) };
    let all = lines(&w.words);
    let mut notes = Notes::default();
    let mut first = 0;
    while first < all.len() {
        let done = all[first].start as f32 / w.words.len() as f32;
        let from = all.partition_point(|r| r.start + AGAIN < all[first].start);
        let end = all.partition_point(|r| r.end <= all[first].start + PART).max(first + 1);
        let mut told = format!(
            "You write the minutes of a conversation from its transcript, in {lang}. A speech recogniser made it, so some words are wrong.\n\
             Rules:\n\
             - Write only what is in the transcript. Never guess, never add advice.\n\
             - Write numbers and names as the transcript has them.\n\
             - The line number is the line where it is said.\n\n\
             The transcript:\n",
            lang = language(&w.lang)
        );
        for (i, r) in all[from..end].iter().enumerate() {
            let who = name(w.words[r.start].who, &w.people).map_or(String::new(), |n| format!("{n}: "));
            told += &format!("{}. {who}{}\n", from + i + 1, text(&w.words[r.clone()]));
        }
        // One question at a time: asked for everything at once, the model forgets half of it.
        for (kind, ask, sure) in ASKS {
            let ask = format!("Look at lines {} to {}. {ask}\nIf there are none, write: none\nWrite in {}, and nothing but these lines.", first + 1, end, language(&w.lang));
            let Some(answer) = writer.ask(&told, &ask, 700, || on(Step::Part(done)))? else { return Ok(None) };
            for l in answer.lines() {
                let parts: Vec<&str> = l.trim_start_matches(['-', '*', ' ']).split('|').map(str::trim).collect();
                let (at, who, said) = match parts[..] {
                    [at, said] => (at, "", said),
                    [at, who, said] => (at, who, said),
                    _ => continue,
                };
                let at = at.chars().skip_while(|c| !c.is_ascii_digit()).take_while(char::is_ascii_digit).collect::<String>().parse::<usize>().unwrap_or(0);
                // What is not asked about again has to stand there in more of its own words.
                let mut place = enhance::support(&w.words, &all[from..end], at.wrapping_sub(from + 1), &bare(said, &w.people), if sure.is_empty() { 0.4 } else { 0.25 }).map(|k| from + k).filter(|_| !said.ends_with('?'));
                let mut why = "not said there";
                if let Some(k) = place.filter(|_| !sure.is_empty()) {
                    let who = if who.is_empty() || who == "?" { String::new() } else { format!("{who}: ") };
                    let near = &all[k.saturating_sub(5).max(from)..(k + 4).min(end)];
                    let near: String = near.iter().map(|r| format!("{}{}\n", name(w.words[r.start].who, &w.people).map_or(String::new(), |n| format!("{n}: ")), text(&w.words[r.clone()]))).collect();
                    let ask = format!("They said:\n{near}\nSomeone noted: {who}{said}\n{sure} Answer only yes or no.");
                    let Some(answer) = writer.ask(&told, &ask, 4, || on(Step::Part(done)))? else { return Ok(None) };
                    why = "not certain";
                    place = place.filter(|_| ["yes", "sim", "sí"].iter().any(|y| answer.to_lowercase().contains(y)));
                }
                let Some(k) = place else {
                    doubted.push(format!("{why}\t{l}"));
                    continue;
                };
                let list = match kind {
                    Kind::Topic => &mut notes.summary,
                    Kind::Decision => &mut notes.decisions,
                    Kind::Action => &mut notes.actions,
                };
                let who = if enhance::is_named(who, &w.people, &w.words) { who } else { "" };
                enhance::note(list, Item { text: said.into(), who: who.into(), at: w.words[all[k].start].start });
            }
        }
        if !on(Step::Part(all[end - 1].end as f32 / w.words.len() as f32)) {
            return Ok(None);
        }
        first = end;
    }
    // A long recording gives many subjects. The model only chooses among them: written anew, they would lose their places.
    if notes.summary.len() > MOST {
        let all: String = notes.summary.iter().enumerate().map(|(i, t)| format!("{}. {}\n", i + 1, t.text)).collect();
        let told = "You choose what belongs in the summary of a long conversation.";
        let ask = format!("{all}\nWhich {MOST} of these together tell best what the whole conversation was about, from its beginning to its end? Leave out details and repetitions. Answer only with their numbers, with commas between.");
        let Some(answer) = writer.ask(told, &ask, MOST * 4, || on(Step::Part(1.0)))? else { return Ok(None) };
        let keep: Vec<usize> = answer.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).take(MOST).collect();
        if keep.iter().filter(|n| (1..=notes.summary.len()).contains(n)).count() >= MOST / 2 {
            let mut i = 0;
            notes.summary.retain(|_| {
                i += 1;
                keep.contains(&i)
            });
        }
    }
    Ok(Some(notes))
}

pub fn command(args: Vec<String>) -> Result<(), String> {
    use ct_core::{Library, library::write_whole};
    use std::collections::HashMap;
    use std::path::PathBuf;
    let (mut file, mut o, mut speakers) = (None, HashMap::new(), false);
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.strip_prefix("--") {
            Some("speakers") => speakers = true,
            Some(k) => {
                o.insert(k.to_owned(), it.next().ok_or_else(|| format!("{a} needs a value"))?);
            }
            None => file = Some(PathBuf::from(a)),
        }
    }
    let get = |k: &str| o.get(k).cloned().unwrap_or_default();
    let (file, out) = (file.ok_or("which file?")?, PathBuf::from(o.get("out").ok_or("--out is missing")?));
    let data = o.get("data").map(PathBuf::from).or_else(crate::settings::data_dir).ok_or("no data folder")?;
    let e = |e: std::io::Error| e.to_string();
    // A file gets a library of its own, which goes away after.
    let temp = std::env::temp_dir().join(format!("cyber-transcript-enhance-{}", std::process::id()));
    let done = (|| {
        let own = file.join("project.json").is_file();
        let dir = if own { file.clone() } else { job::bring_in(&Library { dir: temp.join("library"), old: temp.join("old") }, &file, &crate::ffmpeg::first(&data), |_| true).map_err(e)? };
        let (mut p, sound) = job::open(&dir).map_err(e)?;
        if !p.transcribed {
            let who = crate::models::speakers(&data).filter(|_| speakers);
            let found = job::listen(&p, &sound.wav, &get("lang"), &get("names"), who.as_deref(), |_| true)?.ok_or("stopped")?;
            p.finish(found.lang, found.people);
            p.words = found.words;
        }
        let placed = |words: &[Word]| ct_core::words::place(&ct_core::Timeline::new(p.clips.clone()), words);
        let mut w = Work { words: heard(&placed(&p.words), &p.words), people: p.people.clone(), lang: p.lang.clone(), names: get("names") };
        let mut m = Machine::new(&data);
        m.model = o.get("model").map(PathBuf::from);
        let began = std::time::Instant::now();
        let (mut changes, mut report) = (vec![], String::new());
        let at = |c: &Change| c.old[0].start as f64 / f64::from(p.rate);
        check(&mut m, &w, |s| {
            match s {
                Step::Found(c) => changes.extend(c),
                Step::Doubted(c, why) => report += &format!("{:.2}\tleft out, {why}\t{}\t{}\n", at(&c), text(&c.old), c.new),
                _ => {}
            }
            true
        })?;
        for c in &changes {
            report += &format!("{:.2}\t{}\t{}\t{}\n", at(c), if c.small { "marks" } else { "words" }, text(&c.old), c.new);
        }
        report += &format!("{} words, {:.1} s\n", w.words.len(), began.elapsed().as_secs_f32());
        w.words = apply(&w.words, &changes, false);
        let words = apply(&p.words, &changes, false);
        let (began, mut doubted) = (std::time::Instant::now(), vec![]);
        let notes = note(&mut m, &w, &mut doubted, |_| true)?.unwrap_or_default();
        doubted.iter().for_each(|l| report += &format!("notes, left out\t{l}\n"));
        report += &format!("notes: {:.1} s\n", began.elapsed().as_secs_f32());
        let clock = |f: u64| crate::view::clock(f as f64 / f64::from(p.rate), 1.0);
        write_whole(&out.with_extension("notes.md"), notes.markdown(&p.name, &p.lang, clock).as_bytes()).map_err(e)?;
        write_whole(&out, job::as_text(&out, &placed(&words), &words, &p.people, p.rate).as_bytes()).map_err(e)?;
        write_whole(&out.with_extension("changes.txt"), report.as_bytes()).map_err(e)
    })();
    let _ = std::fs::remove_dir_all(temp);
    done
}

/// The words that are heard in the edit, each once and in the order of the recording.
pub fn heard(placed: &[ct_core::Placed], words: &[Word]) -> Vec<Word> {
    let mut there: Vec<usize> = placed.iter().map(|p| p.word).collect();
    there.sort_unstable();
    there.dedup();
    there.into_iter().map(|i| words[i].clone()).collect()
}
