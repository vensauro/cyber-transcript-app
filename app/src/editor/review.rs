//! The editor's lower half when it shows what the AI made: corrections to accept one by one, and notes.

use super::*;
use crate::enhance::{Step, Work, heard};
use ct_core::enhance::{Stand, apply, find, text as joined};
use crate::ui::{choice, choices};
use ct_core::{Item, Notes};
use std::time::Instant;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Pane {
    #[default]
    Text,
    Corrections,
    Notes,
}

/// A correction that can be shown: its words are still in the edit.
struct Row {
    change: usize,
    stand: Stand,
    /// Its words, as places in the edit.
    placed: Range<usize>,
}

pub struct Review {
    all: Enhanced,
    /// Why it could not be read. Then it is not written either.
    trouble: Option<String>,
    dirty: bool,
    /// The list shows only punctuation and capitals, or only words.
    small: bool,
    rows: Vec<Row>,
    list: ListState,
    /// What the AI is doing here, since when, and the part done once the model is there.
    doing: Vec<(Want, Instant, Option<f32>)>,
}

impl Review {
    pub fn load(dir: &Path) -> Review {
        let read = Enhanced::load(dir);
        let trouble = read.as_ref().err().map(ToString::to_string);
        Review { all: read.unwrap_or_default(), trouble, dirty: false, small: false, rows: vec![], list: ListState::new(0, ListAlignment::Top, px(400.0)), doing: vec![] }
    }

    /// What is to be written, if something changed.
    pub fn changed(&mut self) -> Option<Enhanced> {
        (std::mem::take(&mut self.dirty) && self.trouble.is_none()).then(|| self.all.clone())
    }

    /// The words are new.
    pub fn forget(&mut self) {
        self.all.forget();
        self.dirty = true;
    }

    fn doing(&self, want: Want) -> Option<&(Want, Instant, Option<f32>)> {
        self.doing.iter().find(|d| d.0 == want)
    }
}

impl Editor {
    /// Works out where the corrections stand after the words or the edit changed.
    pub(super) fn lay_review(&mut self) {
        let words = self.words().clone();
        let mut place = vec![usize::MAX; words.len()];
        for (i, p) in self.placed.iter().enumerate().rev() {
            place[p.word] = i;
        }
        let small = self.review.small;
        let changes = &self.review.all.changes;
        let mut rows: Vec<Row> = find(&words, changes)
            .into_iter()
            .enumerate()
            .filter(|(i, (stand, r))| *stand != Stand::Gone && changes[*i].small == small && r.clone().all(|w| place[w] != usize::MAX))
            .map(|(i, (stand, r))| Row { change: i, stand, placed: place[r.start]..place[r.end - 1].max(place[r.start]) + 1 })
            .collect();
        rows.sort_by_key(|r| r.placed.start);
        // Rows keep their height, so the list stays where it is when only their state changed.
        if rows.len() != self.review.rows.len() {
            let top = self.review.list.logical_scroll_top();
            self.review.list.reset(rows.len());
            if top.item_ix < rows.len() {
                self.review.list.scroll_to(top);
            }
        }
        self.review.rows = rows;
    }

    // The work, reported by the window.

    /// What the AI gets to read: the words that are still in the edit.
    pub fn for_ai(&self, names: String) -> Work {
        Work { words: heard(&self.placed, self.words()), people: self.project.people.clone(), lang: self.project.lang.clone(), names }
    }

    pub fn enhancing(&mut self, want: Want, cx: &mut Context<Self>) {
        if self.review.doing(want).is_none() {
            self.review.doing.push((want, Instant::now(), None));
        }
        if want == Want::Corrections {
            let words = self.words().clone();
            self.review.all.again(&words);
            self.review.dirty = true;
            self.lay_review();
            self.touch(cx);
        }
        cx.notify();
    }

    /// Opened again while the AI still works on it.
    pub fn goes_on(&mut self, want: Want, part: Option<f32>) {
        self.review.doing.push((want, Instant::now(), part));
    }

