//! What the AI proposes for a transcript: corrections to accept one by one, and notes. The words of
//! the recording change only when a correction is accepted, and every one can be put back.

use crate::library::{fold, write_whole};
use crate::words::{correct, ends_sentence};
use crate::Word;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::{fs, io};

/// Other words for a few that were surely misheard, or only other marks and capitals.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Change {
    /// The words as they were, with their times. They also tell where the change belongs.
    pub old: Vec<Word>,
    pub new: String,
    /// Only punctuation, capitals, accents or spaces differ.
    #[serde(default)]
    pub small: bool,
    /// The user does not want it.
    #[serde(default)]
    pub refused: bool,
    /// Found the last time, and not again so far.
    #[serde(default)]
    pub stale: bool,
}

/// How a change stands in the words there are now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stand {
    /// The old words are there.
    Open,
    /// The new words are there.
    Taken,
    /// Neither: the words were changed by hand or cut out.
    Gone,
}

/// A line of the notes, and where in the recording it comes from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub text: String,
    /// Who is to do it.
    #[serde(default)]
    pub who: String,
    /// Frame of the recording.
    pub at: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Notes {
    pub summary: Vec<Item>,
    pub decisions: Vec<Item>,
    pub actions: Vec<Item>,
}

/// Kept beside the project, in `enhance.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Enhanced {
    pub version: u32,
    /// The whole transcript was looked through.
    #[serde(default)]
    pub checked: bool,
    #[serde(default)]
    pub changes: Vec<Change>,
    #[serde(default)]
    pub notes: Option<Notes>,
}

impl Enhanced {
    pub fn load(dir: &Path) -> io::Result<Enhanced> {
        let e: Enhanced = match fs::read(dir.join("enhance.json")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Enhanced::default()),
            b => serde_json::from_slice(&b?)?,
        };
        if e.version > 1 {
            return Err(io::Error::other("these corrections were made by a newer version of the app"));
        }
        Ok(e)
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        write_whole(&dir.join("enhance.json"), &serde_json::to_vec(&Enhanced { version: 1, ..self.clone() })?)
    }

    /// Before looking again: what was decided stays, and so does what was only proposed, until something
    /// else is proposed there or all was looked at.
    pub fn again(&mut self, words: &[Word]) {
        let found = find(words, &self.changes);
        self.changes.iter_mut().zip(found).for_each(|(c, f)| c.stale = f.0 != Stand::Taken && !c.refused);
        self.checked = false;
    }

    /// All was looked at.
    pub fn finish(&mut self) {
        self.changes.retain(|c| !c.stale);
        self.checked = true;
    }

    /// The words are new: corrections of the old ones mean nothing now.
    pub fn forget(&mut self) {
        (self.changes, self.checked) = (vec![], false);
    }

    /// Adds a change, unless the user refused the same one before.
    pub fn propose(&mut self, c: Change) {
        if let Some(o) = self.changes.iter_mut().find(|o| o.old == c.old && o.new == c.new) {
            o.stale = false;
            return;
        }
        let meets = |o: &Change| o.old.iter().any(|a| c.old.iter().any(|b| a.start == b.start && a.end == b.end));
        self.changes.retain(|o| !(o.stale && meets(o)));
        self.changes.push(c);
    }
}

// Where changes belong.

fn at(words: &[Word], known: &HashMap<u64, Vec<usize>>, some: &[Word]) -> Option<Range<usize>> {
    let same = |a: &Word, b: &Word| a.start == b.start && a.end == b.end && a.text == b.text;
    known.get(&some.first()?.start)?.iter().map(|i| *i..*i + some.len()).find(|r| words.get(r.clone()).is_some_and(|w| w.iter().zip(some).all(|(a, b)| same(a, b))))
}

fn places(words: &[Word]) -> HashMap<u64, Vec<usize>> {
    let mut known: HashMap<u64, Vec<usize>> = HashMap::with_capacity(words.len());
    words.iter().enumerate().for_each(|(i, w)| known.entry(w.start).or_default().push(i));
    known
}

impl Change {
    /// The new words in the time of the old ones.
    pub fn renewed(&self) -> Vec<Word> {
        correct(&self.old, 0..self.old.len(), &self.new)
    }
}

/// How each change stands, and the words it is about.
pub fn find(words: &[Word], changes: &[Change]) -> Vec<(Stand, Range<usize>)> {
    let known = places(words);
    let one = |c: &Change| {
        let old = at(words, &known, &c.old).map(|r| (Stand::Open, r));
        old.or_else(|| Some((Stand::Taken, at(words, &known, &c.renewed())?))).unwrap_or((Stand::Gone, 0..0))
    };
    changes.iter().map(one).collect()
}

