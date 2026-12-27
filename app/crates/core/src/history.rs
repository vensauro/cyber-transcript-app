//! Undo and redo. Every state is whole but shared, so a step costs only what changed.

use crate::{Timeline, Word};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub timeline: Arc<Timeline>,
    pub words: Arc<Vec<Word>>,
}

pub struct History {
    past: Vec<State>,
    now: State,
    future: Vec<State>,
}

const DEPTH: usize = 500;

impl History {
    pub fn new(now: State) -> History {
        History { past: vec![], now, future: vec![] }
    }

    pub fn now(&self) -> &State {
        &self.now
    }

    pub fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }

    fn push(&mut self, next: State) -> bool {
        if next == self.now {
            return false;
        }
        self.past.push(std::mem::replace(&mut self.now, next));
        if self.past.len() > DEPTH {
            self.past.remove(0);
        }
        self.future.clear();
        true
    }

    /// False when nothing changed, and then there is nothing to undo either.
    pub fn cut(&mut self, timeline: Timeline) -> bool {
        self.push(State { timeline: Arc::new(timeline), words: self.now.words.clone() })
    }

    pub fn rewrite(&mut self, words: Vec<Word>) -> bool {
        self.push(State { timeline: self.now.timeline.clone(), words: Arc::new(words) })
    }

    /// A new transcript. It is not an edit: undo never brings the old words back.
    pub fn transcribed(&mut self, words: Arc<Vec<Word>>) {
        for s in self.past.iter_mut().chain(&mut self.future).chain([&mut self.now]) {
            s.words = words.clone();
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some(s) = self.past.pop() else { return false };
        self.future.push(std::mem::replace(&mut self.now, s));
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(s) = self.future.pop() else { return false };
        self.past.push(std::mem::replace(&mut self.now, s));
        true
    }
}