    pub fn enhanced(&mut self, want: Want, step: Step, cx: &mut Context<Self>) {
        match step {
            Step::Part(part) => {
                if let Some(d) = self.review.doing.iter_mut().find(|d| d.0 == want) {
                    d.2 = Some(part);
                }
            }
            Step::Found(some) if !some.is_empty() => {
                some.into_iter().for_each(|c| self.review.all.propose(c));
                self.review.dirty = true;
                self.lay_review();
                self.touch(cx);
            }
            Step::Written(notes) => {
                self.review.all.notes = Some(notes);
                self.review.dirty = true;
                self.touch(cx);
            }
            _ => {}
        }
        cx.notify();
    }

    /// The AI is done, or was stopped.
    pub fn enhanced_all(&mut self, want: Want, whole: bool, cx: &mut Context<Self>) {
        self.review.doing.retain(|d| d.0 != want);
        if whole && want == Want::Corrections {
            self.review.all.finish();
            self.review.dirty = true;
            self.lay_review();
            self.touch(cx);
        }
        cx.notify();
    }

    fn ask_ai(&mut self, want: Want, cx: &mut Context<Self>) {
        if let Some(e) = &self.review.trouble {
            return self.notice(format!("The corrections of this recording could not be read: {e}"), cx);
        }
        if self.progress.is_some() {
            return self.notice("Wait for the transcript to finish.", cx);
        }
        cx.emit(EditorEvent::Enhance(want));
    }

    // Deciding.

    /// Accepts corrections, or puts the old words back.
    fn decide(&mut self, some: &[usize], take: bool, cx: &mut Context<Self>) {
        for i in some {
            let c = &mut self.review.all.changes[*i];
            (c.refused, c.stale) = (false, false);
        }
        self.review.dirty = true;
        let new = apply(self.words(), some.iter().map(|i| &self.review.all.changes[*i]), !take);
        if self.history.rewrite(new) {
            self.fixing = None;
            self.naming = None;
            self.lay_text();
        } else {
            self.lay_review();
        }
        self.touch(cx);
    }

    fn refuse(&mut self, change: usize, cx: &mut Context<Self>) {
        let c = &mut self.review.all.changes[change];
        (c.refused, c.stale) = (true, false);
        self.review.dirty = true;
        self.touch(cx);
    }

    /// The corrections shown that stand so and were not refused.
    fn some(&self, stand: Stand) -> Vec<usize> {
        self.review.rows.iter().filter(|r| r.stand == stand && !self.review.all.changes[r.change].refused).map(|r| r.change).collect()
    }

    /// Selects the words of a correction, and plays them with a little of what is around.
    fn hear(&mut self, row: usize, play: bool, cx: &mut Context<Self>) {
        let Some(r) = self.review.rows.get(row).map(|r| r.placed.clone()) else { return };
        self.select_words(r.start, r.end - 1);
        self.reveal();
        if play && let Some(s) = self.selection.clone() {
            let around = u64::from(self.rate());
            let part = s.start.saturating_sub(around)..(s.end + around).min(self.timeline().len());
            if let Err(e) = self.player.play(part.start, part, false) {
                self.notice(format!("Could not play: {e}"), cx);
            }
        }
        cx.notify();
    }

    // Notes.

    /// Where a frame of the recording is in the edit. Nothing when it was cut out.
    fn kept(&self, frame: u64) -> Option<u64> {
        let t = self.timeline();
        t.clips().iter().position(|c| (c.from..c.to).contains(&frame)).map(|i| t.start(i) + frame - t.clips()[i].from)
    }

    pub(super) fn has_notes(&self) -> bool {
        self.review.all.notes.as_ref().is_some_and(|n| !n.is_empty())
    }

    /// The notes as Markdown, without what was cut out.
    pub(super) fn notes_text(&self) -> String {
        let mut notes = self.review.all.notes.clone().unwrap_or_default();
        for list in [&mut notes.summary, &mut notes.decisions, &mut notes.actions] {
            list.retain(|i| self.kept(i.at).is_some());
        }
        notes.markdown(&self.project.name, &self.project.lang, |f| clock(self.seconds(self.kept(f).unwrap_or(0)), 1.0))
    }

    fn drop_note(&mut self, list: usize, item: usize, cx: &mut Context<Self>) {
        let Some(n) = &mut self.review.all.notes else { return };
        let list = [&mut n.summary, &mut n.decisions, &mut n.actions].into_iter().nth(list);
        if let Some(list) = list.filter(|l| item < l.len()) {
            list.remove(item);
            self.review.dirty = true;
            self.touch(cx);
        }
    }