/// The words with some changes made, or with the old words put back.
pub fn apply<'a>(words: &[Word], changes: impl IntoIterator<Item = &'a Change>, back: bool) -> Vec<Word> {
    let known = places(words);
    let mut all: Vec<(Range<usize>, Vec<Word>)> = changes
        .into_iter()
        .filter_map(|c| {
            let new = c.renewed();
            let (from, to) = if back { (&new, &c.old) } else { (&c.old, &new) };
            let r = at(words, &known, from)?;
            // Someone may have been given these words since.
            let to = to.iter().map(|w| Word { who: words[r.start].who, ..w.clone() }).collect();
            Some((r, to))
        })
        .collect();
    all.sort_by_key(|c| c.0.start);
    let mut out = Vec::with_capacity(words.len());
    let mut next = 0;
    for (r, new) in all {
        if r.start < next {
            continue;
        }
        out.extend_from_slice(&words[next..r.start]);
        out.extend(new);
        next = r.end;
    }
    out.extend_from_slice(&words[next..]);
    out
}

// What the model reads.

/// Words as lines for the model: a sentence or a few short ones of the same person.
pub fn lines(words: &[Word]) -> Vec<Range<usize>> {
    let mut out = vec![];
    let mut first = 0;
    for i in 1..=words.len() {
        let end = i == words.len() || words[i].who != words[i - 1].who || (!words[i].join && ((ends_sentence(&words[i - 1].text) && i - first >= 12) || i - first >= 60));
        if end {
            out.push(first..i);
            first = i;
        }
    }
    out
}

/// What stands between two spaces, with the words it is made of.
fn units(words: &[Word]) -> Vec<(String, Range<usize>)> {
    let mut out: Vec<(String, Range<usize>)> = vec![];
    for (i, w) in words.iter().enumerate() {
        match out.last_mut().filter(|_| w.join) {
            Some(u) => {
                u.0 += &w.text;
                u.1.end = i + 1;
            }
            None => out.push((w.text.clone(), i..i + 1)),
        }
    }
    out
}

pub fn text(words: &[Word]) -> String {
    units(words).into_iter().map(|u| u.0).collect::<Vec<_>>().join(" ")
}

// What the model answers.

/// Without capitals, accents and marks. Marks alone stay as they are.
fn plain(s: &str) -> String {
    let p: String = fold(s).chars().filter(|c| c.is_alphanumeric()).collect();
    if p.is_empty() { s.into() } else { p }
}

/// Compares a line with the model's version of it.
pub fn compare(words: &[Word], new: &str) -> Vec<Change> {
    let old = units(words);
    let new: Vec<&str> = new.split_whitespace().collect();
    let (a, b): (Vec<String>, Vec<String>) = (old.iter().map(|u| plain(&u.0)).collect(), new.iter().map(|s| plain(s)).collect());
    let (n, m) = (a.len(), b.len());
    // The most words both have in common, from each place on.
    let mut same = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            same[i][j] = if a[i] == b[j] { same[i + 1][j + 1] + 1 } else { same[i + 1][j].max(same[i][j + 1]) };
        }
    }
    let mut out = vec![];
    let mut add = |i: Range<usize>, j: Range<usize>| {
        // Words are never added where nothing was heard, and what was heard never goes.
        if i.is_empty() || j.is_empty() {
            return;
        }
        let said = &words[old[i.start].1.start..old[i.end - 1].1.end];
        let new = new[j.clone()].join(" ");
        if text(said) != new {
            out.push(Change { old: said.to_vec(), new, small: a[i].concat() == b[j].concat(), refused: false, stale: false });
        }
    };
    let (mut i, mut j) = (0, 0);
    let (mut from, mut to) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] && same[i][j] == same[i + 1][j + 1] + 1 {
            add(from..i, to..j);
            add(i..i + 1, j..j + 1);
            (i, j) = (i + 1, j + 1);
            (from, to) = (i, j);
        } else if same[i + 1][j] >= same[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    add(from..n, to..m);
    out
}

/// Roughly how a text sounds, so that what is misheard for each other looks alike.
fn sound(s: &str) -> Vec<char> {
    let mut s = fold(s);
    for (a, b) in [("ph", "f"), ("ck", "k"), ("qu", "k"), ("ch", "x"), ("sh", "x"), ("lh", "l"), ("nh", "n"), ("th", "t"), ("wh", "w"), ("ght", "t"), ("ee", "i"), ("ea", "i"), ("oo", "u"), ("ou", "o")] {
        s = s.replace(a, b);
    }
    let mut out = vec![];
    for c in s.chars() {
        let c = match c {
            'c' | 'q' => 'k',
            'z' => 's',
            'y' => 'i',
            'w' => 'u',
            'h' => continue,
            'm' => 'n',
            c if c.is_alphanumeric() => c,
            _ => continue,
        };
        if out.last() != Some(&c) {
            out.push(c);
        }
    }
    out
}

