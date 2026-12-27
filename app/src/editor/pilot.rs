//! The editor's part of what gpui-pilot tells. Only in builds with the `pilot` feature.

use super::*;
use gpui_pilot::serde_json::{Value, json};
use std::collections::HashMap;

thread_local! {
    /// The text of the paragraphs in the last frame, to know where a word is.
    static DRAWN: RefCell<HashMap<usize, TextLayout>> = RefCell::default();
}

pub fn begin_text() {
    DRAWN.with_borrow_mut(HashMap::clear);
}

pub fn drew_text(paragraph: usize, layout: &TextLayout) {
    DRAWN.with_borrow_mut(|d| d.insert(paragraph, layout.clone()));
}

impl Editor {
    pub fn pilot_state(&self) -> Value {
        json!({
            "name": self.project.name,
            "seconds": self.seconds(self.timeline().len()),
            "cursor": self.seconds(self.cursor),
            "selection": self.selection.as_ref().map(|s| [self.seconds(s.start), self.seconds(s.end)]),
            "selected_text": self.selection.as_ref().map(|s| text(&self.placed[inside(&self.placed, s)], self.words())),
            "words": self.placed.len(),
            "paragraphs": self.paras.len(),
            "people": self.project.people,
            "clips": self.timeline().clips().len(),
            "transcribed": self.project.transcribed,
            "progress": self.progress,
            "playing": self.player.is_playing(),
            "repeat": self.again,
            "speed": self.speed,
            "can_undo": self.history.can_undo(),
            "can_redo": self.history.can_redo(),
            "export_menu": self.exporting,
            "review": self.pilot_review(),
        })
    }

    pub fn pilot_correction(&self) -> Option<Entity<InputState>> {
        self.fixing.as_ref().map(|f| f.1.clone())
    }

    pub fn pilot_speaker(&self) -> Option<Entity<InputState>> {
        self.naming.as_ref().map(|n| n.1.clone())
    }

    pub fn pilot_transcript(&self) -> Value {
        let paragraph = |p: &Para| {
            json!({
                "at": self.seconds(self.placed[p.words.start].start),
                "who": name(p.who, &self.project.people),
                "text": p.text.as_str(),
            })
        };
        self.paras.iter().map(paragraph).collect()
    }

    pub fn pilot_time(&self, seconds: f64) -> Result<Point<Pixels>, String> {
        let (b, end) = (self.wave.get(), self.seconds(self.timeline().len()));
        if !(0.0..=end).contains(&seconds) {
            return Err(format!("the recording goes from 0 to {end:.2} s"));
        }
        let x = self.view.x_of(seconds * f64::from(self.rate()));
        if x < 0.0 || x > self.view.width {
            return Err(format!("{seconds} s is scrolled out of view"));
        }
        // The last pixel still counts as the waveform.
        Ok(point(b.origin.x + px(x as f32).min(b.size.width - px(1.0)), b.center().y))
    }

    pub fn pilot_word(&self, word: &str) -> Result<Point<Pixels>, String> {
        let plain = |s: &str| s.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
        let said = |i: usize| &self.words()[self.placed[i].word].text;
        let same: Vec<usize> = (0..self.placed.len()).filter(|i| plain(said(*i)) == plain(word)).collect();
        let i = match (same.as_slice(), word.parse::<usize>()) {
            ([one], _) => *one,
            ([], Ok(n)) if n < self.placed.len() => n,
            ([], _) => return Err(format!("no word {word:?}")),
            (many, _) => return Err(format!("{word:?} is said {} times; use a number: {many:?}", many.len())),
        };
        let away = || format!("word {i} ({}) is scrolled out of view", said(i));
        let n = self.paras.partition_point(|p| p.words.end <= i);
        let layout = DRAWN.with_borrow(|d| d.get(&n).cloned()).ok_or_else(away)?;
        let at = self.paras[n].at[i - self.paras[n].words.start];
        let start = layout.position_for_index(at).ok_or_else(away)?;
        let at = start + point(px(3.0), layout.line_height() / 2.0);
        if self.list.viewport_bounds().contains(&at) { Ok(at) } else { Err(away()) }
    }
}