    // Drawing.

    /// What goes on, with a way to stop it.
    fn state(&self, want: Want, p: Palette, cx: &mut Context<Self>) -> Option<Div> {
        let (_, began, part) = self.review.doing(want)?;
        let state = match part {
            Some(part) => format!("{} {:.0}%", want.doing(), part * 100.0),
            None if began.elapsed() > Duration::from_secs(8) => "Preparing the model. The first time takes up to a minute…".into(),
            None => "Loading the model…".into(),
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(div().text_color(p.secondary).child(state))
                .child(button("stop-ai", "Cancel", p, false).on_click(cx.listener(move |_, _, _, cx| cx.emit(EditorEvent::Enough(want))))),
        )
    }

    /// Before there is anything to show.
    fn invite(&self, want: Want, line: &'static str, hint: &'static str, ask: &'static str, p: Palette, cx: &mut Context<Self>) -> Div {
        let page = card(p).flex_1().min_h_0().flex().flex_col().items_center().justify_center().gap(px(8.0));
        if let Some(state) = self.state(want, p, cx) {
            return page.child(state);
        }
        if self.placed.is_empty() {
            return page.child(div().text_color(p.secondary).child("This needs a transcript first."));
        }
        page.child(div().text_color(p.secondary).child(line))
            .child(div().text_size(px(11.0)).text_color(p.secondary).child(hint))
            .child(div().pt(px(6.0)).child(button("ask-ai", ask, p, true).on_click(cx.listener(move |this, _, _, cx| this.ask_ai(want, cx)))))
    }