fn steps(a: &[char], b: &[char]) -> usize {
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

/// How much two texts sound alike, from 0 to 1.
pub fn alike(a: &str, b: &str) -> f32 {
    let (a, b) = (sound(a), sound(b));
    1.0 - steps(&a, &b) as f32 / a.len().max(b.len()).max(1) as f32
}

impl Change {
    /// Why it cannot be what was said, if so. A model that corrects also likes to improve, and this
    /// is what stops it: a misheard word sounds like the right one, and a better word does not.
    pub fn doubt(&self) -> Option<&'static str> {
        let old = text(&self.old);
        let digits = |s: &str| s.chars().filter(char::is_ascii_digit).collect::<String>();
        let no = |s: &str| {
            let s = fold(s).replace('’', "'");
            let not = |w: &str| matches!(w, "nao" | "nem" | "nunca" | "sem" | "nada" | "ninguem" | "no" | "not" | "never" | "without" | "none" | "nobody" | "nothing" | "cannot" | "non" | "sin" | "senza" | "mai") || w.ends_with("n't");
            s.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| not(w)).count()
        };
        match () {
            _ if digits(&old) != digits(&self.new) => Some("number"),
            _ if no(&old) != no(&self.new) => Some("negation"),
            _ if self.small => None,
            _ if alike(&old, &self.new) < 0.5 => Some("sound"),
            _ => None,
        }
    }
}

// Notes.

/// The words of a text that carry its meaning, cut short so that their endings do not matter.
fn meaning(s: &str) -> Vec<String> {
    let mut all: Vec<String> = fold(s).split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 3).map(|w| w.chars().take(5).collect()).collect();
    all.sort_unstable();
    all.dedup();
    all
}

fn numbers(s: &str) -> Vec<String> {
    let s: Vec<char> = s.chars().collect();
    let digit = |i: Option<usize>| i.and_then(|i| s.get(i)).is_some_and(char::is_ascii_digit);
    // The mark inside "1.800" goes, so that "1,800" is the same number.
    let whole: String = (0..s.len()).filter(|i| !(matches!(s[*i], '.' | ',') && digit(i.checked_sub(1)) && digit(Some(i + 1)))).map(|i| s[i]).collect();
    whole.split(|c: char| !c.is_ascii_digit()).filter(|n| !n.is_empty()).map(String::from).collect()
}

/// The line a note comes from: the one it names, when what stands around there says it, or the one
/// that says it best. Nothing when no place has `enough` of its words, from 0 to 1. `lines` are the ones the model was given.
pub fn support(words: &[Word], lines: &[Range<usize>], named: usize, note: &str, enough: f32) -> Option<usize> {
    const AROUND: usize = 4;
    let want = meaning(note);
    let all = text(words.get(lines.first()?.start..lines.last()?.end)?);
    let there = numbers(&all);
    if want.is_empty() || !numbers(note).iter().all(|n| there.contains(n)) {
        return None;
    }
    let said: Vec<Vec<String>> = lines.iter().map(|r| meaning(&text(&words[r.clone()]))).collect();
    let share = |i: usize| {
        let near = &said[i.saturating_sub(AROUND)..(i + AROUND + 1).min(said.len())];
        want.iter().filter(|w| near.iter().any(|l| l.binary_search(w).is_ok())).count() as f32 / want.len() as f32
    };
    if named < said.len() && share(named) >= enough {
        return Some(named);
    }
    let best = (0..said.len()).max_by(|a, b| share(*a).total_cmp(&share(*b)))?;
    (share(best) >= enough).then_some(best)
}

/// Whether someone is one of the speakers or is spoken of. A capital that only begins a sentence is no name.
pub fn is_named(who: &str, people: &[String], words: &[Word]) -> bool {
    let want = plain(who);
    let name = |n: &str| {
        let begins = |i: usize| i == 0 || words[i - 1].text.ends_with(['.', '?', '!', '…']);
        n.chars().count() > 1 && words.iter().enumerate().any(|(i, w)| w.text.starts_with(char::is_uppercase) && !begins(i) && plain(&w.text) == plain(n))
    };
    !want.is_empty() && (people.iter().any(|p| plain(p) == want) || who.split_whitespace().all(name))
}

/// Adds a note, unless the list has it already in other words.
pub fn note(list: &mut Vec<Item>, new: Item) {
    let want = meaning(&new.text);
    let same = |o: &Item| {
        let have = meaning(&o.text);
        let both = want.iter().filter(|w| have.binary_search(w).is_ok()).count();
        both * 10 >= want.len().max(have.len()) * 7
    };
    if !list.iter().any(same) {
        list.push(new);
    }
}

impl Notes {
    pub fn is_empty(&self) -> bool {
        self.summary.is_empty() && self.decisions.is_empty() && self.actions.is_empty()
    }

    /// For other apps. `clock` writes a time.
    pub fn markdown(&self, title: &str, lang: &str, clock: impl Fn(u64) -> String) -> String {
        let heads = match lang {
            "pt" => ["Resumo", "Decisões", "Tarefas"],
            "es" => ["Resumen", "Decisiones", "Tareas"],
            "it" => ["Riassunto", "Decisioni", "Attività"],
            _ => ["Summary", "Decisions", "Action items"],
        };
        let mut out = format!("# {title}\n");
        for (head, list) in heads.into_iter().zip([&self.summary, &self.decisions, &self.actions]).filter(|l| !l.1.is_empty()) {
            out += &format!("\n## {head}\n\n");
            for i in list {
                let who = if i.who.is_empty() { String::new() } else { format!("**{}**: ", i.who) };
                out += &format!("- {who}{} ({})\n", i.text, clock(i.at));
            }
        }
        out
    }
}