    pub(super) fn corrections(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let all = &self.review.all;
        if all.changes.is_empty() {
            let line = if all.checked { "Nothing to correct was found." } else { "Let the AI look for misheard words" };
            return self.invite(Want::Corrections, line, "You decide on every correction. Names listed in Settings are spelt right more often. Everything stays on this computer.", if all.checked { "Look Again" } else { "Find Mistakes" }, p, cx);
        }
        let (open, taken) = (self.some(Stand::Open), self.some(Stand::Taken));
        let kinds = [("Words", false), ("Punctuation", true)].map(|(label, small)| {
            choice("kind", label, self.review.small == small, p).on_click(cx.listener(move |this, _, _, cx| {
                this.review.small = small;
                this.lay_review();
                cx.notify();
            }))
        });
        let count = match (open.len(), self.review.rows.len()) {
            (_, 0) => "None here".to_string(),
            (0, n) => format!("All {n} decided"),
            (n, all) => format!("{n} of {all} to decide"),
        };
        let state = self.state(Want::Corrections, p, cx);
        let idle = state.is_none();
        let (some, back) = (open.clone(), taken.clone());
        let head = div()
            .flex_none()
            .px(px(12.0))
            .py(px(8.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .border_b_1()
            .border_color(p.separator)
            .child(choices("kinds", p, kinds.into()))
            .child(div().text_color(p.secondary).child(count))
            .child(div().flex_1())
            .children(state)
            .when(idle, |s| s.child(button("look-again", "Look Again", p, false).on_click(cx.listener(|this, _, _, cx| this.ask_ai(Want::Corrections, cx)))))
            .when(!taken.is_empty(), |s| s.child(button("all-back", "Put All Back", p, false).on_click(cx.listener(move |this, _, _, cx| this.decide(&back, false, cx)))))
            .when(!open.is_empty(), |s| s.child(button("take-all", "Accept All", p, true).on_click(cx.listener(move |this, _, _, cx| this.decide(&some, true, cx)))));
        card(p).flex_1().min_h_0().flex().flex_col().child(head).child(
            div()
                .flex_1()
                .min_h_0()
                .relative()
                .child(list(self.review.list.clone(), cx.processor(move |this, i, _, cx| this.correction(i, p, cx))).size_full())
                .vertical_scrollbar(&self.review.list),
        )
    }

    fn correction(&self, i: usize, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        const NEAR: usize = 9;
        let Some(r) = self.review.rows.get(i) else { return div().into_any_element() };
        let (n, words) = (r.change, self.words());
        let c = &self.review.all.changes[n];
        let side = |r: Range<usize>| text(&self.placed[r], words);
        let mut line = String::new();
        let first = r.placed.start.saturating_sub(NEAR);
        if first < r.placed.start {
            line = format!("{}{} ", if first > 0 { "… " } else { "" }, side(first..r.placed.start));
        }
        let a = line.len();
        line += &joined(&c.old);
        let b = line.len();
        line += "  ";
        let d = line.len();
        line += &c.new;
        let e = line.len();
        let last = (r.placed.end + NEAR).min(self.placed.len());
        line += &format!(" {}{}", side(r.placed.end..last), if last < self.placed.len() { " …" } else { "" });
        // What the transcript says now stands out, the other one is struck through.
        let taken = r.stand == Stand::Taken;
        let gone = HighlightStyle { color: Some(p.secondary.into()), strikethrough: Some(StrikethroughStyle { thickness: px(1.0), color: None }), ..Default::default() };
        let old = if taken { gone } else { HighlightStyle { color: Some(p.error.into()), ..Default::default() } };
        let new = match c.refused {
            true => gone,
            false => HighlightStyle { color: Some(p.success.into()), font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() },
        };
        let old = if c.refused { HighlightStyle::default() } else { old };
        let told = format!("{} → {}", joined(&c.old), c.new);
        let styled = StyledText::new(line).with_highlights(vec![(a..b, old), (d..e, new)]);
        let undo = |id: String, tip| tool(id, "icons/undo-2.svg", tip, false, true, p);
        let decided = |s: &'static str| div().h(px(28.0)).flex().items_center().text_size(px(11.0)).text_color(p.secondary).child(s);
        let buttons = div().flex_none().flex().items_center().gap(px(2.0)).child(
            tool(format!("hear-{i}"), "icons/volume-2.svg", "Hear it", false, true, p).on_click(cx.listener(move |this, _, _, cx| this.hear(i, true, cx))),
        );
        let buttons = match (taken, c.refused) {
            (true, _) => buttons.child(decided("Accepted")).child(undo(format!("back-{i}"), "Put the old words back").on_click(cx.listener(move |this, _, _, cx| this.decide(&[n], false, cx)))),
            (_, true) => buttons.child(decided("Kept")).child(undo(format!("reopen-{i}"), "Decide again").on_click(cx.listener(move |this, _, _, cx| {
                this.review.all.changes[n].refused = false;
                this.review.dirty = true;
                this.touch(cx);
            }))),
            _ => buttons
                .child(tool(format!("take-{i}"), "icons/check.svg", "Accept", false, true, p).on_click(cx.listener(move |this, _, _, cx| this.decide(&[n], true, cx))))
                .child(tool(format!("refuse-{i}"), "icons/x.svg", "Keep the words as they are", false, true, p).on_click(cx.listener(move |this, _, _, cx| this.refuse(n, cx)))),
        };
        div()
            .w_full()
            .px(px(12.0))
            .py(px(6.0))
            .flex()
            .gap(px(10.0))
            .when(i > 0, |s| s.border_t_1().border_color(p.separator))
            .child(div().w(px(52.0)).flex_none().pt(px(6.0)).text_size(px(11.0)).text_color(p.secondary).child(clock(self.seconds(self.placed[r.placed.start].start), 1.0)))
            .child(
                div()
                    .id(("correction", i))
                    .flex_1()
                    .min_w_0()
                    .pt(px(3.0))
                    .text_size(px(14.0))
                    .line_height(px(22.0))
                    .when(c.refused, |s| s.text_color(p.secondary))
                    .cursor_pointer()
                    .child(styled)
                    .tag("correction", format!("correction-{i}"), told)
                    .on_click(cx.listener(move |this, _, _, cx| this.hear(i, false, cx))),
            )
            .child(buttons)
            .into_any_element()
    }

    pub(super) fn notes(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let Some(notes) = self.review.all.notes.as_ref().filter(|_| self.has_notes()) else {
            let none = self.review.all.notes.is_some();
            let line = if none { "Nothing worth noting was found." } else { "Let the AI write a summary, the decisions and the tasks" };
            return self.invite(Want::Notes, line, "Each note leads to where it was said. Everything stays on this computer.", if none { "Try Again" } else { "Write Notes" }, p, cx);
        };
        let state = self.state(Want::Notes, p, cx);
        let idle = state.is_none();
        let head = div()
            .flex_none()
            .px(px(12.0))
            .py(px(8.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .border_b_1()
            .border_color(p.separator)
            .child(div().flex_1().min_w_0().truncate().text_color(p.secondary).child("Written by an AI, which can be wrong. Click a note to hear where it was said."))
            .children(state)
            .when(idle, |s| s.child(button("write-again", "Write Again", p, false).on_click(cx.listener(|this, _, _, cx| this.ask_ai(Want::Notes, cx)))))
            .child(button("copy-notes", "Copy", p, true).on_click(cx.listener(|this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(this.notes_text()));
                this.notice("Notes copied.", cx);
            })));
        let Notes { summary, decisions, actions } = notes;
        let parts = [("Summary", summary), ("Decisions", decisions), ("Tasks", actions)];
        let parts: Vec<_> = parts.into_iter().enumerate().filter(|(_, l)| !l.1.is_empty()).map(|(k, (head, items))| {
            let rows: Vec<_> = items.iter().enumerate().filter_map(|(i, item)| Some(self.note(k, i, item, self.kept(item.at)?, p, cx))).collect();
            div().pb(px(10.0)).child(div().px(px(16.0)).pt(px(10.0)).pb(px(4.0)).font_weight(FontWeight::SEMIBOLD).child(head)).children(rows)
        }).collect();
        card(p).flex_1().min_h_0().flex().flex_col().child(head).child(div().flex_1().min_h_0().child(div().id("notes").size_full().overflow_y_scroll().children(parts)))
    }

    fn note(&self, list: usize, i: usize, item: &Item, at: u64, p: Palette, cx: &mut Context<Self>) -> Div {
        let told = if item.who.is_empty() { item.text.clone() } else { format!("{}: {}", item.who, item.text) };
        let bold = HighlightStyle { font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() };
        let marks = if item.who.is_empty() { vec![] } else { vec![(0..item.who.len() + 1, bold)] };
        let id = format!("{list}-{i}");
        div()
            .group("note")
            .px(px(16.0))
            .flex()
            .gap(px(12.0))
            .child(
                div()
                    .id(SharedString::from(format!("note-{id}")))
                    .flex_1()
                    .min_w_0()
                    .py(px(3.0))
                    .flex()
                    .gap(px(12.0))
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.7))
                    .child(div().w(px(52.0)).flex_none().pt(px(2.0)).text_size(px(11.0)).text_color(p.secondary).child(clock(self.seconds(at), 1.0)))
                    .child(div().flex_1().min_w_0().text_size(px(14.0)).line_height(px(21.0)).child(StyledText::new(told.clone()).with_highlights(marks)))
                    .tag("note", format!("note-{id}"), told)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selection = None;
                        this.go(at, cx);
                        if !this.player.is_playing() {
                            this.play(cx);
                        }
                    })),
            )
            .child(
                div().invisible().group_hover("note", |s| s.visible()).child(
                    tool(format!("drop-{id}"), "icons/x.svg", "Remove this note", false, true, p).on_click(cx.listener(move |this, _, _, cx| this.drop_note(list, i, cx))),
                ),
            )
    }
}

#[cfg(feature = "pilot")]
impl Editor {
    pub fn pilot_review(&self) -> gpui_pilot::serde_json::Value {
        use gpui_pilot::serde_json::json;
        let row = |r: &Row| {
            let c = &self.review.all.changes[r.change];
            json!({ "at": self.seconds(self.placed[r.placed.start].start), "old": joined(&c.old), "new": c.new, "stand": format!("{:?}", r.stand), "refused": c.refused })
        };
        json!({
            "pane": format!("{:?}", self.pane),
            "checked": self.review.all.checked,
            "changes": self.review.all.changes.len(),
            "rows": self.review.rows.iter().map(row).collect::<Vec<_>>(),
            "doing": self.review.doing.iter().map(|d| json!([d.0.doing(), d.2])).collect::<Vec<_>>(),
            "notes": self.review.all.notes.as_ref().map(|_| self.notes_text()),
        })
    }
}
